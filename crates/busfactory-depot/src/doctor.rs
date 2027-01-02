use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use busfactory_depot_core::api::ListQuery;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{discover, DepotConfig, RETRY_BRAKE_REASON};
#[cfg(feature = "driver-swarm")]
use busfactory_depot_core::driver::Driver;
use busfactory_depot_core::driver::{Capabilities, DriverError};
use busfactory_depot_core::journal_disk;
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{
    Availability, BusInfo, DepotError, ErrorCode, PassengerState, PassengerStatus, Platform,
};
use serde::Serialize;

use crate::client::{coordinator_url, HttpClient, COORDINATOR_URL_ENV};
use crate::drivers::FleetService;

const PROBE: Duration = Duration::from_secs(15);

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
struct Check {
    id: String,
    check: String,
    verdict: Verdict,
    detail: String,
    fix: String,
    #[serde(skip)]
    auto: Option<Auto>,
}

#[derive(Debug)]
enum Auto {
    Setting(String, String),
    Bus(String),
    Reload,
}

const CHECKS: &[(&str, &str, &str)] = &[
    ("client", "every depot command fails to find the coordinator or its token", "busfactory depot config set client.url <coordinator url>, and client.token_file <path>"),
    ("coordinator", "the coordinator does not answer", "busfactory depot serve on the coordinator's host, or busfactory depot config set client.url <url> if it moved"),
    ("discovery", "the coordinator moved and clients still use the old address", "busfactory doctor --depot --fix discovery, or busfactory depot config set client.url <published url>"),
    ("over-ask", "more than a set share of recent passengers asked for over twice the memory they used", "busfactory depot estimates names who; ask for less, or give the profile a smaller reserve_memory"),
    ("queue", "passengers wait so long they time out in the queue", "busfactory depot queue, then add a bus or raise limits.queue_timeout_seconds"),
    ("stuck", "a passenger sits in submitted, starting or collecting", "busfactory depot cancel --force <passenger>, then busfactory depot retry <passenger>"),
    ("leftover", "a container is still running after its passenger was removed", "ssh <bus> docker rm -f <container>"),
    ("fleet-services", "the registry or guard service is down or failing", "docker service ps <service> --no-trunc on the manager, then redeploy the registry or guard stack"),
    ("driver", "a driver does not answer, or declares less than the passengers need", "busfactory doctor --depot names what it can and cannot do; fix the manager it talks to, see docs/depot/DRIVER-CONTRACT.md"),
    ("gpu", "a bus lists fewer cards than it should or a card probe fails", "busfactory depot buses, then check nvidia-smi on the bus and the probe's gpu_image"),
    ("gone-buses", "a bus left the fleet and nobody removed it", "busfactory depot bus check-out <name> if the bus left on purpose, else bring it back and relabel it"),
    ("expected-buses", "a bus in the expected list is not taking passengers", "busfactory depot buses for the reason per bus; busfactory depot bus check-out <name> to take one out on purpose"),
    ("label-drift", "a guard runs on a bus that has lost its depot label", "busfactory depot bus check-in <bus> puts the label back (doctor --fix label-drift does this only for a bus the roster has in), busfactory depot yard maintain <bus> keeps the bus out on purpose"),
    ("control-eligible", "the coordinator's own bus takes passengers", "busfactory depot bus role <bus> control keeps passengers off the bus that runs the coordinator, busfactory depot bus role <bus> bus (with server.reserve) lets it take passengers, which is also how to undo doctor --fix control-eligible, except that the fix sets a bus the roster has in to out, so after the bus role run busfactory depot bus check-in <bus>"),
    ("no-load-report", "a guard does not report load, so placement is blind", "the operator runs busfactory depot guard update <bus> on the manager, because it needs the docker CLI there and the coordinator's container has none, then watches busfactory depot buses for the load column; a bus with no depot-guard service gets one first, from the depot-setup join step or with docker service create as docs/depot/INSTALL.md shows"),
    ("io-attribution", "io pressure stays high and nobody can say who writes, because the guard has no cgroup mount", "the operator runs docker service update --detach --mount-add type=bind,src=/sys/fs/cgroup,dst=/host/cgroup,readonly depot-guard-<bus> on the manager (the mount is read-only and the probe only reads io.stat), then busfactory depot buses during the next plateau names the top users"),
    ("disk-floor", "a bus is held because its Docker disk is under limits.disk_floor_percent or the byte floor", "busfactory depot buses names the free space; free space on the bus (docker system prune there, or busfactory depot cache drop <key>), or set limits.disk_floor_bytes and run busfactory depot reload; update the guards one bus at a time so only one bus is checked against the floor at once"),
    ("drive-wear", "a disk of a bus has less than a year of writes left at the rate it is used, is past its rated writes, or reports a failing health check", "busfactory depot buses for the numbers per disk, then plan the replacement before the years run out; a rating in [buses.<name>.drive_tbw] for the disk replaces the table's"),
    ("drive-reader", "drive counters are switched on for a bus but nothing is read, because the smartctl image or the bus's engine address is missing", "set fleet.smartctl_image to an image that has smartctl and pull it on the bus, give the bus an address in fleet.bus_engines (a restart picks that one up), then busfactory depot reload"),
    ("automatic-retries", "passengers retry again and again, or the retry brake holds them", "busfactory depot buses and busfactory depot passengers to see which bus or image is failing passengers; limits.max_auto_retries_per_hour is the brake holding retries back"),
    ("restart-unexplained", "the coordinator restarted and nobody knows why", "busfactory depot audit --since 1h to see what started and stopped the coordinator, restart with busfactory depot restart --reason \"<why>\", and apply config changes with busfactory depot reload instead of restarting"),
    ("roster-config-diff", "the roster and fleet.expected_buses disagree", "busfactory doctor --depot --fix roster-config-diff=<bus> runs busfactory depot bus check-in <bus> through the coordinator for a Swarm bus the roster does not know yet; for any other difference make [fleet] expected_buses in the coordinator's config match the roster and run busfactory depot reload (doctor never changes a bus the roster has out or in maintenance)"),
    ("config-unapplied", "the coordinator's config file was edited but not reloaded, so it still runs the old settings", "busfactory doctor --depot --fix config-unapplied has the coordinator reload its own file through its API and records it in the audit (busfactory depot reload does the same from any client with an operator token); keys listed as needing a restart take busfactory depot restart --reason \"<why>\""),
    ("pins-off", "fleet.pins is false and a passenger has waited for room past fleet.pin_after_seconds, so a big passenger is not protected from starvation", "add pins = true under [fleet] in the coordinator's config (pin_after_seconds defaults to 3600), then busfactory depot reload"),
    ("buses", "a bus is not taking passengers", "busfactory depot buses for the reason per bus"),
    ("manager", "the coordinator's bus is not a Swarm manager", "on the coordinator's host: docker info, and docker swarm init or docker swarm join if this bus is not a manager"),
    ("profiles", "a profile asks for more than any bus has", "edit [profiles.<name>] in the coordinator's config so each fits a bus"),
    ("images-drift", "the client config lists images that differ from the fleet's", "remove [images] from this config, the coordinator's list is used"),
    ("images", "no image is approved", "add [images.<alias>] to the coordinator's config"),
    ("image", "an approved image is missing or does not fit any bus", "docker pull the image into the registry on the manager, or label a bus of the image's arch"),
    ("profile", "a profile names an image the fleet does not approve", "set the profile's image to one the fleet approves, or approve it in the coordinator's config"),
    ("journal-slow", "journal writes are slow and every handler lags", "busfactory depot disk-probe, then busfactory depot state move --to <dir on the best volume> with the coordinator stopped (server.journal_volume pins the answer)"),
    ("blob-on-journal", "passenger output and luggage share the journal's slow volume", "busfactory depot state move --to <dir> --blobs <dir on a big volume>, or set server.blob_dir and restart"),
    ("state-volume", "the volume holding the coordinator's state has less free than the floor, or the floor holds the ceiling in force below cleanup.state_dir_ceiling, or the free space is under 1.5 times the floor", "free space on that volume (old backups, images or anything else on the same disk), lower cleanup.state_dir_ceiling, or move server.state_dir and server.blob_dir to a bigger volume; limits.disk_floor_percent and limits.disk_floor_bytes set the floor, the same one the buses use, then busfactory depot reload"),
    ("state-ceiling", "output, parcels and luggage are over cleanup.state_dir_ceiling and the cleanup can take no more", "raise [cleanup] state_dir_ceiling in the coordinator's config when the disk has the room, then busfactory depot reload (a restart gives you 30 minutes in which no result is deleted for the ceiling); otherwise wait for results to pass 24 hours, or send less with each passenger (smaller parcels, a smaller source)"),
    ("pass-over-budget", "reconcile passes keep running past limits.pass_budget_ms", "busfactory depot queue for the slowest phase, then raise limits.pass_budget_ms only if the pass is legitimately long, else look at the journal disk (busfactory doctor --depot, journal-slow)"),
    ("stop-unconfirmed", "a cancelled passenger stays cancel_requested because the bus never confirms the stop", "busfactory depot buses for the bus, ssh <bus> docker rm -f <container> if it still runs, then busfactory depot cancel --force <passenger>"),
    ("docker-root-network", "Docker's data root sits on a network mount and passengers crawl", "set data-root in /etc/docker/daemon.json to a local disk and restart Docker with no passengers running (needs root, so doctor only prints it); busfactory depot yard maintain <bus> first"),
    ("timeouts", "timeouts are shorter than the durations the journal holds", "busfactory depot tune, then set the timeouts it names"),
    ("backup", "the last backup or restore drill is overdue", "busfactory depot backup-status, then busfactory depot backup-drill <dir>"),
    ("cache-leftovers", "a saved cache volume sits on a bus with no cache key behind it", "busfactory depot cache list names it; docker volume rm <volume> on that bus once no passenger mounts it"),
    ("cache-over-budget", "a bus holds more saved cache than cache.max_bytes_per_bus", "busfactory depot cache list, then busfactory depot cache drop <key> for the oldest, or raise [cache] max_bytes_per_bus"),
    ("cache-destroy-pending", "a cache key has been destroying for a long time because a bus does not answer", "busfactory depot cache list shows the key as destroying and its buses; bring the bus back, or busfactory depot cache drop --forget-bus <bus> when it is gone for good"),
    ("cache-shared-volume", "a bus's work_volume points at a device, so every cache key on it would share one directory and keyed passengers run there without a saved cache", "remove work_volume from [buses.<name>] (or its device entry) so each cache key gets its own named volume, then busfactory depot reload"),
    ("cache-no-engine", "keyed passengers are in use but a bus has no fleet.bus_engines or cleanup.docker_hosts entry, so it cannot hold per-key volumes and keyed passengers there run without a saved cache", "set [fleet.bus_engines] <bus> = \"unix:///...\" or a loopback tcp:// address the coordinator can reach (an ssh-forwarded socket or a TLS socket proxy), then busfactory depot restart --reason \"bus engine for <bus>\", since a reload keeps fleet.bus_engines as it was"),
    ("registry-unused", "the registry holds much that no approved image, running service or newest-per-repo rule needs", "busfactory depot registry prune --dry-run on the manager says what would go; without --dry-run it deletes those manifests and garbage collects with the registry stopped for a moment, so run it when no passenger is starting (a registry started before REGISTRY_STORAGE_DELETE_ENABLED=true was added must be recreated with it first, see docs/depot/DEPLOY.md step 4)"),
    ("reapable", "exited task containers of finished trips sit on a bus and cleanup.reap is report", "run the ssh <bus> docker rm <container> lines the check prints, or set [cleanup] reap = \"on\" in the coordinator's config and run busfactory depot reload so the coordinator removes them itself"),
    ("client-version", "the client and the coordinator run different builds, or the coordinator is too old to say", "update the older side: deploy the coordinator build with busfactory depot restart --reason \"<build>\" (DEPLOY.md, \"Deploying a new build\") or install the client of the same build (tools/macos-client.sh on a Mac); busfactory version prints the client's, busfactory depot status the coordinator's"),
    ("register", "nothing to fix", "nothing to fix"),
];

const RENAMED: &[(&str, &str)] = &[
    ("journal-disk", "journal-slow"),
    ("guard-without-label", "label-drift"),
    ("load-report", "no-load-report"),
    ("control-bus", "control-eligible"),
    ("last-start", "restart-unexplained"),
    ("roster", "roster-config-diff"),
];

fn slug(name: &str) -> String {
    let plain = name.to_lowercase().replace(' ', "-");
    RENAMED
        .iter()
        .find(|(from, _)| *from == plain)
        .map_or(plain, |(_, to)| (*to).to_owned())
}

fn fix_text(id: &str) -> &'static str {
    CHECKS
        .iter()
        .find(|(key, _, _)| {
            id == *key
                || id
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with('-'))
        })
        .map_or("", |(_, _, fix)| fix)
}

#[derive(Serialize)]
struct Bus {
    hostname: String,
    id: String,
    availability: Availability,
    not_taking_passengers: Vec<String>,
}

#[derive(Serialize)]
pub struct Report {
    ok: bool,
    checks: Vec<Check>,
    buses: Vec<Bus>,
}

pub fn driver_detail(capabilities: &Capabilities, health: &Result<String, String>) -> String {
    let (can, cannot): (Vec<_>, Vec<_>) = [
        ("own_queue", capabilities.own_queue),
        ("bus_gate", capabilities.bus_gate),
        ("reports_reservations", capabilities.reports_reservations),
        ("gpus", capabilities.gpus),
        ("sidecars", capabilities.sidecars),
        ("volumes", capabilities.volumes),
        ("secret_files", capabilities.secret_files),
        ("hard_limits", capabilities.hard_limits),
        ("nested_engine", capabilities.nested_engine),
        ("quiet_host", capabilities.quiet_host),
        ("outlives_driver", capabilities.outlives_driver),
    ]
    .into_iter()
    .partition(|(_, declared)| *declared);
    let names = |list: Vec<(&str, bool)>| {
        list.into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let health = match health {
        Ok(what) => format!("answers: {what}"),
        Err(why) => format!("does not answer: {why}"),
    };
    format!(
        "contract {}; delivery {:?}; can {}; cannot {}; {health}",
        capabilities.contract,
        capabilities.delivery,
        names(can),
        names(cannot)
    )
}

fn gpu_checks(buses: &[BusInfo]) -> Vec<Check> {
    buses
        .iter()
        .flat_map(|bus| {
            bus.gpus
                .problem
                .iter()
                .chain(&bus.gpus.unhealthy)
                .map(|why| check(format!("gpu {}", bus.hostname), Verdict::Warn, why.clone()))
        })
        .collect()
}

fn unapplied_check(answer: &Result<crate::restart::ConfigChanges, DepotError>) -> Option<Check> {
    let changes = match answer {
        Ok(changes) => changes,
        Err(e) if e.code == ErrorCode::InvalidConfig => {
            return Some(with_fix(
                check(
                    "config unapplied",
                    Verdict::Warn,
                    format!("the coordinator cannot load its config file, so the next reload keeps the old settings and a restart would not come up: {}", e.message),
                ),
                "fix the coordinator's config file where the message says, then busfactory depot reload (or busfactory doctor --depot --fix config-unapplied once doctor sees the changes)".to_owned(),
            ));
        }
        Err(_) => return None,
    };
    let reloadable = !changes.changed.is_empty();
    let pinned = !changes.restart_needed.is_empty();
    if !reloadable && !pinned {
        return None;
    }
    let mut said = Vec::new();
    let mut fixes = Vec::new();
    if reloadable {
        said.push(format!(
            "the coordinator's config file changes {} and the coordinator has not reloaded it",
            changes.changed.join(", ")
        ));
        fixes.push("busfactory doctor --depot --fix config-unapplied has the coordinator reload its file through its API and records it in the audit".to_owned());
    }
    if pinned {
        let keys = changes.restart_needed.join(", ");
        said.push(format!(
            "the file also changes {keys}, which only a restart applies"
        ));
        fixes.push(format!(
            "{keys} take busfactory depot restart --reason \"<why>\" on the manager"
        ));
    }
    let mut found = with_fix(
        check("config unapplied", Verdict::Warn, said.join("; ")),
        fixes.join("; "),
    );
    found.auto = reloadable.then_some(Auto::Reload);
    Some(found)
}

pub async fn fix_reload(config: &DepotConfig) -> Result<(String, Option<DepotError>), DepotError> {
    let done = HttpClient::connect(config)?.reload().await?;
    let restart = if done.restart_needed.is_empty() {
        String::new()
    } else {
        format!("; {} still need a restart", done.restart_needed.join(", "))
    };
    let fix = format!(
        "busfactory depot reload through the coordinator's API (changed {}{restart})",
        if done.changed.is_empty() {
            "nothing".to_owned()
        } else {
            done.changed.join(", ")
        }
    );
    let detail =
        serde_json::json!({"changed": done.changed, "restart_needed": done.restart_needed});
    let audit = record_fix(config, "config-unapplied", &fix, detail)
        .await
        .err();
    Ok((fix, audit))
}

fn roster_checks(members: &[crate::roster::Member], expected: &[String]) -> Vec<Check> {
    use crate::roster::Difference;
    let differences = crate::roster::config_differences(members, expected);
    if differences.is_empty() {
        return if members.is_empty() {
            Vec::new()
        } else {
            vec![check(
                "roster",
                Verdict::Ok,
                "fleet.expected_buses and the roster agree",
            )]
        };
    }
    differences
        .iter()
        .map(|difference| {
            let found = check("roster", Verdict::Warn, difference.to_string());
            match difference {
                Difference::Unknown(name) => {
                    let mut found = with_fix(found, format!("busfactory doctor --depot --fix roster-config-diff={name} runs busfactory depot bus check-in {name} through the coordinator while {name} is a Swarm bus the roster does not know, or take {name} out of [fleet] expected_buses in the coordinator's config and run busfactory depot reload"));
                    found.auto = Some(Auto::Bus((*name).to_owned()));
                    found
                }
                Difference::NotIn(name, member) => with_fix(found, format!("the roster has {name} {} on purpose, so doctor leaves it: take {name} out of [fleet] expected_buses in the coordinator's config and run busfactory depot reload, or run busfactory depot bus check-in {name} yourself if it should take passengers again", member.standing.as_str())),
                Difference::Unlisted(member) => with_fix(found, format!("add \"{}\" to [fleet] expected_buses in the coordinator's config and run busfactory depot reload (busfactory doctor --depot --fix config-unapplied does that reload once the file is saved)", member.hostname)),
            }
        })
        .collect()
}

fn load_report_checks(
    buses: &[BusInfo],
    reported: &[BusInfo],
    guards: Option<&[String]>,
) -> Vec<Check> {
    let on = buses.iter().find(|w| w.hosts_coordinator).map_or_else(
        || "on the manager".to_owned(),
        |w| format!("on {}, the manager,", w.hostname),
    );
    let with_reported_load: Vec<BusInfo> = buses
        .iter()
        .map(|w| BusInfo {
            load: w
                .load
                .or_else(|| reported.iter().find(|r| r.id == w.id).and_then(|r| r.load)),
            ..w.clone()
        })
        .collect();
    busfactory_depot_core::fleet_watch::silent_buses(&with_reported_load)
        .into_iter()
        .filter_map(|why| buses.iter().find(|w| why.starts_with(&format!("{} ", w.hostname))))
        .map(|w| {
            let host = &w.hostname;
            let arch = w.platform.arch.as_str();
            let candidates = crate::guard::names_of(w, buses);
            let service = guards.map(|names| {
                candidates
                    .iter()
                    .find_map(|wanted| names.iter().find_map(|n| n.strip_prefix("depot-guard-").filter(|bus| bus.eq_ignore_ascii_case(wanted))))
            });
            let image = format!("(when setup.toml beside the config lists no guard_images entry for {arch}, first build and push one with tools/depot-guard-image.sh --push {arch} <registry> on an {arch} machine and list the digest it prints under [guard_images] {arch}, or pass that digest as --image)");
            let named = candidates.last().copied().unwrap_or(host);
            let fix = match service {
                Some(Some(bus)) => format!("the operator runs busfactory depot guard update {bus} {on} since it needs the docker CLI there and the coordinator's container has none {image}, then watches busfactory depot buses for the load column"),
                Some(None) => format!("{host} has no depot-guard service, so there is no guard to update: the operator creates depot-guard-{named} {on} with the depot-setup join step for {named} and a guard image for {arch} under [guard_images] in setup.toml (tools/depot-guard-image.sh --push {arch} <registry> builds one), or with docker service create as docs/depot/INSTALL.md shows"),
                None => format!("the operator runs busfactory depot guard update {named} {on} since it needs the docker CLI there and the coordinator's container has none {image}, then watches busfactory depot buses for the load column; when it says {named} has no guard service, create depot-guard-{named} as docs/depot/INSTALL.md shows"),
            };
            with_fix(
                check(
                    "load report",
                    Verdict::Fail,
                    format!("{host} takes passengers but sent no load report in the last minute, so the pressure limits do not apply to it"),
                ),
                fix,
            )
        })
        .collect()
}

fn disk_floor_checks(config: &DepotConfig, buses: &[BusInfo]) -> Vec<Check> {
    let limits = &config.limits;
    buses
        .iter()
        .filter_map(|w| {
            let figures = w.disk.filter(|disk| disk.free.is_some() && disk.total.is_some());
            match figures {
                Some(disk) => disk
                    .below_floor(
                        limits.disk_floor_percent,
                        limits.floor_bytes(disk.total.unwrap_or(0)),
                    )
                    .or_else(|| {
                        disk.host_below_floor(
                            limits.disk_floor_percent,
                            limits.floor_bytes(disk.host_total.unwrap_or(0)),
                        )
                    })
                    .map(|why| check("disk floor", Verdict::Warn, format!("{} is held: {why}", w.hostname))),
                None => Some(check(
                    "disk floor",
                    Verdict::Ok,
                    format!(
                        "{} has no disk figures yet, so the free-space floor ({}% free, or limits.disk_floor_bytes) is not checked; it applies as soon as its guard reports, so free that much on the bus first",
                        w.hostname, limits.disk_floor_percent
                    ),
                )),
            }
        })
        .collect()
}

fn drive_checks(
    config: &DepotConfig,
    buses: &[BusInfo],
    life: &BTreeMap<String, Vec<busfactory_depot_core::drive_life::DriveLife>>,
) -> Vec<Check> {
    let mut found = Vec::new();
    for bus in buses {
        let declared = config
            .buses
            .get(&bus.hostname)
            .or_else(|| config.buses.get(&bus.id));
        if !declared.is_some_and(|declared| declared.drive_counters) {
            continue;
        }
        let engine = config.fleet.bus_engines.contains_key(&bus.hostname)
            || config.fleet.bus_engines.contains_key(&bus.id)
            || config.cleanup.docker_hosts.contains_key(&bus.hostname);
        if config.fleet.smartctl_image.is_none() {
            found.push(check(
                format!("drive reader {}", bus.hostname),
                Verdict::Warn,
                format!(
                    "{}: drive counters are on but fleet.smartctl_image is not set, so nothing is read",
                    bus.hostname
                ),
            ));
        } else if !engine {
            found.push(check(
                format!("drive reader {}", bus.hostname),
                Verdict::Warn,
                format!(
                    "{}: drive counters are on but fleet.bus_engines has no address for the bus, so nothing is read",
                    bus.hostname
                ),
            ));
        }
        for drive in life.get(&bus.id).into_iter().flatten() {
            if let Some(why) = drive.warning() {
                found.push(check(
                    format!("drive wear {} {}", bus.hostname, drive.device),
                    Verdict::Warn,
                    format!("{} {}: {why}", bus.hostname, drive.device),
                ));
            }
        }
    }
    found
}

fn io_attribution_checks(
    buses: &[BusInfo],
    io_top: &BTreeMap<String, busfactory_depot_core::io_attribution::IoTop>,
) -> Vec<Check> {
    buses
        .iter()
        .filter_map(|w| {
            let top = io_top.get(&w.id).filter(|top| top.users.is_none())?;
            let host = &w.hostname;
            let guard = crate::guard::names_of(w, buses).last().copied().unwrap_or(host);
            Some(with_fix(
                check("io attribution", Verdict::Warn, format!("{host}: {}", top.describe())),
                format!("the operator runs docker service update --detach --mount-add type=bind,src=/sys/fs/cgroup,dst=/host/cgroup,readonly depot-guard-{guard} on the manager, then busfactory depot buses during the next plateau names the top users"),
            ))
        })
        .collect()
}

fn state_volume_check(volume: &busfactory_depot_core::api::StateVolume) -> Check {
    let mut detail = volume.describe();
    let near_floor = crate::coordinator::near_floor(volume);
    if near_floor {
        detail.push_str("; the free space is under 1.5 times the floor");
    }
    let verdict = if volume.below_floor {
        Verdict::Fail
    } else if volume.ceiling_bytes < volume.configured_ceiling_bytes || near_floor {
        Verdict::Warn
    } else {
        Verdict::Ok
    };
    check("state volume", verdict, detail)
}

fn check(name: impl Into<String>, verdict: Verdict, detail: impl Into<String>) -> Check {
    let check = name.into();
    let id = slug(&check);
    Check {
        fix: fix_text(&id).to_owned(),
        id,
        check,
        verdict,
        detail: detail.into(),
        auto: None,
    }
}

#[cfg(unix)]
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_volume(a: &Path, b: &Path) -> bool {
    a == b
}

fn blob_on_journal(same_volume: bool, journal_slow: bool) -> Option<String> {
    (same_volume && journal_slow).then(|| {
        "passenger output, luggage and parcels (server.blob_dir, default state_dir) share the journal's volume while its writes are slow; put them on a big, slow one".to_string()
    })
}

const DESTROY_PENDING_MS: u64 = 600_000;

fn cache_checks(status: &busfactory_depot_core::api::CacheStatus, now_ms: u64) -> Vec<Check> {
    let mut found = Vec::new();
    for key in &status.keys {
        let Some(since) = key
            .destroy_started_ms
            .filter(|since| now_ms.saturating_sub(*since) > DESTROY_PENDING_MS)
        else {
            continue;
        };
        let buses: Vec<&str> = key.copies.iter().map(|c| c.bus.as_str()).collect();
        found.push(check(
            "cache-destroy-pending",
            Verdict::Warn,
            format!(
                "cache key {} has been destroying for {} minutes; still on {}",
                key.key,
                now_ms.saturating_sub(since) / 60_000,
                buses.join(", ")
            ),
        ));
    }
    if !status.leftovers.is_empty() {
        let named: Vec<String> = status
            .leftovers
            .iter()
            .take(3)
            .map(|l| format!("{} on {}", l.volume, l.bus))
            .collect();
        found.push(check(
            "cache-leftovers",
            Verdict::Warn,
            format!(
                "{} saved cache volume(s) have no cache key: {}",
                status.leftovers.len(),
                named.join(", ")
            ),
        ));
    }
    for over in &status.over_budget {
        found.push(check(
            "cache-over-budget",
            Verdict::Warn,
            format!(
                "{} holds {} bytes of saved cache, the budget is {}",
                over.bus, over.bytes, over.max_bytes
            ),
        ));
    }
    found
}

fn cache_engine_checks(
    config: &DepotConfig,
    keys_in_use: bool,
    engines: Option<&[String]>,
    buses: &[BusInfo],
) -> Vec<Check> {
    if !keys_in_use {
        return Vec::new();
    }
    buses
        .iter()
        .filter(|w| {
            w.eligible
                && match engines {
                    Some(named) => !named.contains(&w.hostname),
                    None => {
                        !config.fleet.bus_engines.contains_key(&w.hostname)
                            && !config.cleanup.docker_hosts.contains_key(&w.hostname)
                    }
                }
        })
        .map(|w| {
            check(
                "cache-no-engine",
                Verdict::Warn,
                format!(
                    "cache keys are in use, but bus {} has no fleet.bus_engines or cleanup.docker_hosts entry: its keyed passengers run without a saved cache volume",
                    w.hostname
                ),
            )
        })
        .collect()
}

fn cache_bus_checks(config: &DepotConfig) -> Vec<Check> {
    config
        .buses
        .iter()
        .filter_map(|(name, bus)| {
            let device = bus.work_volume.as_ref()?.get("device")?;
            Some(check(
                "cache-shared-volume",
                Verdict::Warn,
                format!("bus {name} has work_volume device {device}: cache keys cannot get a volume of their own there"),
            ))
        })
        .collect()
}

fn over_ask_checks(report: &busfactory_depot_core::estimates::EstimatesReport) -> Vec<Check> {
    report
        .warning()
        .map(|said| check("over ask", Verdict::Warn, said))
        .into_iter()
        .collect()
}

fn queue_checks(queue: &busfactory_depot_core::api::QueueResponse) -> Vec<Check> {
    let mut found = Vec::new();
    if let Some(slow) = &queue.slow_passes {
        found.push(check("pass over budget", Verdict::Warn, slow.clone()));
    }
    let mut rest = queue.clone();
    rest.slow_passes = None;
    if let Some(load) = &queue.load {
        let named: Vec<(&str, &busfactory_depot_core::stats::Load)> = if load.queues.is_empty() {
            vec![("the fleet", load)]
        } else {
            load.queues
                .iter()
                .map(|(name, load)| (name.as_str(), load))
                .collect()
        };
        for (name, load) in named {
            let said = format!("queue {name}: {}", load.render().replace('\n', "; "));
            match load.state {
                busfactory_depot_core::stats::State::Overloaded => {
                    found.push(check("queue", Verdict::Warn, said));
                }
                busfactory_depot_core::stats::State::Held => {
                    found.push(check("queue held", Verdict::Ok, said));
                }
                _ => {}
            }
        }
    }
    if queue.queues.len() > 1 {
        rest.startable_within_timeout = u32::MAX;
        for block in queue.queues.iter().filter(|_| queue.load.is_none()) {
            let queued: u32 = block.profiles.iter().map(|p| p.queued).sum();
            if queued > block.startable_within_timeout {
                found.push(check(
                    "queue",
                    Verdict::Warn,
                    format!(
                        "queue {}: {} passengers are queued and its buses can start about {} of them within the queue timeout of {} minutes, so the rest will time out waiting: add capacity to the queue, raise limits.queue_timeout_seconds or hold submissions",
                        block.name,
                        queued,
                        block.startable_within_timeout,
                        queue.queue_timeout_seconds / 60
                    ),
                ));
            }
        }
    }
    found.push(match rest.warning() {
        Some(warning) => check("queue", Verdict::Warn, warning),
        None => check("queue", Verdict::Ok, format!("{} queued", queue.queued)),
    });
    found
}

const UNCONFIRMED_STOP: &str = "not confirmed";

fn unconfirmed_stop_limit_ms(config: &DepotConfig) -> u64 {
    config
        .limits
        .cancel_confirm_seconds
        .saturating_mul(500)
        .max(1)
}

fn is_unconfirmed_stop(passenger: &PassengerStatus) -> bool {
    passenger.state == PassengerState::CancelRequested
        && passenger
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains(UNCONFIRMED_STOP))
}

fn unconfirmed_stops(passengers: &[PassengerStatus], now_ms: u64, limit_ms: u64) -> Vec<Check> {
    passengers.iter()
        .filter(|passenger| is_unconfirmed_stop(passenger))
        .filter(|passenger| now_ms.saturating_sub(passenger.updated_at_ms) >= limit_ms)
        .map(|passenger| {
            let minutes = now_ms.saturating_sub(passenger.updated_at_ms) / 60_000;
            let why = passenger.reason.as_deref().unwrap_or_default();
            with_fix(
                check(
                    "stop unconfirmed",
                    Verdict::Warn,
                    format!("{} has waited {minutes} min for its bus to confirm the stop: {why}", passenger.id),
                ),
                format!(
                    "busfactory depot buses for the bus, ssh <bus> docker rm -f <container> if it still runs, then busfactory depot cancel --force {}",
                    passenger.id
                ),
            )
        })
        .collect()
}

fn docker_root_network(mounts: &str, root: &Path) -> Option<String> {
    const NETWORK: [&str; 9] = [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "ceph",
        "glusterfs",
        "fuse.sshfs",
        "9p",
    ];
    let (device, mount, kind) = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
        .filter(|(_, mount, _)| root.starts_with(mount))
        .max_by_key(|(_, mount, _)| mount.len())?;
    (NETWORK.contains(&kind) || device.contains("iscsi")).then(|| {
        format!(
            "{} is on {device} ({kind}) mounted at {mount}, a disk behind the network",
            root.display()
        )
    })
}

fn docker_root_dir() -> std::path::PathBuf {
    std::fs::read_to_string("/etc/docker/daemon.json")
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json["data-root"].as_str().map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("/var/lib/docker"))
}

pub async fn record_fix(
    config: &DepotConfig,
    id: &str,
    fix: &str,
    mut detail: serde_json::Value,
) -> Result<(), DepotError> {
    detail["fix"] = fix.into();
    let mut config = config.clone();
    if detail["key"] == "client.url" {
        if let Some(url) = detail["value"].as_str() {
            config.client.url = url.to_string();
        }
    }
    HttpClient::connect(&config)?
        .post_audit(&crate::audit::Posted {
            kind: "doctor_fix".into(),
            subject: id.into(),
            detail,
        })
        .await
}

pub async fn fix_bus(
    config: &DepotConfig,
    id: &str,
    bus: &str,
) -> Result<(String, Option<DepotError>), DepotError> {
    let client = HttpClient::connect(config)?;
    let why = format!("busfactory doctor --depot --fix {id}");
    let refused = |message: String| DepotError::new(ErrorCode::InvalidArgument, message);
    let (fix, bus) = match id {
        "control-eligible" => {
            let change = crate::roster::RoleChange {
                role: busfactory_depot_core::config::Role::Control,
                why,
            };
            client.set_role(bus, &change).await?;
            (
                format!("busfactory depot bus role {bus} control"),
                bus.to_owned(),
            )
        }
        "roster-config-diff" => {
            if let Some(member) = client
                .roster()
                .await?
                .into_iter()
                .find(|m| m.hostname.eq_ignore_ascii_case(bus))
            {
                return Err(refused(format!(
                    "the roster has {} {} ({}), so doctor leaves it; change [fleet] expected_buses or run busfactory depot bus check-in {} yourself",
                    member.hostname,
                    member.standing.as_str(),
                    member.why,
                    member.hostname
                )));
            }
            let buses = client.buses().await?.buses;
            let Some(bus) = buses.iter().find(|w| w.hostname.eq_ignore_ascii_case(bus)) else {
                return Err(refused(format!(
                    "{bus} is not a bus of the Swarm, so there is nothing to put in the fleet: join it first, or take it out of [fleet] expected_buses and run busfactory depot reload"
                )));
            };
            let hostname = bus.hostname.clone();
            client
                .set_bus(
                    &hostname,
                    &crate::roster::BusChange {
                        standing: crate::roster::Standing::In,
                        why,
                        now: false,
                    },
                )
                .await?;
            (
                format!("busfactory depot bus check-in {hostname}"),
                hostname,
            )
        }
        "label-drift" => {
            let member = client
                .roster()
                .await?
                .into_iter()
                .find(|m| m.hostname.eq_ignore_ascii_case(bus));
            if !member.is_some_and(|m| m.standing == crate::roster::Standing::In) {
                return Err(DepotError::new(
                    ErrorCode::InvalidArgument,
                    format!("{bus} is not in the roster as in, so its missing label may be on purpose; run busfactory depot bus check-in {bus} yourself if it should take passengers"),
                ));
            }
            let change = crate::roster::BusChange {
                standing: crate::roster::Standing::In,
                why,
                now: false,
            };
            client.set_bus(bus, &change).await?;
            (
                format!("busfactory depot bus check-in {bus}"),
                bus.to_owned(),
            )
        }
        _ => {
            return Err(DepotError::new(
                ErrorCode::Internal,
                format!("{id} has no automatic fix"),
            ))
        }
    };
    let audit = record_fix(config, id, &fix, serde_json::json!({"bus": bus}))
        .await
        .err();
    Ok((fix, audit))
}

fn label_drift_checks(buses: &[BusInfo], guards: &[String]) -> Vec<Check> {
    busfactory_depot_core::fleet_watch::guard_without_label(buses, guards)
        .into_iter()
        .map(|warning| {
            let bus = buses
                .iter()
                .find(|w| warning.starts_with(&format!("{} ", w.hostname)));
            let mut found = check("guard without label", Verdict::Fail, warning.clone());
            found.auto = bus.map(|w| Auto::Bus(w.hostname.clone()));
            found
        })
        .collect()
}

fn control_bus(config: &DepotConfig, buses: &[BusInfo]) -> Option<String> {
    buses
        .iter()
        .find(|n| n.eligible && n.hosts_coordinator && config.is_control(n))
        .map(|n| n.hostname.clone())
}

fn choose<'a>(checks: &'a [Check], request: &str) -> Result<&'a Check, String> {
    let (id, bus) = match request.split_once('=') {
        Some((id, bus)) => (id, Some(bus)),
        None => (request, None),
    };
    let failing: Vec<&Check> = checks
        .iter()
        .filter(|c| c.id == id && c.verdict != Verdict::Ok)
        .collect();
    let bus_of = |c: &Check| match &c.auto {
        Some(Auto::Bus(n)) => Some(n.clone()),
        _ => None,
    };
    match (bus, failing.as_slice()) {
        (_, []) => Err(format!("no check {id} is failing or warning")),
        (Some(bus), _) => failing
            .iter()
            .find(|c| bus_of(c).is_some_and(|n| n.eq_ignore_ascii_case(bus)))
            .copied()
            .ok_or_else(|| format!("no bus {bus} has {id} failing or warning")),
        (None, [only]) => Ok(only),
        (None, many) => {
            let names: Vec<String> = many.iter().filter_map(|c| bus_of(c)).collect();
            if names.is_empty() {
                let fixes: Vec<&str> = many.iter().map(|c| c.fix.as_str()).collect();
                Err(format!(
                    "{id} fails {} times and is not fixed by doctor, run these yourself:\n  {}",
                    many.len(),
                    fixes.join("\n  ")
                ))
            } else {
                Err(format!(
                    "{id} fails on {}: name one with --fix {id}={}",
                    names.join(", "),
                    names[0]
                ))
            }
        }
    }
}

fn registry_check(plan: Result<&crate::registry_prune::Plan, &str>) -> Check {
    match plan {
        Err(why) => check(
            "registry unused",
            Verdict::Warn,
            format!("cannot read the registry's images: {why}"),
        ),
        Ok(plan) => {
            let unused = plan.freed_bytes();
            let verdict = if unused * 4 > plan.total_bytes {
                Verdict::Warn
            } else {
                Verdict::Ok
            };
            check(
                "registry unused",
                verdict,
                format!(
                    "the registry holds {} of images, {} of it not needed by the config, a running service or the newest kept per repo",
                    crate::registry_prune::gib(plan.total_bytes),
                    crate::registry_prune::gib(unused)
                ),
            )
        }
    }
}

fn reapable_checks(reapable: &[busfactory_depot_core::api::Reapable]) -> Vec<Check> {
    let mut buses: Vec<&str> = reapable.iter().map(|r| r.bus.as_str()).collect();
    buses.sort_unstable();
    buses.dedup();
    buses
        .into_iter()
        .map(|bus| {
            let lines: Vec<String> = reapable
                .iter()
                .filter(|r| r.bus == bus)
                .map(|r| format!("ssh {bus} docker rm {}", r.id))
                .collect();
            with_fix(
                check(
                    "reapable container",
                    Verdict::Warn,
                    format!(
                        "{} exited containers of finished trips could be removed on {bus}: {}",
                        lines.len(),
                        lines.join("; ")
                    ),
                ),
                lines.join("; "),
            )
        })
        .collect()
}

fn with_fix(mut c: Check, fix: String) -> Check {
    c.fix = fix;
    c
}

async fn timed<T>(ask: impl Future<Output = Result<T, DriverError>>) -> Result<T, String> {
    match tokio::time::timeout(PROBE, ask).await {
        Ok(answer) => answer.map_err(|e| e.message),
        Err(_) => Err(format!("no answer in {}s", PROBE.as_secs())),
    }
}

fn stuck(passengers: &[PassengerStatus], now_ms: u64, limit_ms: u64) -> Vec<Check> {
    passengers.iter()
        .filter(|j| {
            matches!(
                j.state,
                PassengerState::Submitted
                    | PassengerState::Starting
                    | PassengerState::Collecting
                    | PassengerState::CancelRequested
            )
        })
        .filter(|j| !is_unconfirmed_stop(j))
        .filter(|j| now_ms.saturating_sub(j.updated_at_ms) >= limit_ms)
        .map(|j| {
            let minutes = now_ms.saturating_sub(j.updated_at_ms) / 60_000;
            with_fix(
                check(
                    "stuck passenger",
                    Verdict::Warn,
                    format!(
                        "{id} has been {state} for {minutes} min: busfactory depot cancel --force {id}, then busfactory depot retry {id} to run it again",
                        id = j.id,
                        state = j.state.as_str(),
                    ),
                ),
                format!("busfactory depot cancel --force {id}, then busfactory depot retry {id}", id = j.id),
            )
        })
        .collect()
}

fn held_retries(passengers: &[PassengerStatus]) -> Option<Check> {
    let held: Vec<String> = passengers
        .iter()
        .filter(|j| j.state == PassengerState::Queued)
        .filter(|j| {
            j.reason
                .as_deref()
                .is_some_and(|r| r.contains(RETRY_BRAKE_REASON))
        })
        .map(|j| j.id.to_string())
        .collect();
    (!held.is_empty()).then(|| {
        check(
            "automatic retries",
            Verdict::Warn,
            format!(
                "the hourly brake (limits.max_auto_retries_per_hour) is holding {} retries back, which usually means a bus or an image is failing passengers: {}",
                held.len(),
                held.join(", ")
            ),
        )
    })
}

fn bus_row(bus: BusInfo, mut why: Vec<String>) -> Bus {
    match bus.availability {
        Availability::Ready => {}
        Availability::Draining => why.push("drained or paused".into()),
        Availability::Down => why.push("down".into()),
        Availability::Unknown => why.push("state unknown".into()),
    }
    Bus {
        hostname: bus.hostname,
        id: bus.id,
        availability: bus.availability,
        not_taking_passengers: why,
    }
}

fn from_coordinator(reported: Vec<BusInfo>) -> (Vec<Bus>, Vec<Platform>) {
    let mut buses = Vec::new();
    let mut takers = Vec::new();
    for bus in reported {
        let platform = bus.platform;
        let why = bus.ineligible_reasons.clone();
        let row = bus_row(bus, why);
        if row.not_taking_passengers.is_empty() {
            takers.push(platform);
        }
        buses.push(row);
    }
    (buses, takers)
}

fn expected_check(expected: &[String], buses: &[BusInfo]) -> Option<Check> {
    if expected.is_empty() {
        return None;
    }
    let out = busfactory_depot_core::fleet_watch::degraded(expected, buses);
    Some(if out.is_empty() {
        check(
            "expected buses",
            Verdict::Ok,
            format!("all {} expected buses are in the fleet", expected.len()),
        )
    } else {
        let said: Vec<String> = out
            .iter()
            .map(|d| format!("{}: {}", d.hostname, d.why.join(", ")))
            .collect();
        check("expected buses", Verdict::Fail, said.join("; "))
    })
}

fn version_check(coordinator: Option<&str>, client: &str) -> Check {
    match coordinator {
        Some(version) if version == client => check(
            "client version",
            Verdict::Ok,
            format!("coordinator and client are both {client}"),
        ),
        Some(version) => check(
            "client version",
            Verdict::Warn,
            busfactory_depot_core::api::version_line(version, client),
        ),
        None => check(
            "client version",
            Verdict::Warn,
            format!(
                "the coordinator reports no version, so it is older than this client ({client})"
            ),
        ),
    }
}

fn services_check(services: &[FleetService]) -> Check {
    let down: Vec<String> = services
        .iter()
        .filter(|s| s.running == 0)
        .map(|s| format!("{} has no running task ({})", s.name, s.failed.join("; ")))
        .collect();
    let shaky: Vec<String> = services
        .iter()
        .filter(|s| s.running > 0 && !s.failed.is_empty())
        .map(|s| {
            format!(
                "{} has failed tasks behind it ({})",
                s.name,
                s.failed.join("; ")
            )
        })
        .collect();
    if !down.is_empty() {
        check("fleet services", Verdict::Fail, down.join("; "))
    } else if !shaky.is_empty() {
        check("fleet services", Verdict::Warn, shaky.join("; "))
    } else if services.is_empty() {
        check(
            "fleet services",
            Verdict::Warn,
            "no registry or guard service found",
        )
    } else {
        let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
        check(
            "fleet services",
            Verdict::Ok,
            format!("{} running", names.join(", ")),
        )
    }
}

pub(crate) async fn passes(config: &DepotConfig) -> Result<(), String> {
    gate(&examine(config).await)
}

fn gate(report: &Report) -> Result<(), String> {
    let failed: Vec<String> = report
        .checks
        .iter()
        .filter(|c| c.verdict == Verdict::Fail && c.id != "no-load-report")
        .map(|c| format!("{}: {}", c.check, c.detail))
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    Err(failed.join("; "))
}

pub async fn examine(config: &DepotConfig) -> Report {
    let mut checks = Vec::new();

    let mut seen = None;
    let mut fleet_images = None;
    let mut cache_in_use = false;
    let mut cache_engines: Option<Vec<String>> = None;
    match HttpClient::connect(config) {
        Err(e) => checks.push(check("client", Verdict::Fail, e.message)),
        Ok(client) => {
            checks.push(check("client", Verdict::Ok, "URL and token file read"));
            match tokio::time::timeout(PROBE, client.buses()).await {
                Ok(Ok(reply)) => {
                    let (url, source) =
                        coordinator_url(config, std::env::var(COORDINATOR_URL_ENV).ok().as_deref());
                    checks.push(check(
                        "coordinator",
                        Verdict::Ok,
                        format!("answers at {url} ({source})"),
                    ));
                    if let Ok(Ok(pointer)) = tokio::time::timeout(PROBE, client.pointer()).await {
                        if let Some(moved) = pointer.url.filter(|moved| {
                            moved.trim_end_matches('/') != url.trim_end_matches('/')
                        }) {
                            let mut found = with_fix(
                                check(
                                    "discovery",
                                    Verdict::Warn,
                                    format!(
                                        "the coordinator of fleet {} publishes {moved}, not {url}; set client.url (or {COORDINATOR_URL_ENV}) to it",
                                        pointer.fleet
                                    ),
                                ),
                                format!("busfactory doctor --depot --fix discovery (runs: busfactory depot config set client.url {moved})"),
                            );
                            found.auto = Some(Auto::Setting("client.url".into(), moved.clone()));
                            checks.push(found);
                        }
                    }
                    seen = Some(reply);
                    if let Ok(Ok(queue)) = tokio::time::timeout(PROBE, client.queue()).await {
                        checks.extend(queue_checks(&queue));
                    }
                    if let Ok(Ok(report)) = tokio::time::timeout(
                        PROBE,
                        client.estimates(busfactory_depot_core::seat_reservations::DEFAULT_DAYS),
                    )
                    .await
                    {
                        checks.extend(over_ask_checks(&report));
                    }
                    if let Ok(Ok(fleet)) = tokio::time::timeout(PROBE, client.fleet_status()).await
                    {
                        checks.push(version_check(
                            fleet.coordinator_version.as_deref(),
                            busfactory_depot_core::api::CLIENT_VERSION,
                        ));
                        checks.extend(fleet.state_volume.as_ref().map(state_volume_check));
                        checks.extend(
                            fleet
                                .state_over_ceiling
                                .map(|why| check("state ceiling", Verdict::Warn, why)),
                        );
                        checks.extend(
                            fleet
                                .pins_off_while_waiting
                                .map(|why| check("pins off", Verdict::Warn, why)),
                        );
                    }
                    if let Ok(answer) = tokio::time::timeout(PROBE, client.pending_reload()).await {
                        checks.extend(unapplied_check(&answer));
                    }
                    if let Ok(Ok(cache)) = tokio::time::timeout(PROBE, client.cache_status()).await
                    {
                        cache_in_use = !cache.keys.is_empty();
                        cache_engines = cache.engine_buses.clone();
                        checks.extend(cache_checks(
                            &cache,
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0)),
                        ));
                    }
                    fleet_images = tokio::time::timeout(PROBE, client.images())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|r| r.images);
                    let mut passengers = Vec::new();
                    for state in [
                        PassengerState::Submitted,
                        PassengerState::Starting,
                        PassengerState::Collecting,
                        PassengerState::CancelRequested,
                    ] {
                        let query = ListQuery {
                            state: Some(state),
                            limit: Some(100),
                            ..ListQuery::default()
                        };
                        if let Ok(Ok(page)) = tokio::time::timeout(PROBE, client.list(&query)).await
                        {
                            passengers.extend(page.passengers);
                        }
                    }
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
                    let limit_ms = Duration::from_secs(600).as_millis() as u64;
                    checks.extend(stuck(&passengers, now_ms, limit_ms));
                    checks.extend(unconfirmed_stops(
                        &passengers,
                        now_ms,
                        unconfirmed_stop_limit_ms(config),
                    ));
                    checks.extend(held_retries(&passengers));
                }
                Ok(Err(e)) => checks.push(check("coordinator", Verdict::Fail, e.message)),
                Err(_) => checks.push(check(
                    "coordinator",
                    Verdict::Fail,
                    format!("no answer from {}", config.client.url),
                )),
            }
        }
    }

    let swarm = crate::drivers::local(config);
    let local = timed(swarm.health()).await;
    let managed_elsewhere = seen.as_ref().is_some_and(|s| s.backend_healthy);
    checks.push(match (&seen, &local) {
        (Some(s), _) if !s.backend_healthy => check(
            "manager",
            Verdict::Fail,
            format!(
                "the coordinator cannot use it: {}",
                s.backend_error.as_deref().unwrap_or("no reason given")
            ),
        ),
        (_, Ok(what)) => check("manager", Verdict::Ok, what.clone()),
        (Some(_), Err(e)) => check(
            "manager",
            Verdict::Ok,
            format!("healthy for the coordinator (Docker here: {e})"),
        ),
        (None, Err(e)) => check("manager", Verdict::Fail, e.clone()),
    });
    #[cfg(feature = "driver-swarm")]
    if local.is_ok() || !managed_elsewhere {
        checks.push(check(
            format!("driver {}", swarm.capabilities().name),
            if local.is_ok() {
                Verdict::Ok
            } else {
                Verdict::Warn
            },
            driver_detail(&swarm.capabilities(), &local),
        ));
    }

    if local.is_ok() {
        if let Ok(Ok(left)) = tokio::time::timeout(PROBE, swarm.sweep()).await {
            for l in left {
                checks.push(with_fix(
                    check(
                        "leftover container",
                        Verdict::Warn,
                        format!(
                            "{} is still running on {} although its service is gone: ssh {} docker rm -f {}",
                            l.service, l.bus, l.bus, l.container
                        ),
                    ),
                    format!("ssh {} docker rm -f {}", l.bus, l.container),
                ));
            }
        }
    }

    let mut buses = Vec::new();
    let mut guard_names: Vec<String> = Vec::new();
    if local.is_ok() {
        checks.push(match timed(swarm.fleet_services()).await {
            Ok(services) => {
                guard_names = services.iter().map(|s| s.name.clone()).collect();
                services_check(&services)
            }
            Err(e) => check("fleet services", Verdict::Fail, e),
        });
    }
    let mut every_bus: Vec<BusInfo> = Vec::new();
    let explained = match &local {
        Ok(_) => Some(timed(swarm.explained_buses()).await),
        Err(_) => None,
    };
    let reported: Vec<BusInfo> = seen.iter().flat_map(|s| s.buses.clone()).collect();
    checks.extend(reapable_checks(
        seen.as_ref().map_or(&[], |s| s.reapable.as_slice()),
    ));
    checks.extend(gpu_checks(&reported));
    let mut takers = Vec::new();
    let mut seen_buses = Vec::new();
    let mut io_top = BTreeMap::new();
    let mut drive_life = BTreeMap::new();
    match (explained, seen) {
        (Some(Ok(found)), _) => {
            for (bus, why) in found {
                every_bus.push(bus.clone());
                let platform = bus.platform;
                seen_buses.push(bus.clone());
                let row = bus_row(bus, why);
                if row.not_taking_passengers.is_empty() {
                    takers.push(platform);
                }
                buses.push(row);
            }
        }
        (_, Some(reply)) => {
            if !reply.gone.is_empty() {
                let gone: Vec<String> = reply.gone.iter().map(|g| g.describe()).collect();
                checks.push(check("gone buses", Verdict::Warn, gone.join("; ")));
            }
            every_bus = reply.buses.clone();
            io_top = reply.io_top.clone();
            drive_life = reply.drive_life.clone();
            seen_buses.extend(reply.buses.iter().cloned());
            (buses, takers) = from_coordinator(reply.buses);
        }
        (Some(Err(e)), None) => checks.push(check("buses", Verdict::Fail, e)),
        (None, None) => {}
    }
    checks.extend(expected_check(&config.fleet.expected_buses, &every_bus));
    checks.extend(cache_bus_checks(config));
    checks.extend(cache_engine_checks(
        config,
        cache_in_use,
        cache_engines.as_deref(),
        &every_bus,
    ));
    checks.extend(label_drift_checks(&every_bus, &guard_names));
    checks.extend(load_report_checks(
        &every_bus,
        &reported,
        local.is_ok().then_some(guard_names.as_slice()),
    ));
    checks.extend(io_attribution_checks(&every_bus, &io_top));
    checks.extend(drive_checks(config, &every_bus, &drive_life));
    checks.extend(disk_floor_checks(config, &every_bus));
    if !buses.is_empty() {
        let verdict = if takers.is_empty() {
            Verdict::Fail
        } else {
            Verdict::Ok
        };
        checks.push(check(
            "buses",
            verdict,
            format!("{} of {} take passengers", takers.len(), buses.len()),
        ));
    }

    if let Some(failure) = config.coordinator_eligible_failure(&seen_buses) {
        let verdict = if local.is_ok() {
            Verdict::Fail
        } else {
            Verdict::Warn
        };
        let mut found = check("control bus", verdict, failure);
        found.auto = control_bus(config, &seen_buses).map(Auto::Bus);
        checks.push(found);
    }
    let shape = config.profile_shape_warnings(&seen_buses);
    if !shape.is_empty() {
        checks.push(check("profiles", Verdict::Warn, shape.join("; ")));
    }

    let approved = fleet_images.as_ref().unwrap_or(&config.images);
    if approved.is_empty() {
        let verdict = if local.is_ok() || !managed_elsewhere {
            Verdict::Fail
        } else {
            Verdict::Warn
        };
        checks.push(check(
            "images",
            verdict,
            "no image is approved: add [images.<alias>] to the coordinator's config",
        ));
    } else if fleet_images.is_some() {
        let names: Vec<&str> = approved.keys().map(String::as_str).collect();
        checks.push(check(
            "images",
            Verdict::Ok,
            format!("the coordinator approves {}", names.join(", ")),
        ));
        let drifted: Vec<&str> = config
            .images
            .iter()
            .filter(|(alias, image)| approved.get(*alias) != Some(*image))
            .map(|(alias, _)| alias.as_str())
            .collect();
        if !drifted.is_empty() {
            checks.push(check(
                "images drift",
                Verdict::Warn,
                format!(
                    "[images] in this config differ from the coordinator's for {}; remove them, the coordinator's list is used",
                    drifted.join(", ")
                ),
            ));
        }
    }
    for (name, profile) in &config.profiles {
        let Some(alias) = profile.image.as_deref() else {
            continue;
        };
        if !approved.is_empty() && !approved.contains_key(alias) {
            let names: Vec<&str> = approved.keys().map(String::as_str).collect();
            checks.push(check(
                format!("profile {name}"),
                Verdict::Fail,
                format!(
                    "image {alias:?} is not approved by the fleet; it approves {}",
                    names.join(", ")
                ),
            ));
        }
    }
    for (alias, image) in approved {
        let name = format!("image {alias}");
        if local.is_err() {
            checks.push(check(
                name,
                Verdict::Warn,
                "no manager here to ask the registry; run doctor on the coordinator's host",
            ));
            continue;
        }
        checks.push(match timed(swarm.check_image(&image.reference)).await {
            Err(e) => check(name, Verdict::Fail, format!("{}: {e}", image.reference)),
            Ok(()) if !takers.contains(&image.platform) => check(
                name,
                Verdict::Fail,
                format!(
                    "in its registry, but no bus that takes passengers is {:?}",
                    image.platform.arch
                ),
            ),
            Ok(()) => check(
                name,
                Verdict::Ok,
                format!("{} is in its registry", image.reference),
            ),
        });
    }

    if local.is_ok() && !approved.is_empty() {
        let dir = &config.server.state_dir;
        let summary = match crate::registry_prune::remembered(dir, 3600) {
            Some(plan) => Ok(plan),
            None => {
                let fresh = async {
                    let api = crate::registry_prune::open(config, approved, None, None)?;
                    let mut keep = crate::registry_prune::keep_for(config, approved, None)?;
                    keep.registry = api.host().to_owned();
                    let report = tokio::time::timeout(
                        std::time::Duration::from_secs(60),
                        crate::registry_prune::prune(
                            &api,
                            &crate::registry_prune::LocalShell,
                            &crate::registry_prune::local_host(),
                            &keep,
                            "depot-registry",
                            true,
                            false,
                        ),
                    )
                    .await
                    .map_err(|_| "the registry took over a minute to answer".to_owned())??;
                    Ok::<_, String>(report.plan)
                }
                .await;
                if let Ok(plan) = &fresh {
                    crate::registry_prune::remember(dir, plan);
                }
                fresh
            }
        };
        checks.push(match &summary {
            Ok(plan) => registry_check(Ok(plan)),
            Err(why) => registry_check(Err(why)),
        });
    }

    let state_dir = &config.server.state_dir;
    if state_dir.is_dir() {
        let samples = journal_disk::measure_fsync(state_dir, 200);
        let mut journal_slow = false;
        checks.push(match samples.map(|s| journal_disk::fsync_stats(&s)) {
            Ok(Some(stats)) => {
                let pressure = std::fs::read_to_string("/proc/pressure/io")
                    .ok()
                    .and_then(|text| journal_disk::parse_io_pressure(&text));
                match journal_disk::judge(stats, pressure) {
                    journal_disk::DiskVerdict::Ok(detail) => {
                        check("journal disk", Verdict::Ok, detail)
                    }
                    journal_disk::DiskVerdict::Warn(detail) => {
                        journal_slow = true;
                        check("journal disk", Verdict::Warn, detail)
                    }
                }
            }
            Ok(None) => check("journal disk", Verdict::Warn, "no fsync samples taken"),
            Err(e) => check(
                "journal disk",
                Verdict::Warn,
                format!("cannot measure {}: {e}", state_dir.display()),
            ),
        });
        let docker_root = docker_root_dir();
        if docker_root.is_dir() {
            if let Some(found) = std::fs::read_to_string("/proc/mounts")
                .ok()
                .and_then(|mounts| docker_root_network(&mounts, &docker_root))
            {
                checks.push(check("docker root network", Verdict::Warn, found));
            }
        }
        if let Some(found) = blob_on_journal(
            same_volume(state_dir, config.server.blob_dir()),
            journal_slow,
        ) {
            checks.push(check("blob on journal", Verdict::Warn, found));
        }
    }

    let journal = state_dir.join("journal.sqlite");
    if let Ok(db) =
        rusqlite::Connection::open_with_flags(&journal, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        match crate::audit::last_start_warning(&db) {
            Ok(Some(warning)) => checks.push(check("last start", Verdict::Warn, warning)),
            Ok(None) => {}
            Err(e) => checks.push(check("last start", Verdict::Warn, e.message)),
        }
        match crate::roster::all(&db) {
            Ok(members) => checks.extend(roster_checks(&members, &config.fleet.expected_buses)),
            Err(e) => checks.push(check("roster", Verdict::Warn, e.message)),
        }
        match crate::tuning::warnings(&db, config, now) {
            Ok(found) if found.is_empty() => checks.push(check(
                "timeouts",
                Verdict::Ok,
                "the recorded durations fit the timeouts",
            )),
            Ok(found) => checks.extend(
                found
                    .into_iter()
                    .map(|w| check("timeouts", Verdict::Warn, w)),
            ),
            Err(e) => checks.push(check("timeouts", Verdict::Warn, e.message)),
        }
    }

    if let Some(settings) = &config.server.backup {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let late = crate::backup::health(settings, now);
        if late.is_empty() {
            checks.push(check(
                "backup",
                Verdict::Ok,
                "a recent backup and a passing restore drill",
            ));
        } else {
            checks.extend(late.into_iter().map(|w| check("backup", Verdict::Fail, w)));
        }
    }

    checks.push(check(
        "register",
        Verdict::Ok,
        "drivers on this machine run `busfactory depot run --register` to tell an open session about a passenger",
    ));

    Report {
        ok: checks.iter().all(|c| c.verdict != Verdict::Fail),
        checks,
        buses,
    }
}

pub fn run(config: Option<&Path>, coordinator: Option<&str>, json: bool, fix: Option<&str>) -> u8 {
    let loaded = DepotConfig::load(discover(config).as_deref())
        .and_then(|config| match coordinator {
            Some(name) => config.select(name),
            None => Ok(config),
        })
        .and_then(|config| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| DepotError::new(ErrorCode::Internal, e.to_string()))?;
            let report = runtime.block_on(examine(&config));
            Ok((config, report, runtime))
        });
    let (loaded_config, report, runtime) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("depot: {} [{}]", e.message, e.code.as_str());
            return exit::VALIDATION;
        }
    };
    if let Some(id) = fix {
        return apply_fix(&report, id, config, json, &loaded_config, &runtime);
    }
    let plain = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let mut out = std::io::stdout().lock();
    if json {
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string(&report).unwrap_or_default()
        );
    } else {
        for c in &report.checks {
            let verdict = match c.verdict {
                Verdict::Ok => "ok",
                Verdict::Warn => "warn",
                Verdict::Fail => "FAIL",
            };
            let _ = writeln!(out, "{verdict:<4}  {:<14}  {}", c.check, plain(&c.detail));
            if c.verdict != Verdict::Ok && !c.fix.is_empty() {
                let _ = writeln!(out, "      fix [{}]: {}", c.id, plain(&c.fix));
            }
        }
        for n in &report.buses {
            let why = if n.not_taking_passengers.is_empty() {
                "takes passengers".to_string()
            } else {
                format!(
                    "takes no passengers: {}",
                    n.not_taking_passengers.join("; ")
                )
            };
            let _ = writeln!(out, "      bus {}  {}", plain(&n.hostname), plain(&why));
        }
    }
    if report.ok {
        0
    } else {
        exit::INFRASTRUCTURE
    }
}

fn apply_fix(
    report: &Report,
    request: &str,
    config: Option<&Path>,
    json: bool,
    loaded: &DepotConfig,
    runtime: &tokio::runtime::Runtime,
) -> u8 {
    let id = request.split_once('=').map_or(request, |(id, _)| id);
    let say = |applied: bool, fix: &str, message: String| {
        if json {
            println!(
                "{}",
                serde_json::json!({"id": id, "applied": applied, "fix": fix, "message": message})
            );
        } else if applied {
            println!("{message}");
        } else {
            eprintln!("depot: {message}");
        }
    };
    let found = match choose(&report.checks, request) {
        Ok(found) => found,
        Err(message) => {
            say(false, "", message);
            return exit::VALIDATION;
        }
    };
    let Some(auto) = &found.auto else {
        say(
            false,
            &found.fix,
            format!(
                "{id} is not fixed by doctor, run this yourself: {}",
                found.fix
            ),
        );
        return exit::VALIDATION;
    };
    let (key, value) = match auto {
        Auto::Setting(key, value) => (key, value),
        Auto::Bus(_) | Auto::Reload => {
            let ran = match auto {
                Auto::Bus(bus) => runtime.block_on(fix_bus(loaded, id, bus)),
                _ => runtime.block_on(fix_reload(loaded)),
            };
            return match ran {
                Ok((ran, audit)) => {
                    say(true, &ran, format!("ran {ran}"));
                    if let Some(e) = audit {
                        eprintln!(
                            "depot: the fix is applied but the audit trail did not take it ({})",
                            e.message
                        );
                    }
                    0
                }
                Err(e) => {
                    say(false, &found.fix, e.message);
                    exit::VALIDATION
                }
            };
        }
    };
    match crate::cli::set_client_setting(config, key, value) {
        Ok(path) => {
            say(
                true,
                &found.fix,
                format!("{key} is set in {}", path.display()),
            );
            let audited = runtime.block_on(record_fix(
                loaded,
                id,
                &found.fix,
                serde_json::json!({"key": key, "value": value}),
            ));
            if let Err(e) = audited {
                let at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let log = path.with_file_name("doctor-fixes.log");
                let kept = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log)
                    .and_then(|mut f| {
                        f.write_all(format!("{at} {id} config set {key} {value}\n").as_bytes())
                    });
                eprintln!(
                    "depot: the fix is applied but the audit trail did not take it ({}); {}",
                    e.message,
                    match kept {
                        Ok(()) => format!("it is noted in {}", log.display()),
                        Err(e) => format!("{} cannot be written: {e}", log.display()),
                    }
                );
            }
            0
        }
        Err(e) => {
            say(false, &found.fix, e.message);
            exit::VALIDATION
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_depot_core::ResourceRequest;

    fn runbook_table() -> String {
        let mut table = String::from("| Symptom | Check | Fix |\n|---|---|---|\n");
        for (id, symptom, fix) in CHECKS.iter().filter(|(id, _, _)| *id != "register") {
            table.push_str(&format!(
                "| {symptom} | `{id}` | {} |\n",
                fix.replace('|', "\\|")
            ));
        }
        table
    }

    fn bus(eligible: bool, reasons: &[&str]) -> BusInfo {
        BusInfo {
            id: "n".into(),
            hostname: "h".into(),
            platform: Platform::default(),
            eligible,
            ineligible_reasons: reasons.iter().map(|r| r.to_string()).collect(),
            availability: Availability::Ready,
            total: ResourceRequest::default(),
            reserved: None,
            observed_at_ms: 0,
            labels: Vec::new(),
            exclusive: Vec::new(),
            hardware: None,
            engine: None,
            declared: None,
            gpus: Default::default(),
            guard: None,
            held_back: None,
            hosts_coordinator: false,
            driver: None,
            disk_note: None,
            disk_cache_bytes: None,
            queues: Vec::new(),
            lent_to: Vec::new(),
            host: None,
            availability_reason: None,
            disk: None,
            load: None,
        }
    }

    fn drift(bus: &str) -> Check {
        let mut c = check(
            "guard without label",
            Verdict::Fail,
            format!("{bus} has a guard service but no bus label"),
        );
        c.auto = Some(Auto::Bus(bus.into()));
        c
    }

    fn bus_of(c: &Check) -> Option<&str> {
        match &c.auto {
            Some(Auto::Bus(n)) => Some(n),
            _ => None,
        }
    }

    #[test]
    fn a_fix_with_several_buses_failing_asks_which_one_674() {
        let checks = [drift("MARS"), drift("NAS")];
        let said = choose(&checks, "label-drift").unwrap_err();
        assert!(
            said.contains("MARS") && said.contains("NAS") && said.contains("label-drift=MARS"),
            "{said}"
        );
    }

    #[test]
    fn a_fix_doctor_does_not_run_lists_every_failing_bus_s_command_674() {
        let checks = load_report_checks(&[silent("MARS"), silent("NAS")], &[], None);
        let said = choose(&checks, "no-load-report").unwrap_err();
        assert!(
            said.contains("guard update MARS") && said.contains("guard update NAS"),
            "{said}"
        );
    }

    #[test]
    fn a_named_bus_picks_its_own_check_674() {
        let checks = [drift("MARS"), drift("NAS")];
        assert_eq!(
            bus_of(choose(&checks, "label-drift=NAS").unwrap()),
            Some("NAS")
        );
        assert_eq!(
            bus_of(choose(&[drift("MARS")], "label-drift").unwrap()),
            Some("MARS")
        );
    }

    #[test]
    fn a_bus_name_matches_without_regard_to_case_674() {
        let checks = [drift("MARS"), drift("NAS")];
        assert_eq!(
            bus_of(choose(&checks, "label-drift=nas").unwrap()),
            Some("NAS")
        );
    }

    #[test]
    fn an_unknown_bus_is_refused_by_name_674() {
        let said = choose(&[drift("MARS")], "label-drift=XYZ").unwrap_err();
        assert!(said.contains("XYZ"), "{said}");
        assert!(choose(&[drift("MARS")], "journal-slow").is_err());
    }

    #[test]
    fn label_drift_checks_name_the_bus_whose_label_is_gone_674() {
        let mut lost = bus(false, &["no bus label depot"]);
        lost.hostname = "MARS".into();
        let mut fine = bus(true, &[]);
        fine.hostname = "NAS".into();
        let guards = vec![
            "depot-guard-MARS".to_string(),
            "depot-guard-NAS".to_string(),
        ];
        let found = label_drift_checks(&[lost, fine], &guards);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].id.as_str(), bus_of(&found[0])),
            ("label-drift", Some("MARS"))
        );
    }

    #[test]
    fn the_control_check_names_the_bus_that_hosts_the_coordinator_674() {
        let mut other = bus(true, &[]);
        other.hostname = "NAS".into();
        let mut host = bus(true, &[]);
        host.hostname = "HIGARA".into();
        host.hosts_coordinator = true;
        assert_eq!(
            control_bus(&DepotConfig::default(), &[other.clone(), host]),
            Some("HIGARA".into())
        );
        assert_eq!(control_bus(&DepotConfig::default(), &[other]), None);
    }

    #[test]
    fn a_failed_card_probe_and_a_missing_declared_card_are_each_a_warning_naming_the_bus() {
        let mut broken = bus(true, &[]);
        broken.hostname = "MARS".into();
        broken.gpus.unhealthy =
            Some("the card query failed: Driver/library version mismatch".into());
        let mut short = bus(true, &[]);
        short.hostname = "OTHER".into();
        short.gpus.problem = Some("declared 1, Swarm advertises 0".into());
        let fine = bus(true, &[]);
        let checks = gpu_checks(&[broken, short, fine]);
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|c| c.verdict == Verdict::Warn));
        assert_eq!(checks[0].check, "gpu MARS");
        assert!(
            checks[0].detail.contains("Driver/library version mismatch"),
            "{}",
            checks[0].detail
        );
        assert_eq!(checks[1].check, "gpu OTHER");
        assert!(
            checks[1].detail.contains("declared 1"),
            "{}",
            checks[1].detail
        );
    }

    #[test]
    fn an_eligible_bus_with_no_load_report_fails_and_names_the_guard_update_command_667() {
        let mut silent = bus(true, &[]);
        silent.hostname = "MARS".into();
        let mut reporting = bus(true, &[]);
        reporting.hostname = "HIGARA".into();
        reporting.load = Some(Default::default());
        let mut ineligible = bus(false, &["no bus label depot.enabled=true"]);
        ineligible.hostname = "OLD".into();
        let checks = load_report_checks(&[silent, reporting, ineligible], &[], None);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].id, "no-load-report");
        assert!(checks[0].verdict == Verdict::Fail);
        assert!(checks[0].detail.contains("MARS"), "{}", checks[0].detail);
        assert!(fix_text("no-load-report").contains("busfactory depot guard update <bus>"));
    }

    #[test]
    fn a_bus_read_from_the_manager_passes_when_the_coordinator_has_its_load_report_667() {
        let mut from_manager = bus(true, &[]);
        from_manager.id = "p74ta9".into();
        from_manager.hostname = "MARS".into();
        let mut from_coordinator = from_manager.clone();
        from_coordinator.load = Some(Default::default());
        let mut silent = bus(true, &[]);
        silent.id = "srgpvq".into();
        silent.hostname = "docker-desktop".into();
        let checks = load_report_checks(
            &[from_manager, silent.clone()],
            &[from_coordinator, silent],
            None,
        );
        assert_eq!(
            checks.len(),
            1,
            "{:?}",
            checks.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        assert!(
            checks[0].fix.contains("guard update docker-desktop"),
            "{}",
            checks[0].fix
        );
    }

    #[test]
    fn a_fleet_whose_guard_is_the_placeholder_still_passes_the_setup_and_connect_gate_667() {
        let mut silent = bus(true, &[]);
        silent.hostname = "MARS".into();
        let checks = load_report_checks(&[silent], &[], None);
        let report = Report {
            ok: false,
            checks,
            buses: Vec::new(),
        };
        assert!(gate(&report).is_ok());
        let mut broken = report;
        broken
            .checks
            .push(check("buses", Verdict::Fail, "0 of 1 take passengers"));
        assert!(gate(&broken)
            .unwrap_err()
            .contains("0 of 1 take passengers"));
    }

    #[test]
    fn a_fleet_that_lost_an_expected_bus_fails_the_check_and_names_why() {
        let lost = bus(false, &["no bus label depot.enabled=true"]);
        let mut named = lost.clone();
        named.hostname = "HIGARA".into();
        let c =
            expected_check(&["HIGARA".to_owned(), "MARS".to_owned()], &[named]).expect("a check");
        assert!(c.verdict == Verdict::Fail);
        assert!(c.detail.contains("HIGARA"), "{}", c.detail);
        assert!(
            c.detail.contains("no bus label depot.enabled=true"),
            "{}",
            c.detail
        );
        assert!(c.detail.contains("MARS"), "{}", c.detail);
    }

    #[test]
    fn a_fleet_with_every_expected_bus_passes_and_one_with_no_list_says_nothing() {
        let mut ok = bus(true, &[]);
        ok.hostname = "HIGARA".into();
        let c = expected_check(&["HIGARA".to_owned()], &[ok.clone()]).expect("a check");
        assert!(c.verdict == Verdict::Ok);
        assert!(expected_check(&[], &[ok]).is_none());
    }

    #[test]
    fn the_same_version_passes_and_a_different_one_warns_with_its_fix_1041() {
        let same = version_check(Some("0.4.4-rc3"), "0.4.4-rc3");
        assert!(same.verdict == Verdict::Ok);
        assert_eq!(same.id, "client-version");
        assert!(same.detail.contains("0.4.4-rc3"), "{}", same.detail);

        let apart = version_check(Some("0.4.4-rc3"), "0.4.4-rc2");
        assert!(apart.verdict == Verdict::Warn);
        assert!(apart.detail.contains("0.4.4-rc3"), "{}", apart.detail);
        assert!(apart.detail.contains("0.4.4-rc2"), "{}", apart.detail);
        assert!(!apart.fix.is_empty());
        assert_ne!(apart.fix, "nothing to fix");
    }

    #[test]
    fn a_coordinator_that_reports_no_version_warns_as_older_1041() {
        let old = version_check(None, "0.4.4-rc3");
        assert!(old.verdict == Verdict::Warn);
        assert!(old.detail.contains("older"), "{}", old.detail);
    }

    fn service(name: &str, running: u32, failed: &[&str]) -> FleetService {
        FleetService {
            name: name.into(),
            running,
            failed: failed.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn a_client_is_told_why_a_bus_is_out_by_the_coordinator_597() {
        let (buses, takers) = from_coordinator(vec![
            bus(false, &["no bus label depot.enabled=true"]),
            bus(true, &[]),
        ]);
        assert_eq!(
            buses[0].not_taking_passengers,
            vec!["no bus label depot.enabled=true".to_string()]
        );
        assert!(buses[1].not_taking_passengers.is_empty());
        assert_eq!(takers.len(), 1);
    }

    #[test]
    fn fleet_services_that_run_are_ok_596() {
        let c = services_check(&[
            service("depot-registry", 1, &[]),
            service("depot-guard", 1, &[]),
        ]);
        assert!(c.verdict == Verdict::Ok);
        assert!(
            c.detail.contains("depot-registry") && c.detail.contains("depot-guard"),
            "{}",
            c.detail
        );
    }

    #[test]
    fn a_fleet_service_with_nothing_running_fails_and_is_named_596() {
        let c = services_check(&[
            service("depot-registry", 0, &["exited (2)"]),
            service("depot-guard", 1, &[]),
        ]);
        assert!(c.verdict == Verdict::Fail);
        assert!(
            c.detail.contains("depot-registry") && c.detail.contains("exited (2)"),
            "{}",
            c.detail
        );
    }

    #[test]
    fn a_running_service_with_failed_tasks_behind_it_warns_596() {
        let c = services_check(&[service("depot-guard", 1, &["task failed: no space left"])]);
        assert!(c.verdict == Verdict::Warn);
        assert!(c.detail.contains("no space left"), "{}", c.detail);
    }

    use busfactory_depot_core::{PassengerRequest, TicketId, TripId, TripStatus};

    fn passenger(state: PassengerState, updated_at_ms: u64) -> PassengerStatus {
        let request: PassengerRequest = serde_json::from_value(serde_json::json!({
            "argv": ["cargo", "test"],
            "image": "rust",
            "resources": {"nano_cpus": 1_000_000_000u64, "memory_bytes": 1u64 << 30},
            "execution_timeout_seconds": 600,
            "idempotency_key": "k",
        }))
        .unwrap();
        PassengerStatus {
            git_repo: None,
            id: TicketId::new(),
            state,
            reason: None,
            trip: TripStatus {
                id: TripId::new(),
                number: 1,
                state,
                bus_id: None,
                created_at_ms: 0,
                started_at_ms: None,
                finished_at_ms: None,
                outcome: None,
                peak_memory_bytes: None,
                peak_anon_bytes: None,
                cpu_usec: None,
                freed_bytes: None,
                leftover_note: None,
                cache_start: None,
                reserved_memory_bytes: None,
                last_borrower_at_ms: None,
            },
            request,
            principal: "alice".into(),
            created_at_ms: 0,
            updated_at_ms,
            hint: None,
            placement: None,
            estimate: None,
            estimate_seconds: None,
            estimate_source: None,
            submitter: None,
            queue: None,
            group: None,
            target: None,
        }
    }

    #[test]
    fn a_passenger_stuck_in_a_transitional_state_is_listed_with_the_command_that_clears_it() {
        let now = 10_000_000;
        let limit = 600_000;
        let stuck_cancel = passenger(PassengerState::CancelRequested, now - 3_600_000);
        let stuck_starting = passenger(PassengerState::Starting, now - 1_800_000);
        let fresh = passenger(PassengerState::CancelRequested, now - 1_000);
        let waiting = passenger(PassengerState::PendingCapacity, now - 3_600_000);
        let running = passenger(PassengerState::Running, now - 3_600_000);
        let found = stuck(
            &[
                stuck_cancel.clone(),
                stuck_starting.clone(),
                fresh,
                waiting,
                running,
            ],
            now,
            limit,
        );
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|c| c.verdict == Verdict::Warn));
        assert!(found[0].detail.contains(&stuck_cancel.id.to_string()));
        assert!(found[0].detail.contains(&format!(
            "busfactory depot cancel --force {}",
            stuck_cancel.id
        )));
        assert!(found[1].detail.contains(&stuck_starting.id.to_string()));
        assert!(found[1].detail.contains("starting"));
    }

    #[test]
    fn every_check_the_code_raises_has_fix_text_674() {
        let source = include_str!("doctor.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        let mut ids = Vec::new();
        for part in production.split("check(").skip(1) {
            let rest = part.trim_start();
            let rest = rest.strip_prefix("format!(").map_or(rest, str::trim_start);
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let name = rest.split(['"', '{']).next().unwrap().trim();
            ids.push(slug(name));
        }
        assert!(ids.len() > 20, "{ids:?}");
        for id in ids {
            assert!(!fix_text(&id).is_empty(), "check {id} has no fix text");
        }
    }

    #[test]
    fn a_dynamic_check_name_takes_the_fix_of_its_family_674() {
        assert_eq!(fix_text("gpu-mars"), fix_text("gpu"));
        assert_eq!(fix_text("image-rust"), fix_text("image"));
        assert_eq!(
            fix_text("images-drift"),
            CHECKS.iter().find(|f| f.0 == "images-drift").unwrap().2
        );
        assert_eq!(fix_text("unknown-check"), "");
    }

    #[test]
    fn a_stuck_passenger_names_its_own_commands_as_the_fix_674() {
        let now = 10_000_000;
        let j = passenger(PassengerState::Starting, now - 3_600_000);
        let found = stuck(std::slice::from_ref(&j), now, 600_000);
        assert_eq!(found[0].id, "stuck-passenger");
        assert!(
            found[0].fix.contains(&format!("cancel --force {}", j.id)),
            "{}",
            found[0].fix
        );
    }

    #[test]
    fn checks_carry_the_final_ids_named_in_the_issue_674() {
        let cases = [
            ("journal disk", "journal-slow"),
            ("guard without label", "label-drift"),
            ("load report", "no-load-report"),
            ("control bus", "control-eligible"),
            ("last start", "restart-unexplained"),
            ("roster", "roster-config-diff"),
        ];
        for (name, id) in cases {
            let c = check(name, Verdict::Warn, "x");
            assert_eq!(c.id, id, "{name}");
            assert!(!c.fix.is_empty(), "{id}");
        }
    }

    #[test]
    fn blobs_on_the_journals_volume_warn_only_when_the_journal_is_slow_671() {
        let found = blob_on_journal(true, true).expect("a warning");
        assert!(found.contains("blob_dir"), "{found}");
        assert!(blob_on_journal(true, false).is_none());
        assert!(blob_on_journal(false, true).is_none());
        assert!(blob_on_journal(false, false).is_none());
    }

    #[test]
    fn two_directories_on_one_volume_are_the_same_volume_671() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert!(same_volume(&a, &b));
        assert!(!same_volume(&a, &dir.path().join("missing")));
    }

    fn volume(
        free: u64,
        floor: u64,
        ceiling: u64,
        configured: u64,
    ) -> busfactory_depot_core::api::StateVolume {
        const GIB: u64 = 1 << 30;
        busfactory_depot_core::api::StateVolume {
            free_bytes: free * GIB,
            total_bytes: 1000 * GIB,
            floor_bytes: floor * GIB,
            ceiling_bytes: ceiling * GIB,
            configured_ceiling_bytes: configured * GIB,
            below_floor: free < floor,
        }
    }

    #[test]
    fn a_ceiling_the_floor_does_not_hold_down_stays_ok_whatever_the_free_space_1024() {
        let row = state_volume_check(&volume(40, 20, 50, 50));
        assert_eq!(row.verdict, Verdict::Ok, "{}", row.detail);
    }

    #[test]
    fn free_space_under_one_and_a_half_floors_warns_1024() {
        let row = state_volume_check(&volume(25, 20, 10, 10));
        assert_eq!(row.verdict, Verdict::Warn);
        assert!(row.detail.contains("1.5 times the floor"), "{}", row.detail);
    }

    #[test]
    fn exactly_one_and_a_half_floors_is_quiet_1024() {
        let row = state_volume_check(&volume(30, 20, 10, 10));
        assert_eq!(row.verdict, Verdict::Ok, "{}", row.detail);
        assert!(!row.detail.contains("1.5 times"), "{}", row.detail);
    }

    #[test]
    fn under_the_floor_fails_without_the_one_and_a_half_note_1024() {
        let row = state_volume_check(&volume(10, 20, 10, 10));
        assert_eq!(row.verdict, Verdict::Fail);
        assert!(!row.detail.contains("1.5 times"), "{}", row.detail);
    }

    #[test]
    fn a_floor_that_holds_the_ceiling_down_warns_1024() {
        let row = state_volume_check(&volume(90, 20, 60, 100));
        assert_eq!(row.verdict, Verdict::Warn);
    }

    #[test]
    fn the_blob_on_journal_check_has_an_id_and_names_state_move_671() {
        let c = check("blob on journal", Verdict::Warn, "x");
        assert_eq!(c.id, "blob-on-journal");
        assert!(c.fix.contains("state move --to"), "{}", c.fix);
        assert!(
            fix_text("journal-slow").contains("state move --to"),
            "{}",
            fix_text("journal-slow")
        );
    }

    #[test]
    fn the_control_bus_fix_names_bus_role_and_is_not_the_manager_fix_674() {
        let fix = fix_text("control-eligible");
        assert!(fix.contains("depot bus role <bus> control"), "{fix}");
        assert!(fix.contains("depot bus role <bus> bus"), "{fix}");
        assert_ne!(fix, fix_text("manager"));
    }

    #[test]
    fn fix_texts_name_only_commands_that_exist_and_cover_automatic_retries_674() {
        let fix = fix_text("no-load-report");
        assert!(fix.contains("busfactory depot guard update <bus>"), "{fix}");
        let c = check("automatic retries", Verdict::Warn, "x");
        assert_eq!(c.id, "automatic-retries");
        assert!(
            c.fix.contains("limits.max_auto_retries_per_hour"),
            "{}",
            c.fix
        );
    }

    #[test]
    fn a_tripped_retry_brake_is_a_warning_662() {
        let mut held = passenger(PassengerState::Queued, 0);
        held.reason = Some(format!(
            "trip 2 of 3; {RETRY_BRAKE_REASON} 20 automatic retries an hour"
        ));
        let plain = passenger(PassengerState::Queued, 0);
        let warning = held_retries(&[held.clone(), plain.clone()]).unwrap();
        assert!(warning.verdict == Verdict::Warn);
        assert!(warning.detail.contains(&held.id.to_string()));
        assert!(!warning.detail.contains(&plain.id.to_string()));
        assert!(held_retries(&[plain]).is_none());
    }

    fn queue_with(
        slow: Option<&str>,
        held: Option<&str>,
    ) -> busfactory_depot_core::api::QueueResponse {
        busfactory_depot_core::api::QueueResponse {
            slow_passes: slow.map(str::to_string),
            held: held.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn slow_reconcile_passes_are_their_own_check_with_the_budget_as_the_fix_674() {
        let found = queue_checks(&queue_with(
            Some("reconcile passes have been over limits.pass_budget_ms (5000 ms)"),
            None,
        ));
        let slow = found
            .iter()
            .find(|c| c.id == "pass-over-budget")
            .expect("pass-over-budget");
        assert!(slow.verdict == Verdict::Warn);
        assert!(slow.detail.contains("pass_budget_ms"), "{}", slow.detail);
        assert!(slow.fix.contains("limits.pass_budget_ms"), "{}", slow.fix);
        let queue = found.iter().find(|c| c.id == "queue").expect("queue");
        assert!(queue.verdict == Verdict::Ok, "{}", queue.detail);
    }

    #[test]
    fn a_held_queue_still_warns_under_its_own_id_and_a_quiet_one_has_no_pass_check_674() {
        let held = queue_checks(&queue_with(None, Some("held back")));
        assert!(held
            .iter()
            .any(|c| c.id == "queue" && c.verdict == Verdict::Warn));
        assert!(held.iter().all(|c| c.id != "pass-over-budget"));
        let quiet = queue_checks(&queue_with(None, None));
        assert!(quiet.iter().all(|c| c.id != "pass-over-budget"));
    }

    fn block_with(
        name: &str,
        queued: u32,
        startable: u32,
    ) -> busfactory_depot_core::api::QueueBlock {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "priority": 0,
            "queued": queued,
            "profiles": [{"profile": "pw", "queued": queued, "oldest_wait_ms": 1000}],
            "startable_within_timeout": startable,
        }))
        .unwrap()
    }

    #[test]
    fn doctor_names_the_queue_that_is_over_what_its_buses_can_start_974() {
        let mut queue = queue_with(None, None);
        queue.queue_timeout_seconds = 1800;
        queue.queued = 8;
        queue.startable_within_timeout = 100;
        queue.queues = vec![block_with("default", 2, 5), block_with("bench", 6, 2)];
        let found = queue_checks(&queue);
        let over: Vec<&Check> = found
            .iter()
            .filter(|c| c.id == "queue" && c.verdict == Verdict::Warn)
            .collect();
        assert_eq!(
            over.len(),
            1,
            "{:?}",
            found.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        let detail = &over[0].detail;
        assert!(detail.contains("queue bench"), "{detail}");
        assert!(detail.contains("6 passengers are queued"), "{detail}");
        assert!(
            detail.contains("can start about 2 of them within the queue timeout of 30 minutes"),
            "{detail}"
        );
        assert!(!detail.contains("queue default"), "{detail}");
    }

    fn load_in(state: busfactory_depot_core::stats::State) -> busfactory_depot_core::stats::Load {
        busfactory_depot_core::stats::Load {
            state,
            clear_ms: Some(1_800_000),
            queued: 6,
            ..Default::default()
        }
    }

    fn with_queue_loads(
        bench: busfactory_depot_core::stats::State,
    ) -> busfactory_depot_core::api::QueueResponse {
        use busfactory_depot_core::stats::State;
        let mut queue = queue_with(None, None);
        queue.queued = 8;
        queue.startable_within_timeout = 1;
        queue.queue_timeout_seconds = 1800;
        queue.queues = vec![block_with("default", 2, 50), block_with("bench", 6, 50)];
        let mut fleet = load_in(bench);
        fleet.queues.insert("default".into(), load_in(State::Ok));
        fleet.queues.insert("bench".into(), load_in(bench));
        queue.load = Some(fleet);
        queue
    }

    #[test]
    fn doctor_warns_for_an_overloaded_queue_by_name_and_not_for_a_held_one_994() {
        use busfactory_depot_core::stats::State;
        let found = queue_checks(&with_queue_loads(State::Overloaded));
        let warns: Vec<&Check> = found
            .iter()
            .filter(|c| c.id == "queue" && c.verdict == Verdict::Warn)
            .collect();
        assert_eq!(warns.len(), 1, "{found:?}");
        assert!(
            warns[0].detail.contains("queue bench"),
            "{}",
            warns[0].detail
        );
        assert!(
            warns[0].detail.contains("overloaded"),
            "{}",
            warns[0].detail
        );
        assert!(
            !warns[0].detail.contains("queue default"),
            "{}",
            warns[0].detail
        );

        let found = queue_checks(&with_queue_loads(State::Held));
        assert!(
            found.iter().all(|c| c.verdict != Verdict::Warn),
            "{found:?}"
        );
        let held = found
            .iter()
            .find(|c| c.detail.contains("queue bench") && c.detail.contains("held"))
            .expect("a line of its own for the held queue");
        assert!(held.verdict == Verdict::Ok);
    }

    #[test]
    fn the_can_start_about_sentence_stays_only_for_a_coordinator_with_no_load_994() {
        use busfactory_depot_core::stats::State;
        let mut queue = with_queue_loads(State::Ok);
        queue.queues.truncate(1);
        queue.startable_within_timeout = 1;
        let sentence = |queue: &busfactory_depot_core::api::QueueResponse| {
            queue_checks(queue)
                .iter()
                .any(|c| c.detail.contains("can start about"))
        };
        assert!(!sentence(&queue));
        queue.load = None;
        assert!(sentence(&queue));
    }

    #[test]
    fn one_queue_keeps_the_fleet_check_and_its_sentence_974() {
        let mut queue = queue_with(None, None);
        queue.queued = 8;
        queue.startable_within_timeout = 2;
        queue.queue_timeout_seconds = 1800;
        queue.queues = vec![block_with("default", 8, 2)];
        let found = queue_checks(&queue);
        let check = found.iter().find(|c| c.id == "queue").expect("queue");
        assert!(check.verdict == Verdict::Warn, "{}", check.detail);
        assert!(
            check.detail.contains("can start about 2 of them"),
            "{}",
            check.detail
        );
        assert!(!check.detail.contains("queue default"), "{}", check.detail);
    }

    #[test]
    fn a_long_cache_chain_makes_the_queue_check_warn_741() {
        let mut queue = queue_with(None, None);
        queue.cache_chains = vec![busfactory_depot_core::api::CacheChain {
            principal: "local".into(),
            cache_key: "pr-7".into(),
            arches: [busfactory_depot_core::Arch::Amd64].into(),
            waiting: 3,
            oldest_wait_ms: 60_000,
        }];
        let found = queue_checks(&queue);
        let check = found.iter().find(|c| c.id == "queue").expect("queue");
        assert!(check.verdict == Verdict::Warn, "{}", check.detail);
        assert!(check.detail.contains("pr-7"), "{}", check.detail);
    }

    #[test]
    fn a_stop_the_bus_never_confirmed_is_its_own_check_and_not_a_stuck_passenger_674() {
        let now = 10_000_000;
        let mut unconfirmed = passenger(PassengerState::CancelRequested, now - 3_600_000);
        unconfirmed.reason = Some(
            "depot-x is removed but its stop not confirmed on the bus: c1 is still running on mars"
                .into(),
        );
        let plain = passenger(PassengerState::CancelRequested, now - 3_600_000);
        let found = unconfirmed_stops(&[unconfirmed.clone(), plain.clone()], now, 600_000);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "stop-unconfirmed");
        assert!(found[0].verdict == Verdict::Warn);
        assert!(found[0].detail.contains(&unconfirmed.id.to_string()));
        assert!(
            found[0].fix.contains("docker rm -f") && found[0].fix.contains("cancel --force"),
            "{}",
            found[0].fix
        );
        let listed = stuck(&[unconfirmed, plain.clone()], now, 600_000);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].detail.contains(&plain.id.to_string()));
        assert!(unconfirmed_stops(
            &[passenger(PassengerState::CancelRequested, now - 1_000)],
            now,
            600_000
        )
        .is_empty());
    }

    #[test]
    fn the_unconfirmed_stop_check_fires_before_the_coordinator_settles_the_cancel_674() {
        let config = DepotConfig::default();
        let settles = config.limits.cancel_confirm_seconds * 1000;
        let limit = unconfirmed_stop_limit_ms(&config);
        assert!(limit > 0 && limit < settles, "{limit} vs {settles}");
        let mut waiting = passenger(PassengerState::CancelRequested, 0);
        waiting.reason = Some("stop not confirmed on the bus".into());
        assert_eq!(unconfirmed_stops(&[waiting], limit, limit).len(), 1);
    }

    #[test]
    fn a_docker_root_on_a_network_mount_is_named_and_a_local_one_is_not_674() {
        let mounts = "/dev/sda1 / ext4 rw 0 0\n/dev/disk/by-path/ip-10.0.0.5:3260-iscsi-iqn.x-lun-1 /var/lib/docker ext4 rw 0 0\n";
        let found = docker_root_network(mounts, Path::new("/var/lib/docker")).expect("iscsi");
        assert!(
            found.contains("/var/lib/docker") && found.contains("iscsi"),
            "{found}"
        );
        let nfs = "nas:/export /var/lib/docker nfs4 rw 0 0\n";
        assert!(docker_root_network(nfs, Path::new("/var/lib/docker")).is_some());
        let nested = "/dev/sda1 / ext4 rw 0 0\nnas:/export /var/lib nfs4 rw 0 0\n";
        assert!(docker_root_network(nested, Path::new("/var/lib/docker")).is_some());
        let local = "/dev/sda1 / ext4 rw 0 0\n/dev/nvme0n1p2 /var/lib/docker ext4 rw 0 0\nnas:/export /mnt/nas nfs4 rw 0 0\n";
        assert!(docker_root_network(local, Path::new("/var/lib/docker")).is_none());
    }

    #[test]
    fn the_issue_s_check_ids_all_have_a_symptom_and_a_fix_674() {
        for id in [
            "control-eligible",
            "label-drift",
            "roster-config-diff",
            "journal-slow",
            "blob-on-journal",
            "no-load-report",
            "pass-over-budget",
            "restart-unexplained",
            "docker-root-network",
            "stop-unconfirmed",
        ] {
            assert!(!fix_text(id).is_empty(), "{id} has no fix text");
            assert!(
                runbook_table().contains(&format!("`{id}`")),
                "{id} is not in the generated table"
            );
        }
    }

    #[test]
    fn the_runbook_holds_the_generated_symptom_table_674() {
        let runbook = include_str!("../../../docs/depot/RUNBOOK.md");
        let begin = runbook
            .find("<!-- doctor-checks:begin -->")
            .expect("begin marker");
        let end = runbook
            .find("<!-- doctor-checks:end -->")
            .expect("end marker");
        let held = runbook[begin + "<!-- doctor-checks:begin -->".len()..end].trim();
        assert_eq!(
            held,
            runbook_table().trim(),
            "put this table between the markers in docs/depot/RUNBOOK.md:\n{}",
            runbook_table()
        );
    }

    #[test]
    fn reapable_containers_are_one_warning_per_bus_with_the_exact_docker_rm_lines_737() {
        let item = |bus: &str, id: &str| busfactory_depot_core::api::Reapable {
            bus: bus.into(),
            id: id.into(),
            name: format!("{id}-name"),
            trip: "a".into(),
            bytes: 1,
        };
        let checks = reapable_checks(&[item("MARS", "c1"), item("MARS", "c2"), item("NAS", "c3")]);
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0].id, "reapable-container");
        assert_eq!(checks[0].verdict, Verdict::Warn);
        assert_eq!(
            checks[0].fix,
            "ssh MARS docker rm c1; ssh MARS docker rm c2"
        );
        assert!(
            checks[1].detail.contains("ssh NAS docker rm c3"),
            "{}",
            checks[1].detail
        );
        assert!(reapable_checks(&[]).is_empty());
    }

    #[test]
    fn the_registry_row_shows_its_size_and_what_the_config_does_not_need_1026() {
        let gib = 1u64 << 30;
        let plan = |total: u64, kept: u64| crate::registry_prune::Plan {
            total_bytes: total * gib,
            kept_bytes: kept * gib,
            ..Default::default()
        };
        let big = registry_check(Ok(&plan(16, 10)));
        assert_eq!(big.id, "registry-unused");
        assert_eq!(big.verdict, Verdict::Warn);
        assert!(big.detail.contains("16.0 GiB"), "{}", big.detail);
        assert!(big.detail.contains("6.0 GiB"), "{}", big.detail);
        assert!(
            big.fix.contains("busfactory depot registry prune"),
            "{}",
            big.fix
        );
        let small = registry_check(Ok(&plan(16, 15)));
        assert_eq!(small.verdict, Verdict::Ok);
        assert!(small.detail.contains("1.0 GiB"), "{}", small.detail);
        let unread = registry_check(Err("connection refused"));
        assert_eq!(unread.verdict, Verdict::Warn);
        assert!(unread.detail.contains("connection refused"));
    }

    fn changes(changed: &[&str], restart_needed: &[&str]) -> crate::restart::ConfigChanges {
        crate::restart::ConfigChanges {
            changed: changed.iter().map(|k| (*k).to_owned()).collect(),
            restart_needed: restart_needed.iter().map(|k| (*k).to_owned()).collect(),
        }
    }

    #[test]
    fn a_changed_file_the_coordinator_has_not_reloaded_is_a_warning_with_the_reload_as_its_fix_674()
    {
        assert!(unapplied_check(&Ok(changes(&[], &[]))).is_none());
        let found = unapplied_check(&Ok(changes(&["limits.retention_days"], &[]))).unwrap();
        assert_eq!(found.id, "config-unapplied");
        assert!(found.verdict == Verdict::Warn);
        assert!(
            found.detail.contains("limits.retention_days"),
            "{}",
            found.detail
        );
        assert!(matches!(found.auto, Some(Auto::Reload)));
        assert!(
            found
                .fix
                .contains("busfactory doctor --depot --fix config-unapplied"),
            "{}",
            found.fix
        );
        assert!(!found.fix.contains("restart"), "{}", found.fix);
    }

    #[test]
    fn a_config_file_the_coordinator_cannot_load_is_a_warning_and_not_a_reload_674() {
        let broken = Err(DepotError::new(
            ErrorCode::InvalidConfig,
            "depot config: TOML parse error at line 3",
        ));
        let found = unapplied_check(&broken).unwrap();
        assert_eq!(found.id, "config-unapplied");
        assert!(found.verdict == Verdict::Warn);
        assert!(found.auto.is_none());
        assert!(
            found.detail.contains("TOML parse error at line 3"),
            "{}",
            found.detail
        );
        assert!(
            found.fix.contains("busfactory depot reload"),
            "{}",
            found.fix
        );
    }

    #[test]
    fn an_older_coordinator_or_a_token_that_may_not_ask_says_nothing_674() {
        for code in [
            ErrorCode::NotFound,
            ErrorCode::PermissionDenied,
            ErrorCode::InvalidState,
        ] {
            assert!(unapplied_check(&Err(DepotError::new(code, "x"))).is_none());
        }
    }

    #[test]
    fn keys_that_need_a_restart_are_named_and_never_reloaded_by_doctor_674() {
        let found = unapplied_check(&Ok(changes(&[], &["server.listen"]))).unwrap();
        assert!(found.auto.is_none());
        assert!(found.detail.contains("server.listen"), "{}", found.detail);
        assert!(
            found.fix.contains("busfactory depot restart --reason"),
            "{}",
            found.fix
        );
        let both = unapplied_check(&Ok(changes(
            &["fleet.max_cpu_pressure"],
            &["server.listen"],
        )))
        .unwrap();
        assert!(matches!(both.auto, Some(Auto::Reload)));
        assert!(
            both.fix.contains("--fix config-unapplied") && both.fix.contains("restart --reason"),
            "{}",
            both.fix
        );
    }

    fn silent(hostname: &str) -> BusInfo {
        let mut w = bus(true, &[]);
        w.hostname = hostname.into();
        w
    }

    fn manager() -> BusInfo {
        let mut w = bus(
            false,
            &["fleet.manager_takes_passengers is false and the coordinator runs here"],
        );
        w.hostname = "HIGARA".into();
        w.hosts_coordinator = true;
        w
    }

    #[test]
    fn a_silent_bus_s_fix_names_its_guard_service_spelling_and_who_runs_it_674() {
        let guards = [
            "depot-guard-mars".to_owned(),
            "depot-guard-higara".to_owned(),
        ];
        let checks = load_report_checks(&[silent("MARS"), manager()], &[], Some(&guards));
        assert_eq!(checks.len(), 1);
        assert!(
            checks[0].fix.contains("busfactory depot guard update mars"),
            "{}",
            checks[0].fix
        );
        assert!(checks[0].fix.contains("on HIGARA"), "{}", checks[0].fix);
        assert!(checks[0].fix.contains("operator"), "{}", checks[0].fix);
        assert!(checks[0].auto.is_none());
    }

    #[test]
    fn a_silent_bus_with_no_guard_service_is_told_to_get_one_not_to_update_it_674() {
        let guards = ["depot-guard-mars".to_owned()];
        let checks = load_report_checks(&[silent("docker-desktop"), manager()], &[], Some(&guards));
        assert_eq!(checks.len(), 1);
        assert!(!checks[0].fix.contains("guard update"), "{}", checks[0].fix);
        assert!(
            checks[0].fix.contains("depot-guard-docker-desktop"),
            "{}",
            checks[0].fix
        );
        assert!(checks[0].fix.contains("INSTALL.md"), "{}", checks[0].fix);
    }

    #[test]
    fn a_client_that_cannot_see_the_guard_services_still_prints_a_runnable_command_674() {
        let checks = load_report_checks(&[silent("MARS")], &[], None);
        assert!(
            checks[0].fix.contains("busfactory depot guard update MARS"),
            "{}",
            checks[0].fix
        );
        assert!(
            checks[0].fix.contains("on the manager"),
            "{}",
            checks[0].fix
        );
        assert!(!checks[0].fix.contains("<bus>"), "{}", checks[0].fix);
    }

    #[test]
    fn a_silent_arm64_bus_s_fix_names_the_script_that_builds_its_guard_image_722() {
        let mut colima = silent("colima");
        colima.platform.arch = busfactory_depot_core::Arch::Arm64;
        colima.host = Some("mercury".into());
        let guards = ["depot-guard-mercury".to_owned()];
        for checks in [
            load_report_checks(&[colima.clone(), manager()], &[], None),
            load_report_checks(&[colima, manager()], &[], Some(&guards)),
        ] {
            assert_eq!(checks.len(), 1);
            assert!(
                checks[0]
                    .fix
                    .contains("tools/depot-guard-image.sh --push arm64 <registry>"),
                "{}",
                checks[0].fix
            );
            assert!(
                checks[0].fix.contains("[guard_images] arm64"),
                "{}",
                checks[0].fix
            );
            assert!(
                checks[0]
                    .fix
                    .contains("busfactory depot guard update mercury"),
                "{}",
                checks[0].fix
            );
        }
    }

    #[test]
    fn a_guard_named_after_the_hostname_wins_over_one_named_after_the_label_722() {
        let mut colima = silent("colima");
        colima.host = Some("mercury".into());
        let guards = [
            "depot-guard-mercury".to_owned(),
            "depot-guard-colima".to_owned(),
        ];
        let checks = load_report_checks(&[colima, manager()], &[], Some(&guards));
        assert!(
            checks[0].fix.contains("guard update colima"),
            "{}",
            checks[0].fix
        );
        assert!(
            !checks[0].fix.contains("guard update mercury"),
            "{}",
            checks[0].fix
        );
    }

    #[test]
    fn two_buses_sharing_a_label_are_not_both_pointed_at_its_guard_722() {
        let mut a = silent("a");
        a.id = "a".into();
        a.host = Some("shared".into());
        let mut b = silent("b");
        b.id = "b".into();
        b.host = Some("shared".into());
        let guards = ["depot-guard-shared".to_owned()];
        let checks = load_report_checks(&[a, b, manager()], &[], Some(&guards));
        assert_eq!(checks.len(), 2);
        for (check, host) in checks.iter().zip(["a", "b"]) {
            assert!(!check.fix.contains("guard update shared"), "{}", check.fix);
            assert!(
                check.fix.contains(&format!("depot-guard-{host} ")),
                "{}",
                check.fix
            );
        }
    }

    #[test]
    fn a_labelled_bus_with_no_guard_is_told_to_create_it_under_its_label_722() {
        let mut colima = silent("colima");
        colima.host = Some("mercury".into());
        let guards = ["depot-guard-mars".to_owned()];
        let checks = load_report_checks(&[colima, manager()], &[], Some(&guards));
        assert!(
            checks[0].fix.contains("depot-guard-mercury"),
            "{}",
            checks[0].fix
        );
        assert!(
            !checks[0].fix.contains("depot-guard-colima"),
            "{}",
            checks[0].fix
        );
    }

    fn member(hostname: &str, standing: crate::roster::Standing) -> crate::roster::Member {
        crate::roster::Member {
            hostname: hostname.into(),
            standing,
            why: "by hand".into(),
            actor: "rom".into(),
            at_ms: 0,
            role: None,
        }
    }

    #[test]
    fn roster_differences_carry_their_own_fix_and_only_an_unknown_bus_is_fixed_by_doctor_674() {
        use crate::roster::Standing;
        let members = [
            member("MARS", Standing::In),
            member("OLD", Standing::Maintenance),
            member("EXTRA", Standing::In),
        ];
        let expected = ["MARS".to_owned(), "OLD".to_owned(), "NAS".to_owned()];
        let checks = roster_checks(&members, &expected);
        assert_eq!(checks.len(), 3, "{checks:?}");
        assert!(checks.iter().all(|c| c.id == "roster-config-diff"));
        let about = |name: &str| checks.iter().find(|c| c.detail.contains(name)).unwrap();
        let nas = about("NAS");
        assert_eq!(bus_of(nas), Some("NAS"));
        assert!(
            nas.fix
                .contains("busfactory doctor --depot --fix roster-config-diff=NAS"),
            "{}",
            nas.fix
        );
        let old = about("OLD");
        assert!(old.auto.is_none());
        assert!(
            old.fix.contains("maintenance") && old.fix.contains("busfactory depot reload"),
            "{}",
            old.fix
        );
        let extra = about("EXTRA");
        assert!(extra.auto.is_none());
        assert!(
            extra.fix.contains("expected_buses") && extra.fix.contains("busfactory depot reload"),
            "{}",
            extra.fix
        );
    }

    #[test]
    fn every_busfactory_depot_command_a_fix_names_exists_674() {
        use clap::CommandFactory;
        let root = crate::cli::DepotCli::command();
        for (id, _, fix) in CHECKS {
            for part in fix.split("busfactory depot ").skip(1) {
                let words: Vec<&str> = part
                    .split_whitespace()
                    .map(|w| w.trim_end_matches([',', ';', ')', '.']))
                    .collect();
                let sub = root.find_subcommand(words[0]).unwrap_or_else(|| {
                    panic!("{id}: busfactory depot {} is not a command", words[0])
                });
                if sub.has_subcommands() {
                    let next = words.get(1).copied().unwrap_or_default();
                    assert!(
                        sub.find_subcommand(next).is_some(),
                        "{id}: busfactory depot {} {next} is not a command",
                        words[0]
                    );
                }
            }
        }
    }

    fn cache_status(
        leftovers: &[(&str, &str)],
        over: &[(&str, u64)],
    ) -> busfactory_depot_core::api::CacheStatus {
        busfactory_depot_core::api::CacheStatus {
            keys: Vec::new(),
            leftovers: leftovers
                .iter()
                .map(|(bus, volume)| busfactory_depot_core::api::CacheLeftover {
                    bus: bus.to_string(),
                    volume: volume.to_string(),
                })
                .collect(),
            over_budget: over
                .iter()
                .map(|(bus, bytes)| busfactory_depot_core::api::CacheOverBudget {
                    bus: bus.to_string(),
                    bytes: *bytes,
                    max_bytes: 1000,
                })
                .collect(),
            idle_days: 7,
            max_bytes_per_bus: 1000,
            engine_buses: None,
        }
    }

    #[test]
    fn a_cache_volume_with_no_key_is_a_leftover_check_with_its_fix_697() {
        let found = cache_checks(
            &cache_status(&[("mars", "depot-keep-alice-0123456789ab")], &[]),
            0,
        );
        let left = found
            .iter()
            .find(|c| c.id == "cache-leftovers")
            .expect("cache-leftovers");
        assert!(left.verdict == Verdict::Warn);
        assert!(
            left.detail.contains("depot-keep-alice-0123456789ab") && left.detail.contains("mars"),
            "{}",
            left.detail
        );
        assert!(left.fix.contains("cache list"), "{}", left.fix);
    }

    #[test]
    fn a_bus_over_its_cache_budget_is_its_own_check_and_a_quiet_fleet_has_none_697() {
        let found = cache_checks(&cache_status(&[], &[("mars", 5000)]), 0);
        let over = found
            .iter()
            .find(|c| c.id == "cache-over-budget")
            .expect("cache-over-budget");
        assert!(
            over.detail.contains("mars") && over.detail.contains("5000"),
            "{}",
            over.detail
        );
        assert!(over.fix.contains("max_bytes_per_bus"), "{}", over.fix);
        assert!(cache_checks(&cache_status(&[], &[]), 0).is_empty());
    }

    #[test]
    fn a_key_destroying_for_a_long_time_is_its_own_check_and_a_fresh_one_is_not_697() {
        let key = |started: Option<u64>| busfactory_depot_core::api::CacheKeyInfo {
            principal: "alice".into(),
            key: "pr-42".into(),
            platform: "arm64".into(),
            pr: Some(42),
            repo: None,
            state: "destroying".into(),
            generation: 1,
            last_used_ms: 0,
            busy: false,
            destroy_started_ms: started,
            copies: vec![busfactory_depot_core::api::CacheCopy {
                bus: "mars".into(),
                volume: "depot-keep-alice-0123456789ab".into(),
                bytes: 1,
                doomed: false,
                last_used_ms: 0,
            }],
        };
        let mut status = cache_status(&[], &[]);
        status.keys = vec![key(Some(1_000))];
        let found = cache_checks(&status, 1_000 + 20 * 60_000);
        let pending = found
            .iter()
            .find(|c| c.id == "cache-destroy-pending")
            .expect("cache-destroy-pending");
        assert!(pending.verdict == Verdict::Warn);
        assert!(
            pending.detail.contains("pr-42")
                && pending.detail.contains("mars")
                && pending.detail.contains("20 minutes"),
            "{}",
            pending.detail
        );
        assert!(pending.fix.contains("--forget-bus"), "{}", pending.fix);
        assert!(cache_checks(&status, 1_000 + 60_000).is_empty());
        status.keys = vec![key(None)];
        assert!(cache_checks(&status, u64::MAX).is_empty());
    }

    #[test]
    fn a_bus_work_volume_on_a_device_is_a_warning_for_cache_keys_697() {
        let config = DepotConfig::parse(
            "[buses.mars]\nwork_volume = { type = \"ext4\", device = \"/dev/sdc1\" }\n[buses.higara]\nwork_volume = { type = \"tmpfs\", o = \"size=2g\" }\n[buses.plain]\ndisk = \"1GiB\"\n",
        )
        .unwrap();
        let found = cache_bus_checks(&config);
        assert_eq!(
            found.len(),
            1,
            "{:?}",
            found.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        assert_eq!(found[0].id, "cache-shared-volume");
        assert!(found[0].verdict == Verdict::Warn);
        assert!(
            found[0].detail.contains("mars") && found[0].detail.contains("/dev/sdc1"),
            "{}",
            found[0].detail
        );
        assert!(found[0].fix.contains("work_volume"), "{}", found[0].fix);
    }

    #[test]
    fn keyed_passengers_on_a_bus_with_no_engine_entry_are_a_warning_that_names_the_bus_697() {
        let mut bare = DepotConfig::default();
        let found = cache_engine_checks(&bare, true, None, &[bus(true, &[])]);
        assert_eq!(
            found.len(),
            1,
            "{:?}",
            found.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        assert_eq!(found[0].id, "cache-no-engine");
        assert!(found[0].verdict == Verdict::Warn);
        assert!(found[0].detail.contains("bus h"), "{}", found[0].detail);
        assert!(found[0].fix.contains("bus_engines"), "{}", found[0].fix);
        bare.fleet
            .bus_engines
            .insert("h".into(), "tcp://127.0.0.1:2375".into());
        assert!(cache_engine_checks(&bare, true, None, &[bus(true, &[])]).is_empty());
        let mut cleaned = DepotConfig::default();
        cleaned
            .cleanup
            .docker_hosts
            .insert("h".into(), "unix:///var/run/docker.sock".into());
        assert!(cache_engine_checks(&cleaned, true, None, &[bus(true, &[])]).is_empty());
    }

    #[test]
    fn no_keys_in_use_or_a_bus_that_takes_no_passengers_is_not_an_engine_warning_697() {
        let bare = DepotConfig::default();
        assert!(cache_engine_checks(&bare, false, None, &[bus(true, &[])]).is_empty());
        assert!(cache_engine_checks(&bare, true, None, &[bus(false, &["no label"])]).is_empty());
    }

    #[test]
    fn a_client_config_without_the_fleet_tables_goes_by_the_engines_the_coordinator_names_697() {
        let client = DepotConfig::default();
        let named = ["h".to_string()];
        assert!(cache_engine_checks(&client, true, Some(&named), &[bus(true, &[])]).is_empty());
        let found = cache_engine_checks(&client, true, Some(&[]), &[bus(true, &[])]);
        assert_eq!(
            found.len(),
            1,
            "{:?}",
            found.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        assert!(found[0].detail.contains("bus h"), "{}", found[0].detail);
        let mut stale = DepotConfig::default();
        stale
            .fleet
            .bus_engines
            .insert("h".into(), "unix:///run/depot-engines/h.sock".into());
        assert_eq!(
            cache_engine_checks(&stale, true, Some(&[]), &[bus(true, &[])]).len(),
            1
        );
    }

    fn life(
        device: &str,
        healthy: Option<bool>,
        left_tb: u64,
    ) -> busfactory_depot_core::drive_life::DriveLife {
        use busfactory_depot_core::drive_life::{
            assemble, DriveKind, DriveReading, Rated, RatingSource,
        };
        let reading = DriveReading {
            device: device.into(),
            kind: DriveKind::Nvme,
            model: None,
            read_bytes: Some(1),
            written_bytes: Some((600 - left_tb) * 1_000_000_000_000),
            read_ops: None,
            write_ops: None,
            wear_percent: None,
            power_on_hours: Some(10_000),
            healthy,
        };
        let rated = Rated {
            tbw_tb: 600.0,
            source: RatingSource::Table,
            url: None,
        };
        assemble(&reading, Some(&rated), &[1_000_000_000_000; 4], 1)
    }

    fn with_disk(free_gib: u64, total_gib: u64) -> BusInfo {
        BusInfo {
            disk: Some(busfactory_depot_core::bus::DiskInfo {
                free: Some(free_gib << 30),
                total: Some(total_gib << 30),
                ..Default::default()
            }),
            ..bus(true, &[])
        }
    }

    #[test]
    fn a_bus_under_the_free_space_floor_is_a_warning_with_the_numbers_793() {
        let held = with_disk(90, 1000);
        let checks = disk_floor_checks(&DepotConfig::default(), &[held]);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].verdict, Verdict::Warn);
        assert!(checks[0].detail.starts_with("h "), "{}", checks[0].detail);
        assert!(
            checks[0].detail.contains("free-space floor"),
            "{}",
            checks[0].detail
        );
    }

    #[test]
    fn a_host_volume_under_the_floor_is_a_warning_with_the_numbers_943() {
        let disk = serde_json::json!({
            "reserved": 0,
            "free": 400u64 << 30,
            "total": 1000u64 << 30,
            "host_free": 2u64 << 30,
            "host_total": 926u64 << 30,
        });
        let held = BusInfo {
            disk: Some(serde_json::from_value(disk).unwrap()),
            ..bus(true, &[])
        };
        let checks = disk_floor_checks(&DepotConfig::default(), &[held]);
        assert!(
            checks
                .iter()
                .any(|c| c.verdict == Verdict::Warn && c.detail.contains("host volume")),
            "{checks:?}"
        );
    }

    #[test]
    fn a_bus_with_room_or_with_no_disk_figures_is_not_a_warning_793() {
        let roomy = with_disk(400, 1000);
        let silent = bus(true, &[]);
        let checks = disk_floor_checks(&DepotConfig::default(), &[roomy, silent]);
        assert!(
            checks.iter().all(|c| c.verdict == Verdict::Ok),
            "{checks:?}"
        );
    }

    #[test]
    fn a_bus_without_figures_is_named_as_one_the_floor_cannot_be_checked_for_yet_793() {
        let checks = disk_floor_checks(&DepotConfig::default(), &[bus(true, &[])]);
        assert_eq!(checks.len(), 1);
        assert!(checks[0].detail.contains("h "), "{}", checks[0].detail);
        assert!(
            checks[0].detail.contains("no disk figures"),
            "{}",
            checks[0].detail
        );
    }

    fn drive_config(image: bool, engine: bool) -> DepotConfig {
        let mut config = DepotConfig::default();
        config.buses.insert(
            "h".into(),
            busfactory_depot_core::config::Bus {
                drive_counters: true,
                ..Default::default()
            },
        );
        if image {
            config.fleet.smartctl_image =
                Some(format!("registry.local/smartctl@sha256:{}", "a".repeat(64)));
        }
        if engine {
            config
                .fleet
                .bus_engines
                .insert("h".into(), "unix:///run/depot-engines/h.sock".into());
        }
        config
    }

    #[test]
    fn a_drive_under_a_year_left_or_with_a_failing_check_is_a_warning_naming_the_disk_764() {
        let life_by_bus = BTreeMap::from([(
            "n".to_string(),
            vec![
                life("nvme0n1", Some(true), 500),
                life("nvme1n1", Some(true), 10),
                life("sda", Some(false), 500),
            ],
        )]);
        let checks = drive_checks(&drive_config(true, true), &[bus(true, &[])], &life_by_bus);
        assert_eq!(
            checks.len(),
            2,
            "{:?}",
            checks.iter().map(|c| &c.detail).collect::<Vec<_>>()
        );
        assert!(checks.iter().all(|c| c.verdict == Verdict::Warn));
        assert!(checks[0].detail.contains("nvme1n1"), "{}", checks[0].detail);
        assert!(checks[0].detail.contains("year"), "{}", checks[0].detail);
        assert!(checks[1].detail.contains("sda"), "{}", checks[1].detail);
        assert!(
            checks[1].detail.contains("health check"),
            "{}",
            checks[1].detail
        );
        assert!(checks.iter().all(|c| !c.fix.is_empty()));
    }

    #[test]
    fn healthy_drives_with_years_to_spare_are_not_a_warning_764() {
        let life_by_bus =
            BTreeMap::from([("n".to_string(), vec![life("nvme0n1", Some(true), 500)])]);
        assert!(
            drive_checks(&drive_config(true, true), &[bus(true, &[])], &life_by_bus).is_empty()
        );
    }

    #[test]
    fn a_bus_with_the_switch_on_but_no_image_or_no_engine_says_why_nothing_is_read_764() {
        let none = BTreeMap::new();
        let no_image = drive_checks(&drive_config(false, true), &[bus(true, &[])], &none);
        assert_eq!(no_image.len(), 1);
        assert!(
            no_image[0].detail.contains("smartctl_image"),
            "{}",
            no_image[0].detail
        );
        let no_engine = drive_checks(&drive_config(true, false), &[bus(true, &[])], &none);
        assert_eq!(no_engine.len(), 1);
        assert!(
            no_engine[0].detail.contains("bus_engines"),
            "{}",
            no_engine[0].detail
        );
        assert!(drive_checks(&drive_config(true, true), &[bus(true, &[])], &none).is_empty());
    }

    #[test]
    fn a_bus_with_the_switch_off_is_never_a_drive_warning_764() {
        let life_by_bus = BTreeMap::from([("n".to_string(), vec![life("sda", Some(false), 5)])]);
        assert!(
            drive_checks(&DepotConfig::default(), &[bus(true, &[])], &BTreeMap::new()).is_empty()
        );
        assert!(drive_checks(&DepotConfig::default(), &[bus(true, &[])], &life_by_bus).is_empty());
    }

    #[test]
    fn nothing_stuck_lists_nothing() {
        let now = 10_000_000;
        let passengers = [
            passenger(PassengerState::Starting, now - 1_000),
            passenger(PassengerState::Succeeded, 0),
        ];
        assert!(stuck(&passengers, now, 600_000).is_empty());
    }
}
