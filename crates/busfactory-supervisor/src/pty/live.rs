use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use busfactory_core::live::{
    frame, CliEnd, CliError, CliEvent, CliState, Hook, LiveCli, Screen, Signal, Watch,
};
use rustix::io::Errno;
use rustix::process::{kill_process_group, Pid, Signal as Sig};
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::buffer::ScreenBuffer;
use super::meter::Meter;
use super::{term, HookLine};
use crate::descendants::{descends, Tracker};

const BODY_MAX: u64 = 1024 * 1024;
const FLOW_BYTES_PER_SECOND: usize = 8 * 1024 * 1024;
const QUIET: Duration = Duration::from_millis(150);
const QUIET_GIVE_UP: Duration = Duration::from_secs(5);
const HELPER_SWEEP: Duration = Duration::from_secs(3);
const DROP_SWEEP: Duration = Duration::from_secs(1);

pub(super) struct Shared {
    pub(super) watch: Mutex<Watch>,
    pub(super) order: tokio::sync::Mutex<()>,
    pub(super) parser: Mutex<ScreenBuffer>,
    pub(super) revision: AtomicU64,
    pub(super) events: mpsc::Sender<CliEvent>,
    pub(super) hook_seq: AtomicU64,
    pub(super) last_output: Mutex<Instant>,
    pub(super) stopped: AtomicBool,
    pub(super) meter: Mutex<Meter>,
    pub(super) lines: Option<mpsc::Sender<HookLine>>,
    pub(super) cli: Uuid,
}

impl Shared {
    pub(super) async fn signal(&self, signal: Signal) {
        let _order = self.order.lock().await;
        let events = self
            .watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .apply(signal);
        for event in events {
            let _ = self.events.send(event).await;
        }
    }

    fn state(&self) -> CliState {
        self.watch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
            .clone()
    }
}

pub(super) fn read_terminal(master: Arc<OwnedFd>, shared: Arc<Shared>) {
    let mut buf = vec![0u8; 64 * 1024];
    let (mut window, mut taken) = (Instant::now(), 0usize);
    loop {
        let n = match rustix::io::read(&*master, &mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(Errno::INTR) => continue,
            Err(_) => break,
        };
        if window.elapsed() >= Duration::from_secs(1) {
            (window, taken) = (Instant::now(), 0);
        }
        taken += n;
        shared
            .parser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .process(&buf[..n]);
        shared.revision.fetch_add(1, Ordering::Relaxed);
        *shared
            .last_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
        if taken > FLOW_BYTES_PER_SECOND {
            std::thread::sleep(Duration::from_secs(1).saturating_sub(window.elapsed()));
            (window, taken) = (Instant::now(), 0);
        }
    }
}

pub(super) async fn accept_hooks(listener: UnixListener, shared: Arc<Shared>, tree: u32) {
    let me = rustix::process::getuid().as_raw();
    while let Ok((stream, _)) = listener.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move { take_hook(stream, shared, tree, me).await });
    }
}

async fn take_hook(mut stream: UnixStream, shared: Arc<Shared>, tree: u32, me: u32) {
    let Ok(peer) = stream.peer_cred() else {
        return;
    };
    let Some(pid) = peer.pid().and_then(|p| u32::try_from(p).ok()) else {
        return;
    };
    if peer.uid() != me {
        return;
    }
    let mut body = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(2),
        (&mut stream).take(BODY_MAX).read_to_end(&mut body),
    )
    .await;
    if !matches!(read, Ok(Ok(_))) {
        return;
    }
    let inside = tokio::task::spawn_blocking(move || descends(pid, tree))
        .await
        .unwrap_or(false);
    if !inside {
        return;
    }
    if let Ok(hook) = Hook::parse(&body) {
        shared.hook_seq.fetch_add(1, Ordering::Relaxed);
        shared.signal(Signal::Hook(hook)).await;
    }
    let Ok(line) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return;
    };
    let status_line = line["cost"].is_object();
    if status_line || line["hook_event_name"] == "Stop" {
        let reader = shared.clone();
        let usage = tokio::task::spawn_blocking(move || {
            reader
                .meter
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .heard(&line)
        })
        .await;
        if let Ok(Some(usage)) = usage {
            let _ = shared.events.send(CliEvent::Usage { usage }).await;
        }
    }
    if let (false, Some(lines)) = (status_line, &shared.lines) {
        let cli = shared.cli;
        let _ = lines.send(HookLine { cli, body }).await;
    }
}

pub(super) struct PtyCli {
    pub(super) pid: u32,
    pub(super) shared: Arc<Shared>,
    pub(super) master: Arc<OwnedFd>,
    pub(super) typing: tokio::sync::Mutex<()>,
    pub(super) tracker: Arc<Tracker>,
}

impl PtyCli {
    async fn write(&self, bytes: Vec<u8>) -> Result<(), CliError> {
        let master = self.master.clone();
        tokio::task::spawn_blocking(move || {
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                match rustix::io::write(&*master, rest) {
                    Ok(n) => rest = &rest[n..],
                    Err(Errno::INTR) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| CliError::Terminal(e.to_string()))?
        .map_err(|e| CliError::Terminal(e.to_string()))
    }

    async fn ended(&self, within: Duration) -> Option<CliEnd> {
        let start = Instant::now();
        loop {
            if let CliState::Ended { end } = self.shared.state() {
                return Some(end);
            }
            if start.elapsed() >= within {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for PtyCli {
    fn drop(&mut self) {
        if matches!(self.shared.state(), CliState::Ended { .. }) {
            return;
        }
        self.shared.stopped.store(true, Ordering::Relaxed);
        let Some(group) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) else {
            return;
        };
        #[cfg(target_os = "linux")]
        {
            let _ = rustix::process::kill_process(group, Sig::USR1);
            self.tracker.kill_all();
            let began = Instant::now();
            while rustix::process::test_kill_process(group).is_ok() && began.elapsed() < DROP_SWEEP
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        #[cfg(not(target_os = "linux"))]
        self.tracker.kill_all();
        let _ = kill_process_group(group, Sig::KILL);
    }
}

#[async_trait::async_trait]
impl LiveCli for PtyCli {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn state(&self) -> CliState {
        self.shared.state()
    }

    fn screen(&self) -> Screen {
        let mut parser = self
            .shared
            .parser
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (lines, cursor) = parser.lines_and_cursor();
        Screen {
            revision: self.shared.revision.load(Ordering::Relaxed),
            lines,
            cursor,
        }
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), CliError> {
        term::size(&*self.master, cols, rows).map_err(|e| CliError::Terminal(e.to_string()))?;
        self.shared
            .parser
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resize(rows, cols);
        Ok(())
    }

    async fn prompt(&self, delivery: Uuid, stop: &str, text: &str) -> Result<(), CliError> {
        let typed = frame(delivery, stop, text)?;
        let _typing = self.typing.lock().await;
        match self.shared.state() {
            CliState::Idle => {}
            CliState::Ended { .. } => return Err(CliError::Ended),
            other => return Err(CliError::NotIdle(other)),
        }
        let seen = self.shared.hook_seq.load(Ordering::Relaxed);
        let paste = [
            b"\x1b[200~".as_slice(),
            typed.paste.as_bytes(),
            b"\x1b[201~".as_slice(),
        ]
        .concat();
        self.write(typed.head.into_bytes()).await?;
        self.write(paste).await?;
        self.write(typed.tail.into_bytes()).await?;
        let typed_at = Instant::now();
        tokio::time::sleep(QUIET).await;
        loop {
            let quiet_for = self
                .shared
                .last_output
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .elapsed();
            if quiet_for >= QUIET {
                break;
            }
            if typed_at.elapsed() > QUIET_GIVE_UP {
                return Err(CliError::Terminal(
                    "the terminal did not go quiet, so the line is left for a person".to_owned(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if self.shared.hook_seq.load(Ordering::Relaxed) != seen {
            return Err(CliError::Terminal(
                "the CLI sent a hook event while the prompt was typed, so the line is left for a person"
                    .to_owned(),
            ));
        }
        self.write(b"\r".to_vec()).await
    }

    async fn person_typed(&self, bytes: &[u8]) -> Result<(), CliError> {
        let _typing = self.typing.lock().await;
        if matches!(self.shared.state(), CliState::Ended { .. }) {
            return Err(CliError::Ended);
        }
        self.write(bytes.to_vec()).await?;
        self.shared.signal(Signal::PersonTyped).await;
        Ok(())
    }

    async fn stop(&self, grace: Duration) -> CliEnd {
        if let CliState::Ended { end } = self.shared.state() {
            return end;
        }
        self.shared.stopped.store(true, Ordering::Relaxed);
        let group = i32::try_from(self.pid).ok().and_then(Pid::from_raw);
        if let Some(group) = group {
            let _ = kill_process_group(group, Sig::TERM);
        }
        if let Some(end) = self.ended(grace).await {
            return end;
        }
        #[cfg(target_os = "linux")]
        if let Some(group) = group {
            let _ = rustix::process::kill_process(group, Sig::USR1);
            if let Some(end) = self.ended(HELPER_SWEEP).await {
                return end;
            }
        }
        if let Some(group) = group {
            let _ = kill_process_group(group, Sig::KILL);
        }
        let tracker = self.tracker.clone();
        let _ = tokio::task::spawn_blocking(move || tracker.kill_all()).await;
        self.ended(Duration::from_secs(10))
            .await
            .unwrap_or(CliEnd::Stopped)
    }
}
