use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use busfactory_depot_core::api::{
    BusesResponse, ListQuery, LogPage, ParcelCount, ParcelList, ProfileQueue, QueueResponse,
    Standing, SubmitResponse, WaitManyResponse, WaitResponse, MAX_LOG_PAGE_BYTES, MAX_WAIT_MS,
};
use busfactory_depot_core::bus::{BusLoad, DiskInfo, LoadReport};
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{
    discover, parse_duration_seconds, unknown_image_alias, DepotConfig, PassengerSpec,
    ProfilePlatform,
};
use busfactory_depot_core::fallback::submit_portable;
use busfactory_depot_core::io_attribution::IoTop;
use busfactory_depot_core::luggage::{pack, LuggageLimits, PackOptions};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::request::{is_env_name, placement_labels, MAX_EXTRA_LUGGAGE};
use busfactory_depot_core::resources::{
    format_bytes, format_cpu, format_memory, format_size, parse_bytes,
};
use busfactory_depot_core::GpuProbe;
use busfactory_depot_core::{
    Arch, Blocker, DepotError, ErrorCode, ParcelPattern, PassengerState, PassengerStatus,
    Placement, Platform, ResourceRequest, TicketId,
};
use serde::Serialize;

use crate::cli::{Action, ParcelsAction, PassengerArgs, PlatformChoice};
use crate::client::{download_parcel, HttpClient};
use crate::register;

const RECONNECT: Duration = Duration::from_secs(60);
const REASON_AGAIN: Duration = Duration::from_secs(30);
const INTERRUPTED: u8 = 130;

fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn say_json(body: &impl Serialize) {
    say(&serde_json::to_string(body).unwrap_or_default());
}

fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn failed(error: &DepotError, json: bool) -> u8 {
    if json {
        eprintln!("{}", serde_json::to_string(error).unwrap_or_default());
    } else {
        eprintln!("depot: {} [{}]", plain(&error.message), error.code.as_str());
    }
    match error.code {
        ErrorCode::CoordinatorUnavailable
        | ErrorCode::Unauthenticated
        | ErrorCode::PermissionDenied => exit::TRANSPORT,
        ErrorCode::ManagerUnavailable | ErrorCode::BackendError | ErrorCode::Internal => {
            exit::INFRASTRUCTURE
        }
        ErrorCode::Unschedulable => exit::UNSCHEDULABLE,
        ErrorCode::NotImplemented => exit::NOT_BUILT,
        _ => exit::VALIDATION,
    }
}

pub async fn run_with(
    action: Action,
    config: &DepotConfig,
    client: &dyn DepotClient,
    json: bool,
    sessions: &Path,
) -> u8 {
    act(action, config, client, json, sessions)
        .await
        .unwrap_or_else(|e| failed(&e, json))
}

pub fn audit_floor_ms(since: &str, now_ms: u64) -> Result<u64, DepotError> {
    let seconds = busfactory_depot_core::config::parse_duration_seconds(since)?;
    Ok(now_ms.saturating_sub(seconds.saturating_mul(1000)))
}

pub fn audit_line(entry: &crate::audit::Entry) -> String {
    format!(
        "{}  {}  {}  {}  {}",
        crate::audit::utc(entry.at_ms),
        plain(&entry.actor),
        plain(&entry.kind),
        plain(&entry.subject),
        plain(&entry.detail.to_string())
    )
}

pub fn audit_view(
    entries: Vec<crate::audit::Entry>,
    kinds: &[String],
    all: bool,
    json: bool,
) -> (Vec<crate::audit::Entry>, usize) {
    let all = all || (json && kinds.is_empty());
    let total = entries.len();
    let shown: Vec<crate::audit::Entry> = entries
        .into_iter()
        .filter(|e| {
            if all {
                true
            } else if kinds.is_empty() {
                !["job_launch", "job_stop"].contains(&e.kind.as_str())
            } else {
                kinds.contains(&e.kind)
            }
        })
        .collect();
    let hidden = if kinds.is_empty() && !all {
        total - shown.len()
    } else {
        0
    };
    (shown, hidden)
}

fn show_audit(
    since: &str,
    kinds: &[String],
    all: bool,
    config_path: Option<&Path>,
    coordinator: Option<&str>,
    json: bool,
) -> u8 {
    let done = DepotConfig::load(discover(config_path).as_deref())
        .and_then(|config| match coordinator {
            Some(name) => config.select(name),
            None => Ok(config),
        })
        .and_then(|config| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
            runtime.block_on(async {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                HttpClient::connect_following(&config)
                    .await?
                    .audit(audit_floor_ms(since, now)?)
                    .await
            })
        });
    match done {
        Ok(entries) => {
            let (entries, hidden) = audit_view(entries, kinds, all, json);
            let footer = format!(
                "{hidden} job_launch and job_stop rows hidden (--all or --kind <name> shows them)"
            );
            if json {
                say_json(&entries);
                if hidden > 0 {
                    eprintln!("{footer}");
                }
            } else {
                for entry in &entries {
                    say(&audit_line(entry));
                }
                if hidden > 0 {
                    say(&footer);
                }
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn change_bus(
    name: &str,
    standing: crate::roster::Standing,
    why: &str,
    now: bool,
    config_path: Option<&Path>,
    json: bool,
) -> u8 {
    use crate::roster::Standing;
    let path = discover(config_path);
    let done = DepotConfig::load(path.as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
        let change = crate::roster::BusChange {
            standing,
            why: why.to_owned(),
            now,
        };
        let riding = runtime.block_on(async {
            HttpClient::connect_following(&config)
                .await?
                .set_bus(name, &change)
                .await
        })?;
        match (&path, standing) {
            (Some(file), Standing::Out) => crate::buses::remove_from_config(file, name),
            _ => Ok(false),
        }
        .map(|listed| (listed, riding))
    });
    match done {
        Ok((listed, riding)) => {
            let said = match standing {
                Standing::In => format!("{name} is in the fleet: its label is on and the roster says in"),
                Standing::Maintenance if riding > 0 => format!(
                    "{name} is draining: it takes no new passengers, {riding} still riding; its label comes off when the last one is done, busfactory depot yard maintain {name} --now stops them at once"
                ),
                Standing::Maintenance => format!(
                    "{name} is in maintenance: its label is off and the roster keeps it; busfactory depot bus check-in {name} brings it back"
                ),
                Standing::Out => format!(
                    "{name} is out of the fleet: its label is gone{}",
                    if listed { " and it is no longer in fleet.expected_buses" } else { "" }
                ),
            };
            if json {
                say_json(
                    &serde_json::json!({ "bus": name, "standing": standing, "why": why, "dropped_from_expected": listed, "riding": riding }),
                );
            } else {
                say(&said);
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn guard_update(
    bus: &str,
    flag: Option<&str>,
    gpu: Option<(&str, u32)>,
    config_path: Option<&Path>,
    coordinator: Option<&str>,
    json: bool,
) -> u8 {
    let path = discover(config_path);
    let done = DepotConfig::load(path.as_deref()).and_then(|config| {
        let invalid = |message: String| DepotError::new(ErrorCode::InvalidArgument, message);
        let setup = path.as_deref().and_then(Path::parent).map(|dir| dir.join("setup.toml")).filter(|file| file.exists());
        let settings = match &setup {
            Some(file) => Some(
                std::fs::read_to_string(file)
                    .map_err(|e| invalid(format!("cannot read {}: {e}", file.display())))
                    .and_then(|text| crate::setup_config::SetupSettings::parse(&text).map_err(|e| invalid(format!("{}: {e}", file.display()))))?,
            ),
            None => None,
        };
        let config = match coordinator {
            Some(name) => config.select(name)?,
            None => config,
        };
        let buses = match flag {
            Some(_) => Vec::new(),
            None => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
                runtime.block_on(async { Ok::<_, DepotError>(HttpClient::connect_following(&config).await?.buses().await?.buses) })?
            }
        };
        let listed: Vec<String> = std::process::Command::new("docker")
            .args(["service", "ls", "--format", "{{.Name}}"])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect())
            .unwrap_or_default();
        let (guard_bus, arch) = crate::guard::target(bus, &buses, &listed);
        let empty = BTreeMap::new();
        let (images, single) = settings.as_ref().map_or((&empty, None), |s| (&s.guard_images, s.guard_image.as_deref()));
        let image = crate::guard::choose_image(flag, images, single, arch).map_err(invalid)?;
        let command = crate::guard::update_bus(&guard_bus, &image, gpu).map_err(invalid)?;
        let wanted = format!("depot-guard-{guard_bus}");
        let service = listed.iter().find(|name| name.eq_ignore_ascii_case(&wanted)).cloned();
        let output = std::process::Command::new("sh")
            .args(["-c", &command])
            .stderr(std::process::Stdio::inherit())
            .output()
            .map_err(|e| DepotError::new(ErrorCode::Internal, format!("cannot run docker: {e}")))?;
        let said = String::from_utf8_lossy(&output.stdout);
        if !json {
            print!("{said}");
        }
        let paused = said.contains(crate::guard::PAUSED);
        let status = output.status;
        match (status.success(), service) {
            (true, Some(service)) => Ok((image, service, paused)),
            (true, None) => Ok((image, wanted, paused)),
            (false, Some(service)) => Err(DepotError::new(ErrorCode::Internal, format!("docker service update {service} exited with {status}; run this on the manager"))),
            (false, None) => Err(DepotError::new(ErrorCode::Internal, format!("the swarm has no guard service for {bus} ({wanted} in any letter case); run this on the manager, and use join once if the guard does not exist yet"))),
        }
    });
    match done {
        Ok((image, service, paused)) => {
            if json {
                say_json(
                    &serde_json::json!({ "bus": bus, "service": service, "image": image, "paused": paused }),
                );
            } else if paused {
                say(&format!(
                    "{service} will run {image} once the bus is resumed"
                ));
            } else {
                say(&format!("{service} now runs {image}; busfactory depot buses shows its load column once it reports"));
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

fn change_role(
    name: &str,
    role: busfactory_depot_core::config::Role,
    why: &str,
    lease: Option<&str>,
    config_path: Option<&Path>,
    json: bool,
) -> u8 {
    let done = DepotConfig::load(discover(config_path).as_deref()).and_then(|config| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
        let change = crate::roster::RoleChange {
            role,
            why: why.to_owned(),
        };
        let for_seconds = lease
            .map(busfactory_depot_core::config::parse_duration_seconds)
            .transpose()?;
        runtime.block_on(async {
            let client = HttpClient::connect_following(&config).await?;
            match for_seconds {
                Some(for_seconds) => {
                    client
                        .lease_role(
                            name,
                            &crate::role_lease::RoleLeaseChange {
                                role,
                                why: why.to_owned(),
                                for_seconds,
                            },
                        )
                        .await
                }
                None => client.set_role(name, &change).await,
            }
        })
    });
    match done {
        Ok(()) => {
            if json {
                say_json(&serde_json::json!({ "bus": name, "role": role, "why": why }));
            } else {
                let role_name = serde_json::to_value(role)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                match lease {
                    Some(lease) => say(&format!("{name} is a {role_name} bus for {lease}, then it goes back to the role it had")),
                    None => say(&format!("{name} is now a {role_name} bus in the roster")),
                }
            }
            0
        }
        Err(e) => failed(&e, json),
    }
}

pub fn run(action: Action, config: Option<&Path>, coordinator: Option<&str>, json: bool) -> u8 {
    if let Action::Guard(crate::cli::GuardAction::Update {
        bus,
        image,
        gpu_image,
        gpu_expect,
    }) = &action
    {
        return guard_update(
            bus,
            image.as_deref(),
            gpu_image.as_deref().map(|g| (g, *gpu_expect)),
            config,
            coordinator,
            json,
        );
    }
    if let Action::Bus(_) | Action::Yard(_) = &action {
        use crate::cli::{BusAction, YardAction};
        use crate::roster::Standing;
        let (name, standing, why, now) = match &action {
            Action::Bus(BusAction::Role {
                name,
                role,
                why,
                lease,
            }) => return change_role(name, *role, why, lease.as_deref(), config, json),
            Action::Bus(BusAction::CheckIn { name, why }) => (name, Standing::In, why, &false),
            Action::Bus(BusAction::CheckOut { name, why }) => (name, Standing::Out, why, &false),
            Action::Yard(YardAction::Maintain { name, why, now }) => {
                (name, Standing::Maintenance, why, now)
            }
            _ => unreachable!(),
        };
        return change_bus(name, standing, why, *now, config, json);
    }
    if let Action::Audit { since, kind, all } = &action {
        return show_audit(since, kind, *all, config, coordinator, json);
    }
    let outcome = DepotConfig::load(discover(config).as_deref())
        .and_then(|config| match coordinator {
            Some(name) => config.select(name),
            None => Ok(config),
        })
        .and_then(|config| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
            runtime.block_on(async {
                let client = HttpClient::connect_following(&config).await?;
                if let Action::Probe {
                    bus,
                    interval,
                    once,
                    gpu_image,
                    gpu_expect,
                } = &action
                {
                    let cards = gpu_image
                        .as_ref()
                        .and_then(|image| crate::drivers::card_query(image));
                    let gpu = cards
                        .as_ref()
                        .map(|c| (c.as_ref(), *gpu_expect));
                    return probe(&client, bus, Path::new("/proc"), *interval, *once, gpu).await;
                }
                if let Action::Restart { reason } = &action {
                    return crate::restart::restart(&client, reason).await;
                }
                if let Action::Reload = &action {
                    return match client.reload().await {
                        Ok(done) => {
                            if json {
                                println!("{}", serde_json::to_string(&done).unwrap_or_default());
                            } else {
                                println!(
                                    "reloaded the config, changed: {}",
                                    if done.changed.is_empty() { "nothing".to_owned() } else { done.changed.join(", ") }
                                );
                                if !done.restart_needed.is_empty() {
                                    println!("these need a restart: {}", done.restart_needed.join(", "));
                                }
                            }
                            Ok(0)
                        }
                        Err(e) if e.code == ErrorCode::CoordinatorUnavailable => Err(DepotError::new(
                            e.code,
                            format!("{} (on the manager, docker kill --signal=HUP {} does the same by signal)", e.message, crate::restart::CONTAINER),
                        )),
                        Err(e) => Err(e),
                    };
                }
                act(
                    action,
                    &config,
                    &client,
                    json,
                    &busfactory_control::default_runtime_dir(),
                )
                .await
            })
        });
    outcome.unwrap_or_else(|e| failed(&e, json))
}

async fn act(
    action: Action,
    config: &DepotConfig,
    client: &dyn DepotClient,
    json: bool,
    sessions: &Path,
) -> Result<u8, DepotError> {
    match action {
        Action::Reload | Action::Restart { .. } => unreachable!("handled before a client is built"),
        Action::Run {
            passenger,
            cancel_on_interrupt,
        } => {
            return run_passenger(
                passenger,
                cancel_on_interrupt,
                config,
                client,
                json,
                sessions,
            )
            .await
        }
        Action::Submit(passenger) => {
            let pending = match register::before(&passenger, sessions) {
                Ok(pending) => pending,
                Err(code) => return Ok(code),
            };
            let (reply, workspace) = send(passenger, config, client).await?;
            let registered = match pending.after(&reply, &workspace) {
                Ok(registered) => registered,
                Err(code) => {
                    if json {
                        say_json(&register::with_registered(&reply, false));
                    } else {
                        say(&reply.ticket_id.to_string());
                    }
                    return Ok(code);
                }
            };
            if json {
                say_json(&register::with_registered(&reply, registered));
            } else {
                say(&reply.ticket_id.to_string());
            }
        }
        Action::Logs {
            passenger,
            follow: forever,
            cursor,
        } => {
            let to = if json { To::Pages } else { To::Streams };
            return tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("depot: detached; passenger {passenger} goes on");
                    Ok(INTERRUPTED)
                }
                read = follow(client, passenger, cursor, forever, to) => read.map(|(next, eof)| {
                    if !eof && !json {
                        eprintln!("depot: more may follow: --cursor {next}");
                    }
                    0
                }),
            };
        }
        Action::Parcels(ParcelsAction::List { passenger }) => {
            let list = client.parcels(passenger).await?;
            for line in count_lines(&list.counts) {
                eprintln!("depot: {line}");
            }
            if json {
                say_json(&list);
            } else {
                say(&format!(
                    "{:<12}  {:>12}  {:<64}  NAME",
                    "ID", "BYTES", "SHA256"
                ));
                for a in &list.parcels {
                    say(&format!(
                        "{:<12}  {:>12}  {:<64}  {}",
                        plain(&a.id),
                        a.size,
                        plain(&a.sha256),
                        plain(&a.name)
                    ));
                }
            }
        }
        Action::Parcels(ParcelsAction::Fetch {
            passenger,
            output,
            parcels: wanted,
        }) => {
            let ParcelList {
                parcels: all,
                counts,
            } = client.parcels(passenger).await?;
            if let Some(id) = wanted.iter().find(|id| all.iter().all(|a| &a.id != *id)) {
                return Err(DepotError::new(
                    ErrorCode::NotFound,
                    format!("passenger {passenger} has no parcel {id:?}"),
                ));
            }
            let mut fetched = Vec::new();
            for parcel in all
                .iter()
                .filter(|a| wanted.is_empty() || wanted.contains(&a.id))
            {
                let path = download_parcel(client, passenger, parcel, &output).await?;
                if !json {
                    say(&plain(&path.display().to_string()));
                }
                fetched.push(serde_json::json!({
                    "id": parcel.id,
                    "name": parcel.name,
                    "size": parcel.size,
                    "sha256": parcel.sha256,
                    "path": path,
                }));
            }
            for line in count_lines(&counts) {
                eprintln!("depot: {line}");
            }
            if json {
                say_json(&serde_json::json!({ "fetched": fetched, "counts": counts }));
            } else if fetched.is_empty() {
                eprintln!("depot: passenger {passenger} saved no parcels");
            }
            if counts.iter().any(|c| c.kept < c.matched) {
                return Ok(exit::INFRASTRUCTURE);
            }
        }
        Action::Retry {
            passenger,
            acknowledge_unknown,
        } => {
            let reply = client
                .retry(passenger, acknowledge_unknown)
                .await
                .inspect_err(|e| {
                    if e.code == ErrorCode::RetryNeedsAcknowledge {
                        eprintln!(
                            "depot: check what the earlier trip did, then add --acknowledge-unknown"
                        );
                    }
                })?;
            if reply.previous_outcome_unknown {
                eprintln!("depot: warning: nobody knows how the earlier trip ended, so its effects may now happen twice");
            }
            if json {
                say_json(&reply);
            } else {
                say(&format!("{}  trip {}", reply.ticket_id, reply.trip_number));
            }
        }
        Action::Passengers {
            state,
            project,
            driver,
            limit,
            cursor,
        } => {
            let page = client
                .list(&ListQuery {
                    state,
                    project,
                    driver,
                    cursor,
                    limit,
                })
                .await?;
            if json {
                say_json(&page);
            } else {
                for line in list_lines(&page) {
                    say(&line);
                }
                if let Some(next) = page.next_cursor {
                    eprintln!("depot: more passengers: --cursor {next}");
                }
            }
        }
        Action::Tune {
            days,
            seat_reservations: true,
        } => {
            let report = client.seat_reservations(days).await?;
            if json {
                say_json(&report);
            } else {
                for line in report.render() {
                    say(&plain(&line));
                }
            }
        }
        Action::Status {
            series: Some(window),
            ..
        } => {
            let reply = client.series(&window, None).await?;
            if json {
                say_json(&reply);
            } else {
                for line in series_lines(&reply) {
                    say(&line);
                }
            }
        }
        Action::Status {
            passenger: None, ..
        } => {
            let fleet = client.fleet_status().await?;
            if json {
                say_json(&fleet);
            } else {
                say(&plain(&fleet.render()));
            }
        }
        Action::Status {
            passenger: Some(passenger),
            ..
        } => {
            let status = client.status(passenger).await?;
            if json {
                say_json(&status);
            } else {
                describe(&status);
            }
        }
        Action::Wait {
            passengers,
            any,
            timeout,
            ..
        } => {
            let limit = timeout
                .as_deref()
                .map(parse_duration_seconds)
                .transpose()?
                .map(Duration::from_secs);
            if let [passenger] = passengers[..] {
                let waited_out = |waited: WaitResponse| {
                    if json {
                        say_json(&waited);
                    } else {
                        describe(&waited.passenger);
                    }
                    if !waited.terminal {
                        eprintln!(
                            "depot: gave up waiting; passenger {} goes on",
                            waited.passenger.id
                        );
                        return exit::WAIT_EXPIRED;
                    }
                    let outcome = waited.passenger.trip.outcome.as_ref();
                    outcome.map_or(exit::UNKNOWN, |o| o.exit_code())
                };
                return tokio::select! {
                    biased;
                    _ = tokio::signal::ctrl_c() => {
                        eprintln!("depot: detached; passenger {passenger} goes on. Come back with: busfactory depot wait {passenger}");
                        Ok(INTERRUPTED)
                    }
                    waited = wait(client, passenger, limit) => waited.map(waited_out),
                };
            }
            let waited_out = |waited: WaitManyResponse| {
                if json {
                    say_json(&waited);
                } else {
                    for each in &waited.passengers {
                        describe(&each.passenger);
                    }
                }
                if !waited.done {
                    eprintln!("depot: gave up waiting; the passengers go on");
                    return exit::WAIT_EXPIRED;
                }
                let code = |each: &WaitResponse| {
                    each.passenger
                        .trip
                        .outcome
                        .as_ref()
                        .map_or(exit::UNKNOWN, |o| o.exit_code())
                };
                let mut settled = waited.passengers.iter().filter(|each| each.terminal);
                if any {
                    return settled.next().map_or(exit::UNKNOWN, code);
                }
                settled.map(code).find(|c| *c != 0).unwrap_or(0)
            };
            return tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("depot: detached; the passengers go on");
                    Ok(INTERRUPTED)
                }
                waited = wait_many(client, &passengers, !any, limit) => waited.map(waited_out),
            };
        }
        Action::Cancel { passenger, force } => {
            let reply = if force {
                client.force_cancel(passenger).await?
            } else {
                client.cancel(passenger).await?
            };
            if json {
                say_json(&reply);
            } else {
                say(&format!("{}  {}", reply.ticket_id, reply.state.as_str()));
            }
        }
        Action::Audit { .. } => {
            return Err(DepotError::new(
                ErrorCode::NotImplemented,
                "audit reads the journal on the coordinator's host",
            ))
        }
        Action::Bus(_) | Action::Yard(_) | Action::Guard(_) => {
            return Err(DepotError::new(
                ErrorCode::NotImplemented,
                "bus commands run on the manager",
            ))
        }
        Action::Cache(action) => {
            use crate::cli::CacheAction;
            match &action {
                CacheAction::List { .. } | CacheAction::Status { .. } => {
                    let mut reply = client.cache_status().await?;
                    if let CacheAction::Status { key } = &action {
                        reply.keys.retain(|k| &k.key == key);
                        if reply.keys.is_empty() {
                            return Err(DepotError::new(
                                ErrorCode::NotFound,
                                format!("no cache key {key}; nothing is held for it"),
                            ));
                        }
                    }
                    if json {
                        say_json(&reply);
                    } else {
                        let sort = match &action {
                            CacheAction::List { sort } => *sort,
                            _ => None,
                        };
                        for line in cache_lines(&reply, sort) {
                            say(&line);
                        }
                    }
                }
                CacheAction::Drop {
                    key,
                    pr,
                    repo,
                    reason,
                    forget_bus,
                    older_than,
                    principal,
                    platform,
                    dry_run,
                } => {
                    let older_than_seconds = older_than
                        .as_deref()
                        .map(|age| {
                            let age = age.trim();
                            if !age.ends_with(['s', 'm', 'h', 'd']) {
                                return Err(DepotError::new(ErrorCode::InvalidArgument, ""));
                            }
                            match age.strip_suffix('d') {
                                Some(days) => {
                                    busfactory_depot_core::config::parse_duration_seconds(days)
                                        .map(|n| n.saturating_mul(86_400))
                                }
                                None => busfactory_depot_core::config::parse_duration_seconds(age),
                            }
                        })
                        .transpose()
                        .map_err(|_| {
                            DepotError::new(
                                ErrorCode::InvalidArgument,
                                format!(
                                    "--older-than {:?} needs a unit, like 45s, 30m, 2h or 7d",
                                    older_than.as_deref().unwrap_or_default()
                                ),
                            )
                        })?;
                    if older_than_seconds.is_none() && (principal.is_some() || platform.is_some()) {
                        return Err(DepotError::new(
                            ErrorCode::InvalidArgument,
                            "--principal and --platform narrow an --older-than drop; a single key is named by its key",
                        ));
                    }
                    let drop = busfactory_depot_core::api::CacheDrop {
                        key: key.clone(),
                        pr: *pr,
                        repo: repo.clone(),
                        reason: Some(reason.clone()),
                        forget_bus: forget_bus.clone(),
                        older_than_seconds,
                        principal: principal.clone(),
                        platform: platform.clone(),
                    };
                    let done = if *dry_run {
                        client.cache_drop_plan(&drop).await?
                    } else {
                        client.cache_drop(&drop).await?
                    };
                    if json {
                        say_json(&done);
                    } else if *dry_run {
                        say(&format!(
                            "dry run, nothing removed: would drop {} key(s) ({}): {} volumes, {} freed, {} passengers cancelled",
                            done.keys.len(),
                            done.keys.join(", "),
                            done.volumes,
                            format_bytes(done.bytes),
                            done.passengers_cancelled
                        ));
                    } else {
                        say(&dropped_line(&done));
                    }
                }
            }
        }
        Action::Buses => {
            let reply = client.buses().await?;
            if !reply.backend_healthy {
                eprintln!(
                    "depot: the manager cannot be asked, so this list may be stale or empty: {}",
                    plain(reply.backend_error.as_deref().unwrap_or("no reason given"))
                );
            }
            if json {
                say_json(&reply);
            } else {
                for line in bus_lines(&reply) {
                    say(&line);
                }
                for gone in &reply.gone {
                    say(&plain(&gone.describe()));
                }
                say(&format!(
                    "fleet now {}, most in the last 24h {}",
                    size(&reply.fleet_now),
                    size(&reply.fleet_peak_24h)
                ));
            }
        }
        Action::Report => {
            let report = crate::fleet_report::collect(client).await?;
            if json {
                say_json(&report);
            } else {
                for line in report.lines() {
                    say(&plain(&line));
                }
            }
        }
        Action::Estimates { days } => {
            let report = client.estimates(days).await?;
            if json {
                say_json(&report);
            } else {
                for line in report.render() {
                    say(&plain(&line));
                }
            }
        }
        Action::Queue => {
            let reply = client.queue().await?;
            if json {
                say_json(&reply);
            } else {
                for line in queue_lines(&reply) {
                    say(&line);
                }
            }
        }
        Action::Serve
        | Action::Registry(_)
        | Action::State(_)
        | Action::Config(_)
        | Action::Tune {
            seat_reservations: false,
            ..
        }
        | Action::LabHost { .. }
        | Action::DiskProbe { .. }
        | Action::BackupDrill { .. }
        | Action::BackupRestore { .. }
        | Action::BackupStatus
        | Action::Failover { .. } => {
            return Err(DepotError::new(ErrorCode::Internal, "not a client action"))
        }
        Action::Probe { .. } => {
            return Err(DepotError::new(
                ErrorCode::Internal,
                "probe talks to the coordinator over HTTP",
            ))
        }
    }
    Ok(0)
}

fn standing_label(standing: Standing, lent_by: Option<&str>) -> String {
    let by = lent_by.map_or_else(String::new, plain);
    match standing {
        Standing::Member => "member".to_string(),
        Standing::Lent => format!("lent by {by}").trim_end().to_string(),
        Standing::Kept => format!("kept for {by}").trim_end().to_string(),
        Standing::Unknown => "standing unknown".to_string(),
    }
}

pub fn series_lines(reply: &busfactory_depot_core::api::SeriesResponse) -> Vec<String> {
    let mut lines = vec![format!(
        "{:>7} {:>8} {:>7} {:>8} {:>6} {:>7} {:>5} {:>5}",
        "ago", "accepted", "started", "finished", "queued", "running", "room", "rule"
    )];
    lines.extend(reply.points.iter().map(|point| {
        let ago = reply.observed_at_ms.saturating_sub(point.at_ms) / 60_000;
        format!(
            "{:>6}m {:>8} {:>7} {:>8} {:>6} {:>7} {:>5} {:>5}{}",
            ago,
            point.accepted,
            point.started,
            point.finished,
            point.queued.last,
            point.running.last,
            point.waiting_for_room.last,
            point.waiting_by_rule.last,
            if point.partial { " partial" } else { "" }
        )
    }));
    lines
}

pub fn queue_lines(reply: &QueueResponse) -> Vec<String> {
    let mut lines = vec![format!(
        "{} queued, {} running or starting (the fleet accepts {} unfinished passengers, {} per project)",
        reply.queued, reply.outstanding, reply.accepted_limit, reply.per_project_limit
    )];
    if let Some(load) = &reply.load {
        lines.extend(load.render().lines().map(str::to_string));
    }
    let blocks = &reply.queues;
    let summary = |p: &ProfileQueue| {
        format!(
            "{:<16}  {:>4} queued  oldest {}s",
            plain(&p.profile),
            p.queued,
            p.oldest_wait_ms / 1000
        )
    };
    if blocks.len() < 2 {
        lines.extend(reply.profiles.iter().map(summary));
    }
    lines.extend(reply.key_waits.iter().map(|wait| plain(wait)));
    if blocks.len() < 2 {
        if let Some(head) = &reply.head {
            lines.push("head of the queue:".to_string());
            lines.extend(placement_lines(head));
        }
    }
    for block in blocks {
        if blocks.len() > 1 {
            let count = |n: Option<u32>| n.map_or_else(|| "-".to_string(), |n| n.to_string());
            lines.push(format!(
                "queue {}  priority {}  queued {}  running {}  oldest {}",
                plain(&block.name),
                block.priority,
                count(block.queued),
                count(block.running),
                block
                    .oldest_wait_ms
                    .map_or_else(|| "-".to_string(), |ms| format!("{}s", ms / 1000))
            ));
            if let Some(load) = reply.load.as_ref().and_then(|l| l.queues.get(&block.name)) {
                lines.extend(load.render().lines().map(|line| format!("  {line}")));
            }
        }
        for row in &block.buses {
            let lent_to = blocks
                .iter()
                .filter(|other| other.name != block.name)
                .find(|other| {
                    row.standing != Standing::Lent
                        && other
                            .buses
                            .iter()
                            .any(|r| r.bus == row.bus && r.standing == Standing::Lent)
                })
                .map(|other| other.name.as_str());
            let room = match (row.standing, lent_to, &row.free) {
                (Standing::Kept, _, _) => String::new(),
                (_, Some(queue), _) => format!("  free shown under {}", plain(queue)),
                (_, None, Some(free)) => format!(
                    "  free {} of {} cpu, {} of {}",
                    format_cpu(free.nano_cpus),
                    format_cpu(row.total.nano_cpus),
                    format_bytes(free.memory_bytes),
                    format_bytes(row.total.memory_bytes)
                ),
                (_, None, None) => format!(
                    "  free unknown of {} cpu, {}",
                    format_cpu(row.total.nano_cpus),
                    format_bytes(row.total.memory_bytes)
                ),
            };
            let state = if row.availability == busfactory_depot_core::Availability::Ready {
                String::new()
            } else {
                format!("  {:?}", row.availability).to_lowercase()
            };
            let held = row
                .held_back
                .as_deref()
                .map_or_else(String::new, |why| format!("  held back: {}", plain(why)));
            lines.push(format!(
                "  bus {}  {}  {}{room}{state}{held}  running {}",
                plain(&row.hostname),
                plain(&row.arch),
                standing_label(row.standing, row.lent_by.as_deref()),
                row.running
            ));
        }
        if blocks.len() > 1 {
            for p in &block.profiles {
                lines.push(format!("  profile {}", summary(p)));
            }
            if let Some(head) = &block.head {
                lines.push(format!(
                    "  head {}  {}  waited {}s{}{}",
                    head.ticket_id,
                    plain(&head.profile),
                    head.waited_ms / 1000,
                    head.reason
                        .as_deref()
                        .map_or_else(String::new, |why| format!("  {}", plain(why))),
                    head.target
                        .as_deref()
                        .map_or_else(String::new, |t| format!("  target {}", plain(t)))
                ));
            }
        }
    }
    if blocks.len() > 1 {
        if let Some(head) = &reply.head {
            lines.push("head of the queue:".to_string());
            lines.extend(placement_lines(head));
        }
    }
    if let Some(warning) = reply.warning() {
        lines.push(format!("warning: {warning}"));
    }
    lines
}

pub fn bus_lines(reply: &BusesResponse) -> Vec<String> {
    let mut lines = vec![format!(
        "{:<16}  {:<20}  {:<6}  {:<9}  {:<8}  {:<22}  {:<14}  RESERVED",
        "NAME", "HOSTNAME", "ARCH", "STATE", "ELIGIBLE", "CAPACITY", "DISK"
    )];
    for w in &reply.buses {
        let reason = w
            .availability_reason
            .as_deref()
            .map_or_else(String::new, |r| format!("  ({})", plain(r)));
        let note = if let Some(held) = w.held_back.as_deref() {
            format!("  held back: {}", plain(held))
        } else if !w.ineligible_reasons.is_empty() {
            format!("  {}", plain(&w.ineligible_reasons.join("; ")))
        } else {
            w.bound().map_or_else(String::new, |b| format!("  {b}"))
        };
        let tags = if w.labels.is_empty() {
            String::new()
        } else {
            format!("  [{}]", plain(&w.labels.join(",")))
        };
        let only_default = w
            .queues
            .iter()
            .all(|q| q.queue == "default" && q.standing == Standing::Member)
            && w.lent_to.is_empty();
        let tags = if only_default && w.exclusive.is_empty() {
            tags
        } else if !w.queues.is_empty() || !w.lent_to.is_empty() {
            let queues = w
                .queues
                .iter()
                .map(|q| match q.standing {
                    Standing::Member => plain(&q.queue),
                    other => format!(
                        "{} ({})",
                        plain(&q.queue),
                        standing_label(other, q.lent_by.as_deref())
                    ),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let lent = if w.lent_to.is_empty() {
                String::new()
            } else {
                format!("  lent to {}", plain(&w.lent_to.join(", ")))
            };
            format!("{tags}  queues {queues}{lent}")
        } else if w.exclusive.is_empty() {
            tags
        } else {
            format!("{tags} only {} passengers", plain(&w.exclusive.join(",")))
        };
        let cpu = w
            .hardware
            .as_ref()
            .and_then(|h| h.cpu.as_ref())
            .map_or_else(String::new, |cpu| {
                let cores = cpu
                    .cores
                    .map_or_else(String::new, |n| format!(", {n} cores"));
                format!(
                    "  cpu {}{cores}",
                    plain(cpu.model.as_deref().unwrap_or("model unknown"))
                )
            });
        let gpus = if w.gpus.is_none() {
            String::new()
        } else {
            let mut gpus = format!("  gpus {}/{}", w.gpus.reserved, w.gpus.total);
            if let Some(problem) = w.gpus.unhealthy.as_ref().or(w.gpus.problem.as_ref()) {
                gpus.push_str(&format!(" ({})", plain(problem)));
            }
            gpus
        };
        let measured = w.load.map_or_else(String::new, |l| {
            let cpu = match l.cpu_busy_pct {
                Some(busy) => format!("{busy}% busy, pressure {}%", l.cpu_pct),
                None => format!("pressure {}%", l.cpu_pct),
            };
            format!(
                "  measured cpu {cpu} io {}% mem {}% load {:.2}",
                l.io_pct,
                l.memory_pct,
                f64::from(l.load1_x100) / 100.0
            )
        });
        let seats = reply.seats.get(&w.id).map_or_else(String::new, |seats| {
            let reserved = match (&w.reserved, seats.holders.is_empty()) {
                (Some(held), false) if w.total.nano_cpus > 0 => format!(
                    "  reserved cpu {}% ({} of {})",
                    (held.nano_cpus * 100 + w.total.nano_cpus / 2) / w.total.nano_cpus,
                    format_cpu(held.nano_cpus),
                    format_cpu(w.total.nano_cpus)
                ),
                _ => String::new(),
            };
            let measured = seats.measured.map_or_else(String::new, |m| {
                format!(
                    "  measured p95 {}% over {}m",
                    m.cpu_busy_p95_pct,
                    m.window_seconds / 60
                )
            });
            let holders = seats
                .holders
                .iter()
                .map(|h| {
                    let who = [h.driver.as_deref(), h.project.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join("/");
                    let cache = h
                        .cache_key
                        .as_deref()
                        .map_or_else(String::new, |key| format!(" cache {}", plain(key)));
                    format!(
                        "{} {}{cache} {} cpu",
                        h.id,
                        plain(&who),
                        format_cpu(h.reserved.nano_cpus)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let holders = if holders.is_empty() {
                holders
            } else {
                format!("  seats: {holders}")
            };
            format!("{reserved}{measured}{holders}")
        });
        let io = reply
            .io_top
            .get(&w.id)
            .map_or_else(String::new, |top| format!("  {}", plain(&top.describe())));
        let host_volume = w
            .disk
            .and_then(|d| d.host_free.zip(d.host_total))
            .map_or_else(String::new, |(free, total)| {
                format!(
                    "  host volume {} free of {}",
                    format_size(free),
                    format_size(total)
                )
            });
        let space = match (
            w.disk.and_then(|d| d.free.zip(d.total)),
            w.disk_note.as_deref(),
            w.disk_cache_bytes,
        ) {
            (Some((free, total)), _, cache) => format!(
                "  disk {} free of {}{}",
                format_size(free),
                format_size(total),
                cache.map_or_else(String::new, |c| format!(
                    ", {} in saved caches",
                    format_size(c)
                ))
            ),
            (None, Some(note), _) => format!("  {note}"),
            (None, None, _) => String::new(),
        };
        let space = format!("{space}{host_volume}");
        let driver = format!("  driver {}", plain(w.driver.as_deref().unwrap_or("swarm")));
        let why = format!("{reason}{driver}{cpu}{note}{space}{measured}{seats}{io}{gpus}{tags}");
        lines.push(format!(
            "{:<16}  {:<20}  {:<6}  {:<9}  {:<8}  {:<22}  {:<14}  {}{why}",
            plain(w.display_name()),
            plain(&w.hostname),
            format!("{:?}", w.platform.arch).to_lowercase(),
            format!("{:?}", w.availability).to_lowercase(),
            if w.eligible && w.availability == busfactory_depot_core::Availability::Ready {
                "yes"
            } else {
                "no"
            },
            size(&w.total),
            disk_cell(w.disk.as_ref()),
            w.reserved.as_ref().map_or_else(|| "unknown".into(), size)
        ));
        for drive in reply.drive_life.get(&w.id).into_iter().flatten() {
            let rate = drive.rate.as_ref().map_or_else(String::new, |r| {
                format!(
                    "  now read {:.1} write {:.1} MB/s, {} read {} write ops/s",
                    r.read_bytes_per_s as f64 / 1e6,
                    r.write_bytes_per_s as f64 / 1e6,
                    r.read_ops_per_s,
                    r.write_ops_per_s
                )
            });
            let warning = drive
                .warning()
                .map_or_else(String::new, |why| format!("  WARNING: {why}"));
            lines.push(format!(
                "  drive {}{rate}{warning}",
                plain(&drive.describe())
            ));
        }
    }
    lines
}

fn disk_cell(disk: Option<&DiskInfo>) -> String {
    match disk {
        Some(DiskInfo {
            budget: Some(budget),
            reserved,
            ..
        }) => format!("{}/{}", format_size(*reserved), format_size(*budget)),
        Some(DiskInfo {
            free: Some(free), ..
        }) => format!("{} free", format_size(*free)),
        _ => "-".into(),
    }
}

pub fn read_load(proc_root: &Path) -> Option<BusLoad> {
    let read = |name: &str| std::fs::read_to_string(proc_root.join(name)).ok();
    BusLoad::from_proc(
        &read("pressure/cpu")?,
        &read("pressure/io")?,
        &read("pressure/memory")?,
        &read("loadavg")?,
    )
}

#[cfg(unix)]
pub fn disk_figures(path: &Path) -> Option<(u64, u64)> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let total = stat.f_blocks.saturating_mul(stat.f_frsize);
    (total > 0).then(|| (stat.f_bavail.saturating_mul(stat.f_frsize), total))
}

#[cfg(not(unix))]
pub fn disk_figures(_path: &Path) -> Option<(u64, u64)> {
    None
}

fn host_volume_figures(proc_root: &Path) -> Option<(u64, u64)> {
    disk_figures(&proc_root.parent()?.join("host-volume"))
}

fn read_mem_available(proc_root: &Path) -> Option<u64> {
    let meminfo = std::fs::read_to_string(proc_root.join("meminfo")).ok()?;
    busfactory_depot_core::hardware::memory_available_bytes(&meminfo)
}

pub async fn probe(
    client: &HttpClient,
    bus: &str,
    proc_root: &Path,
    interval: u64,
    once: bool,
    cards: Option<(&dyn crate::gpu_probe::CardQuery, u32)>,
) -> Result<u8, DepotError> {
    let mut pending = None;
    let mut timed_out_before = false;
    let mut sample_io = false;
    let mut io_before = None;
    let mut previous_disks: Option<(String, u64)> = None;
    let started = std::time::Instant::now();
    let sys_root = proc_root
        .parent()
        .map_or_else(|| Path::new("/sys").to_path_buf(), |p| p.join("sys"));
    let cgroup_root = proc_root
        .parent()
        .map_or_else(|| PathBuf::from("/host"), |p| p.join("host"))
        .join("cgroup");
    let mut hardware = busfactory_depot_core::hardware::read(proc_root, &sys_root);
    let gpu_names = |answer: &Result<String, String>| {
        answer.as_ref().ok().map(|text| {
            busfactory_depot_core::hardware::gpu_names(text)
                .into_iter()
                .map(|model| busfactory_depot_core::bus::GpuCard {
                    model: Some(model),
                    vram_bytes: None,
                })
                .collect::<Vec<_>>()
        })
    };
    let read_stat = || std::fs::read_to_string(proc_root.join("stat")).ok();
    let mut previous_stat = read_stat();
    loop {
        if once && previous_stat.is_some() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let Some(load) = read_load(proc_root) else {
            if once {
                return Err(DepotError::new(
                    ErrorCode::Internal,
                    format!(
                        "cannot read pressure and load under {}",
                        proc_root.display()
                    ),
                ));
            }
            eprintln!(
                "depot probe: cannot read pressure and load under {}",
                proc_root.display()
            );
            tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
            continue;
        };
        let stat = read_stat();
        let load = BusLoad {
            cpu_busy_pct: previous_stat
                .as_deref()
                .zip(stat.as_deref())
                .and_then(|(before, after)| BusLoad::busy_between(before, after)),
            ..load
        };
        previous_stat = stat;
        if pending.is_none() {
            pending = cards.map(|(query, _)| query.list());
        }
        let expected = cards.map_or(0, |(_, expected)| expected);
        if once {
            let gpu = match pending.take() {
                Some(query) => {
                    let answer = query.await;
                    if let Some(cards) = gpu_names(&answer) {
                        hardware.gpus = cards;
                    }
                    Some(GpuProbe::from_query(answer, expected))
                }
                None => None,
            };
            let (disk_free_bytes, disk_total_bytes) = disk_figures(Path::new("/")).unzip();
            let (host_disk_free_bytes, host_disk_total_bytes) =
                host_volume_figures(proc_root).unzip();
            let report = LoadReport {
                load,
                mem_available_bytes: read_mem_available(proc_root),
                disk_free_bytes,
                disk_total_bytes,
                host_disk_free_bytes,
                host_disk_total_bytes,
                gpu,
                hardware: Some(hardware),
                io_top: None,
                disk_rates: Vec::new(),
            };
            return client.send_report(bus, &report).await.map(|_| 0);
        }
        let io_top = if sample_io {
            let after = busfactory_depot_core::io_attribution::read_snapshot(
                started.elapsed().as_millis() as u64,
                proc_root,
                &sys_root,
                &cgroup_root,
            );
            let top = io_before
                .as_ref()
                .zip(after.as_ref())
                .and_then(|(b, a)| IoTop::between(b, a));
            io_before = after;
            top
        } else {
            io_before = None;
            None
        };
        let (disk_free_bytes, disk_total_bytes) = disk_figures(Path::new("/")).unzip();
        let (host_disk_free_bytes, host_disk_total_bytes) = host_volume_figures(proc_root).unzip();
        let diskstats = std::fs::read_to_string(proc_root.join("diskstats")).ok();
        let tick_ms = started.elapsed().as_millis() as u64;
        let disk_rates = previous_disks
            .as_ref()
            .zip(diskstats.as_deref())
            .map_or_else(Vec::new, |((before, at_ms), after)| {
                busfactory_depot_core::io_attribution::disk_rates(
                    before,
                    after,
                    tick_ms.saturating_sub(*at_ms),
                    |name| hardware.storage.iter().any(|device| device.name == name),
                )
            });
        previous_disks = diskstats.map(|text| (text, tick_ms));
        let report = LoadReport {
            load,
            mem_available_bytes: read_mem_available(proc_root),
            disk_free_bytes,
            disk_total_bytes,
            host_disk_free_bytes,
            host_disk_total_bytes,
            gpu: None,
            hardware: Some(hardware.clone()),
            io_top,
            disk_rates,
        };
        sample_io = match client.send_report(bus, &report).await {
            Ok(asked) => asked,
            Err(e) => {
                eprintln!("depot probe: {}", plain(&e.message));
                false
            }
        };
        let wake = tokio::time::sleep(Duration::from_secs(interval.max(1)));
        tokio::pin!(wake);
        loop {
            tokio::select! {
                () = &mut wake => break,
                answer = async { pending.as_mut().expect("guarded").await }, if pending.is_some() => {
                    pending = None;
                    let timed_out = answer.as_ref().is_err_and(|e| crate::gpu_probe::is_timeout(e));
                    let hold = timed_out && !timed_out_before;
                    timed_out_before = timed_out;
                    if let Some(cards) = gpu_names(&answer) {
                        hardware.gpus = cards;
                    }
                    let gpu = GpuProbe::from_query(answer, expected);
                    if let (false, Some(fresh)) = (hold, read_load(proc_root)) {
                        let load = BusLoad { cpu_busy_pct: load.cpu_busy_pct, ..fresh };
                        let (disk_free_bytes, disk_total_bytes) = disk_figures(Path::new("/")).unzip();
                        let (host_disk_free_bytes, host_disk_total_bytes) = host_volume_figures(proc_root).unzip();
                        let report = LoadReport { load, mem_available_bytes: read_mem_available(proc_root), disk_free_bytes, disk_total_bytes, host_disk_free_bytes, host_disk_total_bytes, gpu: Some(gpu), hardware: Some(hardware.clone()), io_top: None, disk_rates: Vec::new() };
                        if let Err(e) = client.send_report(bus, &report).await {
                            eprintln!("depot probe: {}", plain(&e.message));
                        }
                    }
                }
            }
        }
    }
}

fn size(r: &ResourceRequest) -> String {
    format!(
        "{} cpu, {}",
        r.nano_cpus as f64 / 1e9,
        format_memory(r.memory_bytes)
    )
}

pub fn dropped_line(done: &busfactory_depot_core::api::CacheDropped) -> String {
    let skipped = if done.skipped.is_empty() {
        String::new()
    } else {
        format!(
            "; skipped {}: {}",
            done.skipped.len(),
            done.skipped.join("; ")
        )
    };
    if done.keys.is_empty() && done.skipped.is_empty() {
        return "no cache key matched, nothing dropped".to_string();
    }
    if done.destroying.is_empty() {
        return format!(
            "dropped {}: {} volumes, {} freed{skipped}",
            done.keys.join(", "),
            done.volumes,
            format_bytes(done.bytes)
        );
    }
    format!(
        "destroying {}: {} volumes ({}) not removed yet because a bus has not answered; it keeps trying, and busfactory depot cache list shows the key until they are gone{skipped}",
        done.destroying.join(", "),
        done.volumes,
        format_bytes(done.bytes)
    )
}

pub fn cache_lines(
    status: &busfactory_depot_core::api::CacheStatus,
    sort: Option<crate::cli::CacheSort>,
) -> Vec<String> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut keys: Vec<&busfactory_depot_core::api::CacheKeyInfo> = status.keys.iter().collect();
    match sort {
        Some(crate::cli::CacheSort::Size) => {
            keys.sort_by_key(|k| std::cmp::Reverse(k.copies.iter().map(|c| c.bytes).sum::<u64>()))
        }
        Some(crate::cli::CacheSort::Age) => keys.sort_by_key(|k| k.last_used_ms),
        None => {}
    }
    let mut lines = Vec::new();
    for key in keys {
        let pr = key.pr.map_or(String::new(), |pr| format!("  PR #{pr}"));
        let busy = if key.busy { "  busy" } else { "" };
        let held = if key.copies.is_empty() {
            "no copies".to_string()
        } else {
            format_bytes(key.copies.iter().map(|c| c.bytes).sum())
        };
        let idle_ms = now_ms.saturating_sub(key.last_used_ms);
        let age = match idle_ms {
            ms if ms >= 86_400_000 => format!("{}d", ms / 86_400_000),
            ms if ms >= 3_600_000 => format!("{}h", ms / 3_600_000),
            ms => format!("{}m", ms / 60_000),
        };
        lines.push(format!(
            "{}{pr}  {}  {}  generation {}{busy}  {held}  used {age} ago",
            plain(&key.key),
            plain(&key.platform),
            key.state,
            key.generation
        ));
        for copy in &key.copies {
            let doomed = if copy.doomed { "  going" } else { "" };
            lines.push(format!(
                "    {}  {}  {}{doomed}",
                plain(&copy.bus),
                plain(&copy.volume),
                format_bytes(copy.bytes)
            ));
        }
    }
    if status.keys.is_empty() {
        lines.push("no cache keys".to_string());
    }
    for left in &status.leftovers {
        lines.push(format!(
            "leftover: {} on {} has no key",
            plain(&left.volume),
            plain(&left.bus)
        ));
    }
    for over in &status.over_budget {
        lines.push(format!(
            "over budget: {} holds {} of {}",
            plain(&over.bus),
            format_bytes(over.bytes),
            format_bytes(over.max_bytes)
        ));
    }
    lines
}

fn placement_lines(placement: &Placement) -> Vec<String> {
    placement
        .buses
        .iter()
        .map(|bus| {
            let why = if bus.blockers.is_empty() && bus.remarks.is_empty() {
                "has room now".to_string()
            } else {
                bus.blockers
                    .iter()
                    .map(blocker)
                    .chain(bus.remarks.iter().map(|r| plain(r)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let scored = bus.score.map_or_else(String::new, |s| {
                let mut parts = vec![format!("room {}", s.room_permille)];
                parts.extend(s.io_pct.map(|p| format!("io {p}%")));
                parts.extend(match (s.cpu_busy_pct, s.cpu_pct) {
                    (Some(busy), Some(p)) => Some(format!("cpu {busy}% busy, pressure {p}%")),
                    (None, Some(p)) => Some(format!("cpu pressure {p}%")),
                    _ => None,
                });
                format!(" (score {}: {})", s.total_permille, parts.join(", "))
            });
            format!("bus     {}: {why}{scored}", plain(&bus.bus))
        })
        .collect()
}

fn blocker(b: &Blocker) -> String {
    let cpus = |n: u64| n as f64 / 1e9;
    let gib = |n: u64| n as f64 / f64::from(1u32 << 30);
    match b {
        Blocker::Cpu {
            wanted_nano_cpus,
            free_nano_cpus,
        } => format!(
            "cpu (wants {}, free {})",
            cpus(*wanted_nano_cpus),
            cpus(*free_nano_cpus)
        ),
        Blocker::Memory {
            wanted_bytes,
            free_bytes,
        } => format!(
            "memory (wants {:.1} GiB, free {:.1} GiB)",
            gib(*wanted_bytes),
            gib(*free_bytes)
        ),
        Blocker::Disk {
            wanted_bytes,
            free_bytes,
        } => format!(
            "disk (wants {}, budget left {})",
            format_bytes(*wanted_bytes),
            format_bytes(*free_bytes)
        ),
        Blocker::Platform { wanted, bus } => {
            format!("platform ({:?} wanted, bus is {:?})", wanted.arch, bus.arch)
        }
        Blocker::NotEligible => "not in this fleet".to_string(),
        Blocker::NotReady { availability } => {
            format!("not ready ({})", format!("{availability:?}").to_lowercase())
        }
        Blocker::Capability { missing } => format!("lacks the {missing} capability"),
    }
}

fn bus_or_target(passenger: &PassengerStatus) -> String {
    let waiting = matches!(
        passenger.state,
        PassengerState::Staging
            | PassengerState::Queued
            | PassengerState::Submitted
            | PassengerState::PendingCapacity
    );
    passenger
        .trip
        .bus_id
        .clone()
        .or_else(|| passenger.target.clone().filter(|_| waiting))
        .unwrap_or_default()
}

pub fn list_lines(page: &busfactory_depot_core::api::ListPage) -> Vec<String> {
    let named = page.passengers.iter().any(|p| p.queue.is_some());
    let queue_header = if named {
        format!("{:<10}  ", "QUEUE")
    } else {
        String::new()
    };
    let mut lines = vec![format!(
        "{:<36}  {:<21}  {:<12}  {:<28}  {:<28}  {:>9}  {:<8}  {queue_header}{:<24}  COMMAND",
        "PASSENGER", "STATE", "BY", "BUS", "OUTCOME", "PEAK", "CACHE", "REPO"
    )];
    for passenger in &page.passengers {
        let queue_cell = if named {
            format!("{:<10}  ", plain(passenger.queue_name()))
        } else {
            String::new()
        };
        lines.push(format!(
            "{:<36}  {:<21}  {:<12}  {:<28}  {:<28}  {:>9}  {:<8}  {queue_cell}{:<24}  {}",
            passenger.id.to_string(),
            passenger.state.as_str(),
            plain(&passenger.principal),
            plain(&bus_or_target(passenger)),
            plain(
                &passenger
                    .trip
                    .outcome
                    .as_ref()
                    .map_or_else(String::new, |o| o.summary())
            ),
            passenger
                .trip
                .peak_memory_bytes
                .map_or_else(|| "-".into(), format_bytes),
            passenger.trip.cache_start.map_or("-", |s| s.as_str()),
            plain(passenger.git_repo.as_deref().unwrap_or("")),
            plain(&passenger.request.argv.join(" "))
        ));
    }
    for w in &page.buses {
        lines.push(format!(
            "bus {}: reserved {} of {}",
            plain(&w.hostname),
            w.reserved.as_ref().map_or_else(|| "unknown".into(), size),
            size(&w.total)
        ));
    }
    lines
}

fn count_lines(counts: &[ParcelCount]) -> Vec<String> {
    counts
        .iter()
        .filter_map(|c| {
            let glob = plain(&c.glob);
            if c.kept < c.matched {
                Some(format!(
                    "{glob} matched {} files and only {} were kept",
                    c.matched, c.kept
                ))
            } else if c.matched == 0 {
                Some(format!("{glob} matched no files"))
            } else {
                None
            }
        })
        .collect()
}

fn describe(passenger: &PassengerStatus) {
    for line in describe_lines(passenger) {
        say(&line);
    }
}

pub fn estimate_note(passenger: &PassengerStatus) -> Option<String> {
    passenger
        .estimate
        .as_ref()
        .map(|estimate| format!("depot: estimate: {}", plain(&estimate.line())))
}

pub fn submit_note(reply: &SubmitResponse) -> Option<String> {
    reply
        .hint
        .as_ref()
        .map(|hint| format!("depot: {}", plain(hint)))
}

pub fn describe_lines(passenger: &PassengerStatus) -> Vec<String> {
    let mut lines = Vec::new();
    let mut say = |line: &str| lines.push(line.to_string());
    say(&format!("passenger      {}", passenger.id));
    say(&format!("state    {}", passenger.state.as_str()));
    if let Some(group) = &passenger.group {
        say(&format!("group    {}", plain(group)));
    }
    if let Some(queue) = &passenger.queue {
        say(&format!("queue    {}", plain(queue)));
    }
    if let Some(reason) = &passenger.reason {
        say(&format!("reason   {}", plain(reason)));
    }
    say(&format!(
        "command  {}",
        plain(&passenger.request.argv.join(" "))
    ));
    if let Some(repo) = &passenger.git_repo {
        say(&format!("repo     {}", plain(repo)));
    }
    say(&format!("wants    {}", size(&passenger.request.resources)));
    say(&format!("trip  {}", passenger.trip.number));
    if let Some(peak) = passenger.trip.peak_memory_bytes {
        say(&format!("peak     {}", format_bytes(peak)));
    }
    if let Some(anon) = passenger.trip.peak_anon_bytes {
        say(&format!("anon     {}", format_bytes(anon)));
    }
    if let Some(usec) = passenger.trip.cpu_usec {
        say(&format!("cpu time {:.1}s", usec as f64 / 1e6));
    }
    if let Some(submitter) = &passenger.submitter {
        say(&format!("submitter {}", plain(submitter)));
    }
    if let Some(estimate) = &passenger.estimate {
        say(&format!("estimate {}", estimate.line()));
    }
    if let Some(start) = passenger.trip.cache_start {
        say(&format!("cache    {}", start.as_str()));
    }
    if let Some(hint) = &passenger.hint {
        say(&format!("hint     {}", plain(hint)));
    }
    if let Some(placement) = &passenger.placement {
        if let Some(position) = placement.queue_position {
            say(&format!("queue    number {position}"));
        }
        for line in placement_lines(placement) {
            say(&line);
        }
    }
    let bus = bus_or_target(passenger);
    if !bus.is_empty() {
        say(&format!("bus   {}", plain(&bus)));
    }
    if let Some(outcome) = &passenger.trip.outcome {
        if let Some(code) = outcome.command_exit_code {
            say(&format!("exit     {code}"));
        }
        if let Some(message) = &outcome.message {
            say(&format!("ended    {}", plain(message)));
        }
    }
    lines
}

fn worktree(dir: &Path) -> Option<PathBuf> {
    dir.canonicalize()
        .ok()?
        .ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

fn workspace(
    config: &DepotConfig,
    here: &Path,
    asked: Option<&Path>,
) -> Result<Option<PathBuf>, DepotError> {
    let current = worktree(here);
    let real = match asked {
        Some(path) => here
            .join(path)
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| {
                DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("{} is not a directory", path.display()),
                )
            })?,
        None => match &current {
            Some(root) => root.clone(),
            None => return Ok(None),
        },
    };
    let configured = &config.client.workspace_roots;
    let allowed = if configured.is_empty() {
        current.is_some_and(|root| real.starts_with(root))
    } else {
        configured
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .any(|r| real.starts_with(r))
    };
    if !allowed {
        return Err(DepotError::new(
            ErrorCode::PermissionDenied,
            format!(
                "{} is outside the workspace roots; add it to client.workspace_roots in the depot config",
                real.display()
            ),
        ));
    }
    Ok(Some(real))
}

pub async fn stage_workspace(
    client: &dyn DepotClient,
    config: &DepotConfig,
    root: PathBuf,
) -> Result<String, DepotError> {
    let internal = |e: String| DepotError::new(ErrorCode::Internal, format!("packing: {e}"));
    let exclude = config.client.exclude.clone();
    let no_git = config.client.no_git;
    let limits = LuggageLimits {
        max_bytes: parse_bytes(&config.limits.max_luggage)?,
        ..LuggageLimits::default()
    };
    let mut scratch = tempfile::Builder::new();
    scratch.prefix("depot-luggage-");
    #[cfg(unix)]
    scratch.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let scratch = scratch.tempdir().map_err(|e| internal(e.to_string()))?;
    let archive = scratch.path().join("source.tar.zst");
    let (packed, archive) = tokio::task::spawn_blocking(move || {
        let options = PackOptions {
            exclude: &exclude,
            limits,
            progress: None,
            no_git,
        };
        pack(&root, &archive, &options).map(|packed| (packed, archive))
    })
    .await
    .map_err(|e| internal(e.to_string()))??;
    eprintln!(
        "depot: packed {} files, {} bytes (limits.max_luggage is {} bytes)",
        packed.manifest.file_count(),
        packed.manifest.total_bytes(),
        limits.max_bytes
    );
    if !packed.excluded.is_empty() {
        eprintln!(
            "depot: left out {} paths (secret patterns, nested repositories): {}",
            packed.excluded.len(),
            plain(
                &packed
                    .excluded
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        );
    }
    let asked = tokio::time::Instant::now();
    let mut pause = Duration::from_millis(250);
    let mut told = false;
    let staged = loop {
        match client.stage(&packed.manifest, &archive).await {
            Err(e) if e.code == ErrorCode::QuotaExceeded && asked.elapsed() < RECONNECT => {
                if !told {
                    told = true;
                    eprintln!("depot: waiting to send the source: {}", plain(&e.message));
                }
                let wait = match e.retry_after_seconds {
                    Some(seconds) => Duration::from_secs(seconds)
                        .saturating_add(Duration::from_millis(rand::random_range(0..=500)))
                        .max(Duration::from_millis(250))
                        .min(RECONNECT.saturating_sub(asked.elapsed())),
                    None => {
                        let wait = pause;
                        pause = (pause * 2).min(Duration::from_secs(1));
                        wait
                    }
                };
                tokio::time::sleep(wait).await;
            }
            reply => break reply?,
        }
    };
    eprintln!(
        "depot: source: {} files, luggage {}{}",
        packed.manifest.entries.len(),
        staged.digest,
        if staged.already_present {
            " (already there)"
        } else {
            ""
        }
    );
    Ok(staged.digest)
}

async fn send(
    passenger: PassengerArgs,
    config: &DepotConfig,
    client: &dyn DepotClient,
) -> Result<(SubmitResponse, String), DepotError> {
    let mut with_flag = config.clone();
    with_flag.client.no_git |= passenger.no_git;
    let config = &with_flag;
    let seconds = |d: Option<String>| d.as_deref().map(parse_duration_seconds).transpose();
    let mut env = BTreeMap::new();
    for pair in &passenger.env {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| DepotError::new(ErrorCode::InvalidArgument, "--env takes KEY=VALUE"))?;
        env.insert(key.to_string(), value.to_string());
    }
    let here = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidArgument,
                format!("current directory: {e}"),
            )
        })?;
    let root = workspace(config, &here, passenger.workspace.as_deref())?;
    let git_repo = busfactory_depot_core::request::git_repo_of(root.as_deref().unwrap_or(&here));
    if passenger.extra_workspaces.len() > MAX_EXTRA_LUGGAGE {
        return Err(DepotError::new(
            ErrorCode::InvalidArgument,
            format!("at most {MAX_EXTRA_LUGGAGE} --extra-workspace"),
        ));
    }
    let mut extras: Vec<(String, PathBuf)> = Vec::new();
    for pair in &passenger.extra_workspaces {
        let (name, dir) = pair
            .split_once('=')
            .filter(|(name, dir)| is_env_name(name) && !dir.is_empty())
            .ok_or_else(|| {
                DepotError::new(
                    ErrorCode::InvalidArgument,
                    "--extra-workspace takes NAME=DIR, where NAME is a variable name (letters, digits and _, not starting with DEPOT_)",
                )
            })?;
        if env.contains_key(name) || extras.iter().any(|(taken, _)| taken == name) {
            return Err(DepotError::new(
                ErrorCode::InvalidArgument,
                format!("{name} is set more than once"),
            ));
        }
        let tree = workspace(config, &here, Some(Path::new(dir)))?;
        extras.extend(tree.map(|tree| (name.to_string(), tree)));
    }
    let shown = root.as_deref().unwrap_or(&here).display().to_string();
    let under = root
        .as_deref()
        .and_then(|root| here.strip_prefix(root).ok())
        .filter(|under| !under.as_os_str().is_empty())
        .and_then(Path::to_str)
        .map(str::to_string);
    let pattern = |required| move |glob| ParcelPattern { glob, required };
    let any = passenger.platform == Some(PlatformChoice::Any);
    let platform = match passenger.platform {
        Some(PlatformChoice::Amd64) => Some(Platform { arch: Arch::Amd64 }),
        Some(PlatformChoice::Arm64) => Some(Platform { arch: Arch::Arm64 }),
        _ => None,
    };
    let branch = root
        .as_deref()
        .filter(|_| {
            passenger
                .profile
                .as_deref()
                .and_then(|name| config.profile(name).ok())
                .is_some_and(|p| p.cache_key.as_deref() == Some("branch"))
        })
        .and_then(|root| {
            let git = |args: &[&str]| {
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"])?;
            let repo_id = git(&["config", "--get", "remote.origin.url"]).unwrap_or_else(|| {
                root.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            Some(busfactory_depot_core::request::branch_key(
                &repo_id, &branch,
            ))
        });
    let spec = PassengerSpec {
        argv: passenger.argv,
        profile: passenger.profile,
        cpu: passenger.cpu,
        memory: passenger.memory,
        disk: passenger.disk,
        image: passenger.image,
        platform,
        cwd: passenger.cwd.or(under),
        execution_timeout_seconds: seconds(passenger.timeout)?,
        queue_timeout_seconds: seconds(passenger.queue_timeout)?,
        priority: passenger.priority,
        requires: passenger
            .requires
            .into_iter()
            .chain(placement_labels(
                passenger.cpu_model.as_deref(),
                passenger.bus.as_deref(),
            )?)
            .collect(),
        gpus: passenger.gpus,
        retries: passenger.retries,
        retry_on_timeout: passenger.retry_on.is_some(),
        env,
        parcels: passenger
            .parcels
            .into_iter()
            .map(pattern(false))
            .chain(passenger.required_parcels.into_iter().map(pattern(true)))
            .collect(),
        idempotency_key: passenger.idempotency_key,
        cache_key: passenger.cache_key,
        pr: passenger.pr,
        repo: passenger.repo,
        cache_reset: passenger.cache_reset,
        class: passenger.class,
        submitter: passenger.submitter,
        queue: passenger.queue,
        group: passenger
            .group
            .or_else(|| std::env::var("DEPOT_GROUP").ok().filter(|g| !g.is_empty())),
        branch,
        project: passenger.project,
        driver: passenger.driver,
        ..PassengerSpec::default()
    };
    let asked_any = any
        || spec
            .profile
            .as_deref()
            .and_then(|name| config.profile(name).ok())
            .is_some_and(|p| p.platform == Some(ProfilePlatform::Any));
    let known = config.with_fleet_images(client).await;
    let (mut request, note) = if any {
        (known.any_arch(spec)?, None)
    } else {
        known.request_noted(spec)?
    };
    if let Some(note) = note {
        eprintln!("depot: {note}");
    }
    if let Ok(fleet) = client.images().await {
        let wanted =
            std::iter::once(&request.image).chain(request.alternatives.iter().map(|a| &a.image));
        for image in wanted {
            if !fleet.images.contains_key(image) {
                return Err(unknown_image_alias(image, &fleet.images));
            }
        }
    }
    for said in root
        .as_deref()
        .map(|root| busfactory_depot_core::toolchain::warnings(&known, &request, root))
        .unwrap_or_default()
    {
        eprintln!("depot: warning: {said}");
    }
    match root {
        Some(root) => {
            let digest = stage_workspace(client, config, root).await?;
            request.luggage = Some(digest);
        }
        None => eprintln!(
            "depot: not in a git worktree, so no source is sent; the command runs on the image alone"
        ),
    }
    for (name, tree) in extras {
        let digest = stage_workspace(client, config, tree).await?;
        request.extra_luggage.insert(name, digest);
    }
    let (reply, fell_back) = submit_portable(client, &request, !asked_any, git_repo.as_deref())
        .await
        .inspect_err(|e| {
        if e.code == ErrorCode::CoordinatorUnavailable {
            eprintln!(
                "depot: the passenger may have been accepted; to try again without making a second one, add --idempotency-key {}",
                request.idempotency_key
            );
        }
    })?;
    if let Some(said) = fell_back {
        eprintln!("depot: {said}");
    }
    if let Some(note) = submit_note(&reply) {
        eprintln!("{note}");
    }
    Ok((reply, shown))
}

#[derive(Clone, Copy, PartialEq)]
enum To {
    Streams,
    Stderr,
    Pages,
}

fn print(page: &LogPage, to: To) {
    if to == To::Pages {
        say_json(page);
        return;
    }
    for chunk in &page.chunks {
        let _ = match (to, chunk.stream) {
            (To::Streams, LogStream::Stdout) => {
                let mut out = std::io::stdout().lock();
                out.write_all(chunk.data.as_bytes())
                    .and_then(|()| out.flush())
            }
            (To::Streams, _) => std::io::stderr().write_all(chunk.data.as_bytes()),
            _ => {
                let safe: String = chunk
                    .data
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect();
                std::io::stderr().write_all(safe.as_bytes())
            }
        };
    }
}

async fn follow(
    client: &dyn DepotClient,
    passenger: TicketId,
    mut cursor: u64,
    forever: bool,
    to: To,
) -> Result<(u64, bool), DepotError> {
    let mut lost: Option<tokio::time::Instant> = None;
    let mut reached = false;
    let mut state: Option<PassengerState> = None;
    let mut told: Option<(Option<String>, tokio::time::Instant)> = None;
    let mut cut = false;
    loop {
        let page = match client.logs(passenger, cursor, MAX_LOG_PAGE_BYTES).await {
            Ok(page) => page,
            Err(e) if forever && reached && e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("depot: lost the coordinator, trying again: {}", e.message);
                    tokio::time::Instant::now()
                });
                if since.elapsed() >= RECONNECT {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        lost = None;
        reached = true;
        let quiet = page.chunks.is_empty();
        if !quiet || (to == To::Pages && (page.eof || !forever)) {
            print(&page, to);
        }
        if (page.truncated || page.purged_by.is_some()) && !cut {
            cut = true;
            match &page.purged_by {
                Some(limit) => eprintln!(
                    "depot: the output and parcels were purged by the cleanup, limit {limit}"
                ),
                None => {
                    eprintln!("depot: some output was dropped to stay inside the fleet's log limit")
                }
            }
        }
        cursor = page.next_cursor;
        if page.eof || (quiet && !forever) {
            return Ok((cursor, page.eof));
        }
        if quiet {
            let asked = tokio::time::Instant::now();
            match client.wait_change(passenger, MAX_WAIT_MS).await {
                Ok(now) => {
                    let changed = state != Some(now.passenger.state);
                    let reworded = told.as_ref().is_some_and(|(reason, at)| {
                        *reason != now.passenger.reason && at.elapsed() >= REASON_AGAIN
                    });
                    if to == To::Streams && (changed || reworded) {
                        state = Some(now.passenger.state);
                        told = Some((now.passenger.reason.clone(), tokio::time::Instant::now()));
                        let name = now.passenger.state.as_str();
                        match (&now.passenger.trip.bus_id, &now.passenger.reason) {
                            (Some(bus), _) if now.passenger.state == PassengerState::Running => {
                                let named = client.buses().await.ok().and_then(|reply| {
                                    reply
                                        .buses
                                        .iter()
                                        .find(|listed| listed.id == *bus)
                                        .map(|listed| listed.display_name().to_owned())
                                });
                                eprintln!(
                                    "depot: {name} on {} ({})",
                                    plain(named.as_deref().unwrap_or(bus)),
                                    now.passenger.request.platform.arch.as_str()
                                );
                            }
                            (_, Some(reason)) => eprintln!("depot: {name}: {}", plain(reason)),
                            _ => eprintln!("depot: {name}"),
                        }
                    }
                }
                Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {}
                Err(e) => return Err(e),
            }
            if asked.elapsed() < Duration::from_millis(200) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn run_passenger(
    passenger: PassengerArgs,
    cancel_on_interrupt: bool,
    config: &DepotConfig,
    client: &dyn DepotClient,
    json: bool,
    sessions: &Path,
) -> Result<u8, DepotError> {
    let pending = match register::before(&passenger, sessions) {
        Ok(pending) => pending,
        Err(code) => return Ok(code),
    };
    let (reply, workspace) = send(passenger, config, client).await?;
    let id = reply.ticket_id;
    let registered = match pending.after(&reply, &workspace) {
        Ok(registered) => registered,
        Err(code) => {
            eprintln!("depot: passenger {id}");
            if json {
                say_json(&register::with_registered(&reply, false));
            }
            return Ok(code);
        }
    };
    let to = if json { To::Stderr } else { To::Streams };
    let followed = async {
        eprintln!("depot: passenger {id}");
        follow(client, id, 0, true, to).await?;
        wait(client, id, None).await
    };
    let finished = |waited: &WaitResponse| {
        if json {
            say_json(&register::with_registered(waited, registered));
        }
        if let Some(note) = estimate_note(&waited.passenger) {
            eprintln!("{note}");
        }
        let outcome = waited.passenger.trip.outcome.as_ref();
        let code = outcome.map_or(exit::UNKNOWN, |o| o.exit_code());
        if code != 0 {
            let why = outcome.and_then(|o| o.message.as_deref()).unwrap_or("");
            eprintln!(
                "depot: passenger {id} ended {} {}",
                waited.passenger.state.as_str(),
                plain(why)
            );
        }
        code
    };
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        waited = followed => return waited.map(|w| finished(&w)),
    }
    if !cancel_on_interrupt {
        eprintln!("depot: detached; passenger {id} goes on. Come back with: busfactory depot logs {id} --follow");
        return Ok(INTERRUPTED);
    }
    eprintln!("depot: cancelling passenger {id}; interrupt again to stop waiting for it");
    client.cancel(id).await?;
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        waited = wait(client, id, Some(RECONNECT)) => {
            let waited = waited?;
            if waited.terminal {
                return Ok(finished(&waited));
            }
        }
    }
    eprintln!(
        "depot: the cancel is asked for but not confirmed; see: busfactory depot status {id}"
    );
    Ok(INTERRUPTED)
}

async fn wait(
    client: &dyn DepotClient,
    passenger: TicketId,
    limit: Option<Duration>,
) -> Result<WaitResponse, DepotError> {
    let started = tokio::time::Instant::now();
    client.status(passenger).await?;
    let mut lost: Option<tokio::time::Instant> = None;
    loop {
        let left = limit.map(|l| l.saturating_sub(started.elapsed()));
        let slice = left.map_or(MAX_WAIT_MS, |l| {
            u64::try_from(l.as_millis()).map_or(MAX_WAIT_MS, |ms| ms.min(MAX_WAIT_MS))
        });
        let asked = tokio::time::Instant::now();
        match client.wait(passenger, slice).await {
            Ok(reply) if reply.terminal => return Ok(reply),
            Ok(reply) => {
                lost = None;
                if left.is_some_and(|l| l.is_zero()) {
                    return Ok(reply);
                }
                if asked.elapsed() < Duration::from_millis(200) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("depot: lost the coordinator, trying again: {}", e.message);
                    asked
                });
                if since.elapsed() >= RECONNECT || left.is_some_and(|l| l.is_zero()) {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

async fn wait_many(
    client: &dyn DepotClient,
    passengers: &[TicketId],
    all: bool,
    limit: Option<Duration>,
) -> Result<WaitManyResponse, DepotError> {
    let started = tokio::time::Instant::now();
    let mut lost: Option<tokio::time::Instant> = None;
    loop {
        let left = limit.map(|l| l.saturating_sub(started.elapsed()));
        let slice = left.map_or(MAX_WAIT_MS, |l| {
            u64::try_from(l.as_millis()).map_or(MAX_WAIT_MS, |ms| ms.min(MAX_WAIT_MS))
        });
        let asked = tokio::time::Instant::now();
        match client.wait_many(passengers, all, slice).await {
            Ok(reply) if reply.done => return Ok(reply),
            Ok(reply) => {
                lost = None;
                if left.is_some_and(|l| l.is_zero()) {
                    return Ok(reply);
                }
                if asked.elapsed() < Duration::from_millis(200) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            Err(e) if e.code == ErrorCode::CoordinatorUnavailable => {
                let since = *lost.get_or_insert_with(|| {
                    eprintln!("depot: lost the coordinator, trying again: {}", e.message);
                    asked
                });
                if since.elapsed() >= RECONNECT || left.is_some_and(|l| l.is_zero()) {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e),
        }
    }
}
