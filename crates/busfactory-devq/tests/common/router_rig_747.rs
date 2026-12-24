#![allow(dead_code)]

use std::sync::Arc;

use busfactory_devq::auth::Principal;
use busfactory_devq::coordinator::Coordinator;
use busfactory_devq_core::backend::service_name;
use busfactory_devq_core::clock::FakeClock;
use busfactory_devq_core::config::{DevqConfig, Image, JobSpec};
use busfactory_devq_core::fake::FakeBackend;
use busfactory_devq_core::{
    Arch, Availability, JobId, JobRequest, JobState, Platform, ResourceRequest, WorkerInfo,
};
use serde_json::Value;

const GIB: u64 = 1 << 30;

pub fn size(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib * GIB,
    }
}

pub fn alice() -> Principal {
    Principal {
        name: "alice".into(),
        operator: false,
    }
}

pub fn worker(id: &str, arch: Arch, total: ResourceRequest) -> WorkerInfo {
    WorkerInfo {
        id: id.into(),
        hostname: id.into(),
        platform: Platform { arch },
        eligible: true,
        availability: Availability::Ready,
        total,
        reserved: None,
        observed_at_ms: 0,
        ineligible_reasons: Vec::new(),
        labels: Vec::new(),
        exclusive: Vec::new(),
        hardware: None,
        engine: None,
        declared: None,
        gpus: Default::default(),
        load: None,
        held_back: None,
        guard: None,
        hosts_coordinator: false,
        host: None,
        availability_reason: None,
        disk: None,
    }
}

pub struct Pool {
    pub dir: tempfile::TempDir,
    pub clock: Arc<FakeClock>,
    pub backend: Arc<FakeBackend>,
    pub config: DevqConfig,
    pub coordinator: Arc<Coordinator>,
}

pub fn pool(table: &str) -> Pool {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DevqConfig::parse(&format!("[pool]\n{table}")).unwrap();
    config.server.state_dir = dir.path().join("state");
    for (alias, arch) in [("rust", Arch::Amd64), ("rust-arm64", Arch::Arm64)] {
        config.images.insert(
            alias.into(),
            Image {
                reference: format!("registry.local/devq-rust@sha256:{}", "a".repeat(64)),
                platform: Platform { arch },
                toolchains: Vec::new(),
            },
        );
    }
    let coordinator =
        Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
    Pool {
        dir,
        clock,
        backend,
        config,
        coordinator,
    }
}

impl Pool {
    pub fn node(&self, id: &str, arch: Arch, total: ResourceRequest) {
        self.backend.add_worker_info(worker(id, arch, total));
    }

    pub fn only(&self, ids: &[&str]) {
        for id in ["amd", "arm", "warm", "cold", "mars", "macbook"] {
            if !ids.contains(&id) {
                self.backend.remove_worker(id);
            }
        }
    }

    pub fn reopen(self) -> Pool {
        let Pool {
            dir,
            clock,
            backend,
            config,
            coordinator,
        } = self;
        drop(coordinator);
        let coordinator =
            Coordinator::open(config.clone(), None, backend.clone(), clock.clone()).unwrap();
        Pool {
            dir,
            clock,
            backend,
            config,
            coordinator,
        }
    }

    pub fn spec(&self, key: &str, cpus: u64, class: &str, cache: Option<&str>) -> JobSpec {
        JobSpec {
            argv: vec!["cargo".into(), "test".into()],
            cpu: Some(cpus.to_string()),
            memory: Some(format!("{cpus}GiB")),
            image: Some("rust".into()),
            idempotency_key: Some(key.into()),
            class: Some(class.into()),
            cache_key: cache.map(Into::into),
            ..JobSpec::default()
        }
    }

    pub fn portable(&self, key: &str, cpus: u64, class: &str) -> JobId {
        let request = self
            .config
            .any_arch(self.spec(key, cpus, class, None))
            .unwrap();
        self.send(&request)
    }

    pub fn keyed(&self, key: &str, class: &str, cache: &str) -> JobId {
        let request = self
            .config
            .any_arch(self.spec(key, 1, class, Some(cache)))
            .unwrap();
        self.send(&request)
    }

    pub fn pinned(&self, key: &str, cpus: u64, image: &str) -> JobId {
        let mut spec = self.spec(key, cpus, "pinned", None);
        spec.image = Some(image.into());
        let request = self.config.request(spec).unwrap();
        self.send(&request)
    }

    pub fn send(&self, request: &JobRequest) -> JobId {
        self.coordinator.submit(&alice(), request).unwrap().job_id
    }

    pub async fn tick(&self) {
        for _ in 0..3 {
            self.coordinator.reconcile().await.unwrap();
        }
    }

    pub fn status(&self, job: JobId) -> busfactory_devq_core::JobStatus {
        self.coordinator.status(&alice(), job).unwrap()
    }

    pub fn on(&self, job: JobId) -> Option<String> {
        self.status(job).attempt.worker_id
    }

    pub fn end(&self, job: JobId) {
        self.backend.finish(&service_name("local", job, 1), 0);
    }

    pub async fn run_for(&self, key: &str, class: &str, seconds: u64) -> JobId {
        let job = self.portable(key, 1, class);
        self.tick().await;
        self.clock.advance(seconds * 1000);
        self.end(job);
        self.tick().await;
        assert_eq!(self.status(job).state, JobState::Succeeded, "{key}");
        job
    }

    pub async fn queue(&self) -> Value {
        serde_json::to_value(self.coordinator.queue().await.unwrap()).unwrap()
    }

    pub fn differences(&self) -> Vec<busfactory_devq::audit::Entry> {
        self.coordinator
            .audit_since(0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "router_differs")
            .collect()
    }

    pub fn seed_holder(&self, key: &str, node: &str) {
        let db = rusqlite::Connection::open(self.config.server.state_dir.join("journal.sqlite"))
            .unwrap();
        db.execute(
            "INSERT INTO cache_keys (principal, platform, key, created_ms, last_used_ms)
             VALUES ('alice', 'amd64', ?1, 1, 1)",
            [key],
        )
        .unwrap();
        db.execute(
            "INSERT INTO cache_key_nodes (principal, platform, key, node, volume, updated_ms)
             VALUES ('alice', 'amd64', ?1, ?2, 'volume', 1)",
            [key, node],
        )
        .unwrap();
    }

    pub fn mark_runs(&self, job: JobId, start: &str) {
        let db = rusqlite::Connection::open(self.config.server.state_dir.join("journal.sqlite"))
            .unwrap();
        let report = serde_json::json!({
            "job_id": job.to_string(),
            "attempt_id": self.status(job).attempt.id.to_string(),
            "termination": "exited",
            "command_exit_code": 0,
            "signal": null,
            "started_at_ms": 1,
            "finished_at_ms": 2,
            "last_log_seq": 0,
            "logs_truncated": false,
            "artifacts": [],
            "missing_artifacts": [],
            "keep": { "start": start, "generation": 1, "bytes": 0 },
        });
        db.execute(
            "UPDATE attempts SET report = ?1 WHERE id = ?2",
            rusqlite::params![report.to_string(), self.status(job).attempt.id.to_string()],
        )
        .unwrap();
    }
}
