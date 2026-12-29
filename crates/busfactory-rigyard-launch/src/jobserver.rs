use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub struct Jobserver {
    path: PathBuf,
    _keep: File,
}

impl Jobserver {
    pub fn create(path: &Path, tokens: u32) -> io::Result<Self> {
        let _ = (path, tokens);
        unimplemented!()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn remove(self) -> io::Result<()> {
        unimplemented!()
    }
}
