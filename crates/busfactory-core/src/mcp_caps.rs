//! What MCP clients may do, as the terminal session holds it (#476). The session (the process that
//! owns the keyboard) keeps the lock, what the keyboard allowed and denied, and what each accepted
//! client switched on for itself. `busfactory mcp` is a cache of this: it asks over the control
//! socket (`Ask::Capabilities` to read, `Ask::Capability` to change) and applies what it is told.
//! A change is only ever made here, so the refusals (locked, not the client's to change, not a
//! capability) are one set of sentences for the keyboard, the socket and the tests.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

/// Every capability, in the order a person turns them on (gates needs write).
pub const ALL: [&str; 35] = [
    "write",
    "gates",
    "run",
    "session-list",
    "session-status",
    "session-send",
    "session-command",
    "session-cancel",
    "session-transcript",
    "permission",
    "attach",
    "present",
    "depot-control",
    "depot-setup",
    "attach-run",
    // The commands that change things (#473): the keyboard's, never a client's (client_can).
    "route-pack",
    "route-install",
    "route-diff",
    "route-manifest",
    "route-export",
    "driver-new",
    "driver-import",
    "config-init",
    "project-init",
    "transfer-create",
    "logbook-new",
    "logbook-update",
    "memory-add",
    "memory-index",
    "skill-import",
    "session-prune",
    "extensions-test",
    "driver-eval",
    "config-edit",
    // The tool and extension tools (#477): the keyboard's too (client_can).
    "tools",
];

pub const EVERYTHING: &str = "all";

pub fn choices() -> String {
    format!("{EVERYTHING}, {}", ALL.join(", "))
}

/// Whether a client may switch `cap` on for itself: run, write, gates and the session tools, and
/// nothing else. A list of what is allowed, so a capability added later is the keyboard's until
/// someone decides otherwise (permission, attach, attach-run, present and depot-control are the session's own
/// say-so and a fleet's token).
pub fn client_can(cap: &str) -> bool {
    matches!(cap, "run" | "write" | "gates")
        || (cap.starts_with("session-") && cap != "session-prune")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn j476_client_can_is_an_allow_list() {
        for cap in [
            "run",
            "write",
            "gates",
            "session-list",
            "session-status",
            "session-send",
            "session-command",
            "session-cancel",
            "session-transcript",
        ] {
            assert!(client_can(cap), "{cap}");
        }
        for cap in [
            "permission",
            "attach",
            "present",
            "depot-control",
            "depot-setup",
            "tools",
            "route-pack",
            "logbook-update",
            "",
            "runs",
            "sessions-list",
            "write ",
        ] {
            assert!(!client_can(cap), "{cap:?} must stay the keyboard's");
        }
        assert!(ALL.iter().filter(|c| !client_can(c)).take(4).eq([
            "permission",
            "attach",
            "present",
            "depot-control"
        ]
        .iter()));
    }

    #[test]
    fn j531_attach_run_is_a_known_cap_and_stays_the_keyboards() {
        assert!(ALL.contains(&"attach-run"), "attach-run is not in ALL");
        assert!(
            !client_can("attach-run"),
            "a client cannot switch attach-run on for itself"
        );
    }

    #[test]
    fn j476_every_command_cap_is_known_and_keyboard_only() {
        for cap in [
            "route-pack",
            "route-install",
            "route-diff",
            "route-manifest",
            "route-export",
            "driver-new",
            "driver-import",
            "config-init",
            "project-init",
            "transfer-create",
            "logbook-new",
            "logbook-update",
            "memory-add",
            "memory-index",
            "skill-import",
            "session-prune",
            "extensions-test",
        ] {
            assert!(
                ALL.contains(&cap),
                "{cap} is a command capability and must be known"
            );
            assert!(!client_can(cap), "{cap} stays the keyboard's");
        }
        // #477: the tool and extension tools are one capability, and a client cannot switch it on.
        assert!(
            ALL.contains(&"tools"),
            "tools is a capability the keyboard can switch on"
        );
        assert!(!client_can("tools"), "tools stays the keyboard's");
        let mut p = Policy::default();
        let refused = p.change("claude-code", "tools", true).unwrap_err();
        assert!(refused.contains("/mcp allow tools"), "{refused}");
        assert!(p.keyboard(true, "tools", None).is_ok());
        let mut all = ALL.to_vec();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), ALL.len(), "no capability twice");
    }
}

/// The lock, the keyboard's grants and denials, the clients' own grants, and what the last
/// `busfactory mcp` that asked said it started with.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    rev: u64,
    locked: bool,
    allowed: BTreeSet<String>,
    denied: BTreeSet<String>,
    grants: BTreeMap<String, BTreeSet<String>>,
    all: bool,
    base: BTreeSet<String>,
    tools: Vec<String>,
    depot: Option<bool>,
}

impl Policy {
    fn on(&self, cap: &str) -> bool {
        (self.all || self.base.contains(cap) || self.allowed.contains(cap))
            && !self.denied.contains(cap)
    }

    /// Whether `client` has `cap`: the whole session's, or its own.
    fn has(&self, client: &str, cap: &str) -> bool {
        self.on(cap) || self.grants.get(client).is_some_and(|g| g.contains(cap))
    }

    /// What `busfactory mcp` says it started with (`--allow`), the tools it lists the client now,
    /// and whether it has a depot fleet. Not a change.
    pub fn report(&mut self, base: &[String], tools: &[String], depot: bool) {
        self.base = base.iter().cloned().collect();
        self.tools = tools.to_vec();
        self.depot = Some(depot);
    }

    /// What `/mcp save` writes: `all` when the keyboard switched everything on, else the names.
    pub fn saved(&self) -> Vec<String> {
        if self.all {
            vec![EVERYTHING.to_owned()]
        } else {
            self.allowed.iter().cloned().collect()
        }
    }

    /// What `[control] mcp_allow` saved, back on as the keyboard left it (#516).
    pub fn restore(&mut self, caps: &[String]) {
        self.all |= caps.iter().any(|c| c == EVERYTHING);
        self.allowed
            .extend(caps.iter().filter(|c| *c != EVERYTHING).cloned());
    }

    /// What `client` is told: the revision (it bumps on every change), the lock, whether the
    /// client is accepted, what the keyboard allowed and denied, and what the client has of its own.
    pub fn view(&self, client: &str, accepted: bool) -> Value {
        let own: Vec<&String> = self
            .grants
            .get(client)
            .filter(|_| accepted)
            .map_or_else(Vec::new, |g| g.iter().collect());
        let allowed: BTreeSet<String> = if self.all {
            ALL.iter()
                .map(|c| (*c).to_owned())
                .chain(self.allowed.iter().cloned())
                .collect()
        } else {
            self.allowed.clone()
        };
        json!({ "rev": self.rev, "locked": self.locked, "accepted": accepted, "allowed": allowed, "denied": self.denied, "own": own, "all": self.all })
    }

    /// `/mcp allow|deny <cap> [client]`: the whole session's set, or one client's own.
    pub fn keyboard(
        &mut self,
        allow: bool,
        cap: &str,
        client: Option<&str>,
    ) -> Result<String, String> {
        if cap == EVERYTHING {
            if client.is_some() {
                return Err("all is the whole session's: type /mcp allow all or /mcp deny all with no client name".into());
            }
            if allow {
                if self.all && self.denied.is_empty() {
                    return Ok("all is already on".into());
                }
                self.all = true;
                self.denied.clear();
                self.rev += 1;
                let depot = if self.depot == Some(false) {
                    " The depot tools (depot-control, depot-setup) show up once the server has a depot fleet."
                } else {
                    ""
                };
                return Ok(format!("all is on: every one of the {} capabilities is on for every client, and so is any capability that is added later, until /mcp deny all or a /mcp deny of one of them. What a client may switch on for itself does not change.{depot}", ALL.len()));
            }
            let was = self.all || ALL.iter().any(|c| self.on(c));
            let held = self.grants.values().any(|g| !g.is_empty());
            self.grants.values_mut().for_each(BTreeSet::clear);
            self.all = false;
            self.allowed.clear();
            let every: BTreeSet<String> = ALL.iter().map(|c| (*c).to_owned()).collect();
            let moved = std::mem::replace(&mut self.denied, every.clone()) != every;
            if !was && !held && !moved {
                return Ok("all is already off".into());
            }
            self.rev += 1;
            return Ok(format!("all is off: all {} capabilities are off for every client, and what a client switched on for itself is taken back", ALL.len()));
        }
        if !ALL.contains(&cap) {
            return Err(format!(
                "{cap:.40} is not a capability. They are: {}",
                choices()
            ));
        }
        let mut gone = vec![cap];
        if !allow && cap == "write" {
            gone.push("gates");
        }
        if let Some(client) = client {
            if allow && cap == "gates" && !self.has(client, "write") {
                return Err("gates needs write: allow write first".into());
            }
            let set = self.grants.entry(client.to_owned()).or_default();
            let changed = gone.iter().fold(false, |any, c| {
                (if allow {
                    set.insert((*c).to_owned())
                } else {
                    set.remove(*c)
                }) || any
            });
            self.rev += u64::from(changed);
            return Ok(format!(
                "{client}: {cap} is {}",
                if allow { "on" } else { "off" }
            ));
        }
        if allow {
            if cap == "gates" && !self.on("write") {
                return Err("gates needs write: shift /mcp allow write first".into());
            }
            if cap == "depot-control" && self.depot == Some(false) {
                return Err("depot-control needs a depot fleet, and this server has none: start it with --depot and a config whose client.token_file names the token file (the config or the token file is what is missing)".into());
            }
            if self.on(cap) {
                return Ok(format!("{cap} is already on"));
            }
            self.denied.remove(cap);
            self.allowed.insert(cap.to_owned());
        } else {
            if self.all {
                self.allowed.extend(ALL.iter().map(|c| (*c).to_owned()));
                self.all = false;
            }
            let was = gone.iter().any(|c| self.on(c));
            let held = gone.iter().fold(false, |any, c| {
                self.grants
                    .values_mut()
                    .fold(false, |any, g| g.remove(*c) || any)
                    || any
            });
            for c in &gone {
                self.allowed.remove(*c);
                self.denied.insert((*c).to_owned());
            }
            if !was && !held {
                return Ok(format!("{cap} is already off"));
            }
        }
        self.rev += 1;
        Ok(format!("{cap} is {}", if allow { "on" } else { "off" }))
    }

    /// `/mcp lock` or `/mcp unlock`. True when it changed.
    pub fn lock(&mut self, on: bool) -> bool {
        let changed = self.locked != on;
        self.locked = on;
        self.rev += u64::from(changed);
        changed
    }

    /// A client switches `cap` on or off for itself. The caller has checked that the client is
    /// accepted. `changed` is false when nothing moved (it had it already).
    pub fn change(&mut self, client: &str, cap: &str, on: bool) -> Result<Value, String> {
        if self.locked {
            return Err("the session is locked: the user froze the capabilities at the keyboard, so no client can change them until /mcp unlock".into());
        }
        if cap == EVERYTHING {
            return Err(
                "all is the user's to change at the keyboard (/mcp allow all), not a client's"
                    .into(),
            );
        }
        if !ALL.contains(&cap) {
            return Err(format!(
                "{cap:.40} is not a capability. They are: {}",
                choices()
            ));
        }
        if !client_can(cap) {
            return Err(format!(
                "{cap} is the user's to change at the keyboard (/mcp allow {cap}), not a client's"
            ));
        }
        let own = self.grants.get(client).is_some_and(|g| g.contains(cap));
        let changed = if on {
            if cap == "gates" && !self.has(client, "write") {
                return Err("gates needs write: allow write first".into());
            }
            !(own || self.on(cap))
        } else {
            if !own && self.on(cap) {
                return Err(format!("{cap} is on for the whole session, which only the keyboard can change (/mcp deny {cap})"));
            }
            own
        };
        if changed {
            let set = self.grants.entry(client.to_owned()).or_default();
            if on {
                set.insert(cap.to_owned());
            } else {
                set.remove(cap);
                if cap == "write" {
                    set.remove("gates");
                }
            }
            self.rev += 1;
        }
        let own: Vec<&String> = self
            .grants
            .get(client)
            .map_or_else(Vec::new, |g| g.iter().collect());
        Ok(json!({ "capability": cap, "on": on, "changed": changed, "rev": self.rev, "own": own }))
    }

    /// `/mcp status`: each capability, the lock, what clients hold, and the tools the server last said it lists.
    pub fn status(&self) -> String {
        let off: Vec<&str> = ALL.iter().copied().filter(|c| !self.on(c)).collect();
        let mut out = if off.is_empty() {
            String::from("nothing is off: every capability is on\n")
        } else {
            format!(
                "{} of {} capabilities are off: {}\n",
                off.len(),
                ALL.len(),
                off.join(", ")
            )
        };
        out += if self.all {
            "all: on (also covers capabilities added later)\n"
        } else {
            "all: off (/mcp allow all switches on every capability, and the ones added later)\n"
        };
        out += "capabilities:\n";
        for cap in ALL {
            let how = match (self.on(cap), self.allowed.contains(cap), self.all) {
                (true, true, _) => "on (keyboard)",
                (true, false, true) => "on (all)",
                (true, false, false) => "on (--allow)",
                (false, _, _) => "off",
            };
            out += &format!("  {cap}: {how}\n");
        }
        out += &format!(
            "the session is {}\n",
            if self.locked {
                "locked: no client can change capabilities (/mcp unlock)"
            } else {
                "not locked (/mcp lock freezes it)"
            }
        );
        let held: Vec<String> = self
            .grants
            .iter()
            .filter(|(_, g)| !g.is_empty())
            .map(|(c, g)| format!("{c}: {}", g.iter().cloned().collect::<Vec<_>>().join(", ")))
            .collect();
        out += &format!(
            "switched on by clients for themselves: {}\n",
            if held.is_empty() {
                "none".into()
            } else {
                held.join("; ")
            }
        );
        if self.depot.is_none() {
            out += "tools/list: not reported yet (no busfactory mcp has asked)\n";
        } else {
            out += &format!("tools/list: {}\n", self.tools.join(", "));
        }
        out
    }
}
