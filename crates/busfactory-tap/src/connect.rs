//! Connect to sessions that are already open (#478).
//!
//! A session that was open before busfactory started names its inbox socket in its first hook
//! event (`messagingSocketPath`, the same `uds:` form its local session file uses), so the hooks are
//! all it needs to become connectable. This module answers what is still missing for one session
//! and fills in the socket a hook event reported. It never types a key or answers a prompt.

use crate::agents::Session;
use crate::{tap, Env};

/// Fills `s.socket` from the first hook event that named one, when the list did not carry it.
pub fn learn_socket(env: &Env, s: &mut Session) {
    if s.socket.is_none() && tap::valid_id(&s.session_id) {
        s.socket = tap::messaging_socket(&env.taps().join(&s.session_id));
    }
}

/// What is missing before busfactory can reach `s`, in plain words, in the order to fix it. Empty
/// means connectable. `accepted` is whether the person accepted the attach in the running busfactory
/// (the acceptance lives in that process, so a caller outside it passes false).
pub fn missing(env: &Env, s: &Session, accepted: bool) -> Vec<&'static str> {
    let mut known = s.clone();
    learn_socket(env, &mut known);
    let hooks =
        tap::valid_id(&s.session_id) && env.taps().join(&s.session_id).join(tap::META).is_file();
    [
        (!hooks).then_some("no hooks"),
        known.socket.is_none().then_some("no inbox socket"),
        (!accepted).then_some("attach not accepted"),
    ]
    .into_iter()
    .flatten()
    .collect()
}
