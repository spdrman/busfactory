//! The workflow designer's commands (#309). The UI sends a `Draft` and names a workflow by scope
//! and name; reading, validating, diffing and writing the file are all here, through the same code
//! `busfactory workflow validate` and `plan` use. No path, process or network is reachable from a
//! request, and what is written is byte for byte the text the diff was made from.

use std::path::{Path, PathBuf};

use busfactory_core::agent::def::model_str;
use busfactory_core::agent::discover::{discover, Discovered};
use busfactory_core::config;
use busfactory_core::persist::fs::{create_private_dir, write_atomic};
use busfactory_core::workflow::compile::{capability_problems, compile, content_hash};
use busfactory_core::workflow::edit::{self, Draft};
use busfactory_core::workflow::{self, bundle, Problem, Workflow};
use busfactory_core::Redactor;
use busfactory_trace::view::clean;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{BridgeError, ErrorCode, BRIDGE_SCHEMA};

/// The most lines of two files the diff matches up; beyond it the changed part is shown whole.
const DIFF_CELLS: usize = 4_000_000;

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowScope {
    Project,
    User,
}

/// A workflow by where it is and what it is called.
#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRef {
    pub scope: WorkflowScope,
    pub name: String,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DesignerCommand {
    List,
    Open {
        from: WorkflowRef,
    },
    /// What saving `draft` as `to` would write, and what the validator says about it. `from` is
    /// the workflow the draft was opened from, whose comments it keeps.
    Check {
        to: WorkflowRef,
        from: Option<WorkflowRef>,
        draft: Draft,
    },
    /// Writes it. `expected` is `current` of the last check, so nothing else is overwritten. A
    /// save that would add or change a `gate` is refused: the page never writes a shell command.
    Save {
        to: WorkflowRef,
        from: Option<WorkflowRef>,
        draft: Draft,
        expected: Option<String>,
    },
    /// Packs a saved workflow into a `.busfactory` bundle next to the workflows directory.
    Export {
        from: WorkflowRef,
    },
    /// Unpacks a bundle the person picked, never over a file that is there.
    Import {
        scope: WorkflowScope,
        bytes: Vec<u8>,
    },
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
pub struct DesignerRequest {
    pub schema_version: u32,
    pub command: DesignerCommand,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct WorkflowEntry {
    pub at: WorkflowRef,
    /// The bundle's file name when it is in one.
    pub bundle: Option<String>,
    pub description: String,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct AgentChoice {
    pub name: String,
    pub description: String,
    /// The model a step gets when it sets none.
    pub model: String,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct FindingDto {
    /// 1-based; `None` is about the file as a whole.
    pub step: Option<u32>,
    pub field: Option<String>,
    pub message: String,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct PlannedStep {
    pub key: String,
    /// Why this step can be planned and not run today.
    pub plan_only: Vec<String>,
    /// Capabilities of this step that wait for a person's yes.
    pub approvals: Vec<String>,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq, Default)]
pub struct CheckDto {
    pub errors: Vec<FindingDto>,
    pub warnings: Vec<FindingDto>,
    pub runnable_now: bool,
    pub plan_only_because: Option<String>,
    pub notes: Vec<String>,
    /// Empty while the draft does not parse.
    pub steps: Vec<PlannedStep>,
    pub plan_hash: Option<String>,
}

#[derive(Serialize, Deserialize, TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LineChange {
    Same,
    Added,
    Removed,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub change: LineChange,
    pub text: String,
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DesignerReply {
    Listing {
        workflows: Vec<WorkflowEntry>,
        agents: Vec<AgentChoice>,
        /// The name of the project's folder; `None` when there is no project here.
        project: Option<String>,
    },
    Opened {
        draft: Draft,
        check: CheckDto,
    },
    Checked {
        diff: Vec<DiffLine>,
        check: CheckDto,
        /// The revision of the file saving would replace, `None` when it would be new.
        current: Option<String>,
        /// Shell commands (`gate`) the draft adds to the file, which saving refuses.
        new_gates: Vec<String>,
    },
    Saved {
        revision: String,
    },
    Exported {
        file: String,
    },
    Imported {
        files: Vec<String>,
    },
}

#[derive(Serialize, Deserialize, TS, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DesignerResponse {
    Ok { reply: Box<DesignerReply> },
    Error { error: BridgeError },
}

fn bad(message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: ErrorCode::BadRequest,
        message: message.into(),
    }
}

fn io(message: impl Into<String>) -> BridgeError {
    BridgeError {
        code: ErrorCode::Io,
        message: message.into(),
    }
}

/// `s` with its control, bidi and zero-width characters written out. Line breaks and tabs stay, and
/// nothing is cut: the diff and the gate commands are what a person says yes to (#317). A draft
/// does not go through here, because it is the text being edited.
fn shown(s: &str) -> String {
    let line = |l: &str| {
        let parts: Vec<String> = l.split('\t').map(|p| clean(p, p.len())).collect();
        parts.join("\t")
    };
    s.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

fn finding(p: Problem) -> FindingDto {
    FindingDto {
        step: p.step.and_then(|n| u32::try_from(n).ok()),
        field: p.field.map(|f| shown(&f)),
        message: shown(&p.message),
    }
}

/// The lines of `new` against `old`, as a longest common subsequence.
fn diff(old: &str, new: &str) -> Vec<DiffLine> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (x, y) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let line = |change, text: &str| DiffLine {
        change,
        text: shown(text),
    };
    let mut out: Vec<DiffLine> = a[..head]
        .iter()
        .map(|l| line(LineChange::Same, l))
        .collect();
    let (mut i, mut j) = (0, 0);
    if x.len().saturating_mul(y.len()) <= DIFF_CELLS {
        let w = y.len() + 1;
        let mut common = vec![0u32; (x.len() + 1) * w];
        for i in (0..x.len()).rev() {
            for j in (0..y.len()).rev() {
                common[i * w + j] = if x[i] == y[j] {
                    common[(i + 1) * w + j + 1] + 1
                } else {
                    common[(i + 1) * w + j].max(common[i * w + j + 1])
                };
            }
        }
        while i < x.len() && j < y.len() {
            if x[i] == y[j] {
                out.push(line(LineChange::Same, x[i]));
                (i, j) = (i + 1, j + 1);
            } else if common[(i + 1) * w + j] >= common[i * w + j + 1] {
                out.push(line(LineChange::Removed, x[i]));
                i += 1;
            } else {
                out.push(line(LineChange::Added, y[j]));
                j += 1;
            }
        }
    }
    out.extend(x[i..].iter().map(|l| line(LineChange::Removed, l)));
    out.extend(y[j..].iter().map(|l| line(LineChange::Added, l)));
    out.extend(
        a[a.len() - tail..]
            .iter()
            .map(|l| line(LineChange::Same, l)),
    );
    out
}

/// The workflows of one project and one user.
pub struct Designer {
    project: Option<PathBuf>,
    config: PathBuf,
    redactor: Redactor,
}

impl Designer {
    /// `project` is the directory that holds `.busfactory`; `config` the user's config directory.
    pub fn new(project: Option<PathBuf>, config: PathBuf) -> Self {
        Self {
            project,
            config,
            redactor: Redactor::new(),
        }
    }

    pub fn handle_json(&self, request: &str) -> String {
        let answer = serde_json::from_str::<DesignerRequest>(request)
            .map_err(|e| bad(format!("not a designer request: {e}")))
            .and_then(|r| self.handle(&r));
        let response = match answer {
            Ok(reply) => DesignerResponse::Ok {
                reply: Box::new(reply),
            },
            Err(mut error) => {
                error.message = self.pathless(&error.message);
                DesignerResponse::Error { error }
            }
        };
        serde_json::to_string(&response).unwrap_or_else(|e| {
            format!(r#"{{"status":"error","error":{{"code":"io","message":"{e}"}}}}"#)
        })
    }

    /// A message may name a file; the UI gets where it is, never its path.
    fn pathless(&self, message: &str) -> String {
        let mut message = message.to_owned();
        for (dir, label) in [
            (self.project.as_deref(), "<project>"),
            (Some(self.config.as_path()), "<config>"),
        ] {
            if let Some(dir) = dir.and_then(Path::to_str) {
                message = message.replace(dir, label);
            }
        }
        shown(&message)
    }

    pub fn handle(&self, req: &DesignerRequest) -> Result<DesignerReply, BridgeError> {
        if req.schema_version != BRIDGE_SCHEMA {
            return Err(BridgeError {
                code: ErrorCode::SchemaMismatch,
                message: format!(
                    "the UI speaks bridge schema {} and busfactory speaks {BRIDGE_SCHEMA}: update the older one",
                    req.schema_version
                ),
            });
        }
        match &req.command {
            DesignerCommand::List => self.list(),
            DesignerCommand::Open { from } => {
                let text = self.read(from)?;
                let draft = edit::open(&text).map_err(|e| bad(format!("{}: {e}", from.name)))?;
                Ok(DesignerReply::Opened {
                    check: self.check(&from.name, &text)?,
                    draft,
                })
            }
            DesignerCommand::Check { to, from, draft } => {
                let (text, current) = self.next(to, from.as_ref(), draft)?;
                let old = current.as_deref().unwrap_or("");
                Ok(DesignerReply::Checked {
                    diff: diff(old, &text),
                    check: self.check(&to.name, &text)?,
                    new_gates: new_gates(old, &text).iter().map(|g| shown(g)).collect(),
                    current: current.as_deref().map(content_hash),
                })
            }
            DesignerCommand::Save {
                to,
                from,
                draft,
                expected,
            } => {
                let (text, current) = self.next(to, from.as_ref(), draft)?;
                if self.redactor.redact(&text) != text {
                    return Err(bad(
                        "the workflow holds something that looks like a credential, so it is not written",
                    ));
                }
                let gates = new_gates(current.as_deref().unwrap_or(""), &text);
                if !gates.is_empty() {
                    return Err(bad(format!(
                        "not saved: a gate is a shell command that runs as you, so the designer does not add or change one ({}). Write it into the file by hand, or run busfactory workflow install <file> --allow gates",
                        gates.join("; ")
                    )));
                }
                let roster: Vec<_> = self.agents()?.agents.into_keys().collect();
                let revision = edit::write(
                    &self.dir(to.scope)?,
                    &to.name,
                    &text,
                    expected.as_deref(),
                    &roster,
                )
                .map_err(|e| match e {
                    workflow::SaveError::Exists(_) => bad(format!(
                        "a workflow called {} is already there: check again to see what saving replaces",
                        to.name
                    )),
                    workflow::SaveError::Invalid(problems) => bad(format!(
                        "not saved, the draft does not validate: {}",
                        problems
                            .iter()
                            .map(|p| p.message.as_str())
                            .collect::<Vec<_>>()
                            .join("; ")
                    )),
                    other => bad(other.to_string()),
                })?;
                Ok(DesignerReply::Saved { revision })
            }
            DesignerCommand::Export { from } => self.export(from),
            DesignerCommand::Import { scope, bytes } => self.import(*scope, bytes),
        }
    }

    fn dir(&self, scope: WorkflowScope) -> Result<PathBuf, BridgeError> {
        match scope {
            WorkflowScope::User => Ok(self.config.join("workflows")),
            WorkflowScope::Project => self
                .project
                .as_deref()
                .map(|p| busfactory_core::persist::paths::project_dir(p).join("workflows"))
                .ok_or_else(|| {
                    bad("there is no project here: start the app in a directory with .busfactory")
                }),
        }
    }

    fn agents(&self) -> Result<Discovered, BridgeError> {
        let cwd = self.project.as_deref().unwrap_or(&self.config);
        let project = self
            .project
            .as_deref()
            .map(|p| busfactory_core::persist::paths::project_dir(p).join("settings.toml"));
        let config = config::load(&self.config.join("config.toml"), project.as_deref())
            .map_err(|e| io(e.to_string()))?
            .config;
        let dirs = |listed: &[String]| listed.iter().map(|d| cwd.join(d)).collect::<Vec<_>>();
        discover(
            None,
            cwd,
            Some(&self.config.join("agents")),
            &dirs(&config.agents.extra_dirs),
            &dirs(&config.agents.trusted_dirs),
        )
        .map_err(|e| io(e.to_string()))
    }

    fn list(&self) -> Result<DesignerReply, BridgeError> {
        let mut workflows = Vec::new();
        for scope in [WorkflowScope::Project, WorkflowScope::User] {
            let Ok(dir) = self.dir(scope) else { continue };
            let label = if scope == WorkflowScope::Project {
                "project"
            } else {
                "user"
            };
            for found in workflow::list_in(&dir, label) {
                let (description, error) = match &found.parsed {
                    Ok(w) => (w.description.clone(), None),
                    Err(e) => (String::new(), Some(e.to_string())),
                };
                workflows.push(WorkflowEntry {
                    at: WorkflowRef {
                        scope,
                        name: shown(&found.name),
                    },
                    bundle: found.bundle.map(|b| shown(&b)),
                    description: shown(
                        &self
                            .redactor
                            .redact(&busfactory_core::text::strip_ansi(&description)),
                    ),
                    error: error.map(|e| self.pathless(&busfactory_core::text::strip_ansi(&e))),
                });
            }
        }
        let agents = self
            .agents()?
            .agents
            .into_iter()
            .map(|(name, def)| AgentChoice {
                name: name.to_string(),
                description: shown(&def.description),
                model: shown(model_str(&def.model)),
            })
            .collect();
        Ok(DesignerReply::Listing {
            workflows,
            agents,
            project: self
                .project
                .as_deref()
                .and_then(Path::file_name)
                .map(|n| shown(&n.to_string_lossy())),
        })
    }

    /// The text of a workflow, from its own file or the bundle it is in.
    fn read(&self, at: &WorkflowRef) -> Result<String, BridgeError> {
        if !workflow::valid_name(&at.name) {
            return Err(bad(format!("{:?} is not a workflow name", at.name)));
        }
        let dir = self.dir(at.scope)?;
        let loose =
            edit::current(&dir.join(format!("{}.toml", at.name))).map_err(|e| io(e.to_string()))?;
        let text = match loose {
            Some(text) => text,
            None => workflow::list_in(&dir, "user")
                .into_iter()
                .find(|f| f.name == at.name)
                .and_then(|f| f.text)
                .ok_or_else(|| bad(format!("no workflow named {}", at.name)))?,
        };
        if self.redactor.redact(&text) != text {
            return Err(bad(format!(
                "{} holds something that looks like a credential, so the designer does not open it",
                at.name
            )));
        }
        Ok(text)
    }

    /// The text saving would write, and the text of the file it would replace.
    fn next(
        &self,
        to: &WorkflowRef,
        from: Option<&WorkflowRef>,
        draft: &Draft,
    ) -> Result<(String, Option<String>), BridgeError> {
        if !workflow::valid_name(&to.name) {
            return Err(bad(format!(
                "{:?} is not a workflow name: lowercase letters, digits, - and _",
                to.name
            )));
        }
        let base = from.map(|f| self.read(f)).transpose()?.unwrap_or_default();
        let text = edit::apply(&base, &to.name, draft).map_err(|e| bad(e.to_string()))?;
        let current = edit::current(&self.dir(to.scope)?.join(format!("{}.toml", to.name)))
            .map_err(|e| io(e.to_string()))?;
        Ok((text, current))
    }

    /// What the validator and the compiler say. Nothing here is a second rule set.
    fn check(&self, name: &str, text: &str) -> Result<CheckDto, BridgeError> {
        let agents = self.agents()?.agents;
        let roster: Vec<_> = agents.keys().cloned().collect();
        let found = workflow::validate(text, name, &roster);
        let mut out = CheckDto {
            errors: found.errors.into_iter().map(finding).collect(),
            warnings: found.warnings.into_iter().map(finding).collect(),
            ..Default::default()
        };
        let Ok(wf) = Workflow::parse(name, text) else {
            return Ok(out);
        };
        let plan = compile(&wf, text, &agents, &self.redactor);
        let problems = match &plan {
            Ok(_) => capability_problems(
                &wf,
                &agents,
                &busfactory_core::live_tools::LiveTools::default(),
            ),
            Err(problems) => problems.clone(),
        };
        for p in problems.into_iter().map(finding) {
            if !out.errors.contains(&p) {
                out.errors.push(p);
            }
        }
        out.plan_only_because = wf.plan_only().map(|why| shown(&why));
        out.runnable_now = out.errors.is_empty() && out.plan_only_because.is_none();
        let plan = plan.ok();
        let words = |v: &serde_json::Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        out.steps = (0..wf.steps.len())
            .map(|i| PlannedStep {
                key: wf.key(i).to_owned(),
                plan_only: wf
                    .plan_only_step(i)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                approvals: plan
                    .as_ref()
                    .map(|p| words(&p["approvals"]["steps"][wf.key(i)]))
                    .unwrap_or_default(),
            })
            .collect();
        if let Some(plan) = &plan {
            out.notes = words(&plan["notes"]).iter().map(|n| shown(n)).collect();
            out.plan_hash = plan["plan_hash"].as_str().map(str::to_owned);
        }
        Ok(out)
    }

    fn export(&self, from: &WorkflowRef) -> Result<DesignerReply, BridgeError> {
        let text = self.read(from)?;
        let wf = Workflow::parse(&from.name, &text).map_err(|e| bad(e.to_string()))?;
        let bytes = bundle::pack(
            &from.name,
            &wf.description,
            &[(from.name.clone(), text)],
            &[],
            None,
            &self.redactor,
        )
        .map_err(|e| bad(e.to_string()))?;
        let dir = self.dir(from.scope)?.with_file_name("exports");
        let file = format!("{}.{}", from.name, bundle::EXTENSION);
        create_private_dir(&dir)
            .and_then(|()| write_atomic(&dir.join(&file), bytes))
            .map_err(|e| io(format!("{file}: {e}")))?;
        let base = match from.scope {
            WorkflowScope::Project => ".busfactory",
            WorkflowScope::User => "<config>",
        };
        Ok(DesignerReply::Exported {
            file: format!("{base}/exports/{file}"),
        })
    }

    fn import(&self, scope: WorkflowScope, bytes: &[u8]) -> Result<DesignerReply, BridgeError> {
        let dir = self.dir(scope)?;
        let roster: Vec<_> = self.agents()?.agents.into_keys().collect();
        let written = bundle::install(
            bytes,
            &bundle::Install {
                agents_dir: dir.with_file_name("agents"),
                workflows_dir: dir,
                roster: &roster,
                force: false,
                allow_gates: false,
            },
            &self.redactor,
        )
        .map_err(|e| bad(e.to_string()))?;
        Ok(DesignerReply::Imported {
            files: written
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| shown(&n.to_string_lossy()))
                .collect(),
        })
    }
}

/// The gate commands of `new` that `old` does not have. Counted, so the same command on one more
/// step is a new one too.
fn new_gates(old: &str, new: &str) -> Vec<String> {
    let gates = |text: &str| -> Vec<String> {
        edit::open(text)
            .map(|d| d.steps.into_iter().filter_map(|s| s.gate).collect())
            .unwrap_or_default()
    };
    let mut had = gates(old);
    gates(new)
        .into_iter()
        .filter(|g| match had.iter().position(|h| h == g) {
            Some(i) => {
                had.swap_remove(i);
                false
            }
            None => true,
        })
        .collect()
}
