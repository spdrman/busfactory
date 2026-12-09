//! Connect to sessions that are already open (#478).

use crate::agents::Session;
use crate::Env;

pub fn missing(_env: &Env, _s: &Session, _accepted: bool) -> Vec<&'static str> {
    Vec::new()
}

pub fn learn_socket(_env: &Env, _s: &mut Session) {}
