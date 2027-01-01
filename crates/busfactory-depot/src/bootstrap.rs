use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use busfactory_depot_core::probe::{HostShell, HostSpec};
use busfactory_depot_core::{DepotError, ErrorCode};
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use serde_json::json;

pub(crate) const API_PORT: u16 = 8787;
const REGISTRY_PORT: u16 = 5000;

pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<secret>")
    }
}

#[derive(Debug)]
pub struct Step {
    pub name: String,
    pub command: String,
    pub input: Option<Secret>,
    pub expect: Option<String>,
}

#[derive(Debug)]
pub struct Material {
    pub ca_cert: String,
    pub server_cert: String,
    pub server_key: Secret,
    pub token: Secret,
    pub guard_token: Secret,
}

pub struct Bootstrap {
    pub manager: HostSpec,
    pub name: String,
    pub address: String,
    pub scratch: String,
    pub fleet: String,
    pub coordinator_image: String,
    pub registry_image: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StepFailure {
    pub step: String,
    pub done: Vec<String>,
    pub why: String,
}

fn failed(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

fn today() -> (i32, u8, u8) {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64
        - 1;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (yoe + era * 400) as i32 + i32::from(month <= 2);
    (year, month, day.min(28))
}

fn valid_for(params: &mut CertificateParams, years: i32) {
    let (year, month, day) = today();
    params.not_before = date_time_ymd(year, month, day);
    params.not_after = date_time_ymd(year + years, month, day);
}

fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "depot fleet CA");
    params.distinguished_name = name;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    valid_for(&mut params, 10);
    params
}

fn read(path: &Path) -> Result<Option<String>, DepotError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(format!("cannot read {}: {e}", path.display()))),
    }
}

fn write_new(path: &Path, text: &str, secret: bool) -> Result<(), DepotError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if secret { 0o600 } else { 0o644 });
    options
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| failed(format!("cannot write {}: {e}", path.display())))
}

fn keypair(dir: &Path, file: &str) -> Result<(KeyPair, bool), DepotError> {
    let path = dir.join(file);
    match read(&path)? {
        Some(pem) => KeyPair::from_pem(&pem)
            .map(|k| (k, false))
            .map_err(|e| failed(format!("{}: {e}", path.display()))),
        None => {
            let key = KeyPair::generate().map_err(|e| failed(e.to_string()))?;
            write_new(&path, &key.serialize_pem(), true)?;
            Ok((key, true))
        }
    }
}

impl Material {
    pub fn ensure(dir: &Path, name: &str, address: &str) -> Result<Self, DepotError> {
        std::fs::create_dir_all(dir)
            .map_err(|e| failed(format!("cannot create {}: {e}", dir.display())))?;
        let (ca_key, _) = keypair(dir, "ca.key")?;
        let ca = ca_params()
            .self_signed(&ca_key)
            .map_err(|e| failed(e.to_string()))?;
        let ca_cert = match read(&dir.join("ca.crt"))? {
            Some(pem) => pem,
            None => {
                write_new(&dir.join("ca.crt"), &ca.pem(), false)?;
                ca.pem()
            }
        };
        let (server_key, fresh) = keypair(dir, "server.key")?;
        let server_cert = match read(&dir.join("server.crt"))?.filter(|_| !fresh) {
            Some(pem) => pem,
            None => {
                let mut names = vec![name.to_owned()];
                if address != name {
                    names.push(address.to_owned());
                }
                let mut params =
                    CertificateParams::new(names).map_err(|e| failed(e.to_string()))?;
                params.is_ca = IsCa::ExplicitNoCa;
                params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
                valid_for(&mut params, 2);
                let cert = params
                    .signed_by(&server_key, &ca, &ca_key)
                    .map_err(|e| failed(e.to_string()))?;
                let _ = std::fs::remove_file(dir.join("server.crt"));
                write_new(&dir.join("server.crt"), &cert.pem(), false)?;
                cert.pem()
            }
        };
        let token = match read(&dir.join("token"))? {
            Some(text) => text.trim().to_owned(),
            None => {
                let token: String = rand::random::<[u8; 32]>()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                write_new(&dir.join("token"), &token, true)?;
                token
            }
        };
        let guard_token = match read(&dir.join("guard-token"))? {
            Some(text) => text.trim().to_owned(),
            None => {
                let token: String = rand::random::<[u8; 32]>()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                write_new(&dir.join("guard-token"), &token, true)?;
                token
            }
        };
        Ok(Self {
            guard_token: Secret(guard_token),
            ca_cert,
            server_cert,
            server_key: Secret(server_key.serialize_pem()),
            token: Secret(token),
        })
    }

    pub fn tokens_json(&self, principal: &str) -> Secret {
        Secret(
            json!({ "tokens": [
                { "principal": principal, "token": self.token.0, "operator": true },
                { "principal": "guard", "token": self.guard_token.0, "load_only": true }
            ] })
            .to_string(),
        )
    }
}

pub(crate) fn word(text: &str) -> String {
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./:@=-".contains(c))
    {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

pub fn plan(b: &Bootstrap, m: &Material) -> Vec<Step> {
    let scratch = word(&b.scratch);
    let step = |name: &str, command: String, input: Option<Secret>, expect: Option<&str>| Step {
        name: name.to_owned(),
        command,
        input,
        expect: expect.map(str::to_owned),
    };
    let write = |name: &str, path: &str, input: &str| {
        step(
            name,
            format!("docker run --rm -i -v {scratch}:/d alpine sh -c 'umask 077; cat > /d/{path}'"),
            Some(Secret(input.to_owned())),
            None,
        )
    };
    let config = format!(
        "[fleet]\nname = {fleet:?}\n\n[server]\nlisten = \"0.0.0.0:{API_PORT}\"\nstate_dir = \"/depot/state\"\ntls_cert = \"/depot/tls/server.crt\"\ntls_key = \"/depot/tls/server.key\"\ntokens_file = \"/depot/tokens.json\"\nbus_url = \"https://{name}:{API_PORT}\"\nbus_ca = \"/depot/tls/ca.crt\"\n\n[buses.{name}]\nrole = \"control\"\n",
        fleet = b.fleet,
        name = b.name,
    );
    vec![
        step(
            "manager",
            "docker info --format '{{.Swarm.ControlAvailable}}'".into(),
            None,
            Some("true"),
        ),
        step(
            "directories",
            format!("docker run --rm -v {scratch}:/d alpine sh -c 'umask 077; mkdir -p /d/tls /d/state'"),
            None,
            None,
        ),
        write("ca.crt", "tls/ca.crt", &m.ca_cert),
        write("server.crt", "tls/server.crt", &m.server_cert),
        write("server.key", "tls/server.key", &m.server_key.0),
        write("tokens.json", "tokens.json", &m.tokens_json("ops").0),
        write("guard.token", "state/guard.token", &m.guard_token.0),
        write("config.toml", "config.toml", &config),
        step(
            "registry",
            format!(
                "docker rm -f depot-registry; docker run -d --name depot-registry --restart unless-stopped -p {REGISTRY_PORT}:{REGISTRY_PORT} -v depot-registry:/var/lib/registry -v {scratch}/tls:/certs:ro -e REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt -e REGISTRY_HTTP_TLS_KEY=/certs/server.key -e REGISTRY_STORAGE_DELETE_ENABLED=true {}",
                word(&b.registry_image)
            ),
            None,
            None,
        ),
        step(
            "coordinator",
            format!(
                "docker rm -f depot-coordinator; docker run -d --name depot-coordinator --restart unless-stopped -p {API_PORT}:{API_PORT} -v /var/run/docker.sock:/var/run/docker.sock -v {scratch}:/depot -e DEPOT_CONFIG=/depot/config.toml {} busfactory depot serve",
                word(&b.coordinator_image)
            ),
            None,
            None,
        ),
        step(
            "registry running",
            "docker inspect -f '{{.State.Running}}' depot-registry".into(),
            None,
            Some("true"),
        ),
        step(
            "coordinator running",
            "docker inspect -f '{{.State.Running}}' depot-coordinator".into(),
            None,
            Some("true"),
        ),
    ]
}

pub async fn apply(
    shell: &dyn HostShell,
    host: &HostSpec,
    steps: &[Step],
) -> Result<Vec<String>, StepFailure> {
    let mut done = Vec::new();
    for step in steps {
        let answer = match &step.input {
            Some(input) => shell.run_with_input(host, &step.command, &input.0).await,
            None => shell.run(host, &step.command).await,
        };
        let why = match (&answer, &step.expect) {
            (Err(why), _) => Some(why.clone()),
            (Ok(out), Some(want)) if out.trim() != want => {
                Some(format!("expected {want}, got {:.80}", out.trim()))
            }
            _ => None,
        };
        if let Some(why) = why {
            return Err(StepFailure {
                step: step.name.clone(),
                done,
                why,
            });
        }
        done.push(step.name.clone());
    }
    Ok(done)
}
