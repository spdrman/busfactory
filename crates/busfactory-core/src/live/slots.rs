use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use fs4::fs_std::FileExt;
use sha2::{Digest, Sha256};

use crate::persist::fs::create_private_dir;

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
        let dir = state.join("live").join("slots");
        create_private_dir(&dir)?;
        Ok(Self { dir })
    }

    pub fn take(&self, kind: &str, key: &str, max: usize) -> io::Result<Option<Slot>> {
        let digest = Sha256::digest(key.as_bytes());
        let key: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        for n in 0..max {
            let mut open = OpenOptions::new();
            open.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                open.mode(0o600);
            }
            let file = open.open(self.dir.join(format!("{kind}-{key}-{n}.lock")))?;
            match file.try_lock_exclusive() {
                Ok(()) => return Ok(Some(Slot { _file: file })),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }
}
