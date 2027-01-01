use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use busfactory_depot_core::bus::Availability;
use busfactory_depot_core::cache::CacheMount;
use busfactory_depot_core::driver::{
    Driver, DriverErrorKind, ErrorClass, Launch, Observation, SecretMount, TaskState,
};
use busfactory_depot_core::outcome::OutcomeKind;
use busfactory_depot_core::report::{LogStream, Termination};
use busfactory_depot_core::resources::ResourceRequest;
use busfactory_depot_core::{TicketId, TripId};
use sha2::{Digest, Sha256};

use crate::chaos::{Chaos, Point};
use crate::fixture::{Ending, Failure, Fixture, Verdict};

pub const FLEET: &str = "conformance";

macro_rules! ensure {
    ($cond:expr, $($say:tt)+) => {
        if !$cond {
            return Err(Failure::Broke(format!($($say)+)));
        }
    };
}

macro_rules! suite {
    ($($id:literal => $case:ident),+ $(,)?) => {
        pub const IDS: &[&str] = &[$($id),+];

        pub async fn run_case(id: &str, f: &dyn Fixture) -> Verdict {
            match id {
                $($id => $case(f).await,)+
                other => Err(Failure::Broke(format!("there is no case {other}"))),
            }
        }
    };
}

suite! {
    "C01" => c01_launch_then_found_by_name,
    "C02" => c02_second_launch_is_already_exists,
    "C03" => c03_lost_answer_settles_by_inspect,
    "C04" => c04_only_this_fleets_work,
    "C05" => c05_exit_codes_are_the_commands_own,
    "C06" => c06_output_in_order_resumes_and_says_what_a_cap_cut,
    "C07" => c07_stop_ok_only_when_stopped,
    "C08" => c08_stop_after_the_end_and_when_absent,
    "C09" => c09_deadline_is_timed_out,
    "C10" => c10_refuses_what_it_declares_it_cannot_do,
    "C11" => c11_rebuilt_driver_finds_the_running_job,
    "C12" => c12_files_come_back_with_digests,
    "C13" => c13_a_planted_secret_stays_out,
    "C14" => c14_a_lost_bus_is_down_not_missing,
    "C15" => c15_nothing_left_behind,
    "K1" => k1_link_drops_during_launch,
    "K2" => k2_link_drops_during_the_run,
    "K3" => k3_driver_killed_mid_run,
    "K4" => k4_the_bus_goes_away,
    "K5" => k5_two_instances_launch_the_same_name,
    "K6" => k6_cancel_races_the_end,
    "K7" => k7_executor_slower_than_the_pass_budget,
    "K8" => k8_the_spool_disk_fills,
}

pub fn job() -> Launch {
    Launch {
        fleet: FLEET.into(),
        ticket_id: TicketId::new(),
        trip_id: TripId::new(),
        trip_number: 1,
        image: "registry.example/conformance@sha256:0".into(),
        command: vec!["true".into()],
        env: BTreeMap::new(),
        resources: ResourceRequest::parse("1", "1GiB").unwrap_or_default(),
        reserve_memory_bytes: None,
        pids_limit: 64,
        platform: Default::default(),
        bus: None,
        secrets: Vec::new(),
        gpus: 0,
        caches: Vec::new(),
        binds: Vec::new(),
        manifest: None,
        blobs: None,
        deadline_ms: None,
        sidecars: false,
        nested_engine: false,
        quiet_host: false,
    }
}

async fn start(f: &dyn Fixture, d: &Chaos, launch: &Launch) -> Result<String, Failure> {
    d.launch(launch).await?;
    f.started(&launch.name()).await?;
    Ok(launch.name())
}

async fn stopped(d: &Chaos, name: &str) -> Verdict {
    let limit = Duration::from_millis(d.capabilities().stop_grace_ms) + Duration::from_secs(30);
    let began = Instant::now();
    let mut pause = Duration::from_millis(250);
    loop {
        match d.stop(name).await {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(
                    e.kind.class(),
                    ErrorClass::Retryable | ErrorClass::UnknownOutcome
                ) && began.elapsed() < limit =>
            {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(2));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn found(seen: Option<Observation>, name: &str) -> Result<Observation, Failure> {
    seen.ok_or_else(|| Failure::Broke(format!("{name} is not found by name")))
}

fn lines(count: usize) -> Vec<(LogStream, String)> {
    (0..count)
        .map(|i| match i % 2 {
            0 => (LogStream::Stdout, format!("out-{}", i / 2)),
            _ => (LogStream::Stderr, format!("err-{}", i / 2)),
        })
        .collect()
}

fn refused<T: std::fmt::Debug>(
    answer: Result<T, busfactory_depot_core::driver::DriverError>,
    kind: DriverErrorKind,
    what: &str,
) -> Verdict {
    match answer {
        Err(e) if e.kind == kind => Ok(()),
        other => Err(Failure::Broke(format!(
            "{what}: wanted {kind:?}, got {other:?}"
        ))),
    }
}

async fn c01_launch_then_found_by_name(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let launch = job();
    let name = start(f, &d, &launch).await?;
    let seen = found(d.inspect(&name).await?, &name)?;
    ensure!(
        seen.labels == launch.labels(),
        "labels {:?} are not the ownership labels {:?}",
        seen.labels,
        launch.labels()
    );
    let owned = d.list_owned().await?;
    ensure!(
        owned.iter().any(|o| o.name == name),
        "list_owned does not list {name}"
    );
    Ok(())
}

async fn c02_second_launch_is_already_exists(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let launch = job();
    let name = start(f, &d, &launch).await?;
    refused(
        d.launch(&launch).await,
        DriverErrorKind::AlreadyExists,
        "the second launch of a name",
    )?;
    let effects = f.side_effects_of(&name).await?;
    ensure!(effects == 1, "{name} was made {effects} times");
    let listed = d.list_owned().await?;
    ensure!(
        listed.iter().filter(|o| o.name == name).count() == 1,
        "{name} is listed more than once"
    );
    Ok(())
}

async fn c03_lost_answer_settles_by_inspect(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let launch = job();
    f.lose_next_answer().await?;
    let answer = d.launch(&launch).await;
    match &answer {
        Err(e) if e.kind.class() == ErrorClass::UnknownOutcome => {}
        other => {
            return Err(Failure::Broke(format!(
                "a lost answer should be an unknown outcome, got {other:?}"
            )))
        }
    }
    let name = launch.name();
    found(d.inspect(&name).await?, &name)?;
    let effects = f.side_effects_of(&name).await?;
    ensure!(
        effects == 1,
        "{name} was made {effects} times after a lost answer"
    );
    Ok(())
}

async fn c04_only_this_fleets_work(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let mine = start(f, &d, &job()).await?;
    let foreign = f.plant_foreign().await?;
    let owned = d.list_owned().await?;
    ensure!(owned.iter().any(|o| o.name == mine), "my job is not listed");
    ensure!(
        owned.iter().all(|o| o.name != foreign),
        "list_owned lists the foreign job {foreign}"
    );
    let fleet = d.fleet().await?;
    ensure!(
        fleet.services.iter().all(|o| o.name != foreign),
        "fleet lists the foreign job {foreign}"
    );
    refused(
        d.stop(&foreign).await,
        DriverErrorKind::NotOwned,
        "stop of a foreign job",
    )?;
    ensure!(
        d.inspect(&foreign).await?.is_none(),
        "inspect shows the foreign job {foreign}"
    );
    ensure!(
        f.survives(&foreign).await?,
        "the foreign job {foreign} was touched"
    );
    Ok(())
}

async fn c05_exit_codes_are_the_commands_own(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    for code in [0, 1, 101, 124, 125, 127] {
        let name = start(f, &d, &job()).await?;
        f.finish(&name, Ending::Exit(code)).await?;
        let seen = found(d.inspect(&name).await?, &name)?;
        let task = if code == 0 {
            TaskState::Complete
        } else {
            TaskState::Failed
        };
        ensure!(
            seen.task == task && seen.exit_code == Some(code),
            "exit {code} reads as {:?} with code {:?}",
            seen.task,
            seen.exit_code
        );
        let Some(report) = f.report(&name).await? else {
            return Err(Failure::Broke(format!("no report for exit {code}")));
        };
        ensure!(
            report.termination == Termination::Exited
                && report.command_exit_code == Some(code)
                && report.signal.is_none(),
            "exit {code} is reported as {:?} code {:?}",
            report.termination,
            report.command_exit_code
        );
        let outcome = report.outcome();
        let kind = if code == 0 {
            OutcomeKind::Succeeded
        } else {
            OutcomeKind::CommandFailed
        };
        ensure!(
            outcome.outcome == kind && (code == 0 || outcome.command_exit_code == Some(code)),
            "exit {code} settles as {:?}",
            outcome
        );
    }
    let name = start(f, &d, &job()).await?;
    f.finish(&name, Ending::Signal(9)).await?;
    let seen = found(d.inspect(&name).await?, &name)?;
    ensure!(
        seen.task == TaskState::Failed && seen.exit_code != Some(0),
        "a signal reads as {:?} code {:?}",
        seen.task,
        seen.exit_code
    );
    let Some(report) = f.report(&name).await? else {
        return Err(Failure::Broke("no report for a signal".into()));
    };
    ensure!(
        report.termination == Termination::Signalled
            && report.signal == Some(9)
            && report.command_exit_code.is_none(),
        "a signal is reported as {:?} signal {:?} code {:?}",
        report.termination,
        report.signal,
        report.command_exit_code
    );
    Ok(())
}

async fn c06_output_in_order_resumes_and_says_what_a_cap_cut(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    let sent = lines(20_000);
    f.emit(&name, &sent).await?;
    let mut after = 0;
    let mut got = Vec::new();
    let mut cut = false;
    loop {
        let page = d.output(&name, after, 4096).await?;
        ensure!(
            !page.chunks.is_empty() || !page.truncated,
            "a page with no chunk says it was cut, so resume stalls after {after}"
        );
        cut |= page.truncated;
        for chunk in page.chunks {
            ensure!(
                chunk.seq == after + 1,
                "chunk {} follows {after}: a gap or a repeat",
                chunk.seq
            );
            after = chunk.seq;
            got.push(chunk);
        }
        if !page.truncated {
            break;
        }
    }
    ensure!(cut, "no page said it was cut by the 4096 byte cap");
    for stream in [LogStream::Stdout, LogStream::Stderr] {
        let arrived: String = got
            .iter()
            .filter(|chunk| chunk.stream == stream)
            .map(|chunk| chunk.data.as_str())
            .collect();
        let wanted: String = sent
            .iter()
            .filter(|(s, _)| *s == stream)
            .map(|(_, data)| format!("{data}\n"))
            .collect();
        ensure!(
            arrived == wanted,
            "{stream:?} arrived as {} bytes, wanted the {} bytes that were written, in order",
            arrived.len(),
            wanted.len()
        );
    }
    let last = after;
    let from = last * 6 / 10;
    let resumed = d.output(&name, from, 1 << 22).await?;
    ensure!(
        resumed.chunks.first().map(|c| c.seq) == Some(from + 1)
            && resumed.chunks.len() as u64 == last - from
            && !resumed.truncated,
        "resuming after {from} gave {} chunks from {:?}",
        resumed.chunks.len(),
        resumed.chunks.first().map(|c| c.seq)
    );
    for chunk in &resumed.chunks {
        let first = &got[chunk.seq as usize - 1];
        ensure!(
            first.seq == chunk.seq && first.stream == chunk.stream && first.data == chunk.data,
            "chunk {} read again is {:?} {:?}, it was {:?} {:?}",
            chunk.seq,
            chunk.stream,
            chunk.data,
            first.stream,
            first.data
        );
    }
    Ok(())
}

async fn c07_stop_ok_only_when_stopped(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    ensure!(
        f.is_running(&name).await?,
        "{name} is not running to begin with"
    );
    f.wedge_stop(&name, true).await?;
    match d.stop(&name).await {
        Ok(()) => ensure!(
            !f.is_running(&name).await?,
            "stop answered Ok while {name} still runs"
        ),
        Err(e) => ensure!(
            matches!(
                e.kind.class(),
                ErrorClass::Retryable | ErrorClass::UnknownOutcome
            ),
            "an unproven stop answered {:?}",
            e.kind
        ),
    }
    f.wedge_stop(&name, false).await?;
    stopped(&d, &name).await?;
    ensure!(!f.is_running(&name).await?, "{name} runs after an Ok stop");
    Ok(())
}

async fn c08_stop_after_the_end_and_when_absent(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    f.finish(&name, Ending::Exit(3)).await?;
    let before = f.report(&name).await?;
    ensure!(before.is_some(), "no report after the end");
    stopped(&d, &name).await?;
    d.stop(&name).await?;
    d.stop("depot-conformance-never-launched-a1").await?;
    let after = f.report(&name).await?;
    ensure!(before == after, "stop after the end changed the outcome");
    if let Some(seen) = d.inspect(&name).await? {
        ensure!(
            seen.task == TaskState::Failed && seen.exit_code == Some(3),
            "stop after the end left {:?} code {:?}",
            seen.task,
            seen.exit_code
        );
    }
    Ok(())
}

async fn c09_deadline_is_timed_out(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let mut launch = job();
    launch.deadline_ms = Some(60_000);
    let name = start(f, &d, &launch).await?;
    f.pass_time(30_000).await?;
    let early = found(d.inspect(&name).await?, &name)?;
    ensure!(
        early.task == TaskState::Running,
        "the job ended at half its deadline: {:?}",
        early.task
    );
    f.pass_time(31_000).await?;
    let late = found(d.inspect(&name).await?, &name)?;
    ensure!(
        late.task == TaskState::Failed,
        "past its deadline the job reads {:?}",
        late.task
    );
    let Some(report) = f.report(&name).await? else {
        return Err(Failure::Broke("no report after the deadline".into()));
    };
    ensure!(
        report.termination == Termination::TimedOut
            && report.outcome().outcome == OutcomeKind::TimedOut,
        "the deadline is reported as {:?}",
        report.termination
    );
    Ok(())
}

async fn c10_refuses_what_it_declares_it_cannot_do(f: &dyn Fixture) -> Verdict {
    let d = f.restricted().await?;
    let caps = d.capabilities();
    let bus = d
        .buses()
        .await?
        .first()
        .map(|b| b.id.clone())
        .ok_or_else(|| Failure::Broke("the restricted driver has no bus".into()))?;
    let mut tried = 0;
    for what in [
        "gpus",
        "volumes",
        "secret_files",
        "own_queue",
        "sidecars",
        "nested_engine",
        "quiet_host",
    ] {
        let declared = match what {
            "gpus" => caps.gpus,
            "volumes" => caps.volumes,
            "secret_files" => caps.secret_files,
            "sidecars" => caps.sidecars,
            "nested_engine" => caps.nested_engine,
            "quiet_host" => caps.quiet_host,
            _ => caps.own_queue,
        };
        if declared {
            continue;
        }
        let mut launch = job();
        if what != "own_queue" {
            launch.bus = Some(bus.clone());
        }
        match what {
            "gpus" => launch.gpus = 1,
            "volumes" => launch.caches.push(CacheMount {
                volume: "cache".into(),
                target: "/cache".into(),
                options: None,
            }),
            "secret_files" => launch.secrets.push(SecretMount {
                secret: "token".into(),
                target: "/run/secrets/token".into(),
                data: Some("value".into()),
            }),
            "sidecars" => launch.sidecars = true,
            "nested_engine" => launch.nested_engine = true,
            "quiet_host" => launch.quiet_host = true,
            _ => {}
        }
        refused(
            d.launch(&launch).await,
            DriverErrorKind::Rejected,
            &format!("a launch that needs {what}"),
        )?;
        ensure!(
            d.inspect(&launch.name()).await?.is_none() && d.list_owned().await?.is_empty(),
            "a launch refused for {what} left something behind"
        );
        tried += 1;
    }
    ensure!(tried > 0, "the restricted driver declares every capability");
    Ok(())
}

async fn c11_rebuilt_driver_finds_the_running_job(f: &dyn Fixture) -> Verdict {
    ensure_outlives(f)?;
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    f.emit(&name, &lines(6)).await?;
    let first = d.output(&name, 0, 1 << 20).await?;
    let last_stored = first.chunks.get(2).map(|c| c.seq).unwrap_or(0);
    ensure!(last_stored == 3, "the first page is short");
    f.rebuild().await?;
    let d = f.chaos();
    let owned = d.list_owned().await?;
    ensure!(
        owned
            .iter()
            .any(|o| o.name == name && o.task == TaskState::Running),
        "the rebuilt driver does not list {name} as running"
    );
    let rest = d.output(&name, last_stored, 1 << 20).await?;
    let seqs: Vec<u64> = rest.chunks.iter().map(|c| c.seq).collect();
    ensure!(seqs == [4, 5, 6], "output resumed with {seqs:?}");
    Ok(())
}

fn ensure_outlives(f: &dyn Fixture) -> Verdict {
    if f.chaos().capabilities().outlives_driver {
        return Ok(());
    }
    Err(Failure::Skipped(
        "the driver declares outlives_driver false",
    ))
}

async fn c12_files_come_back_with_digests(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    let mut digests = Vec::new();
    for content in [b"aaaa", b"bbbb"] {
        f.produce(&name, &[("out/a.txt", content)], &[]).await?;
        if digests.is_empty() {
            f.finish(&name, Ending::Exit(0)).await?;
        }
        let Some(report) = f.report(&name).await? else {
            return Err(Failure::Broke("no report with files".into()));
        };
        let parcel = report
            .parcels
            .iter()
            .find(|p| p.name == "out/a.txt")
            .ok_or_else(|| Failure::Broke("out/a.txt did not come back".into()))?;
        let wanted: String = Sha256::digest(content)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        ensure!(
            parcel.sha256 == wanted && parcel.size == 4,
            "out/a.txt came back as {} ({} bytes), wanted {wanted}",
            parcel.sha256,
            parcel.size
        );
        digests.push(parcel.sha256.clone());
    }
    ensure!(
        digests[0] != digests[1],
        "a same-size edit to the same path came back with the old digest"
    );
    let name = start(f, &d, &job()).await?;
    f.produce(&name, &[], &["dist/*.whl"]).await?;
    f.finish(&name, Ending::Exit(0)).await?;
    let Some(report) = f.report(&name).await? else {
        return Err(Failure::Broke("no report with a missing pattern".into()));
    };
    ensure!(
        report.missing_parcels == ["dist/*.whl"]
            && report.outcome().outcome != OutcomeKind::Succeeded,
        "a required pattern that matched nothing settles as {:?} with missing {:?}",
        report.outcome().outcome,
        report.missing_parcels
    );
    Ok(())
}

async fn c13_a_planted_secret_stays_out(f: &dyn Fixture) -> Verdict {
    let canary = "canary-6f1d0c2e-never-in-a-record";
    let d = f.chaos();
    let mut launch = job();
    launch.secrets.push(SecretMount {
        secret: "api".into(),
        target: "/run/secrets/api".into(),
        data: Some(canary.into()),
    });
    let name = start(f, &d, &launch).await?;
    f.emit(&name, &lines(4)).await?;
    let mut seen = format!(
        "{launch:?} {}",
        serde_json::to_string(&launch).unwrap_or_default()
    );
    seen += &format!("{:?}", d.inspect(&name).await?);
    seen += &format!("{:?}", d.list_owned().await?);
    seen += &format!("{:?}", d.fleet().await?);
    seen += &format!("{:?}", d.output(&name, 0, 1 << 20).await?);
    seen += &format!("{:?}", d.tail(&name, 10).await?);
    seen += &format!("{:?}", d.launch(&launch).await);
    seen += &format!("{:?}", d.stop("depot-conformance-absent-a1").await);
    f.finish(&name, Ending::Exit(1)).await?;
    seen += &format!("{:?}", f.report(&name).await?);
    seen += &f.records().await?;
    ensure!(
        !seen.contains(canary),
        "the secret value shows up in what the driver keeps or says"
    );
    Ok(())
}

async fn c14_a_lost_bus_is_down_not_missing(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let launch = job();
    let name = start(f, &d, &launch).await?;
    let seen = found(d.inspect(&name).await?, &name)?;
    let Some(bus) = seen.bus_id else {
        return Err(Failure::Broke(format!("{name} has no bus to lose")));
    };
    f.lose_bus(&bus, true).await?;
    let buses = d.buses().await?;
    let Some(lost) = buses.iter().find(|b| b.id == bus) else {
        return Err(Failure::Broke(format!(
            "the lost bus {bus} is missing, not down"
        )));
    };
    ensure!(
        matches!(
            lost.availability,
            Availability::Down | Availability::Unknown
        ),
        "the lost bus reads {:?}",
        lost.availability
    );
    let held = lost.reserved.unwrap_or_default();
    ensure!(
        held.nano_cpus >= launch.seat_reservation().nano_cpus
            && held.memory_bytes >= launch.seat_reservation().memory_bytes,
        "the lost bus no longer counts the reservation: {held:?}"
    );
    let after = found(d.inspect(&name).await?, &name)?;
    ensure!(
        !matches!(
            after.task,
            TaskState::Complete | TaskState::Failed | TaskState::Rejected
        ),
        "a job on a lost bus reads as ended: {:?}",
        after.task
    );
    Ok(())
}

async fn c15_nothing_left_behind(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let mut launch = job();
    launch.secrets.push(SecretMount {
        secret: "api".into(),
        target: "/run/secrets/api".into(),
        data: Some("value".into()),
    });
    launch.caches.push(CacheMount {
        volume: "cache".into(),
        target: "/cache".into(),
        options: None,
    });
    let name = start(f, &d, &launch).await?;
    ensure!(
        !f.residue().await?.is_empty(),
        "a running job holds nothing, so the check below proves nothing"
    );
    f.finish(&name, Ending::Exit(0)).await?;
    stopped(&d, &name).await?;
    let leftovers = d.sweep().await?;
    ensure!(
        leftovers.iter().all(|l| !l.container.contains("cache")),
        "sweep lists a named cache as a leftover: {leftovers:?}"
    );
    for leftover in leftovers {
        d.reap(&leftover).await?;
    }
    let left = f.residue().await?;
    ensure!(
        left == ["cache:cache"],
        "after stop and sweep only the named cache should remain, found {left:?}"
    );
    Ok(())
}

async fn k1_link_drops_during_launch(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let cut = job();
    d.set_down(true);
    let answer = d.launch(&cut).await;
    d.set_down(false);
    ensure!(
        matches!(&answer, Err(e) if e.kind.class() == ErrorClass::Retryable),
        "a launch over a cut link answered {answer:?}"
    );
    ensure!(
        d.inspect(&cut.name()).await?.is_none() && f.side_effects_of(&cut.name()).await? == 0,
        "a launch over a cut link made something"
    );

    let after = job();
    d.hang_at(Some(Point::AfterCreate));
    let hung = tokio::time::timeout(Duration::from_millis(50), d.launch(&after)).await;
    d.hang_at(None);
    ensure!(hung.is_err(), "the launch did not hang after the create");
    found(d.inspect(&after.name()).await?, &after.name())?;
    refused(
        d.launch(&after).await,
        DriverErrorKind::AlreadyExists,
        "a launch again after the link dropped",
    )?;
    let effects = f.side_effects_of(&after.name()).await?;
    ensure!(effects == 1, "{} was made {effects} times", after.name());

    let before = job();
    d.hang_at(Some(Point::BeforeCreate));
    let hung = tokio::time::timeout(Duration::from_millis(50), d.launch(&before)).await;
    d.hang_at(None);
    ensure!(hung.is_err(), "the launch did not hang before the create");
    ensure!(
        d.inspect(&before.name()).await?.is_none(),
        "something was made before the create"
    );
    d.launch(&before).await?;
    let effects = f.side_effects_of(&before.name()).await?;
    ensure!(effects == 1, "{} was made {effects} times", before.name());
    Ok(())
}

async fn k2_link_drops_during_the_run(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    f.emit(&name, &lines(3)).await?;
    let seen = d.output(&name, 0, 1 << 20).await?;
    ensure!(seen.chunks.len() == 3, "three lines were not read");
    d.set_down(true);
    f.emit(&name, &lines(5)[3..]).await?;
    for (call, answer) in [
        ("health", d.health().await.err()),
        ("buses", d.buses().await.err()),
        ("fleet", d.fleet().await.err()),
        ("inspect", d.inspect(&name).await.err()),
        ("list_owned", d.list_owned().await.err()),
        ("output", d.output(&name, 3, 1 << 20).await.err()),
        ("stop", d.stop(&name).await.err()),
    ] {
        ensure!(
            matches!(&answer, Some(e) if e.kind == DriverErrorKind::Unavailable),
            "{call} over a cut link answered {answer:?}"
        );
    }
    ensure!(f.is_running(&name).await?, "the cut link stopped the job");
    d.set_down(false);
    let seen = found(d.inspect(&name).await?, &name)?;
    ensure!(
        seen.task == TaskState::Running,
        "after the link came back it reads {:?}",
        seen.task
    );
    let rest = d.output(&name, 3, 1 << 20).await?;
    let seqs: Vec<u64> = rest.chunks.iter().map(|c| c.seq).collect();
    ensure!(seqs == [4, 5], "output after the outage was {seqs:?}");
    Ok(())
}

async fn k3_driver_killed_mid_run(f: &dyn Fixture) -> Verdict {
    ensure_outlives(f)?;
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    f.emit(&name, &lines(4)).await?;
    f.finish(&name, Ending::Exit(0)).await?;
    f.rebuild().await?;
    let d = f.chaos();
    let seen = found(d.inspect(&name).await?, &name)?;
    ensure!(
        seen.task == TaskState::Complete && seen.exit_code == Some(0),
        "a job that ended while the driver was dead reads {:?} code {:?}",
        seen.task,
        seen.exit_code
    );
    let all = d.output(&name, 0, 1 << 20).await?;
    let seqs: Vec<u64> = all.chunks.iter().map(|c| c.seq).collect();
    ensure!(
        seqs == [1, 2, 3, 4],
        "output after the rebuild was {seqs:?}"
    );
    let report = f.report(&name).await?;
    ensure!(
        report.is_some_and(|r| r.command_exit_code == Some(0)),
        "the report did not survive the rebuild"
    );
    Ok(())
}

async fn k4_the_bus_goes_away(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let launch = job();
    let name = start(f, &d, &launch).await?;
    let seen = found(d.inspect(&name).await?, &name)?;
    let Some(bus) = seen.bus_id else {
        return Err(Failure::Broke(format!("{name} has no bus to lose")));
    };
    let held = |buses: Vec<busfactory_depot_core::BusInfo>| {
        buses
            .into_iter()
            .find(|b| b.id == bus)
            .and_then(|b| b.reserved)
            .unwrap_or_default()
    };
    let before = held(d.buses().await?);
    f.lose_bus(&bus, true).await?;
    ensure!(
        held(d.buses().await?) == before,
        "the reservation changed when the bus went away"
    );
    refused(
        d.launch(&launch).await,
        DriverErrorKind::AlreadyExists,
        "a launch again while the bus is away",
    )?;
    f.lose_bus(&bus, false).await?;
    let back = found(d.inspect(&name).await?, &name)?;
    ensure!(
        back.task == TaskState::Running,
        "after the bus came back it reads {:?}",
        back.task
    );
    ensure!(
        held(d.buses().await?) == before,
        "the reservation changed when the bus came back"
    );
    ensure!(
        f.side_effects_of(&name).await? == 1,
        "{name} was made again"
    );
    Ok(())
}

async fn k5_two_instances_launch_the_same_name(f: &dyn Fixture) -> Verdict {
    let first = f.chaos();
    let second = f.second_instance().await?;
    let launch = job();
    let (a, b) = tokio::join!(first.launch(&launch), second.launch(&launch));
    let other = match (a, b) {
        (Ok(()), other) | (other, Ok(())) => other,
        both => {
            return Err(Failure::Broke(format!(
                "neither instance launched: {both:?}"
            )));
        }
    };
    refused(
        other,
        DriverErrorKind::AlreadyExists,
        "the instance that lost the race",
    )?;
    let effects = f.side_effects_of(&launch.name()).await?;
    ensure!(effects == 1, "{} was made {effects} times", launch.name());
    Ok(())
}

async fn k6_cancel_races_the_end(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    for end_first in [true, false] {
        let name = start(f, &d, &job()).await?;
        let answer = if end_first {
            f.finish(&name, Ending::Exit(0)).await?;
            d.stop(&name).await
        } else {
            let answer = d.stop(&name).await;
            f.finish(&name, Ending::Exit(0)).await?;
            answer
        };
        match answer {
            Ok(()) => ensure!(
                !f.is_running(&name).await?,
                "stop answered Ok and {name} still runs"
            ),
            Err(e) => ensure!(
                e.kind.class() == ErrorClass::UnknownOutcome,
                "the racing stop answered {:?}",
                e.kind
            ),
        }
        if let Some(report) = f.report(&name).await? {
            ensure!(
                report.termination == Termination::Exited && report.command_exit_code == Some(0),
                "the end was rewritten by the cancel: {:?} code {:?}",
                report.termination,
                report.command_exit_code
            );
        }
        stopped(&d, &name).await?;
    }
    Ok(())
}

async fn k7_executor_slower_than_the_pass_budget(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let budget = Duration::from_millis(50);
    let before = job();
    d.slow(Some(Duration::from_millis(400)));
    let late = tokio::time::timeout(budget, d.launch(&before)).await;
    let slow_fleet = tokio::time::timeout(budget, d.fleet()).await;
    d.slow(None);
    ensure!(
        late.is_err() && slow_fleet.is_err(),
        "the slow executor answered inside the budget"
    );
    let name = before.name();
    if d.inspect(&name).await?.is_none() {
        d.launch(&before).await?;
    }
    found(d.inspect(&name).await?, &name)?;
    let effects = f.side_effects_of(&name).await?;
    ensure!(
        effects == 1,
        "{name} was made {effects} times around a slow call"
    );

    let after = job();
    d.slow_answer(Some(Duration::from_millis(400)));
    let late = tokio::time::timeout(budget, d.launch(&after)).await;
    d.slow_answer(None);
    ensure!(late.is_err(), "the slow answer came inside the budget");
    let name = after.name();
    found(d.inspect(&name).await?, &name)?;
    refused(
        d.launch(&after).await,
        DriverErrorKind::AlreadyExists,
        "a launch again after a slow answer",
    )?;
    let effects = f.side_effects_of(&name).await?;
    ensure!(
        effects == 1,
        "{name} was made {effects} times after a slow answer"
    );
    Ok(())
}

async fn k8_the_spool_disk_fills(f: &dyn Fixture) -> Verdict {
    let d = f.chaos();
    let name = start(f, &d, &job()).await?;
    f.emit(&name, &lines(3)).await?;
    f.fill_spool(true).await?;
    f.emit(&name, &lines(8)[3..]).await?;
    let page = d.output(&name, 0, 1 << 20).await?;
    let seqs: Vec<u64> = page.chunks.iter().map(|c| c.seq).collect();
    ensure!(
        seqs == [1, 2, 3],
        "what was stored is {seqs:?}, a gap or a repeat"
    );
    ensure!(
        !page.truncated,
        "a page that holds every stored line says it was cut"
    );
    f.fill_spool(false).await?;
    f.finish(&name, Ending::Exit(0)).await?;
    let Some(report) = f.report(&name).await? else {
        return Err(Failure::Broke("no report after the spool filled".into()));
    };
    ensure!(
        report.logs_truncated && report.command_exit_code == Some(0),
        "the report says truncated {} code {:?}",
        report.logs_truncated,
        report.command_exit_code
    );
    Ok(())
}
