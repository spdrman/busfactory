use std::io;
use std::path::PathBuf;

use busfactory_rigyard_journal::schema::AppliedLimits;

use crate::spec::{LaunchSpec, Level};

#[derive(Clone, Debug)]
pub struct Host {
    pub cgroup_mount: PathBuf,
    pub proc_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    pub oom: u64,
    pub oom_kill: u64,
    pub oom_group_kill: u64,
}

#[derive(Debug)]
pub struct Cgroup {
    pub path: PathBuf,
}

pub struct Detection {
    pub level: Level,
    pub reasons: Vec<String>,
    pub cgroup: Option<Cgroup>,
}

pub fn detect(host: &Host, spec: &LaunchSpec) -> Detection {
    let _ = (host, spec);
    unimplemented!()
}

impl Cgroup {
    pub fn create(host: &Host, spec: &LaunchSpec) -> Result<Cgroup, String> {
        let _ = (host, spec);
        unimplemented!()
    }

    pub fn applied(&self) -> AppliedLimits {
        unimplemented!()
    }

    pub fn events(&self) -> Events {
        unimplemented!()
    }

    pub fn pids(&self) -> Vec<i32> {
        unimplemented!()
    }

    pub fn procs_path(&self) -> PathBuf {
        unimplemented!()
    }

    pub fn kill(&self) -> io::Result<()> {
        unimplemented!()
    }

    pub fn remove(&self) -> io::Result<()> {
        unimplemented!()
    }
}
