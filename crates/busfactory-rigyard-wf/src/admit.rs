use std::io::{Read, Write};
use std::path::PathBuf;

pub struct Setup {
    pub state: PathBuf,
    pub machine_toml: PathBuf,
    pub project: String,
    pub principal: String,
    pub agent: String,
    pub what: String,
    pub kind: String,
}

impl Setup {
    pub fn from_env() -> Setup {
        Setup {
            state: PathBuf::new(),
            machine_toml: PathBuf::new(),
            project: String::new(),
            principal: String::new(),
            agent: String::new(),
            what: String::new(),
            kind: String::new(),
        }
    }
}

pub fn ledger_file(state: &std::path::Path) -> PathBuf {
    state.join("ledger.sqlite")
}

pub fn run(_setup: &Setup, _input: impl Read + Send + 'static, _out: &mut impl Write) -> i32 {
    70
}
