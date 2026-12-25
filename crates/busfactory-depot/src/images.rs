use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::probe::{HostReport, HostShell, HostSpec};
use busfactory_depot_core::{Arch, DepotError, ErrorCode};

use crate::bootstrap::{word, StepFailure};
use crate::join::plain;
use crate::trust::pinned_ok;

pub struct BuildTarget {
    pub alias: String,
    pub arch: Arch,
    pub dockerfile: String,
    pub repository: String,
    pub tag: String,
    pub base: Option<String>,
    pub builder: HostSpec,
    pub benchmark_host: bool,
}

pub struct BuildRequest {
    pub root: String,
    pub registry: String,
    pub queue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub alias: String,
    pub arch: Arch,
    pub reference: String,
}

fn arch_name(arch: Arch) -> &'static str {
    match arch {
        Arch::Amd64 => "amd64",
        Arch::Arm64 => "arm64",
    }
}

pub fn choose_builder(
    candidates: &[(HostSpec, HostReport)],
    benchmark_hosts: &[String],
    arch: Arch,
) -> Option<(HostSpec, bool)> {
    let mut fit: Vec<(HostSpec, bool)> = candidates
        .iter()
        .filter(|(_, r)| r.reachable && r.docker_supported == Some(true) && r.arch == Some(arch))
        .map(|(spec, _)| (spec.clone(), benchmark_hosts.contains(&spec.name)))
        .collect();
    fit.sort_by_key(|(_, benchmark)| *benchmark);
    fit.into_iter().next()
}

pub async fn build_and_push(
    shell: &dyn HostShell,
    request: &BuildRequest,
    target: &BuildTarget,
) -> Result<Built, StepFailure> {
    let local = HostSpec {
        name: "local".into(),
        ssh: None,
        address: None,
    };
    let mut done: Vec<String> = Vec::new();
    let failure = |step: &str, done: &[String], why: String| StepFailure {
        step: step.to_owned(),
        done: done.to_vec(),
        why,
    };
    let ssh = target.builder.ssh.as_deref().unwrap_or("local");
    for (field, value, extra) in [
        ("registry", request.registry.as_str(), ":"),
        ("repository", target.repository.as_str(), "/"),
        ("tag", target.tag.as_str(), ""),
        ("ssh target", ssh, "@:"),
    ] {
        plain(field, value, extra).map_err(|why| failure("input", &done, why))?;
    }
    let tag = format!("{}/{}:{}", request.registry, target.repository, target.tag);
    let docker = match &target.builder.ssh {
        Some(ssh) => format!("docker --host ssh://{ssh}"),
        None => "docker".to_owned(),
    };
    let base = target
        .base
        .as_deref()
        .map(|b| format!(" --build-arg BASE={}", word(b)))
        .unwrap_or_default();
    let mut build = format!(
        "cd {} && {docker} build -f {} -t {tag}{base} .",
        word(&request.root),
        word(&target.dockerfile)
    );
    if target.benchmark_host {
        let Some(queue) = &request.queue else {
            return Err(failure(
                "build",
                &done,
                format!(
                    "{} is a benchmark host: a build there goes through the benchmark queue, and none was given",
                    target.builder.name
                ),
            ));
        };
        build = format!("{queue} sh -c '{}'", build.replace('\'', "'\\''"));
    }
    let arch = arch_name(target.arch);
    let steps = [
        ("build", build, None),
        (
            "arch",
            format!("{docker} image inspect --format '{{{{.Architecture}}}}' {tag}"),
            Some(arch),
        ),
        ("push", format!("{docker} push {tag}"), None),
        (
            "digest",
            format!("{docker} image inspect --format '{{{{index .RepoDigests 0}}}}' {tag}"),
            None,
        ),
    ];
    let mut reference = String::new();
    for (name, command, expect) in steps {
        let out = shell
            .run(&local, &command)
            .await
            .map_err(|why| failure(name, &done, why))?;
        if let Some(want) = expect {
            if out.trim() != want {
                return Err(failure(
                    name,
                    &done,
                    format!("the image is {:.40}, not {want}", out.trim()),
                ));
            }
        }
        if name == "digest" {
            reference = out.trim().to_owned();
            if !pinned_ok(&request.registry, &reference) {
                return Err(failure(
                    name,
                    &done,
                    format!(
                        "{reference:.80} is not pinned by digest in {}",
                        request.registry
                    ),
                ));
            }
        }
        done.push(name.to_owned());
    }
    Ok(Built {
        alias: target.alias.clone(),
        arch: target.arch,
        reference,
    })
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

pub fn with_images(config: &str, built: &[Built]) -> Result<String, DepotError> {
    let mut table: toml::Table = config
        .parse()
        .map_err(|e| invalid(format!("coordinator config: {e}")))?;
    let starter = DepotConfig::default();
    for image in built {
        let Some((_, digest)) = image.reference.split_once("@sha256:") else {
            return Err(invalid(format!(
                "{:.80} is not pinned by digest",
                image.reference
            )));
        };
        if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(invalid(format!(
                "{:.80} is not pinned by digest",
                image.reference
            )));
        }
        let arch = arch_name(image.arch);
        let mut platform = toml::Table::new();
        platform.insert("arch".into(), arch.into());
        let mut entry = toml::Table::new();
        entry.insert("reference".into(), image.reference.clone().into());
        entry.insert("platform".into(), platform.into());
        section(&mut table, "images").insert(image.alias.clone(), entry.into());
        let profiles: &[&str] = if image.alias.starts_with("rust-") {
            &["unit-test", "build"]
        } else if image.alias.starts_with("playwright-") {
            &["e2e"]
        } else {
            &[]
        };
        for name in profiles {
            let profile = starter.profile(name)?;
            let mut entry = toml::Table::new();
            entry.insert("cpu".into(), profile.cpu.into());
            entry.insert("memory".into(), profile.memory.into());
            entry.insert(
                "execution_timeout_seconds".into(),
                (profile.execution_timeout_seconds as i64).into(),
            );
            entry.insert("image".into(), image.alias.clone().into());
            section(&mut table, "profiles").insert(format!("{name}-{arch}"), entry.into());
        }
    }
    let out = toml::to_string_pretty(&table).map_err(|e| invalid(e.to_string()))?;
    DepotConfig::parse(&out)?;
    Ok(out)
}

fn section<'a>(table: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let entry = table
        .entry(key)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !entry.is_table() {
        *entry = toml::Value::Table(toml::Table::new());
    }
    match entry {
        toml::Value::Table(t) => t,
        _ => unreachable!(),
    }
}
