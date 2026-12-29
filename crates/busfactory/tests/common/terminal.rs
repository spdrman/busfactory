use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcsetwinsize, Winsize};

pub const PATIENCE: Duration = Duration::from_secs(60);

pub struct Terminal {
    pub child: Child,
    master: File,
    screen: Arc<Mutex<vt100::Parser>>,
}

fn cells(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Terminal {
    pub fn open(mut command: Command, cols: u16, rows: u16) -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = || {
            File::options()
                .read(true)
                .write(true)
                .open(name.to_str().unwrap())
                .unwrap()
        };
        let first = slave();
        tcsetwinsize(&master, size(cols, rows)).unwrap();
        let child = command
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(first))
            .stdout(Stdio::from(slave()))
            .stderr(Stdio::from(slave()))
            .spawn()
            .unwrap();
        drop(command);
        let master = File::from(master);
        let screen = Arc::new(Mutex::new(vt100::Parser::new(cells(rows), cells(cols), 0)));
        let (mut from, seen) = (master.try_clone().unwrap(), screen.clone());
        let cast = std::env::var_os("LIVE_CAST").map(|p| {
            let mut cast = File::create(Path::new(&p)).unwrap();
            let head = serde_json::json!({ "version": 2, "width": cols, "height": rows });
            writeln!(cast, "{head}").unwrap();
            cast
        });
        std::thread::spawn(move || {
            let (began, mut cast) = (Instant::now(), cast);
            let mut buf = [0u8; 65536];
            let mut rest = Vec::new();
            while let Ok(n @ 1..) = from.read(&mut buf) {
                seen.lock().unwrap().process(&buf[..n]);
                if let Some(cast) = &mut cast {
                    rest.extend_from_slice(&buf[..n]);
                    let whole = match std::str::from_utf8(&rest) {
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        _ => rest.len(),
                    };
                    let cut: Vec<u8> = rest.drain(..whole).collect();
                    let text = String::from_utf8_lossy(&cut);
                    let at = began.elapsed().as_secs_f64();
                    writeln!(cast, "{}", serde_json::json!([at, "o", text])).unwrap();
                }
            }
        });
        Self {
            child,
            master,
            screen,
        }
    }

    pub fn text(&self) -> String {
        self.screen.lock().unwrap().screen().contents()
    }

    pub fn keys(&mut self, keys: &str) {
        if let Some(pace) = std::env::var("LIVE_PACE").ok().and_then(|p| p.parse().ok()) {
            std::thread::sleep(Duration::from_millis(pace));
        }
        self.master.write_all(keys.as_bytes()).unwrap();
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.screen
            .lock()
            .unwrap()
            .set_size(cells(rows), cells(cols));
        tcsetwinsize(&self.master, size(cols, rows)).unwrap();
        let pid = rustix::process::Pid::from_child(&self.child);
        rustix::process::kill_process(pid, rustix::process::Signal::WINCH).unwrap();
    }

    pub fn until(&mut self, what: &str, ready: impl Fn(&str) -> bool) -> String {
        let began = Instant::now();
        loop {
            let text = self.text();
            if ready(&text) {
                return text;
            }
            let over = self.child.try_wait().unwrap();
            assert!(
                began.elapsed() < PATIENCE && over.is_none(),
                "never on the screen: {what} (ended: {over:?})\n{text}"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn shows(&mut self, text: &str) -> String {
        self.until(text, |t| t.contains(text))
    }

    pub fn ended(&mut self) -> bool {
        let began = Instant::now();
        while began.elapsed() < PATIENCE {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        panic!("the program did not end\n{}", self.text());
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
