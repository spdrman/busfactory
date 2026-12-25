use std::path::Path;
use std::time::{Duration, Instant};

use busfactory_control::Link;
use busfactory_depot_core::api::SubmitResponse;
use busfactory_depot_core::outcome::exit;
use busfactory_mcp::SessionLink;
use serde::Serialize;
use serde_json::{json, Value};

use crate::cli::{PassengerArgs, RegisterMode};

const CLIENT: &str = "busfactory-depot";

pub struct Pending {
    link: Option<Link>,
    mode: Option<RegisterMode>,
    submitter: String,
    profile: String,
    argv: Vec<String>,
}

fn exit_for(why: &str) -> u8 {
    if why.starts_with("no live ") || why.contains("live sessions, so the server will not guess") {
        exit::NO_SESSION
    } else if why.starts_with("refused: another client")
        || why.starts_with("refused: a client named")
        || why.contains("clients are connected, the most this session takes")
    {
        exit::SESSION_BUSY
    } else {
        exit::SESSION_REFUSED
    }
}

pub fn before(passenger: &PassengerArgs, sessions: &Path) -> Result<Pending, u8> {
    let mut pending = Pending {
        link: None,
        mode: passenger.register,
        submitter: passenger
            .driver
            .clone()
            .or_else(|| std::env::var("BUSFACTORY_CLIENT_NAME").ok())
            .unwrap_or_else(|| CLIENT.into()),
        profile: passenger
            .profile
            .clone()
            .unwrap_or_else(|| "default".into()),
        argv: passenger.argv.clone(),
    };
    let Some(mode) = passenger.register else {
        return Ok(pending);
    };
    let probe = Link::new(sessions.to_owned(), passenger.session.clone());
    let reached = probe
        .target()
        .and_then(|_| probe.call(CLIENT, json!({"op": "transcript", "limit": 1})));
    drop(probe);
    match (reached, mode) {
        (Ok(_), _) => {
            pending.link = Some(Link::new(sessions.to_owned(), passenger.session.clone()))
        }
        (Err(why), RegisterMode::Optional) => {
            eprintln!("depot: the session was not told: {why}");
        }
        (Err(why), RegisterMode::Required) => {
            eprintln!("depot: not submitting, the session cannot be told: {why}");
            return Err(exit_for(&why));
        }
    }
    Ok(pending)
}

impl Pending {
    pub fn after(self, reply: &SubmitResponse, workspace: &str) -> Result<bool, u8> {
        let Some(link) = self.link else {
            return Ok(false);
        };
        let request = json!({
            "op": "depot_register",
            "ticket": reply.ticket_id.to_string(),
            "trip": reply.trip_id.to_string(),
            "submitter": self.submitter,
            "profile": self.profile,
            "argv": self.argv,
            "workspace": workspace,
        });
        let own_check_gone_by = Instant::now() + Duration::from_secs(2);
        let told = loop {
            match link.call(CLIENT, request.clone()) {
                Err(why)
                    if why.starts_with("refused: a client named")
                        && Instant::now() < own_check_gone_by =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                told => break told,
            }
        };
        match (told, self.mode) {
            (Ok(_), _) => Ok(true),
            (Err(why), Some(RegisterMode::Optional)) => {
                eprintln!(
                    "depot: the session was not told about passenger {}: {why}",
                    reply.ticket_id
                );
                Ok(false)
            }
            (Err(why), _) => {
                eprintln!(
                    "depot: passenger {} is submitted but the session was not told: {why}",
                    reply.ticket_id
                );
                Err(exit_for(&why))
            }
        }
    }
}

pub fn with_registered(body: &impl Serialize, registered: bool) -> Value {
    let mut value = serde_json::to_value(body).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("registered".into(), Value::Bool(registered));
    }
    value
}
