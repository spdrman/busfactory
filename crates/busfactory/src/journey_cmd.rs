use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use busfactory_core::live::{needs_approval, Approvals};
use busfactory_core::persist::paths::project_dir;
use busfactory_core::{BusfactoryError, Redactor};
use uuid::Uuid;

use crate::cli::Global;
use crate::route_plan;
use crate::start::Start;

#[cfg(unix)]
pub(crate) fn journeys_dir() -> std::path::PathBuf {
    busfactory_control::default_runtime_dir().with_file_name("journeys")
}

fn keyboard() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn asked(
    approvals: &Approvals,
    project: &Path,
    plan: &serde_json::Value,
) -> Result<bool, BusfactoryError> {
    let mut all = false;
    loop {
        let route = plan["route"]["name"].as_str().unwrap_or_default();
        let seen = approvals
            .seen(project, plan)
            .map_err(|why| BusfactoryError::Usage(why.refusal(route, project)))?;
        let (text, unseen) = approvals.review(project, plan, all);
        print!("{text}");
        loop {
            print!(
                "Type yes to approve exactly this version of the route{}, anything else cancels: ",
                if all {
                    ""
                } else {
                    ", all to see every text in full"
                }
            );
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer)?;
            match answer.trim() {
                "yes" if unseen => {
                    println!(
                        "There are gates, hooks or settings you have not seen: type all first."
                    );
                }
                "yes" => {
                    approvals.grant(project, plan, &seen)?;
                    return Ok(true);
                }
                "all" if !all => {
                    all = true;
                    break;
                }
                _ => return Ok(false),
            }
        }
    }
}

fn approvals(g: &Global, max_project_entries: usize) -> Result<Approvals, BusfactoryError> {
    let mut approvals = Approvals::in_state(&g.paths()?.state);
    approvals.entries = max_project_entries;
    Ok(approvals)
}

pub fn ensure_approved(
    start: &Start,
    g: &Global,
    name: &str,
    redactor: &Redactor,
) -> Result<(), BusfactoryError> {
    let Some(found) = start.routes.iter().find(|f| f.name == name) else {
        return Ok(());
    };
    let text = found.text.clone().unwrap_or_default();
    let planned = route_plan::plan_from_text(
        g,
        &found.path,
        &text,
        name,
        &start.drivers.drivers,
        redactor,
    );
    let Ok(Ok((_, _, plan))) = planned else {
        return Ok(());
    };
    if !needs_approval(&plan) {
        return Ok(());
    }
    let project = g.project_dir()?;
    let approvals = approvals(g, start.loaded.config.limits.max_project_entries)?;
    let Err(why) = approvals.check(&project, &plan) else {
        return Ok(());
    };
    if !keyboard() || !asked(&approvals, &project, &plan)? {
        return Err(BusfactoryError::Usage(why.refusal(name, &project)));
    }
    Ok(())
}

pub fn approve(g: &Global, name: &str, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    if !keyboard() {
        return Err(BusfactoryError::Usage(format!(
            "route approve is answered at a keyboard: run busfactory route approve {name} in a terminal, it does not read an answer from a pipe"
        )));
    }
    let drivers = route_plan::drivers(g)?;
    let (_, _, plan) = match route_plan::plan_of(g, name, &drivers, redactor)? {
        Ok(found) => found,
        Err(code) => return Ok(code),
    };
    if !needs_approval(&plan) {
        println!("route {name} has no live stops, so there is nothing to approve");
        return Ok(0);
    }
    let project = g.project_dir()?;
    let entries = busfactory_core::config::load(
        &g.paths()?.config_file(),
        Some(&project_dir(&project).join("settings.toml")),
    )?
    .config
    .limits
    .max_project_entries;
    let approvals = approvals(g, entries)?;
    if !asked(&approvals, &project, &plan)? {
        println!("not approved");
        return Ok(1);
    }
    println!("approved route {name} in {}", project.display());
    Ok(0)
}

#[cfg(unix)]
pub fn ps(g: &Global) -> Result<u8, BusfactoryError> {
    use busfactory_core::live::{read_left, read_live, Journey};
    use busfactory_core::route::durable::{peek, resume_command};
    use busfactory_core::route::sched::{JourneyState, Status};

    let root = g.paths()?.state.join("route-runs");
    let mut rows: Vec<(Uuid, String, Option<Journey>)> =
        busfactory_control::Operator::going(&journeys_dir())
            .into_iter()
            .map(|(id, route)| (id, route, read_live(&root.join(id.to_string()))))
            .collect();
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let id = entry
            .file_name()
            .to_str()
            .and_then(|n| Uuid::parse_str(n).ok());
        let Some(id) = id.filter(|id| rows.iter().all(|(going, ..)| going != id)) else {
            continue;
        };
        let Some(mut left) = read_left(&entry.path()) else {
            continue;
        };
        if let Ok(found) = peek(&root, id) {
            let sched = found.route_scheduler;
            for (stop, status) in sched.stops() {
                if *status == Status::WaitingApproval {
                    let why = format!("your approval of {}", sched.pending(stop).join(", "));
                    left.held.entry(stop.to_owned()).or_insert(why);
                }
            }
        }
        if !left.held.is_empty() {
            rows.push((id, left.route.clone(), Some(left)));
        }
    }
    if g.json {
        let shown: Vec<serde_json::Value> = rows
            .iter()
            .map(|(id, route, journey)| {
                let held = journey.iter().flat_map(|j| &j.held);
                serde_json::json!({
                    "journey": id,
                    "route": route,
                    "state": journey.as_ref().map_or(JourneyState::Running, |j| j.state),
                    "waits": held
                        .map(|(stop, reason)| serde_json::json!({ "stop": stop, "reason": reason }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        println!("{}", serde_json::Value::Array(shown));
        return Ok(0);
    }
    if rows.is_empty() {
        println!("no journey is going in a terminal of this user");
    }
    for (id, route, journey) in rows {
        let left = journey
            .as_ref()
            .is_some_and(|j| j.state == JourneyState::Interrupted);
        println!("{id}  {route}{}", if left { "  interrupted" } else { "" });
        for (stop, reason) in journey.iter().flat_map(|j| &j.held) {
            println!("  stop {stop} waits: {reason}");
        }
        if left {
            println!("  then: {}", resume_command(&root, id));
        }
    }
    Ok(0)
}

#[cfg(unix)]
pub fn stop(journey: Uuid) -> Result<u8, BusfactoryError> {
    busfactory_control::Operator::stop(&journeys_dir(), journey)
        .map_err(|e| BusfactoryError::Usage(e.to_string()))?;
    println!("asked journey {journey} to stop");
    Ok(0)
}

#[cfg(not(unix))]
pub fn ps(_g: &Global) -> Result<u8, BusfactoryError> {
    Err(BusfactoryError::Usage(
        "route ps needs Unix sockets, which this platform does not have".into(),
    ))
}

#[cfg(not(unix))]
pub fn stop(_journey: Uuid) -> Result<u8, BusfactoryError> {
    Err(BusfactoryError::Usage(
        "route stop needs Unix sockets, which this platform does not have".into(),
    ))
}

#[cfg(unix)]
pub fn serve(g: &Global, link: &Path, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    use busfactory_control::JourneyClient;
    use busfactory_depot_core::config::{self as depot_config, DepotConfig};
    use busfactory_mcp::{Caps, JourneyServer, Server, SshShell};

    let client = JourneyClient::new(link.to_owned());
    let caps = client.caps().map_err(BusfactoryError::Usage)?;
    let mut server = JourneyServer::new(Arc::new(client), &caps, redactor.clone());
    if !caps.is_empty() {
        let found = depot_config::discover(g.config.as_deref());
        let fleet = DepotConfig::load(found.as_deref())
            .ok()
            .and_then(|config| crate::mcp_cmd::depot_fleet(config, g.config.as_deref(), None).ok());
        if let Some(fleet) = fleet {
            let paths = busfactory_core::persist::paths::Paths::from_env()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let shell: Arc<dyn busfactory_depot_core::probe::HostShell> =
                Arc::new(SshShell::default());
            let inner = Server::new(
                Caps::default(),
                g.project_dir()?,
                &paths,
                std::env::var_os("HOME").map(Into::into),
                redactor.clone(),
            )?
            .with_depot(fleet)
            .with_host_shell(shell);
            server = server.with_depot(inner);
        }
    }
    busfactory_mcp::serve_stdio(server)
        .map_err(|e| BusfactoryError::Io(std::io::Error::other(e)))?;
    Ok(0)
}

#[cfg(not(unix))]
pub fn serve(_g: &Global, _link: &Path, _redactor: &Redactor) -> Result<u8, BusfactoryError> {
    Err(BusfactoryError::Usage(
        "the journey link of a live CLI needs Unix sockets, which this platform does not have"
            .into(),
    ))
}
