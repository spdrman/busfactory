//! The scheduler's product host (#427): what `workflow run` drives. It walks a compiled plan with
//! the Jev scheduler (#288) through the durable journal (#289), runs each step the scheduler
//! starts, and stops where a person is needed. The caller supplies the parts this crate cannot
//! have: the agents, the account a step runs under and the vendor CLI extension host (#286).
//!
//! A run lives in `<root>/<run id>/`: the pinned plan and journal `durable` writes, plus the task
//! input, each finished step's summary and every handoff record, all owner-only. Approvals come
//! from `Schedule::approve`, which only the person's command line fills, never a model's tool
//! input. One approval answers one request, so a step that is run again asks again.
//!
//! Steps run one at a time even where the plan allows more, except that the attached steps a batch
//! starts together run side by side: the pool of attached sessions queues what the sessions
//! cannot hold, and its cap is the run cap.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::durable::{DurableError, Input, Run};
use super::handoff::{self, Context, Decision, Party, DriverTransfer};
use super::sched::{Action, EventKind, Outcome, RunState, Status};
use super::{
    compile, render, tail, Attempt, Ending, GateCall, GateVerdict, HostError, Report, Runtime,
    Scope, StepHost, StepIsolation, StepOutcome, Workflow, REASON_BYTES,
};
use crate::agent::AgentDef;
use crate::ids::{AgentName, RunId};
use crate::persist::fs::write_private;
use crate::run::RunStatus;
use crate::Redactor;

/// One step for a vendor CLI.
#[derive(Clone, Debug)]
pub struct VendorStep {
    pub run_id: Uuid,
    pub key: String,
    pub runtime: Runtime,
    pub prompt: String,
    /// The agent definition's model, as written.
    pub model: String,
    /// The native subagents this step launches, as (name, description, prompt).
    pub agents: Vec<(String, String, String)>,
}

/// What the scheduled path needs from the program around it.
#[async_trait::async_trait]
pub trait SchedulePort: Send + Sync {
    /// The agent definitions the plan is compiled against.
    fn agents(&self) -> IndexMap<AgentName, AgentDef>;

    /// The project directory a run is started in. It is kept with the run, so a screen in
    /// another project does not take the run for its own (#518).
    fn project(&self) -> Option<PathBuf> {
        None
    }

    /// The provider and account a `busfactory` step of `agent` runs under. The scheduler uses it to
    /// decide on OpenRouter approval and on consent for a handoff.
    fn account(&self, agent: &AgentName, lead: RunId) -> (String, String);

    /// Runs a vendor CLI step through its installed extension.
    async fn vendor(
        &self,
        step: VendorStep,
        cancel: &CancellationToken,
    ) -> Result<StepOutcome, HostError>;
}

/// What the person said on the command line, for the one run of the workflow they named. A model
/// calling the `workflow` tool gets the default: nothing approved, no vendor CLI.
#[derive(Debug, Default)]
pub struct Grants {
    /// The workflow named on the command line; empty when none was.
    pub workflow: String,
    /// The step keys the person approved, once for each time the key is listed.
    pub approve: Vec<String>,
    /// The person's answers for steps that may or may not have happened: (step, applied).
    pub reconcile: Vec<(String, bool)>,
    /// An earlier run to carry on instead of starting a new one.
    pub resume: Option<Uuid>,
    /// Run at most this many steps at once, below the workflow's own limit (`--max-parallel`).
    pub max_parallel: Option<u32>,
}

/// How a session runs workflows on the scheduler.
pub struct Schedule {
    /// Where runs are kept.
    pub root: PathBuf,
    /// What the command line granted, used up by the first run of the workflow it names (`take`).
    /// A resume from a session is not kept here: its grant is the journal's own, handed to that run.
    pub grants: Mutex<Option<Grants>>,
    /// Who gave the approvals and answers.
    pub by: String,
    pub redactor: Redactor,
    pub port: Arc<dyn SchedulePort>,
}

impl Schedule {
    /// The command line's grants if they are for `workflow`, used up. With `resume` false a grant
    /// that carries on an earlier run stays where it is, so a start that is not that resume cannot
    /// take it; none left means the default grants.
    pub fn take(&self, workflow: &str, resume: bool) -> Grants {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|g| g.workflow == workflow && (resume || g.resume.is_none()))
            .unwrap_or_default()
    }
}

/// Why the scheduled path cannot run `wf`, if it cannot. Nothing is started then.
pub fn unhosted(wf: &Workflow) -> Option<String> {
    let why = if wf.steps.iter().any(|s| s.runtime == Runtime::OpenRouter) {
        "the openrouter runtime, which has no host yet"
    } else if wf
        .steps
        .iter()
        .any(|s| s.isolation != StepIsolation::None && s.runtime != Runtime::Busfactory)
    {
        "isolation on a vendor CLI step, which has no host yet"
    } else {
        return None;
    };
    Some(format!(
        "workflow {} uses {why}; nothing was started",
        wf.name
    ))
}

/// The run id, the workflow's input and the workflow's name of a run in `root`, for a resume.
pub fn saved(root: &std::path::Path, run_id: Uuid) -> Result<(String, String), String> {
    let dir = root.join(run_id.to_string());
    let read = |file: &str| {
        std::fs::read_to_string(dir.join(file))
            .map_err(|e| format!("run {run_id}: {}: {e}", dir.join(file).display()))
    };
    let plan: Value = serde_json::from_str(&read("plan.json")?)
        .map_err(|e| format!("run {run_id}: plan.json: {e}"))?;
    let name = plan["workflow"]["name"]
        .as_str()
        .ok_or_else(|| format!("run {run_id}: the plan names no workflow"))?;
    Ok((name.to_owned(), read("input.txt")?))
}

/// How a scheduled run ended, or where it stopped.
#[derive(Debug)]
pub struct Scheduled {
    pub run_id: Uuid,
    pub state: RunState,
    pub report: Report,
}

impl Scheduled {
    /// The report the lead reads, then the run's id and state.
    pub fn text(&self, wf: &Workflow) -> String {
        let state = json!(self.state);
        format!(
            "{}\n\nrun {} ({})",
            self.report.text(wf),
            self.run_id,
            state.as_str().unwrap_or_default()
        )
    }
}

/// Runs `wf` (read from `source`) on the scheduler under `grants`. `steps` runs the `busfactory` steps
/// and the gates.
#[allow(clippy::too_many_arguments)]
pub async fn run(
    wf: &Workflow,
    source: &str,
    input: &str,
    schedule: &Schedule,
    steps: &dyn StepHost,
    lead: RunId,
    cancel: &CancellationToken,
    grants: Grants,
) -> Result<Scheduled, String> {
    if let Some(why) = unhosted(wf) {
        return Err(why);
    }
    let agents = schedule.port.agents();
    let plan = compile::compile(wf, source, &agents, &schedule.redactor).map_err(|problems| {
        let why: Vec<&str> = problems.iter().map(|p| p.message.as_str()).collect();
        format!("workflow {}: {}", wf.name, why.join("; "))
    })?;
    let says = |e: DurableError| format!("workflow {}: {e}", wf.name);
    let io = |e: std::io::Error| format!("workflow {}: {e}", wf.name);
    let mut run = match grants.resume {
        Some(id) => {
            let pinned = schedule.root.join(id.to_string()).join("plan.json");
            let pinned: Value = serde_json::from_slice(&std::fs::read(&pinned).map_err(io)?)
                .map_err(|e| format!("run {id}: plan.json: {e}"))?;
            if pinned["plan_hash"] != plan["plan_hash"] {
                return Err(format!(
                    "run {id}: workflow {} or its agents changed since it was planned, so it is not carried on",
                    wf.name
                ));
            }
            let mut run = Run::open(&schedule.root, id).map_err(says)?;
            run.apply(Input::Resume).map_err(says)?;
            run
        }
        None => Run::create(&schedule.root, &plan).map_err(says)?,
    };
    if let Some(n) = grants.max_parallel {
        run.apply(Input::CapParallel { n }).map_err(says)?;
    }
    let dir = schedule.root.join(run.run_id().to_string());
    // Which process is on the run, so whoever started it can tell it is this one (#312).
    write_private(dir.join("pid"), std::process::id().to_string()).map_err(io)?;
    if grants.resume.is_none() {
        // Redacted like everything else that is kept; a resumed run reads this copy.
        let kept = schedule.redactor.redact(input);
        write_private(dir.join("input.txt"), kept.as_bytes()).map_err(io)?;
    }
    if let Some(project) = schedule.port.project().and_then(|p| p.canonicalize().ok()) {
        write_private(
            dir.join("project.txt"),
            project.to_string_lossy().as_bytes(),
        )
        .map_err(io)?;
    }
    for (step, applied) in &grants.reconcile {
        run.apply(Input::Reconcile {
            step: step.clone(),
            applied: *applied,
            by: schedule.by.clone(),
        })
        .map_err(says)?;
    }

    // The steps the scheduler holds, by key, with their place in the file.
    let scheduled: Vec<(String, usize)> = run
        .scheduler()
        .steps()
        .filter_map(|(k, _)| wf.index(k).map(|i| (k.to_owned(), i)))
        .collect();
    let party = |i: usize| {
        let step = &wf.steps[i];
        let (provider, account) = if step.runtime == Runtime::Busfactory {
            schedule.port.account(&step.agent, lead)
        } else {
            let p = handoff::provider_of(step.runtime).unwrap_or(step.runtime.as_str());
            (p.to_owned(), "vendor-cli".to_owned())
        };
        Party {
            step: wf.key(i).to_owned(),
            runtime: step.runtime,
            provider,
            account,
        }
    };
    // Every step's account is known before anything is decided. A vendor CLI's is its own sign-in,
    // which busfactory never reads, so it is one name per vendor.
    for (key, i) in &scheduled {
        let p = party(*i);
        run.apply(Input::SetAccount {
            step: key.clone(),
            provider: p.provider,
            account: p.account,
        })
        .map_err(says)?;
    }

    // Summaries by every name a template may use, and what an earlier process finished.
    let mut summaries: BTreeMap<String, String> = BTreeMap::new();
    let remember = |summaries: &mut BTreeMap<String, String>, i: usize, text: &str| {
        let s = &wf.steps[i];
        summaries.insert(s.agent.to_string(), text.to_owned());
        if let Some(id) = &s.id {
            summaries.insert(id.to_string(), text.to_owned());
        }
        summaries.insert(s.key.clone(), text.to_owned());
    };
    for (key, i) in &scheduled {
        if let Ok(text) = std::fs::read_to_string(dir.join(format!("out-{key}.txt"))) {
            remember(&mut summaries, *i, &text);
        }
    }

    let prompt_for =
        |i: usize, summaries: &BTreeMap<String, String>, note: &Option<(String, usize)>| {
            let prev = wf
                .source(i, "prev.summary")
                .and_then(|j| summaries.get(wf.key(j)));
            let mut prompt = render(
                &wf.steps[i].prompt,
                &Scope {
                    input,
                    prev: prev.map(String::as_str),
                    steps: summaries,
                },
            );
            if let Some((why, _)) = note {
                prompt.push_str(&format!("\n\nThe previous attempt did not pass: {why}"));
            }
            prompt
        };
    let mut approve = grants.approve.clone();
    let mut attempts: Vec<Attempt> = Vec::new();
    // Why the last attempt failed, and the step whose re-run ends the note.
    let mut note: Option<(String, usize)> = None;
    // Handoffs a person agreed to and that have not been delivered: (to, from).
    let mut consented: BTreeSet<(String, String)> = BTreeSet::new();
    let mut stopped: Option<(usize, String)> = None;
    let started = Instant::now();
    let mut cancelled = false;
    'run: loop {
        run.apply(Input::Elapsed {
            seconds: started.elapsed().as_secs(),
        })
        .map_err(says)?;
        let actions = run.apply(Input::Advance).map_err(says)?;
        let starting: Vec<String> = actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Start { step, .. } => Some(step),
                Action::Stop { .. } => None,
            })
            .collect();
        if starting.is_empty() {
            let mut granted = false;
            for (key, _) in &scheduled {
                if run.scheduler().status(key) != Some(&Status::WaitingApproval) {
                    continue;
                }
                let Some(at) = approve.iter().position(|a| a == key) else {
                    continue;
                };
                approve.remove(at);
                for hold in run.scheduler().pending(key) {
                    if let Some((from, to)) = hold
                        .strip_prefix("handoff:")
                        .and_then(|e| e.split_once("->"))
                    {
                        consented.insert((to.to_owned(), from.to_owned()));
                    }
                }
                run.apply(Input::Approve {
                    step: key.clone(),
                    by: schedule.by.clone(),
                })
                .map_err(says)?;
                granted = true;
            }
            if granted {
                continue;
            }
            break;
        }
        // The attached steps this batch starts run side by side; the pool queues what its sessions
        // cannot hold. Their prompts are rendered from what is known now, as they would be one by one.
        let mut attached_ran: BTreeMap<String, Result<StepOutcome, HostError>> = BTreeMap::new();
        {
            /// A step handed to `StepHost::run_attached`, still running.
            type Ran<'a> = std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<StepOutcome, HostError>> + Send + 'a>,
            >;
            let batch: Vec<(String, usize)> = starting
                .iter()
                .filter_map(|k| Some((k.clone(), wf.index(k)?)))
                .filter(|(_, i)| wf.steps[*i].runtime == Runtime::Attached)
                .collect();
            let mut futs: Vec<Ran<'_>> = batch
                .iter()
                .map(|(_, i)| {
                    let step = &wf.steps[*i];
                    let prompt = prompt_for(*i, &summaries, &note);
                    let ran: Ran<'_> = Box::pin(async move {
                        steps
                            .run_attached(&step.agent, &step.key, step.attach_to.as_deref(), prompt)
                            .await
                    });
                    ran
                })
                .collect();
            let mut ended: Vec<Option<Result<StepOutcome, HostError>>> =
                futs.iter().map(|_| None).collect();
            std::future::poll_fn(|cx| {
                let mut waiting = false;
                for (f, out) in futs
                    .iter_mut()
                    .zip(ended.iter_mut())
                    .filter(|(_, o)| o.is_none())
                {
                    match std::future::Future::poll(f.as_mut(), cx) {
                        std::task::Poll::Ready(v) => *out = Some(v),
                        std::task::Poll::Pending => waiting = true,
                    }
                }
                if waiting {
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
            for ((key, _), out) in batch.into_iter().zip(ended) {
                attached_ran.extend(out.map(|o| (key, o)));
            }
        }
        for key in starting {
            let Some(i) = wf.index(&key) else { continue };
            let step = &wf.steps[i];
            for (_, from) in consented.clone().iter().filter(|(to, _)| *to == key) {
                let Some(j) = wf.index(from) else { continue };
                let bytes = summaries
                    .get(from)
                    .cloned()
                    .unwrap_or_default()
                    .into_bytes();
                let transfer = DriverTransfer {
                    context: Context {
                        run_id: run.run_id().to_string(),
                        plan_hash: run.scheduler().plan_hash().to_owned(),
                        from: party(j),
                        to: party(i),
                    },
                    items: vec![handoff::item(from, "step_output", &bytes)],
                };
                let shown = handoff::preview_sha256(&handoff::preview(&transfer));
                let now = transfer.context.clone();
                let id = Uuid::now_v7().to_string();
                let at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let by = Decision::Granted { by: &schedule.by };
                let record = handoff::record(transfer, by, &shown, &id, at)
                    .map_err(|e| format!("handoff {from} -> {key}: {e}"))?;
                run.deliver(&record, &now, vec![(from.clone(), bytes)])
                    .map_err(says)?;
                write_private(
                    dir.join(format!("handoff-{id}.json")),
                    serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?,
                )
                .map_err(io)?;
                consented.remove(&(key.clone(), from.clone()));
            }

            let prompt = prompt_for(i, &summaries, &note);
            let mut attempt = Attempt {
                step: i + 1,
                agent: step.agent.clone(),
                status: None,
                wrapped: String::new(),
                failure: None,
            };
            let ran = match step.runtime {
                // The keyboard's accept of the session is the person's yes to an attached step.
                Runtime::Attached => attached_ran.remove(&key).unwrap_or_else(|| {
                    Err(HostError::Failed(
                        "the attached step was not started".into(),
                    ))
                }),
                runtime if runtime != Runtime::Busfactory && grants.workflow.is_empty() => {
                    Err(HostError::Failed(format!(
                        "a {} step runs only from `busfactory workflow run`",
                        runtime.as_str()
                    )))
                }
                Runtime::Busfactory if step.isolation == StepIsolation::GitWorktree => {
                    steps
                        .run_isolated(&step.agent, step.model.as_deref(), prompt)
                        .await
                }
                Runtime::Busfactory => steps.run(&step.agent, step.model.as_deref(), prompt).await,
                runtime => {
                    let natives = compile::native_agents(wf, &agents, i)
                        .into_iter()
                        .map(|(name, a)| {
                            let text = |k: &str| a[k].as_str().unwrap_or_default().to_owned();
                            (name, text("description"), text("prompt"))
                        })
                        .collect();
                    let vendor = VendorStep {
                        run_id: run.run_id(),
                        key: key.clone(),
                        runtime,
                        prompt,
                        model: plan["agents"][step.agent.as_str()]["model"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        agents: natives,
                    };
                    schedule.port.vendor(vendor, cancel).await
                }
            };
            let mut valid = true;
            let failure = match ran {
                Err(HostError::Cancelled) => {
                    cancelled = true;
                    Some("cancelled".to_owned())
                }
                Err(HostError::Stop(reason)) => {
                    cancelled = true;
                    stopped = Some((i + 1, reason.clone()));
                    Some(reason)
                }
                Err(HostError::Failed(reason)) => Some(reason),
                Ok(out) => {
                    attempt.status = Some(out.status);
                    attempt.wrapped.clone_from(&out.wrapped);
                    remember(&mut summaries, i, &out.summary);
                    let kept = schedule.redactor.redact(&out.summary);
                    write_private(dir.join(format!("out-{key}.txt")), kept.as_bytes())
                        .map_err(io)?;
                    valid = step.output != super::Output::Json
                        || serde_json::from_str::<Value>(out.summary.trim()).is_ok();
                    if out.status == RunStatus::Cancelled {
                        cancelled = true;
                        Some("cancelled".to_owned())
                    } else if out.status != RunStatus::Completed {
                        let detail = out
                            .error
                            .as_deref()
                            .unwrap_or(tail(&out.summary, REASON_BYTES));
                        let status = out.status.as_value();
                        Some(format!("{} ended {status}: {detail}", step.agent))
                    } else if let Some(command) = &step.gate {
                        let call = GateCall {
                            workflow: &wf.name,
                            step: i + 1,
                            agent: &step.agent,
                            input,
                            outcome: &out,
                        };
                        match steps.gate(command, &call).await {
                            Ok(GateVerdict::Pass) => None,
                            Ok(GateVerdict::Block(why)) => Some(format!("gate blocked: {why}")),
                            Err(HostError::Cancelled) => {
                                cancelled = true;
                                Some("cancelled".to_owned())
                            }
                            Err(HostError::Stop(why) | HostError::Failed(why)) => {
                                Some(format!("gate could not run: {why}"))
                            }
                        }
                    } else {
                        None
                    }
                }
            };
            attempt.failure.clone_from(&failure);
            attempts.push(attempt);
            if cancelled {
                run.apply(Input::Cancel {
                    by: schedule.by.clone(),
                })
                .map_err(says)?;
                break 'run;
            }
            let outcome = match &failure {
                None => {
                    if note.as_ref().is_some_and(|(_, last)| i >= *last) {
                        note = None;
                    }
                    stopped = None;
                    Outcome::Completed {
                        artifact_valid: valid,
                    }
                }
                Some(why) => {
                    note = Some((tail(why, REASON_BYTES).to_owned(), i));
                    stopped = Some((i + 1, why.clone()));
                    Outcome::Failed {
                        retryable: true,
                        reason: schedule.redactor.redact(why).into_owned(),
                    }
                }
            };
            run.apply(Input::Report { step: key, outcome })
                .map_err(says)?;
        }
    }

    let sched = run.scheduler();
    let state = sched.state();
    let ending = match state {
        RunState::Completed => Ending::Completed,
        RunState::Cancelled if stopped.is_none() => Ending::Cancelled,
        _ => {
            let held = scheduled.iter().find(|(k, _)| {
                matches!(
                    sched.status(k),
                    Some(Status::WaitingApproval | Status::RequiresReconciliation)
                )
            });
            let (step, reason) = match held {
                Some((key, i)) if sched.status(key) == Some(&Status::WaitingApproval) => {
                    let holds = sched.pending(key);
                    let mut why = format!(
                        "step {key} is waiting for your approval of {}",
                        holds.join(", ")
                    );
                    for (from, _) in holds
                        .iter()
                        .filter_map(|h| h.strip_prefix("handoff:")?.split_once("->"))
                    {
                        if let Some(j) = wf.index(from) {
                            let text = summaries.get(from).map_or("", String::as_str);
                            let transfer = DriverTransfer {
                                context: Context {
                                    run_id: run.run_id().to_string(),
                                    plan_hash: sched.plan_hash().to_owned(),
                                    from: party(j),
                                    to: party(*i),
                                },
                                items: vec![handoff::item(from, "step_output", text.as_bytes())],
                            };
                            let preview = handoff::preview(&transfer);
                            why.push_str(&format!(
                                ". {}",
                                preview["text"].as_str().unwrap_or_default()
                            ));
                        }
                    }
                    why.push_str(&format!(
                        ". To approve it: busfactory workflow resume {} --approve {key}",
                        run.run_id()
                    ));
                    (i + 1, why)
                }
                Some((key, i)) => (
                    i + 1,
                    format!(
                        "step {key} may or may not have happened. Check, then: busfactory workflow resume {} --applied {key} (or --not-applied {key})",
                        run.run_id()
                    ),
                ),
                None => stopped.unwrap_or_else(|| {
                    let last = sched
                        .events()
                        .iter()
                        .rev()
                        .find(|e| e.kind == EventKind::Escalated);
                    let step = last
                        .and_then(|e| e.step.as_deref())
                        .and_then(|k| wf.index(k))
                        .map_or(1, |i| i + 1);
                    let why = last.map_or("the run did not finish", |e| &e.reason_code);
                    (step, why.to_owned())
                }),
            };
            Ending::Stopped { step, reason }
        }
    };
    Ok(Scheduled {
        run_id: run.run_id(),
        state,
        report: Report { attempts, ending },
    })
}
