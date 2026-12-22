use std::io::Write;
use std::path::Path;

use busfactory_devq_core::config::{discover, DevqConfig};
use busfactory_devq_core::outcome::exit;
use serde::{Deserialize, Serialize};

pub const CONTAINER: &str = "devq-coordinator";
const INTENT_FILE: &str = "restart-intent.json";
const LOG_FILE: &str = "restarts.log";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    pub who: String,
    pub reason: String,
    pub at_ms: u64,
}

pub fn write_intent(state_dir: &Path, intent: &Intent) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(state_dir.join(INTENT_FILE), serde_json::to_vec(intent).map_err(std::io::Error::other)?)
}

pub fn start_record(state_dir: &Path, now_ms: u64) -> String {
    let path = state_dir.join(INTENT_FILE);
    let intent = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<Intent>(&bytes).ok());
    let _ = std::fs::remove_file(&path);
    let said = match intent {
        Some(i) => format!("coordinator started: restarted by {} at {}: {}", i.who, i.at_ms, i.reason),
        None => "coordinator started: restarted from outside devq".to_owned(),
    };
    let line = format!("{now_ms} {said}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state_dir.join(LOG_FILE))
        .and_then(|mut log| log.write_all(line.as_bytes()));
    said
}

pub fn reload(config: Option<&Path>) -> u8 {
    if let Err(e) = DevqConfig::load(discover(config).as_deref()) {
        eprintln!("devq: {}", e.message);
        return exit::VALIDATION;
    }
    match std::process::Command::new("docker").args(["kill", "--signal=HUP", CONTAINER]).status() {
        Ok(status) if status.success() => {
            println!("asked {CONTAINER} to reload its config; the changed keys are in its log");
            0
        }
        Ok(status) => {
            eprintln!("devq: docker kill exited with {status}");
            exit::TRANSPORT
        }
        Err(e) => {
            eprintln!("devq: cannot run docker: {e}");
            exit::TRANSPORT
        }
    }
}

pub fn restart(config: Option<&Path>, reason: &str) -> u8 {
    let loaded = match DevqConfig::load(discover(config).as_deref()) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("devq: {}", e.message);
            return exit::VALIDATION;
        }
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    let intent = Intent {
        who: std::env::var("USER").unwrap_or_else(|_| "unknown".into()),
        reason: reason.to_owned(),
        at_ms: now_ms,
    };
    let state_dir = loaded.server.state_dir.display().to_string();
    let written = std::process::Command::new("docker")
        .args(["exec", "-i", CONTAINER, "sh", "-c", &format!("umask 077; cat > '{state_dir}/{INTENT_FILE}'")])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            child.stdin.take().map(|mut stdin| stdin.write_all(&serde_json::to_vec(&intent).unwrap_or_default())).transpose()?;
            child.wait()
        });
    if !written.is_ok_and(|status| status.success()) {
        eprintln!("devq: could not leave the reason in {state_dir} of {CONTAINER}, so I did not restart it");
        return exit::TRANSPORT;
    }
    match std::process::Command::new("docker").args(["restart", CONTAINER]).status() {
        Ok(status) if status.success() => 0,
        _ => {
            eprintln!("devq: docker restart {CONTAINER} failed");
            exit::TRANSPORT
        }
    }
}
