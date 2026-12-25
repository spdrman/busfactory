use busfactory_depot_core::probe::{Daemon, HostSpec, Runtime};
use busfactory_depot_core::{DepotError, ErrorCode};

use crate::bootstrap::{Secret, Step};

pub struct Bus {
    pub host: HostSpec,
    pub daemon: Daemon,
    pub runtime: Runtime,
}

pub struct Trust {
    pub registry: String,
    pub ca_pem: String,
    pub verify_ref: String,
}

fn refused(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidArgument, message)
}

fn registry_ok(registry: &str) -> bool {
    registry.split_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && !host.starts_with('-')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            && !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
    })
}

pub(crate) fn pinned_ok(registry: &str, reference: &str) -> bool {
    let Some(rest) = reference
        .strip_prefix(registry)
        .and_then(|r| r.strip_prefix('/'))
    else {
        return false;
    };
    let Some((repository, digest)) = rest.split_once("@sha256:") else {
        return false;
    };
    !repository.is_empty()
        && repository
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && digest.len() == 64
        && digest.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn plan(trust: &Trust, bus: &Bus) -> Result<Vec<Step>, DepotError> {
    if !registry_ok(&trust.registry) {
        return Err(refused(format!(
            "registry {:.40} is not host:port",
            trust.registry
        )));
    }
    if !pinned_ok(&trust.registry, &trust.verify_ref) {
        return Err(refused(format!(
            "{:.80} is not an image of {} pinned by sha256 digest",
            trust.verify_ref, trust.registry
        )));
    }
    let registry = &trust.registry;
    let rootless = bus.daemon == Daemon::Rootless;
    let install = match (bus.runtime, rootless) {
        (Runtime::DockerDesktop, _) => format!(
            "sh -c 'umask 022; mkdir -p \"$HOME/.docker/certs.d/{registry}\" && cat > \"$HOME/.docker/certs.d/{registry}/ca.crt\"'"
        ),
        (Runtime::Colima, _) => format!(
            "colima ssh -- sudo sh -c 'mkdir -p /etc/docker/certs.d/{registry} && cat > /etc/docker/certs.d/{registry}/ca.crt'"
        ),
        (Runtime::Native, true) => format!(
            "docker run --rm -i -v \"$HOME/.config/docker\":/c alpine sh -c 'umask 022; mkdir -p /c/certs.d/{registry}; cat > /c/certs.d/{registry}/ca.crt'"
        ),
        (Runtime::Native, false) => format!(
            "docker run --rm -i -v /etc/docker/certs.d:/c alpine sh -c 'umask 022; mkdir -p /c/{registry}; cat > /c/{registry}/ca.crt'"
        ),
    };
    Ok(vec![
        Step {
            name: "daemon".into(),
            command: "docker info --format '{{range .SecurityOptions}}{{if eq . \"name=rootless\"}}rootless{{end}}{{end}}'".into(),
            input: None,
            expect: Some(if rootless { "rootless" } else { "" }.into()),
        },
        Step {
            name: "ca.crt".into(),
            command: install,
            input: Some(Secret(trust.ca_pem.clone())),
            expect: None,
        },
        Step {
            name: "pull".into(),
            command: format!("docker pull -q {}", trust.verify_ref),
            input: None,
            expect: None,
        },
    ])
}
