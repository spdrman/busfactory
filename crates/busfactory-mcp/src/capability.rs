//! Capabilities at runtime (#476): the same set `--allow` names, switched on and off while the
//! server runs. The terminal session holds the truth (`busfactory_core::mcp_caps::Policy`: the lock,
//! what the keyboard allowed and denied, what each accepted client switched on for itself); this
//! process is a cache of it. It asks over the control socket on every call and on a short tick,
//! applies what it is told, and sends `tools/list_changed` when something moved: a keyboard
//! change, a lock, a client's own change, an accept or a revoke.
//!
//! `capability_allow` and `capability_deny` are listed and answered only while this process has a
//! live session that has accepted the client. `capability_list` is always there.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use busfactory_core::mcp_caps::{client_can, ALL};
use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::service::{Peer, RoleServer};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::{arguments, attach, listing, schema, text, Caps, Server, SessionLink, DRAFT_2020_12};

const TOOLS: [(&str, bool, &str); 3] = [
    ("capability_list", false, "Every capability, whether it is on for you, and the tools you can call now. Read-only."),
    ("capability_allow", true, "Switch a capability on for this client only (run, write, gates and the session tools). It shows on the user's busfactory screen, and only a client the user accepted at the keyboard can. permission, attach, attach-run, present, depot-control and tools are the user's to switch on at the keyboard (/mcp allow <cap>). Refused while the user has locked the session (/mcp lock)."),
    ("capability_deny", true, "Switch off a capability you switched on for yourself. Refused while the user has locked the session."),
];

pub(crate) fn tools() -> Vec<Tool> {
    let object = |props: Value, required: Vec<&str>| json!({ "$schema": DRAFT_2020_12, "type": "object", "properties": props, "required": required, "additionalProperties": false });
    let names = json!({ "type": "array", "items": { "type": "string" } });
    TOOLS
        .iter()
        .map(|(name, change, about)| {
            let input = if *change { object(json!({ "capability": { "type": "string", "enum": ALL.as_slice() } }), vec!["capability"]) } else { object(json!({}), vec![]) };
            let output = if *change {
                object(
                    json!({ "capability": { "type": "string" }, "on": { "type": "boolean" }, "changed": { "type": "boolean" }, "tools": names }),
                    vec!["capability", "on", "changed", "tools"],
                )
            } else {
                let row = json!({
                    "type": "object",
                    "properties": { "name": { "type": "string" }, "on": { "type": "boolean" }, "client_can_change": { "type": "boolean" }, "tools": names },
                    "required": ["name", "on", "client_can_change", "tools"],
                    "additionalProperties": false,
                });
                object(
                    json!({ "capabilities": { "type": "array", "items": row }, "locked": { "type": "boolean" }, "accepted": { "type": "boolean" }, "tools": names }),
                    vec!["capabilities", "locked", "accepted", "tools"],
                )
            };
            Tool::new(*name, *about, schema(input))
                .with_raw_output_schema(schema(output))
                .with_annotations(ToolAnnotations::new().read_only(!change).destructive(false).idempotent(true).open_world(false))
        })
        .collect()
}

/// What the session last said.
#[derive(Default)]
struct Mirror {
    rev: u64,
    locked: bool,
    allowed: BTreeSet<String>,
    denied: BTreeSet<String>,
    all: bool,
    /// What each client switched on for itself, and whether the session has accepted it.
    own: HashMap<String, BTreeSet<String>>,
    accepted: HashMap<String, bool>,
    /// Asks in a row the session did not answer, by client: one is a busy loop or a reconnect, two
    /// are a session that is gone.
    failed: HashMap<String, u8>,
}

fn strings(v: &Value) -> BTreeSet<String> {
    v.as_array().map_or_else(BTreeSet::new, |a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

/// The cache, the way to the session and the clients to tell.
pub(crate) struct Shared {
    /// What the process started with (`--allow`).
    base: Caps,
    mirror: RwLock<Mirror>,
    pub(crate) link: OnceLock<Arc<dyn SessionLink>>,
    pub(crate) depot: AtomicBool,
    pub(crate) hosts: AtomicBool,
    /// Bumped by every change this process learns of, so a caller can tell one happened.
    pub(crate) epoch: AtomicU64,
    peers: Mutex<Vec<(Peer<RoleServer>, String)>>,
    ticking: AtomicBool,
}

impl Shared {
    pub(crate) fn new(base: Caps) -> Self {
        Self {
            base,
            mirror: RwLock::default(),
            link: OnceLock::new(),
            depot: AtomicBool::new(false),
            hosts: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            peers: Mutex::default(),
            ticking: AtomicBool::new(false),
        }
    }

    pub(crate) fn linked(&self) -> bool {
        self.link.get().is_some()
    }

    fn mirror(&self) -> std::sync::RwLockReadGuard<'_, Mirror> {
        self.mirror.read().unwrap_or_else(|e| e.into_inner())
    }

    /// What the process allows: its flags, with the keyboard's allows and denies on top.
    pub(crate) fn global(&self) -> Caps {
        let m = self.mirror();
        let mut caps = self.base.clone();
        if m.all {
            ALL.iter().for_each(|c| {
                caps.set(c, true);
            });
        }
        m.allowed.iter().for_each(|c| {
            caps.set(c, true);
        });
        m.denied.iter().for_each(|c| {
            caps.set(c, false);
        });
        caps.gates &= caps.write;
        caps
    }

    /// What `client` may use: the process's set and what it switched on for itself.
    pub(crate) fn merged(&self, client: &str) -> Caps {
        let mut caps = self.global();
        if let Some(own) = self.mirror().own.get(client) {
            own.iter().for_each(|c| {
                caps.set(c, true);
            });
        }
        caps.gates &= caps.write;
        caps
    }

    /// Whether a live session has accepted `client`, as of the last time it was asked.
    pub(crate) fn accepted(&self, client: &str) -> bool {
        self.linked() && self.mirror().accepted.get(client) == Some(&true)
    }

    fn list(&self, caps: &Caps, changeable: bool) -> Vec<Tool> {
        listing(
            caps,
            self.linked(),
            self.depot.load(Ordering::Relaxed),
            self.hosts.load(Ordering::Relaxed),
            changeable,
        )
    }

    pub(crate) fn lists(&self, client: &str, tool: &str) -> bool {
        let caps = self.merged(client);
        crate::every_tool().iter().any(|t| t.name == tool)
            && busfactory_core::mcp_tools::by_name(tool).is_some_and(|r| {
                r.needs.listed(
                    |cap| caps.on(cap),
                    self.linked(),
                    self.depot.load(Ordering::Relaxed),
                    self.hosts.load(Ordering::Relaxed),
                    self.accepted(client),
                )
            })
    }

    /// The tools `client` is listed.
    pub(crate) fn tools_for(&self, client: &str) -> Vec<Tool> {
        self.list(&self.merged(client), self.accepted(client))
    }

    /// The tools `cap` adds when it is the only thing on.
    fn tools_of(&self, cap: &str) -> Vec<String> {
        let mut only = Caps::default();
        only.set(cap, true);
        let base: Vec<String> = self
            .list(&Caps::default(), false)
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        self.list(&only, false)
            .iter()
            .map(|t| t.name.to_string())
            .filter(|n| !base.contains(n))
            .collect()
    }

    /// The capability whose tool is `tool`, for a refusal that names what to run.
    pub(crate) fn cap_of_tool(&self, tool: &str) -> Option<&'static str> {
        ALL.into_iter()
            .find(|cap| self.tools_of(cap).iter().any(|t| t == tool))
    }

    /// Asks the session where things stand for `client` and takes the answer in, telling the
    /// session what this process started with and lists. True when something the clients can see
    /// moved (it also bumps `epoch`). A session that cannot be reached means the client is not
    /// accepted: the keyboard's state is kept as it was.
    pub(crate) fn sync(&self, client: &str) -> bool {
        let Some(link) = self.link.get() else {
            return false;
        };
        let token = attach::client_token(client);
        // The control socket has room for one controller, so a server that has no use for the
        // session (no session capability, and no accept token for this client) never connects: it
        // would take the slot from the client that does.
        if token.is_none() && !self.base.session() {
            return false;
        }
        let base: Vec<&str> = ALL.iter().copied().filter(|c| self.base.on(c)).collect();
        let mut moved = false;
        for _ in 0..2 {
            let tools: Vec<String> = self
                .tools_for(client)
                .iter()
                .map(|t| t.name.to_string())
                .collect();
            let asked = json!({ "op": "capabilities", "client_token": token, "base": base, "tools": tools, "depot": self.depot.load(Ordering::Relaxed) });
            let answer = link.call_quick(client, asked).ok();
            let mut m = self.mirror.write().unwrap_or_else(|e| e.into_inner());
            let before = (
                m.rev,
                m.locked,
                m.all,
                m.allowed.clone(),
                m.denied.clone(),
                m.own.get(client).cloned(),
                m.accepted.get(client).copied(),
            );
            match &answer {
                Some(a) => {
                    m.rev = a["rev"].as_u64().unwrap_or(0);
                    m.locked = a["locked"].as_bool().unwrap_or(false);
                    m.all = a["all"].as_bool().unwrap_or(false);
                    m.allowed = strings(&a["allowed"]);
                    m.denied = strings(&a["denied"]);
                    m.own.insert(client.to_owned(), strings(&a["own"]));
                    m.accepted
                        .insert(client.to_owned(), a["accepted"].as_bool().unwrap_or(false));
                }
                None => {
                    let failed = m.failed.entry(client.to_owned()).or_default();
                    *failed = failed.saturating_add(1);
                    if *failed >= 2 {
                        m.accepted.insert(client.to_owned(), false);
                    }
                }
            }
            if answer.is_some() {
                m.failed.remove(client);
            }
            let after = (
                m.rev,
                m.locked,
                m.all,
                m.allowed.clone(),
                m.denied.clone(),
                m.own.get(client).cloned(),
                m.accepted.get(client).copied(),
            );
            drop(m);
            if before == after {
                break;
            }
            moved = true;
        }
        if moved {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        moved
    }

    /// Remembers a client's connection so it can be told the list changed, and starts the tick
    /// that asks the session while any connection is open.
    pub(crate) fn remember(self: &Arc<Self>, peer: &Peer<RoleServer>, client: &str) {
        let Some(info) = peer.peer_info() else { return };
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.retain(|(p, _)| !p.is_transport_closed());
        if !peers
            .iter()
            .any(|(p, _)| p.peer_info().is_some_and(|i| Arc::ptr_eq(&i, &info)))
        {
            peers.push((peer.clone(), client.to_owned()));
        }
        drop(peers);
        if self.linked() && !self.ticking.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            tokio::spawn(async move {
                loop {
                    // Between the calls that ask on their own: did the keyboard, an accept or a revoke move anything?
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let names: Vec<String> = {
                        let mut peers = me.peers.lock().unwrap_or_else(|e| e.into_inner());
                        peers.retain(|(p, _)| !p.is_transport_closed());
                        peers.iter().map(|(_, n)| n.clone()).collect()
                    };
                    if names.is_empty() {
                        me.ticking.store(false, Ordering::SeqCst);
                        break;
                    }
                    let asker = me.clone();
                    let moved = tokio::task::spawn_blocking(move || {
                        names.iter().fold(false, |any, n| asker.sync(n) || any)
                    })
                    .await
                    .unwrap_or(false);
                    if moved {
                        me.notify().await;
                    }
                }
            });
        }
    }

    pub(crate) async fn notify(&self) {
        let peers: Vec<Peer<RoleServer>> = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        for p in peers {
            let _ = p.notify_tool_list_changed().await;
        }
    }
}

impl Server {
    /// What `client` may use now: the cache, brought up to date first.
    pub fn caps_for(&self, client: &str) -> Caps {
        self.shared.sync(client);
        self.shared.merged(client)
    }

    /// The tools `client` is listed, the cache brought up to date first.
    pub fn tools_for(&self, client: &str) -> Vec<Tool> {
        self.shared.sync(client);
        self.shared.tools_for(client)
    }

    /// One of the three capability tools, for `client`.
    pub(crate) fn capability_tool(
        &self,
        name: &str,
        args: &Value,
        client: &str,
    ) -> Result<CallToolResult, ErrorData> {
        let shared = &self.shared;
        if name == "capability_list" {
            arguments(name, args, &[], &[])?;
            let mine = shared.merged(client);
            let rows: Vec<Value> = ALL
                .iter()
                .map(|cap| json!({ "name": cap, "on": mine.on(cap), "client_can_change": client_can(cap), "tools": shared.tools_of(cap) }))
                .collect();
            let tools: Vec<String> = shared
                .tools_for(client)
                .iter()
                .map(|t| t.name.to_string())
                .collect();
            return Ok(self.done(json!({ "capabilities": rows, "locked": shared.mirror().locked, "accepted": shared.accepted(client), "tools": tools })));
        }
        let m = arguments(name, args, &["capability"], &[])?;
        let cap = text(name, m, "capability")?;
        let Some(link) = self.session.as_ref().filter(|_| shared.accepted(client)) else {
            return Err(ErrorData::invalid_params(
                format!("unknown tool {name}"),
                None,
            ));
        };
        let Some(token) = attach::client_token(client) else {
            return Ok(self.fail("this client has no token from the session, so the session cannot tell it is the accepted one: it is asked again when it attaches"));
        };
        let on = name == "capability_allow";
        let answer = match link.call(
            client,
            json!({ "op": "capability", "client_token": token, "capability": cap, "on": on }),
        ) {
            Ok(a) => a,
            Err(why) => return Ok(self.fail(why)),
        };
        // The client's own set as the session now has it.
        {
            let mut m = shared.mirror.write().unwrap_or_else(|e| e.into_inner());
            m.rev = answer["rev"].as_u64().unwrap_or(m.rev);
            m.own.insert(client.to_owned(), strings(&answer["own"]));
        }
        if answer["changed"] == true {
            shared.epoch.fetch_add(1, Ordering::SeqCst);
        }
        let tools: Vec<String> = shared
            .tools_for(client)
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        Ok(self.done(json!({ "capability": cap, "on": on, "changed": answer["changed"].as_bool().unwrap_or(false), "tools": tools })))
    }
}
