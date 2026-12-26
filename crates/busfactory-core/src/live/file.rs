use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::registry::Journey;
use super::watch::{CliEnd, CliState};
use crate::route::sched::JourneyState;

const WRITE_EVERY_MS: u64 = 1000;
const READ_MAX: u64 = 1024 * 1024;
const TEXT_MAX: usize = 200;

pub struct LiveFile {
    dir: PathBuf,
    _lock: File,
    written_ms: Option<u64>,
}

fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

impl LiveFile {
    pub fn own(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = private(OpenOptions::new().read(true).write(true).create(true))
            .open(dir.join("live.lock"))?;
        match lock.try_lock() {
            Ok(()) => Ok(Self {
                dir: dir.to_owned(),
                _lock: lock,
                written_ms: None,
            }),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another process owns this journey",
            )),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn write(&mut self, journey: &Journey, now_ms: u64) -> io::Result<bool> {
        if self
            .written_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < WRITE_EVERY_MS)
        {
            return Ok(false);
        }
        self.write_now(journey, now_ms).map(|()| true)
    }

    pub fn discard(&mut self) -> io::Result<()> {
        let Some(mut left) = read(&self.dir) else {
            return Ok(());
        };
        left.state = JourneyState::Cancelled;
        self.write_now(&left, left.started_ms)
    }

    pub fn write_now(&mut self, journey: &Journey, now_ms: u64) -> io::Result<()> {
        let mut shown = journey.clone();
        for row in shown.clis.values_mut() {
            for text in [&mut row.asks, &mut row.note].into_iter().flatten() {
                *text = text.chars().take(TEXT_MAX).collect();
            }
        }
        let body = serde_json::to_vec(&shown).map_err(io::Error::other)?;
        let temp = self.dir.join("live.json.tmp");
        {
            use std::io::Write;
            let mut file =
                private(OpenOptions::new().write(true).create(true).truncate(true)).open(&temp)?;
            file.write_all(&body)?;
        }
        fs::rename(&temp, self.dir.join("live.json"))?;
        self.written_ms = Some(now_ms);
        Ok(())
    }
}

pub fn read_live(dir: &Path) -> Option<Journey> {
    let lock = File::open(dir.join("live.lock")).ok()?;
    if !matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) {
        return None;
    }
    read(dir)
}

pub fn read_left(dir: &Path) -> Option<Journey> {
    let lock = File::open(dir.join("live.lock")).ok()?;
    lock.try_lock().ok()?;
    let mut left = read(dir)?;
    if matches!(
        left.state,
        JourneyState::Completed | JourneyState::Failed | JourneyState::Cancelled
    ) {
        return None;
    }
    left.state = JourneyState::Interrupted;
    for row in left.clis.values_mut() {
        if !matches!(row.state, CliState::Ended { .. }) {
            row.state = CliState::Ended { end: CliEnd::Lost };
        }
        row.asks = None;
    }
    Some(left)
}

fn read(dir: &Path) -> Option<Journey> {
    let file = File::open(dir.join("live.json")).ok()?;
    let mut body = Vec::new();
    file.take(READ_MAX + 1).read_to_end(&mut body).ok()?;
    if body.len() as u64 > READ_MAX {
        return None;
    }
    serde_json::from_slice(&body).ok()
}
