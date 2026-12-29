use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nix::sys::stat::Mode;
use nix::unistd::mkfifo;

pub struct Jobserver {
    path: PathBuf,
    _keep: File,
}

impl Jobserver {
    pub fn create(path: &Path, tokens: u32) -> io::Result<Self> {
        mkfifo(path, Mode::from_bits_truncate(0o600)).map_err(io::Error::from)?;
        let mut keep = OpenOptions::new().read(true).write(true).open(path)?;
        keep.write_all(&vec![b'+'; tokens as usize])?;
        Ok(Self {
            path: path.to_owned(),
            _keep: keep,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn remove(self) -> io::Result<()> {
        fs::remove_file(&self.path)
    }
}
