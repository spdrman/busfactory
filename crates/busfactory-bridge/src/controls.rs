//! What the Providers workspace shows (#312): the installed extensions, the policy, the workflows
//! that can be started, the scheduled runs and what may be done to each. Every control that is off
//! carries the reason, decided here so the UI never works one out. Nothing is started from this
//! module, and no path, prompt, step output or credential is in what it returns.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use busfactory_core::workflow::durable::{self, Input};
use busfactory_core::workflow::host::unhosted;
use busfactory_core::workflow::jev::runtime_info;
use busfactory_core::workflow::{self, Runtime};
use busfactory_core::Redactor;
use busfactory_extension::manifest::{Manifest, Support};
use busfactory_extension::negotiate::check_host;
use busfactory_extension::policy::Policy;
use busfactory_extension::sandbox::OFFICIAL_CLIS;
use busfactory_extension::store::Store;
use busfactory_trace::view::clean;
use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;
use uuid::Uuid;

use crate::wire;

/// The most runs listed, newest first.
pub const MAX_RUNS: usize = 25;
/// The most routing decisions listed for one run, newest kept.
const MAX_DECISIONS: usize = 100;

/// Where everything is read from. Rust picks these; the webview names none of them.
#[derive(Clone, Debug)]
pub struct Dirs {
    /// `<data>/extensions`
    pub extensions: PathBuf,
    /// `<config>/extension-policy.toml`
    pub policy: PathBuf,
    /// `<config>`, for the user's workflows.
    pub config: PathBuf,
    /// The project whose workflows are listed and where runs start.
    pub project: PathBuf,
    /// `<state>/workflow-runs`
    pub runs: PathBuf,
    /// `<cache>/worktrees`
    pub worktrees: PathBuf,
}

impl Dirs {
    /// An error message without the directories in it.
    pub fn scrub(&self, text: &str) -> String {
        let mut out = Redactor::new().redact(text).into_owned();
        for dir in [
            &self.extensions,
            &self.runs,
            &self.worktrees,
            &self.config,
            &self.project,
        ] {
            let dir = dir.to_string_lossy();
            if dir.len() > 1 {
                out = out.replace(dir.as_ref(), "…");
            }
        }
        // A parser's error spans lines; one line reads better than escaped newlines.
        let out: Vec<&str> = out.split_whitespace().collect();
        clean(&out.join(" "), 400)
    }
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct LinkDto {
    pub label: String,
    pub url: String,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct CapabilityDto {
    pub name: String,
    /// `supported`, `probe_required` or `unsupported`, as the manifest declares it; after a
    /// check of the installed CLI, `supported` or `unsupported`.
    pub support: String,
    pub reason: Option<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct ProviderDto {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub version: Option<String>,
    /// Why no step can run on it, when none can.
    pub blocked: Option<String>,
    pub publisher: String,
    pub publisher_url: String,
    pub source_url: String,
    pub license: String,
    pub content_hash: Option<String>,
    /// The id of the trusted key whose signature was verified at install.
    pub signed_by: Option<String>,
    pub pinned: bool,
    pub quarantined: Vec<String>,
    pub policy_owner: String,
    pub policy_reviewed: String,
    pub cli_names: Vec<String>,
    pub cli_versions: String,
    /// What the host would run, for the person to read before they trust it.
    pub launch_line: String,
    pub capabilities: Vec<CapabilityDto>,
    pub auth_owner: String,
    /// `forbidden`: busfactory never reads, copies or stores the CLI's sign-in.
    pub auth_access: String,
    /// The commands the person runs themselves. busfactory records no sign-in state.
    pub sign_in_command: String,
    pub status_command: String,
    pub usage_quality: String,
    /// The extension's own words and links, from the manifest's `[ui]` table.
    pub summary: Option<String>,
    pub links: Vec<LinkDto>,
}

/// What a check of the installed CLI (`--version` and `--help`) found.
#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct ProbeDto {
    pub id: String,
    pub cli_version: Option<String>,
    pub capabilities: Vec<CapabilityDto>,
    pub problem: Option<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct RuntimeDto {
    pub id: String,
    pub status: String,
    pub capabilities: Vec<String>,
}

/// The routing policy and the extension policy. Both are changed outside the app.
#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct PolicyDto {
    pub jev_revision: String,
    pub runtimes: Vec<RuntimeDto>,
    pub require_signature: bool,
    pub allow_publishers: Option<Vec<String>>,
    pub extra_clis: Vec<String>,
    pub revocations: u32,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct ProvidersDto {
    pub providers: Vec<ProviderDto>,
    pub policy: PolicyDto,
    /// The store or the policy file could not be read.
    pub problem: Option<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct WorkflowDto {
    pub name: String,
    /// `project` or `user`.
    pub scope: String,
    pub runtimes: Vec<String>,
    pub start_blocked: Option<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct HoldDto {
    /// The scheduler's name for it, sent back with the approval.
    pub id: String,
    pub text: String,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct StepDto {
    pub key: String,
    pub status: String,
    pub detail: Option<String>,
    /// What an approval of this step would say yes to.
    pub holds: Vec<HoldDto>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct DecisionDto {
    pub step: Option<String>,
    pub reason_code: String,
    pub runtime: Option<String>,
    pub mode: Option<String>,
    pub source: String,
    pub evidence: Vec<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct ScheduledRunDto {
    pub id: String,
    pub workflow: String,
    pub state: String,
    /// A process holds the run.
    pub live: bool,
    /// That process was started by this app.
    pub ours: bool,
    pub resume_blocked: Option<String>,
    /// Why an approval or a reconciliation cannot be sent.
    pub answer_blocked: Option<String>,
    pub cancel_blocked: Option<String>,
    pub steps: Vec<StepDto>,
    pub decisions: Vec<DecisionDto>,
    /// The journal could not be replayed.
    pub problem: Option<String>,
}

/// A worktree an isolated step left behind.
#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct WorktreeDto {
    pub session: String,
    pub run: String,
    pub review: String,
}

/// A process this app started, until the app closes.
#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct LaunchDto {
    pub workflow: String,
    pub run: Option<String>,
    pub running: bool,
    pub exit_code: Option<i32>,
    /// The last line it wrote about a failure.
    pub message: Option<String>,
}

#[derive(Serialize, TS, Clone, Debug, PartialEq)]
pub struct ControlsDto {
    /// The project directory's name.
    pub project: String,
    pub workflows: Vec<WorkflowDto>,
    pub runs: Vec<ScheduledRunDto>,
    pub worktrees: Vec<WorktreeDto>,
    pub launches: Vec<LaunchDto>,
}

fn support(s: Support) -> String {
    wire(s)
}

fn provider(dirs: &Dirs, m: &Manifest) -> ProviderDto {
    let command = |tail: &[String]| {
        let program = m
            .cli
            .executable_candidates
            .first()
            .map_or("", String::as_str);
        format!("{program} {}", tail.join(" "))
    };
    let text = |s: &str| dirs.scrub(s);
    ProviderDto {
        id: m.id.clone(),
        name: text(&m.name),
        provider: text(&m.provider),
        version: None,
        blocked: None,
        publisher: text(&m.publisher.name),
        publisher_url: m.publisher.url.clone(),
        source_url: m.source_url.clone(),
        license: text(&m.license),
        content_hash: None,
        signed_by: None,
        pinned: false,
        quarantined: Vec::new(),
        policy_owner: text(&m.policy.owner),
        policy_reviewed: m.policy.review_date.clone(),
        cli_names: m.cli.executable_candidates.clone(),
        cli_versions: m.compat.cli_versions.clone(),
        launch_line: command(&m.execution.argv),
        capabilities: m
            .capabilities
            .iter()
            .map(|(c, s)| CapabilityDto {
                name: wire(c),
                support: support(*s),
                reason: None,
            })
            .collect(),
        auth_owner: m.auth.owner.clone(),
        auth_access: m.auth.credential_access.clone(),
        sign_in_command: command(&m.auth.login_argv),
        status_command: command(&m.auth.status_argv),
        usage_quality: wire(m.runtime.usage_quality),
        summary: m.ui.as_ref().map(|u| text(&u.summary)),
        links: m
            .ui
            .iter()
            .flat_map(|u| &u.link)
            .map(|l| LinkDto {
                label: text(&l.label),
                url: l.url.clone(),
            })
            .collect(),
    }
}

/// The installed extensions, each with why it cannot run when it cannot.
pub fn providers(dirs: &Dirs) -> ProvidersDto {
    let (policy, mut problem) = match Policy::load(&dirs.policy) {
        Ok(p) => (p, None),
        Err(e) => (
            Policy::default(),
            Some(dirs.scrub(&format!("extension-policy.toml: {e}"))),
        ),
    };
    let store = Store::open(&dirs.extensions);
    let state = match store.state() {
        Ok(s) => s,
        Err(e) => {
            problem = Some(dirs.scrub(&format!("the extension store: {e}")));
            Default::default()
        }
    };
    let mut list = Vec::new();
    for (id, rec) in &state.extensions {
        // `resolve` is what a launch asks, so the view and the launch agree.
        let (manifest, hash, mut blocked) = match store.resolve(id, &policy) {
            Ok(p) => (Some(p.manifest), Some(p.hash), None),
            Err(e) => (rec.accepted.clone(), None, Some(dirs.scrub(&e.to_string()))),
        };
        let Some(m) = manifest else {
            problem = Some(format!("{id}: {}", blocked.unwrap_or_default()));
            continue;
        };
        if blocked.is_none() {
            blocked = check_host(&m, std::env::consts::OS)
                .err()
                .map(|e| e.to_string());
        }
        let allowed = |n: &String| {
            OFFICIAL_CLIS.contains(&n.as_str()) || policy.extra_official_clis.contains(n)
        };
        if blocked.is_none() && !m.cli.executable_candidates.iter().any(allowed) {
            blocked = Some(
                "its program is not on the host's allowlist (extra_official_clis in extension-policy.toml)"
                    .to_owned(),
            );
        }
        if problem.is_some() && blocked.is_none() {
            blocked = Some("the extension policy could not be read".to_owned());
        }
        let version = rec.active.clone();
        list.push(ProviderDto {
            signed_by: version
                .as_ref()
                .and_then(|v| rec.signers.get(v)?.as_ref())
                .map(|s| s.key_id.clone()),
            version,
            blocked,
            content_hash: hash,
            pinned: rec.pinned,
            quarantined: rec
                .quarantined
                .iter()
                .map(|q| dirs.scrub(&format!("{} {}: {}", q.version, q.class, q.reason)))
                .collect(),
            ..provider(dirs, &m)
        });
    }
    let runtimes = [
        Runtime::Busfactory,
        Runtime::ClaudeCli,
        Runtime::CodexCli,
        Runtime::GeminiCli,
        Runtime::Attached,
        Runtime::OpenRouter,
    ]
    .map(|r| {
        let info = runtime_info(r);
        RuntimeDto {
            id: info.id.to_owned(),
            status: info.status.to_owned(),
            capabilities: info.capabilities.iter().map(|c| (*c).to_owned()).collect(),
        }
    });
    ProvidersDto {
        providers: list,
        policy: PolicyDto {
            jev_revision: workflow::jev::policy_revision(),
            runtimes: runtimes.into(),
            require_signature: policy.require_signature,
            allow_publishers: policy.allow_publishers.clone(),
            extra_clis: policy.extra_official_clis.clone(),
            revocations: policy.revoke.len() as u32,
        },
        problem,
    }
}

/// The workflows of the project and the user. `no_cli` says why nothing can be started at all.
pub fn workflows(dirs: &Dirs, no_cli: Option<&str>) -> Vec<WorkflowDto> {
    let installed = providers(dirs).providers;
    workflow::list(&workflow::dirs(&dirs.project, Some(&dirs.config)))
        .into_iter()
        .map(|found| {
            let (runtimes, blocked) = match found.trusted() {
                Err(why) => (Vec::new(), Some(why)),
                Ok(wf) => {
                    let used: BTreeSet<&str> =
                        wf.steps.iter().map(|s| s.runtime.as_str()).collect();
                    let vendor = wf.steps.iter().find_map(|s| {
                        let id = busfactory_extension::extension_id(s.runtime)?;
                        let runtime = s.runtime.as_str();
                        match installed.iter().find(|p| p.id == id) {
                            None => Some(format!(
                                "{runtime} needs the extension {id}, which is not installed"
                            )),
                            Some(p) => p
                                .blocked
                                .as_ref()
                                .map(|why| format!("{runtime} cannot run: {why}")),
                        }
                    });
                    let why = unhosted(wf)
                        .or_else(|| {
                            wf.uses_attached().then(|| {
                                "an attached step runs only inside a terminal session".to_owned()
                            })
                        })
                        .or(vendor);
                    (used.into_iter().map(str::to_owned).collect(), why)
                }
            };
            WorkflowDto {
                name: clean(&found.name, 160),
                scope: found.scope.to_owned(),
                runtimes,
                start_blocked: no_cli
                    .map(str::to_owned)
                    .or(blocked.map(|b| dirs.scrub(&b))),
            }
        })
        .collect()
}

/// A hold in words. A handoff says what would move and where.
fn hold(dir: &Path, accounts: &BTreeMap<String, (String, String)>, id: String) -> HoldDto {
    let text =
        if let Some((from, to)) = id.strip_prefix("handoff:").and_then(|e| e.split_once("->")) {
            let size = std::fs::metadata(dir.join(format!("out-{from}.txt"))).map_or_else(
                |_| "size unknown".to_owned(),
                |m| format!("{} bytes", m.len()),
            );
            let on = |step: &str| {
                accounts.get(step).map_or_else(
                    || "an unknown account".to_owned(),
                    |(p, a)| format!("{p} ({a})"),
                )
            };
            format!(
                "send the output of {from} ({size}), made on {}, to {to} on {}",
                on(from),
                on(to)
            )
        } else if let Some(capability) = id.strip_prefix("approval:") {
            format!("let the step use {capability}")
        } else if id == "runtime:openrouter" {
            "make a separately billed OpenRouter API call".to_owned()
        } else {
            id.clone()
        };
    HoldDto {
        id: clean(&id, 200),
        text: clean(&text, 400),
    }
}

fn run(
    dirs: &Dirs,
    id: Uuid,
    workflows: &[WorkflowDto],
    no_cli: Option<&str>,
    ours: &BTreeSet<Uuid>,
) -> ScheduledRunDto {
    let saved = workflow::host::saved(&dirs.runs, id);
    let name = saved.map_or_else(|_| "unknown".to_owned(), |(name, _)| name);
    let mut out = ScheduledRunDto {
        id: id.to_string(),
        workflow: clean(&name, 160),
        state: "unreadable".to_owned(),
        live: false,
        ours: false,
        resume_blocked: Some("the journal cannot be read".to_owned()),
        answer_blocked: Some("the journal cannot be read".to_owned()),
        cancel_blocked: Some("the journal cannot be read".to_owned()),
        steps: Vec::new(),
        decisions: Vec::new(),
        problem: None,
    };
    let peek = match durable::peek(&dirs.runs, id) {
        Ok(p) => p,
        Err(e) => {
            out.problem = Some(dirs.scrub(&e.to_string()));
            return out;
        }
    };
    let accounts: BTreeMap<String, (String, String)> = peek
        .records
        .iter()
        .filter_map(|r| match &r.input {
            Input::SetAccount {
                step,
                provider,
                account,
            } => Some((step.clone(), (provider.clone(), account.clone()))),
            _ => None,
        })
        .collect();
    let dir = dirs.runs.join(id.to_string());
    let sched = &peek.scheduler;
    out.state = wire(sched.state());
    out.live = peek.live;
    out.ours = peek.live && ours.contains(&id);
    out.steps = sched
        .steps()
        .map(|(key, status)| {
            // A status is a word, or a word with its reason.
            let value = serde_json::to_value(status).unwrap_or_default();
            let (word, detail) = match &value {
                Value::String(s) => (s.clone(), None),
                Value::Object(o) => o.iter().next().map_or_else(
                    || ("unknown".to_owned(), None),
                    |(k, v)| (k.clone(), v["reason"].as_str().map(|r| dirs.scrub(r))),
                ),
                _ => ("unknown".to_owned(), None),
            };
            let holds = if word == "waiting_approval" {
                sched
                    .pending(key)
                    .into_iter()
                    .map(|h| hold(&dir, &accounts, h))
                    .collect()
            } else {
                Vec::new()
            };
            StepDto {
                key: key.to_owned(),
                status: word,
                detail,
                holds,
            }
        })
        .collect();
    for event in sched.events() {
        let d = &event.detail["decision"];
        if !d.is_object() {
            continue;
        }
        let text = |k: &str| d[k].as_str().map(|s| clean(s, 160));
        let decision = DecisionDto {
            step: event.step.clone(),
            reason_code: text("reason_code").unwrap_or_default(),
            runtime: text("selected_runtime"),
            mode: text("execution_mode"),
            source: text("decision_source").unwrap_or_default(),
            evidence: d["policy_evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|s| clean(s, 160))
                .collect(),
        };
        if out.decisions.last() != Some(&decision) {
            out.decisions.push(decision);
        }
    }
    let excess = out.decisions.len().saturating_sub(MAX_DECISIONS);
    out.decisions.drain(..excess);

    // What a new process could do with it.
    let held = |why: &str| Some(why.to_owned());
    let carry_on = no_cli.map(str::to_owned).or_else(|| {
        if peek.live {
            return held("a process is working on this run");
        }
        match out.state.as_str() {
            "completed" | "cancelled" => held("the run is over; start the workflow again"),
            "failed" => held("a failed run has no retry command yet; start the workflow again"),
            _ => match workflows.iter().find(|w| w.name == name) {
                None => held("its workflow is not in this project or your user directory"),
                Some(w) => w.start_blocked.clone(),
            },
        }
    });
    out.answer_blocked = carry_on.clone();
    out.resume_blocked = carry_on.or_else(|| match out.state.as_str() {
        "waiting_approval" => held("answer the held step below"),
        "requires_reconciliation" => held("say below whether the cut-off step happened"),
        _ => None,
    });
    out.cancel_blocked = if out.ours {
        None
    } else if peek.live {
        held("it was not started by this app; stop it where it runs")
    } else {
        held("no process is running it")
    };
    out
}

/// The newest scheduled runs. `ours` are the runs a process of this app is on.
pub fn runs(
    dirs: &Dirs,
    workflows: &[WorkflowDto],
    no_cli: Option<&str>,
    ours: &BTreeSet<Uuid>,
) -> Vec<ScheduledRunDto> {
    let mut ids: Vec<Uuid> = std::fs::read_dir(&dirs.runs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Uuid::parse_str(e.file_name().to_str()?).ok())
        .collect();
    // uuid v7: the newest sort last.
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.truncate(MAX_RUNS);
    ids.into_iter()
        .map(|id| run(dirs, id, workflows, no_cli, ours))
        .collect()
}

/// The worktrees isolated steps left. Reviewing one is not something this app can do yet.
pub fn worktrees(dirs: &Dirs) -> Vec<WorktreeDto> {
    let names = |dir: &Path| -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    };
    names(&dirs.worktrees)
        .into_iter()
        .flat_map(|session| {
            names(&dirs.worktrees.join(&session))
                .into_iter()
                .map(move |run| WorktreeDto {
                    session: clean(&session, 80),
                    run: clean(&run, 80),
                    review: "kept, not reviewed; approving or rejecting it is not possible from the app: no host command merges a worktree yet"
                        .to_owned(),
                })
        })
        .take(MAX_RUNS)
        .collect()
}
