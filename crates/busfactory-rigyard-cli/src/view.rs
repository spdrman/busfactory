use serde::Serialize;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct JobView {
    pub job_id: String,
    pub state: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub refusals: Vec<String>,
    pub project: String,
    pub principal: String,
    pub client: Option<String>,
    pub command: Vec<String>,
    pub cwd: String,
    pub priority: String,
    pub cpus: String,
    pub memory: String,
    pub attempts: u32,
    pub host: Option<String>,
    pub reservation: Option<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub detail: Option<String>,
    pub protection: Option<String>,
    pub why_not_hard: Vec<String>,
    pub cancel_requested: bool,
    pub retry_of: Option<String>,
    pub submitted_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ReservationRow {
    pub job_id: String,
    pub project: String,
    pub cpus: String,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HostRow {
    pub host_id: String,
    pub aliases: Vec<String>,
    pub cpus_total: String,
    pub cpus_free: String,
    pub memory_total: String,
    pub memory_free: String,
    pub slots_in_use: u32,
    pub slots_limit: u32,
    pub blocked_code: Option<String>,
    pub blocked: Option<String>,
    pub reservations: Vec<ReservationRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Counts {
    pub queued: u32,
    pub running: u32,
    pub held: u32,
    pub settled: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Overview {
    pub tick: u64,
    pub counts: Counts,
    pub jobs: Vec<JobView>,
    pub hosts: Vec<HostRow>,
}
