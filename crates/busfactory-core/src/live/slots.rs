use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Slot {
    _file: File,
}

#[derive(Clone, Debug)]
pub struct Slots {
    dir: PathBuf,
}

impl Slots {
    pub fn new(state: &Path) -> io::Result<Self> {
        let _ = state;
        todo!()
    }

    pub fn take(&self, kind: &str, key: &str, max: usize) -> io::Result<Option<Slot>> {
        let _ = (kind, key, max);
        todo!()
    }
}
