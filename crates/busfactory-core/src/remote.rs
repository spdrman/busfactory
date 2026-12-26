//! What crosses from a session's control socket (#274) into the terminal loop. The socket end
//! (`busfactory-control`) turns each line a client sends into an `Ask`, the loop turns an `Ask` into
//! the messages a key would have produced and answers on `reply`. Nothing here knows about the
//! socket or about MCP.

use serde_json::Value;
use tokio::sync::oneshot;

/// One request of a client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Lead, model, cards and open permission prompts.
    Status,
    /// A prompt for the lead, as if typed on the prompt line. A slash line is refused.
    Send { text: String },
    /// A slash command line, through the same parser as typing.
    Command { line: String },
    /// Stops a shift: an id, a unique prefix of one, a driver name or `lead`.
    Cancel { shift: String },
    /// Answers an open permission prompt: `allow`, `allow_session` or `deny`. Refused unless the
    /// session was started with `--control-permission`.
    Permission { id: String, decision: String },
    /// A shift's transcript (the lead's without `shift`) and the session log rows.
    Transcript {
        shift: Option<String>,
        /// The last rows of the session log to return (100 without it).
        limit: Option<usize>,
        /// Only the log rows at or after this time, in ms since the epoch.
        since: Option<i64>,
    },
    /// A driver session asks to attach (#322). The keyboard accepts it with the code it is given.
    Attach {
        label: Option<String>,
        lineage: Vec<String>,
        pid: Option<u32>,
        cwd: Option<String>,
        /// What the session's steps need, shown to the person at the accept prompt (#478).
        requires: Vec<String>,
        /// The model the session says it runs on. It only routes steps (`attach_to = "model:..."`),
        /// it never grants anything (#479).
        model: Option<String>,
        /// How many steps the session holds at once, one when it says none (#532). The config caps it.
        capacity: Option<usize>,
        /// The claim the first "pending" answer gave this client (#492): it proves the process
        /// that comes back after its connection closed is the one that asked.
        claim: Option<String>,
    },
    /// A client that was accepted before shows the token it was handed (#474).
    Resume { token: String },
    /// The attached session pulls the next step busfactory queued for it.
    NextStop,
    /// The attached session's answer to a step: `done`, `declined` or `failed`.
    StopResult {
        token: String,
        status: String,
        summary: String,
        usage: crate::attach::Reported,
    },
    /// The attached session says it began the step it pulled (#346).
    StopAck {
        token: String,
        usage: crate::attach::Reported,
    },
    /// The attached session reports one tool call (by name) it made for its step (#346).
    StopToolCall { token: String, name: String },
    /// The attached session starts a route whose stops all run on it (#531). The journey host is the
    /// session's (#530); this only carries the request.
    AttachedRouteRun {
        name: String,
        input: String,
        expect: Option<String>,
    },
    /// What the session would start for an attached tool: its plan and the fingerprint of the files it
    /// loaded, for the form. `target` is the route name or the journal id.
    AttachedPlan {
        tool: String,
        target: String,
        input: String,
    },
    /// The attached session asks where its attached journeys stand: one journey, or all of them (#531).
    AttachedJourneyStatus { journey: Option<String> },
    /// The attached session cancels an attached journey (#531).
    AttachedJourneyCancel { journey: String },
    /// The attached session carries on an attached journey from its journal (#531).
    /// `journey_id` is the route scheduler's journal id of the journey (`journal` in the status answer). `reconcile`
    /// says, for each step key that was in flight when the session went down, whether it happened.
    AttachedJourneyResume {
        journey_id: String,
        reconcile: Vec<(String, bool)>,
        expect: Option<String>,
    },
    /// A client asks for a capability for itself, or gives one back (#476). The token is the one the
    /// keyboard handed it when it accepted it: without it the session does not know the client.
    Capability {
        token: String,
        capability: String,
        on: bool,
    },
    /// The session's capability state as `busfactory mcp` caches it: the revision, the lock, what the
    /// keyboard allowed and denied, and what this client holds of its own. The server says what
    /// it started with and lists, so `/mcp status` can show what `tools/list` returns (#476).
    Capabilities {
        token: Option<String>,
        base: Vec<String>,
        tools: Vec<String>,
        depot: bool,
    },
    /// A tool added, listed or removed in the live session (#477): `{action, pattern, ...}`, which the
    /// registry of the process answers. Allowing one is the keyboard's (`/tool allow`).
    Tool { request: serde_json::Value },
    DepotRegister {
        ticket: String,
        trip: String,
        submitter: String,
        profile: String,
        argv: Vec<String>,
        workspace: String,
    },
    /// A read-only panel on the screen: a message and a table, never a screen with live keys.
    Present {
        title: String,
        message: String,
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        /// A route to draw as a diagram beside the panel (`distribution::flow`, #518).
        flow: Option<Value>,
        /// As for `Attach`: the claim of the request this client left (#492).
        claim: Option<String>,
    },
}

/// The answer to an `Ask`: the result, or the sentence saying why not.
pub type Reply = oneshot::Sender<Result<Value, String>>;

/// What the loop is told.
#[derive(Debug)]
pub enum Remote {
    Connected {
        client: String,
    },
    Disconnected {
        client: String,
    },
    /// The client took the controller slot: its first call that needs it (#479). Connecting alone
    /// does not.
    Controls {
        client: String,
    },
    Call {
        client: String,
        ask: Ask,
        reply: Reply,
    },
}

/// The name a client gave, safe to draw, log and put in a Markdown heading: ASCII letters,
/// digits, space, `.`, `_` and `-` only (no control, zero-width or bidi characters, no Markdown),
/// at most 32 characters, and `client` when nothing is left. The control socket and the screen
/// both apply it, so it lives where both can reach it.
pub fn client_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
        .take(32)
        .collect();
    match name.trim() {
        "" => "client".into(),
        n => n.into(),
    }
}
