use crate::telemetry::{Kind, Remover, Row};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub ssh: Option<String>,
    pub roots: Vec<String>,
}

pub trait Runner: Send + Sync {
    fn run(&self, host: &Host, script: &str) -> Result<String, String>;
}

pub struct Shell;

impl Runner for Shell {
    fn run(&self, _host: &Host, _script: &str) -> Result<String, String> {
        unimplemented!()
    }
}

pub fn quote(_s: &str) -> String {
    unimplemented!()
}

pub fn default_hosts(_home: &str) -> Vec<Host> {
    unimplemented!()
}

pub fn hosts_from_env(_spec: &str) -> Vec<Host> {
    unimplemented!()
}

pub fn scan_local(_host: &Host, _now_ms: u64, _cwds: &[String]) -> Result<Vec<Row>, String> {
    unimplemented!()
}

pub fn parse_remote_scan(_host: &str, _text: &str) -> Vec<Row> {
    unimplemented!()
}

pub fn parse_docker(_host: &str, _text: &str, _now_ms: u64) -> Vec<Row> {
    unimplemented!()
}

pub fn scan(
    _host: &Host,
    _runner: &dyn Runner,
    _now_ms: u64,
    _cwds: &[String],
) -> Result<Vec<Row>, String> {
    unimplemented!()
}

pub struct HostRemover<'a> {
    pub hosts: &'a [Host],
    pub runner: &'a dyn Runner,
}

impl Remover for HostRemover<'_> {
    fn remove(&mut self, _host: &str, _path: &str, _kind: Kind) -> Result<(), String> {
        unimplemented!()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub dest: String,
    pub entries: u64,
}

pub fn move_worktree(
    _row: &Row,
    _local: &Host,
    _nas: &Host,
    _runner: &dyn Runner,
    _remover: &mut dyn Remover,
) -> Result<Moved, String> {
    unimplemented!()
}
