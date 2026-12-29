use std::path::Path;

use crate::report::Peaks;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub state: char,
    pub comm: String,
    pub rss_bytes: u64,
    pub threads: u32,
}

pub fn descendants(proc_dir: &Path, root: i32) -> Vec<Proc> {
    let _ = (proc_dir, root);
    unimplemented!()
}

impl Peaks {
    pub fn observe(&mut self, procs: &[Proc]) {
        let _ = procs;
        unimplemented!()
    }
}
