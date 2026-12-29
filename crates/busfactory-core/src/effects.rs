//! The effects executor (02 section 3.2, 03 section 7).
//!
//! It reads the seven effect nodes after a commit and hands what is new to a sink. Every effect
//! is keyed by an id and the executor remembers what it already handed over, so reading the
//! same derived after an unrelated commit, or replaying a commit, starts nothing twice.
//!
//! The sink is a closure rather than the spec's pile of registries: the real spawner, tool
//! executor and hook runner arrive with A2 and capture whatever they need.

use std::collections::HashSet;
use std::sync::Arc;

use busfactory_graph::{Commit, Graph, Value};
use smol_str::SmolStr;

use crate::driver::Isolation;
use crate::ids::{AccountName, DriverName, ShiftId, ToolCallId};
use crate::msg::ModelTarget;
use crate::orchestrator::{Launcher, Orchestrator};
use crate::run::ShiftStatus;
use crate::state::store::Store;
use crate::state::value::{as_i64, as_list, as_str, get};
use crate::state::{
    shift_key, CHECKPOINT_PENDING, HOOKS_DUE, LIMITS, NAVIGATOR_QUEUE, ORCH_COUNTS, ORCH_RUNNABLE,
    PERSIST_DUE, SESSION_ASSIST, SHIFTS_ORDER, TOOLS_PENDING,
};

#[derive(Clone, PartialEq, Debug)]
pub struct SpawnSpec {
    pub shift: ShiftId,
    pub driver: DriverName,
    pub parent: Option<ShiftId>,
    pub depth: u8,
    pub background: bool,
    pub isolation: Isolation,
    /// The prompt, inline or a handle into the store.
    pub prompt: Value,
    /// A model the caller asked for, over the definition's.
    pub model: Option<String>,
    /// An account the caller asked for, or the definition's.
    pub account: Option<AccountName>,
    /// Starts from the parent's conversation (01 section 5.2); `driver` is the parent's.
    pub fork: bool,
    /// Continues the shift from its transcript; `prompt` is the new message (01 section 5.4).
    pub resume: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct PendingTool {
    pub id: ToolCallId,
    pub shift: ShiftId,
    pub name: SmolStr,
    pub input: Value,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    Spawn(SpawnSpec),
    Tool(PendingTool),
    /// A `model:hooks:due` entry as the graph holds it.
    Hook(Value),
    /// A `model:navigator:queue` entry as the graph holds it.
    Navigator(Value),
    Advise {
        checkpoint: SmolStr,
    },
    /// Snapshot and commit-log flush; the executor answers with `Msg::Persisted`.
    Persist,
    Cancel(ShiftId),
    /// A shift is (or was made) a background shift: a foreground wait on it ends.
    Detach(ShiftId),
    /// The shift's status says `compacting` (`/compact`): it is told to at its next turn.
    Compact(ShiftId),
    /// A `/model` request the reducer queued in `model:session:assist.pending`. The executor
    /// picks the model and answers with `Msg::ModelSwitched` carrying the same `id`.
    SetModel {
        id: u64,
        target: ModelTarget,
        model: String,
    },
}

/// What starts runs when the executor is wired to an orchestrator.
struct Wired {
    orch: Arc<Orchestrator>,
    launcher: Arc<dyn Launcher>,
    store: Store,
}

pub struct Effects {
    sink: Box<dyn FnMut(Effect)>,
    started: HashSet<SmolStr>,
    wired: Option<Wired>,
}

impl Effects {
    pub fn new(sink: impl FnMut(Effect) + 'static) -> Self {
        Self {
            sink: Box::new(sink),
            started: HashSet::new(),
            wired: None,
        }
    }

    /// An executor that starts runs through `orch` (built by `launcher`), cancels them and
    /// detaches foreground waits itself. Everything else goes to `sink`.
    pub fn orchestrated(
        orch: Arc<Orchestrator>,
        launcher: Arc<dyn Launcher>,
        store: Store,
        sink: impl FnMut(Effect) + 'static,
    ) -> Self {
        Self {
            wired: Some(Wired {
                orch,
                launcher,
                store,
            }),
            ..Self::new(sink)
        }
    }

    /// Starts one run the orchestrator listed. Idempotent by id: asking again for a shift that is
    /// live does nothing.
    pub fn spawn_shift(&mut self, spec: SpawnSpec) {
        match &self.wired {
            Some(w) => w.orch.start(&w.launcher, &w.store, spec),
            None => (self.sink)(Effect::Spawn(spec)),
        }
    }

    /// An executor that starts nothing, for an `App` that has not been wired yet.
    pub fn idle() -> Self {
        Self::new(|_| {})
    }

    /// Called by the loop after every commit.
    pub fn after_commit(&mut self, graph: &dyn Graph, commit: &Commit) {
        if commit.changed_nodes.is_empty() {
            return;
        }
        let read = |k: &str| graph.read_key(k).map(as_list).unwrap_or(&[]);
        let mut found: Vec<(SmolStr, Effect)> = Vec::new();
        if let Some(w) = &self.wired {
            w.orch.observe(graph);
        }

        // A shift that was handed to the spawner but has not said `ShiftStarted` yet still shows as
        // queued, so `runnable` has not charged it a slot. It heads the list (the order is
        // oldest first), so taking no more than the free slots keeps the limit.
        let num = |k: &str, of: &str| graph.read_key(k).and_then(|v| get(v, of)).and_then(as_i64);
        let room = num(LIMITS, "max_concurrent_shifts").unwrap_or(8)
            - num(ORCH_COUNTS, "running").unwrap_or(0)
            - self.wired.as_ref().map_or(0, |w| i64::from(w.orch.clis()));
        for v in read(ORCH_RUNNABLE).iter().take(room.max(0) as usize) {
            if let Some(spec) = spawn_spec(v) {
                found.push((format!("shift:{}", spec.shift).into(), Effect::Spawn(spec)));
            }
        }
        for v in read(TOOLS_PENDING) {
            if get(v, "approved") != Some(&Value::Bool(true)) {
                continue;
            }
            if let Some(t) = pending_tool(v) {
                found.push((format!("tool:{}", t.id.0).into(), Effect::Tool(t)));
            }
        }
        for v in read(HOOKS_DUE) {
            if let Some(id) = get(v, "id").and_then(as_str) {
                found.push((format!("hook:{id}").into(), Effect::Hook(v.clone())));
            }
        }
        for v in read(NAVIGATOR_QUEUE) {
            if let Some(f) = get(v, "junction").and_then(as_i64) {
                found.push((
                    format!("navigator:{f}").into(),
                    Effect::Navigator(v.clone()),
                ));
            }
        }
        if let Some(Value::Str(cp)) = graph.read_key(CHECKPOINT_PENDING) {
            found.push((
                format!("advise:{cp}").into(),
                Effect::Advise {
                    checkpoint: cp.clone(),
                },
            ));
        }
        let pending = graph
            .read_key(SESSION_ASSIST)
            .and_then(|a| get(a, "pending"))
            .map_or(&[][..], as_list);
        for p in pending {
            let id = get(p, "id")
                .and_then(as_i64)
                .and_then(|i| u64::try_from(i).ok());
            let target = get(p, "target")
                .and_then(as_str)
                .and_then(ModelTarget::parse);
            let model = get(p, "model").and_then(as_str);
            if let (Some(id), Some(target), Some(model)) = (id, target, model) {
                let effect = Effect::SetModel {
                    id,
                    target,
                    model: model.to_owned(),
                };
                found.push((format!("model:{id}").into(), effect));
            }
        }
        if graph.read_key(PERSIST_DUE) == Some(&Value::Bool(true)) {
            found.push(("persist".into(), Effect::Persist));
        }
        for id in read(SHIFTS_ORDER).iter().filter_map(as_str) {
            let Ok(shift) = id.parse::<ShiftId>() else {
                continue;
            };
            let flagged =
                graph.read_key(&shift_key(id, "cancel_requested")) == Some(&Value::Bool(true));
            if flagged {
                found.push((format!("cancel:{id}").into(), Effect::Cancel(shift)));
            }
            let background = graph
                .read_key(&shift_key(id, "meta"))
                .and_then(|m| get(m, "background"))
                == Some(&Value::Bool(true));
            let status = graph
                .read_key(&shift_key(id, "status"))
                .and_then(as_str)
                .and_then(ShiftStatus::parse);
            let ended = status.is_none_or(ShiftStatus::is_terminal);
            if status == Some(ShiftStatus::Compacting) {
                found.push((format!("compact:{id}").into(), Effect::Compact(shift)));
            }
            if background && !ended {
                found.push((format!("detach:{id}").into(), Effect::Detach(shift)));
            }
        }

        let live: HashSet<SmolStr> = found.iter().map(|(k, _)| k.clone()).collect();
        let orch = self.wired.as_ref().map(|w| w.orch.clone());
        for (key, effect) in found {
            if !self.started.insert(key) {
                continue;
            }
            let kind = match &effect {
                Effect::Spawn(_) => "spawn",
                Effect::Tool(_) => "tool",
                Effect::Hook(_) => "hook",
                Effect::Navigator(_) => "navigator",
                Effect::Advise { .. } => "advise",
                Effect::Persist => "persist",
                Effect::Cancel(_) => "cancel",
                Effect::Detach(_) => "detach",
                Effect::Compact(_) => "compact",
                Effect::SetModel { .. } => "set_model",
            };
            let _span = tracing::trace_span!(target: "busfactory_trace", "effect", kind);
            match (effect, &orch) {
                (Effect::Spawn(spec), _) => self.spawn_shift(spec),
                (Effect::Cancel(shift), Some(o)) => o.cancel(shift),
                (Effect::Detach(shift), Some(o)) => o.detach(shift),
                (Effect::Compact(shift), Some(o)) => o.compact(shift),
                (Effect::SetModel { id, target, model }, Some(o)) => {
                    if let Some(w) = &self.wired {
                        o.switch_model(&w.launcher, id, target, &model);
                    }
                }
                // Nothing to detach or compact without an orchestrator.
                (Effect::Detach(_) | Effect::Compact(_), None) => {}
                (other, _) => (self.sink)(other),
            }
        }
        // A key that left the listing is finished; if it comes back (a retry), it starts again.
        self.started.retain(|k| live.contains(k));
    }
}

fn spawn_spec(v: &Value) -> Option<SpawnSpec> {
    Some(SpawnSpec {
        shift: get(v, "shift").and_then(as_str)?.parse().ok()?,
        driver: get(v, "driver").and_then(as_str)?.parse().ok()?,
        parent: get(v, "parent")
            .and_then(as_str)
            .and_then(|p| p.parse().ok()),
        depth: get(v, "depth").and_then(as_i64).unwrap_or(0).clamp(0, 255) as u8,
        background: get(v, "background") == Some(&Value::Bool(true)),
        isolation: if get(v, "isolation").and_then(as_str) == Some("worktree") {
            Isolation::Worktree
        } else {
            Isolation::None
        },
        prompt: get(v, "prompt").cloned().unwrap_or(Value::Null),
        model: get(v, "model")
            .and_then(as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_owned),
        account: get(v, "account")
            .and_then(as_str)
            .filter(|a| !a.is_empty())
            .map(|a| AccountName(a.into())),
        fork: get(v, "fork") == Some(&Value::Bool(true)),
        resume: get(v, "resume") == Some(&Value::Bool(true)),
    })
}

fn pending_tool(v: &Value) -> Option<PendingTool> {
    let id: ulid::Ulid = get(v, "id").and_then(as_str)?.parse().ok()?;
    Some(PendingTool {
        id: ToolCallId(id),
        shift: get(v, "shift").and_then(as_str)?.parse().ok()?,
        name: get(v, "name").and_then(as_str)?.into(),
        input: get(v, "input").cloned().unwrap_or(Value::Null),
    })
}
