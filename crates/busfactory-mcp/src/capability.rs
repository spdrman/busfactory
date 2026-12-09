//! Capabilities at runtime (#476): the same set `--allow` names, switched on and off while the
//! server runs. The keyboard (`/mcp allow|deny|status|lock|unlock`, through [`Control`]) changes the
//! process's set. A client may switch `run`, `write`, `gates` and the session tools on for itself
//! only (`capability_allow`), held in memory and gone with the process; the rest stay at the
//! keyboard, and so do lock and unlock. Every change is a line for the screen, an audit line, and a
//! `tools/list_changed` for the clients.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::service::{Peer, RoleServer};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::audit::AuditLog;
use crate::{arguments, listing, schema, text, Caps, Server, DRAFT_2020_12};

/// Every `--allow` value, in the order a person turns them on (gates needs write).
const ALL: [&str; 14] = [
    "write", "gates", "run", "session-list", "session-status", "session-send", "session-command",
    "session-cancel", "session-transcript", "permission", "attach", "present", "devq-control", "tools",
];

/// What a client cannot switch on, off or for itself: the session's own say-so, and a pool's token.
const KEYBOARD_ONLY: [&str; 5] = ["permission", "attach", "present", "devq-control", "tools"];

/// Whether a client may switch ` + "`cap`" + ` on for itself.
pub(crate) fn client_can(cap: &str) -> bool {
    !KEYBOARD_ONLY.contains(&cap)
}

const TOOLS: [(&str, bool, &str); 3] = [
    ("capability_list", false, "Every capability, whether it is on for you, and the tools you can call now. Read-only."),
    ("capability_allow", true, "Switch a capability on for this client only (run, write, gates and the session tools). It shows on the user's busfactory screen. permission, attach, present and devq-control are the user's to switch on at the keyboard (/mcp allow <cap>). Refused while the user has locked the session (/mcp lock)."),
    ("capability_deny", true, "Switch off a capability you switched on for yourself. Refused while the user has locked the session."),
];

pub(crate) fn tools() -> Vec<Tool> {
    TOOLS
        .iter()
        .map(|(name, change, about)| {
            let props = if *change { json!({ "capability": { "type": "string", "enum": ALL } }) } else { json!({}) };
            Tool::new(*name, *about, schema(json!({
                "$schema": DRAFT_2020_12,
                "type": "object",
                "properties": props,
                "required": if *change { json!(["capability"]) } else { json!([]) },
                "additionalProperties": false,
            })))
            .with_raw_output_schema(schema(json!({ "$schema": DRAFT_2020_12, "type": "object" })))
            .with_annotations(ToolAnnotations::new().read_only(!change).destructive(false).idempotent(true).open_world(false))
        })
        .collect()
}

/// The live set, shared by the server and the host's [`Control`].
pub(crate) struct Shared {
    caps: RwLock<Caps>,
    /// What each client switched on for itself, by client name.
    grants: Mutex<HashMap<String, Caps>>,
    locked: AtomicBool,
    pub(crate) session: AtomicBool,
    pub(crate) devq: AtomicBool,
    /// Bumped by every change, so a caller can tell one happened.
    pub(crate) epoch: AtomicU64,
    notices: Mutex<Vec<String>>,
    peers: Mutex<Vec<Peer<RoleServer>>>,
    audit: Arc<AuditLog>,
}

impl Shared {
    pub(crate) fn new(caps: Caps, audit: Arc<AuditLog>) -> Self {
        Self {
            caps: RwLock::new(caps),
            grants: Mutex::default(),
            locked: AtomicBool::new(false),
            session: AtomicBool::new(false),
            devq: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            notices: Mutex::default(),
            peers: Mutex::default(),
            audit,
        }
    }

    pub(crate) fn global(&self) -> Caps {
        self.caps.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// What `client` may use: the process's set and what it switched on for itself.
    pub(crate) fn merged(&self, client: &str) -> Caps {
        let mut caps = self.global();
        if let Some(own) = self.grants.lock().unwrap_or_else(|e| e.into_inner()).get(client) {
            for cap in ALL.iter().filter(|c| own.on(c)) {
                let _ = caps.allow(cap);
            }
        }
        caps
    }

    fn list(&self, caps: &Caps) -> Vec<Tool> {
        listing(caps, self.session.load(Ordering::Relaxed), self.devq.load(Ordering::Relaxed))
    }

    /// The tools `cap` adds when it is the only thing on.
    fn tools_of(&self, cap: &str) -> Vec<String> {
        let mut only = Caps::default();
        let _ = only.allow(cap);
        let base: Vec<String> = self.list(&Caps::default()).iter().map(|t| t.name.to_string()).collect();
        self.list(&only).iter().map(|t| t.name.to_string()).filter(|n| !base.contains(n)).collect()
    }

    /// The capability whose tool is `tool`, for a refusal that names what to run.
    pub(crate) fn cap_of_tool(&self, tool: &str) -> Option<&'static str> {
        ALL.into_iter().find(|cap| self.tools_of(cap).iter().any(|t| t == tool))
    }

    fn changed(&self, who: &str, what: &str, ok: bool) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let line = if who == "keyboard" { format!("keyboard: {what}") } else { format!("mcp: {who} {what}") };
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).push(line);
        if who == "keyboard" {
            self.audit.record(None, None, "keyboard/capability", None, None, None, &json!({ "change": what }), ok, Duration::ZERO);
        }
    }

    pub(crate) fn remember(&self, peer: &Peer<RoleServer>) {
        let Some(info) = peer.peer_info() else { return };
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.retain(|p| !p.is_transport_closed());
        if !peers.iter().any(|p| p.peer_info().is_some_and(|i| Arc::ptr_eq(&i, &info))) {
            peers.push(peer.clone());
        }
    }

    pub(crate) async fn notify(&self) {
        let peers: Vec<Peer<RoleServer>> = self.peers.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for p in peers {
            let _ = p.notify_tool_list_changed().await;
        }
    }

    /// `allow` or `deny` at the keyboard: the process's own set.
    fn keyboard(&self, allow: bool, cap: &str) -> Result<String, String> {
        if !ALL.contains(&cap) {
            return Err(format!("{cap:?} is not a capability. They are: {}", ALL.join(", ")));
        }
        let mut caps = self.caps.write().unwrap_or_else(|e| e.into_inner());
        if allow {
            if cap == "gates" && !caps.write {
                return Err("gates needs write: run /mcp allow write first".into());
            }
            if cap == "devq-control" && !self.devq.load(Ordering::Relaxed) {
                return Err("devq-control needs a devq pool, and this server has none: start it with --devq and a config whose client.token_file names the token file (the config or the token file is what is missing)".into());
            }
            if caps.on(cap) {
                return Ok(format!("{cap} is already on"));
            }
            caps.allow(cap)?;
        } else {
            let was = caps.on(cap);
            let mut gone = vec![cap];
            if cap == "write" {
                gone.push("gates");
            }
            for c in &gone {
                *caps_flag(&mut caps, c) = false;
            }
            let mut grants = self.grants.lock().unwrap_or_else(|e| e.into_inner());
            let held = grants.values_mut().fold(false, |any, g| {
                gone.iter().fold(any, |any, c| {
                    let had = g.on(c);
                    *caps_flag(g, c) = false;
                    any || had
                })
            });
            if !was && !held {
                return Ok(format!("{cap} is already off"));
            }
        }
        drop(caps);
        self.changed("keyboard", &format!("{} {cap}", if allow { "allowed" } else { "denied" }), true);
        Ok(format!("{cap} is {}", if allow { "on" } else { "off" }))
    }

    fn status(&self) -> String {
        let caps = self.global();
        let mut out = String::from("capabilities:\n");
        for cap in ALL {
            if caps.on(cap) {
                out += &format!("  {cap}: on ({})\n", self.tools_of(cap).join(", "));
            } else {
                out += &format!("  {cap}: off\n");
            }
        }
        let listed: Vec<String> = self.list(&caps).iter().map(|t| t.name.to_string()).collect();
        let held: usize = self.grants.lock().unwrap_or_else(|e| e.into_inner()).values().map(|g| ALL.iter().filter(|c| g.on(c)).count()).sum();
        out += &format!("the session is {}\n", if self.locked.load(Ordering::SeqCst) { "locked: no client can change capabilities (/mcp unlock)" } else { "not locked (/mcp lock freezes it)" });
        out += &format!("{held} switched on by clients for themselves\ntools/list: {}\n", listed.join(", "));
        out
    }
}

/// The flag behind a capability name.
fn caps_flag<'a>(caps: &'a mut Caps, cap: &str) -> &'a mut bool {
    match cap {
        "write" => &mut caps.write,
        "gates" => &mut caps.gates,
        "run" => &mut caps.run,
        "session-list" => &mut caps.session_list,
        "session-status" => &mut caps.session_status,
        "session-send" => &mut caps.session_send,
        "session-command" => &mut caps.session_command,
        "session-cancel" => &mut caps.session_cancel,
        "session-transcript" => &mut caps.session_transcript,
        "permission" => &mut caps.permission,
        "attach" => &mut caps.attach,
        "present" => &mut caps.present,
        "tools" => &mut caps.tools,
        _ => &mut caps.devq_control,
    }
}

/// The host's handle on the live set: the keyboard's `/mcp` command and the notices for the screen.
#[derive(Clone)]
pub struct Control(pub(crate) Arc<Shared>);

impl Control {
    /// One `/mcp` line; the reply is what the screen shows. Call [`Control::notify_changed`]
    /// afterwards so the clients hear about it.
    pub fn command(&self, line: &str) -> String {
        let mut words = line.split_whitespace().skip_while(|w| *w == "/mcp");
        let (verb, cap) = (words.next().unwrap_or(""), words.next());
        match (verb, cap) {
            ("allow", Some(cap)) | ("deny", Some(cap)) => self.0.keyboard(verb == "allow", cap).unwrap_or_else(|e| e),
            ("status", _) => self.0.status(),
            ("lock", _) | ("unlock", _) => {
                let lock = verb == "lock";
                if self.0.locked.swap(lock, Ordering::SeqCst) != lock {
                    self.0.changed("keyboard", verb, true);
                }
                format!("the session is {}", if lock { "locked: no client can change capabilities until /mcp unlock" } else { "unlocked" })
            }
            _ => format!("usage: /mcp allow <cap> | deny <cap> | status | lock | unlock. Capabilities: {}", ALL.join(", ")),
        }
    }

    /// The lines that say what changed, oldest first, each handed out once: for the log and a toast.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.notices.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Tell every client that listed the tools that the list changed.
    pub async fn notify_changed(&self) {
        self.0.notify().await;
    }
}

impl Server {
    /// What `client` may use now.
    pub fn caps_for(&self, client: &str) -> Caps {
        self.shared.merged(client)
    }

    /// The tools `client` is listed.
    pub fn tools_for(&self, client: &str) -> Vec<Tool> {
        self.shared.list(&self.shared.merged(client))
    }

    /// The keyboard's handle on the live set.
    pub fn control(&self) -> Control {
        Control(self.shared.clone())
    }

    /// One of the three capability tools, for `client`.
    pub(crate) fn capability_tool(&self, name: &str, args: &Value, client: &str) -> Result<CallToolResult, ErrorData> {
        let shared = &self.shared;
        if name == "capability_list" {
            arguments(name, args, &[], &[])?;
            let mine = shared.merged(client);
            let rows: Vec<Value> = ALL
                .iter()
                .map(|cap| json!({ "name": cap, "on": mine.on(cap), "client_can_change": client_can(cap), "tools": shared.tools_of(cap) }))
                .collect();
            let tools: Vec<String> = shared.list(&mine).iter().map(|t| t.name.to_string()).collect();
            return Ok(self.done(json!({ "capabilities": rows, "locked": shared.locked.load(Ordering::SeqCst), "tools": tools })));
        }
        let allow = name == "capability_allow";
        let m = arguments(name, args, &["capability"], &[])?;
        let cap = text(name, m, "capability")?;
        if shared.locked.load(Ordering::SeqCst) {
            return Ok(self.fail("the session is locked: the user froze the capabilities at the keyboard, so no client can change them until /mcp unlock"));
        }
        if !ALL.contains(&cap) {
            return Ok(self.fail(format!("{cap:.40} is not a capability. They are: {}", ALL.join(", "))));
        }
        if !client_can(cap) {
            return Ok(self.fail(format!("{cap} is the user's to change at the keyboard (/mcp allow {cap}), not a client's")));
        }
        let mut grants = shared.grants.lock().unwrap_or_else(|e| e.into_inner());
        let mine = grants.entry(client.to_owned()).or_default();
        let (change, now_on) = if allow {
            if cap == "gates" && !(mine.write || shared.global().write) {
                return Ok(self.fail("gates needs write: allow write first"));
            }
            (!(mine.on(cap) || shared.global().on(cap)), true)
        } else {
            if !mine.on(cap) && shared.global().on(cap) {
                return Ok(self.fail(format!("{cap} is on for the whole session, which only the keyboard can change (/mcp deny {cap})")));
            }
            (mine.on(cap), false)
        };
        if change {
            *caps_flag(mine, cap) = now_on;
            if !allow && cap == "write" {
                mine.gates = false;
            }
        }
        drop(grants);
        if change {
            shared.changed(client, &format!("{} {cap} for itself", if allow { "allowed" } else { "denied" }), true);
        }
        let tools: Vec<String> = self.tools_for(client).iter().map(|t| t.name.to_string()).collect();
        Ok(self.done(json!({ "capability": cap, "on": now_on, "changed": change, "tools": tools })))
    }
}

