use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use busfactory_depot_core::defaults::FleetDefaults;
use busfactory_depot_core::probe::{HostReport, HostSpec, SwarmRole};
use serde_json::{json, Value};

use crate::connect::{Check, ClientSetup, Files};
use crate::images::choose_builder;

const TOKEN_PREFIX: &str = "SWMTKN-1-";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedStep {
    pub id: String,
    pub host: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub manager: String,
    pub steps: Vec<PlannedStep>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub host: String,
    pub problem: String,
}

#[derive(Debug)]
pub struct Applied {
    pub done: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Debug)]
pub struct Stopped {
    pub step: String,
    pub why: String,
    pub done: Vec<String>,
}

#[async_trait]
pub trait Executor: Send + Sync {
    async fn execute(&self, step: &PlannedStep) -> Result<(), String>;

    fn secrets(&self) -> Vec<String> {
        Vec::new()
    }
}

fn step(id: String, host: &str, summary: String) -> PlannedStep {
    PlannedStep {
        id,
        host: host.to_owned(),
        summary,
    }
}

pub fn plan(reports: &[HostReport], defaults: &FleetDefaults) -> Result<Plan, Vec<Question>> {
    let mut questions = Vec::new();
    for report in reports {
        if !report.reachable {
            questions.push(Question {
                host: report.name.clone(),
                problem: report
                    .problem
                    .clone()
                    .unwrap_or_else(|| "it did not answer".into()),
            });
        } else if report.docker_supported != Some(true) {
            questions.push(Question {
                host: report.name.clone(),
                problem: format!(
                    "Docker {} is older than {} or was not found",
                    report.docker_version.as_deref().unwrap_or("(none)"),
                    defaults.min_docker_major
                ),
            });
        }
    }
    if !questions.is_empty() {
        return Err(questions);
    }

    let managers: Vec<&str> = reports
        .iter()
        .filter(|r| r.swarm == Some(SwarmRole::Manager))
        .map(|r| r.name.as_str())
        .collect();
    if managers.len() > 1 {
        return Err(vec![Question {
            host: managers.join(", "),
            problem: "more than one host is already a Swarm manager, so which one is the fleet's"
                .into(),
        }]);
    }
    let Some(manager) = managers
        .first()
        .copied()
        .or_else(|| reports.first().map(|r| r.name.as_str()))
    else {
        return Err(vec![Question {
            host: String::new(),
            problem: "no hosts were given".into(),
        }]);
    };

    let mut steps = vec![step(
        format!("bootstrap:{manager}"),
        manager,
        "start the coordinator and the TLS registry in containers, with a private CA and a token file".into(),
    )];
    for report in reports {
        let name = &report.name;
        steps.push(step(
            format!("trust:{name}"),
            name,
            "make the Docker daemon trust the registry CA".into(),
        ));
    }
    for report in reports {
        let name = &report.name;
        steps.push(step(
            format!("join:{name}"),
            name,
            format!("join the swarm as a worker, add its guard service, label it after a proof passenger ({} reserved)", {
                let reserve = defaults.reserve_for(name);
                format!("{} CPU, {}", reserve.cpus, reserve.memory)
            }),
        ));
    }

    let candidates: Vec<(HostSpec, HostReport)> = reports
        .iter()
        .map(|r| {
            (
                HostSpec {
                    name: r.name.clone(),
                    ssh: None,
                    address: None,
                },
                r.clone(),
            )
        })
        .collect();
    for (alias, image) in &defaults.images {
        match choose_builder(&candidates, &defaults.benchmark_hosts, image.build_on) {
            Some((builder, _)) => steps.push(step(
                format!("image:{alias}"),
                &builder.name,
                format!(
                    "build {alias} natively on {} ({}), push it and approve it by digest",
                    builder.name,
                    image.build_on.as_str()
                ),
            )),
            None => questions.push(Question {
                host: String::new(),
                problem: format!(
                    "no host of architecture {} to build the image {alias}",
                    image.build_on.as_str()
                ),
            }),
        }
    }
    if !questions.is_empty() {
        return Err(questions);
    }

    for report in reports {
        if defaults.pauses_during_benchmark(&report.name) {
            steps.push(step(
                format!("hook:{}", report.name),
                &report.name,
                "install the hook the benchmark queue calls to pause this bus while a benchmark runs".into(),
            ));
        }
    }
    steps.push(step(
        format!("connect:{manager}"),
        manager,
        "write the client config and the switchboard rules, run doctor and one throw-away passenger per bus".into(),
    ));
    Ok(Plan {
        manager: manager.to_owned(),
        steps,
    })
}

pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut clean = text.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        clean = clean.replace(secret.as_str(), "<secret>");
    }
    while let Some(at) = clean.find(TOKEN_PREFIX) {
        let end = clean[at..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .map_or(clean.len(), |n| at + n);
        clean.replace_range(at..end, "<secret>");
    }
    clean
}

fn finished(state: &Path, plan: &Plan) -> Vec<String> {
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    let Some(saved) = std::fs::read_to_string(state)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let same: Vec<&str> = saved["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if same != ids {
        return Vec::new();
    }
    saved["done"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn save(state: &Path, plan: &Plan, done: &[String]) {
    let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
    if let Some(dir) = state.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(state, json!({ "steps": ids, "done": done }).to_string());
}

pub async fn apply(plan: &Plan, state: &Path, executor: &dyn Executor) -> Result<Applied, Stopped> {
    let before = finished(state, plan);
    let secrets = executor.secrets();
    let mut done = Vec::new();
    let mut skipped = Vec::new();
    for planned in &plan.steps {
        if before.contains(&planned.id) {
            skipped.push(planned.id.clone());
            done.push(planned.id.clone());
            continue;
        }
        if let Err(why) = executor.execute(planned).await {
            save(state, plan, &done);
            return Err(Stopped {
                step: planned.id.clone(),
                why: scrub(&why, &secrets),
                done,
            });
        }
        done.push(planned.id.clone());
        save(state, plan, &done);
    }
    Ok(Applied { done, skipped })
}

pub struct FleetSetup {
    pub defaults: FleetDefaults,
    pub executor: Arc<dyn Executor>,
    pub check: Arc<dyn Check>,
    pub state: PathBuf,
    pub files: Files,
    pub client: ClientSetup,
}

fn asked(questions: &[Question]) -> Value {
    json!({
        "ready": false,
        "questions": questions.iter().map(|q| json!({ "host": q.host, "problem": q.problem })).collect::<Vec<_>>(),
    })
}

#[async_trait]
impl busfactory_mcp::Setup for FleetSetup {
    fn plan(&self, reports: &[HostReport]) -> Value {
        match plan(reports, &self.defaults) {
            Ok(plan) => json!({
                "ready": true,
                "manager": plan.manager,
                "steps": plan.steps.iter().map(|s| json!({ "id": s.id, "host": s.host, "summary": s.summary })).collect::<Vec<_>>(),
            }),
            Err(questions) => asked(&questions),
        }
    }

    async fn apply(&self, reports: &[HostReport]) -> Value {
        let plan = match plan(reports, &self.defaults) {
            Ok(plan) => plan,
            Err(questions) => return asked(&questions),
        };
        match apply(&plan, &self.state, self.executor.as_ref()).await {
            Ok(applied) => {
                json!({ "applied": true, "done": applied.done, "skipped": applied.skipped })
            }
            Err(stopped) => {
                json!({ "applied": false, "stopped_at": stopped.step, "why": stopped.why, "done": stopped.done })
            }
        }
    }

    async fn verify(&self) -> Value {
        let rows = |rows: &[crate::connect::Row]| {
            rows.iter()
                .map(|r| json!({ "bus": r.bus, "arch": r.arch.as_str(), "ran": r.ran, "detail": r.detail }))
                .collect::<Vec<_>>()
        };
        match crate::connect::apply(
            &self.files,
            &self.defaults,
            &self.client,
            self.check.as_ref(),
        )
        .await
        {
            Ok(done) => json!({ "ok": true, "rows": rows(&done) }),
            Err(failure) => json!({
                "ok": false,
                "why": scrub(&failure.why, &self.executor.secrets()),
                "rolled_back": failure.rolled_back,
                "rows": rows(&failure.rows),
            }),
        }
    }
}
