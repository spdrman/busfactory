use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use super::registry::Journey;

pub struct LiveFile {
    dir: PathBuf,
    lock: File,
    written_ms: Option<u64>,
}

impl LiveFile {
    pub fn own(dir: &Path) -> io::Result<Self> {
        let _ = dir;
        todo!()
    }

    pub fn write(&mut self, journey: &Journey, now_ms: u64) -> io::Result<bool> {
        let _ = (journey, now_ms);
        todo!()
    }

    pub fn write_now(&mut self, journey: &Journey, now_ms: u64) -> io::Result<()> {
        let _ = (journey, now_ms);
        todo!()
    }
}

pub fn read_live(dir: &Path) -> Option<Journey> {
    let _ = dir;
    todo!()
}
