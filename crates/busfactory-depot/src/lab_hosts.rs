use busfactory_core::process::Run;
use std::path::Path;
use std::process::Command;

use busfactory_depot_core::lab_host::{
    choose, env_lines, exclusion_active, host_probe, lab_needs, parse_busy, parse_docker_info,
    Busy, Candidate, HostEntry, HostProbe, Inventory,
};
use busfactory_depot_core::outcome::exit;

type Ask<'a> = dyn Fn(&str, &[String]) -> Result<String, String> + 'a;

const GIB: u64 = 1 << 30;

pub fn civil_date(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn docker_of(entry: &HostEntry) -> Result<&str, String> {
    let docker = entry.docker.as_deref().unwrap_or("docker");
    if docker.split_whitespace().next().is_none() {
        return Err(
            "the docker command of this host is empty: name one, or leave it out for docker".into(),
        );
    }
    Ok(docker)
}

fn probe_host(entry: &HostEntry, ask: &Ask<'_>) -> Result<HostProbe, String> {
    let docker = docker_of(entry)?;
    let words = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<String>>();
    let info = parse_docker_info(&ask(docker, &words(&["info", "--format", "{{json .}}"]))?)?;
    let running = ask(docker, &words(&["ps", "-q"]))?;
    let ids: Vec<&str> = running.split_whitespace().collect();
    let busy = if ids.is_empty() {
        Busy::default()
    } else {
        let mut args = words(&["inspect"]);
        args.extend(ids.iter().map(|id| id.to_string()));
        parse_busy(&ask(docker, &args)?)?
    };
    Ok(host_probe(
        &info,
        &busy,
        entry.guard_cpus,
        entry.guard_memory_gib * GIB,
    ))
}

pub fn candidates(inventory: &Inventory, today: &str, ask: &Ask<'_>) -> Vec<Candidate> {
    inventory
        .hosts
        .iter()
        .filter_map(|(name, entry)| {
            let policy = inventory.policy(name)?;
            let held = policy
                .excluded
                .as_ref()
                .is_some_and(|exclusion| exclusion_active(exclusion, today));
            let probe = if held {
                Err("not probed: excluded".to_string())
            } else {
                probe_host(entry, ask)
            };
            Some(Candidate { policy, probe })
        })
        .collect()
}

fn today() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    civil_date(seconds)
}

pub fn plan(text: &str) -> Result<Vec<String>, String> {
    let inventory = Inventory::from_toml(text).map_err(|e| format!("the host inventory: {e}"))?;
    if inventory.hosts.len() > 20 {
        return Err("the inventory names more than 20 hosts".into());
    }
    let today = today();
    let mut lines = Vec::new();
    for (name, entry) in &inventory.hosts {
        let Some(policy) = inventory.policy(name) else {
            continue;
        };
        if policy
            .excluded
            .as_ref()
            .is_some_and(|exclusion| exclusion_active(exclusion, &today))
        {
            lines.push(format!("{name}: not probed, it is excluded"));
            continue;
        }
        let docker = docker_of(entry).map_err(|e| format!("{name}: {e}"))?;
        lines.push(format!(
            "{name}: {docker} info --format '{{{{json .}}}}'; {docker} ps -q; {docker} inspect <the ids ps printed>"
        ));
    }
    Ok(lines)
}

pub fn pick(
    inventory: &Path,
    one_off_privileged_ok: bool,
) -> Result<(busfactory_depot_core::lab_host::Choice, Inventory), (u8, Vec<String>)> {
    let text = std::fs::read_to_string(inventory).map_err(|e| {
        (
            exit::VALIDATION,
            vec![format!("cannot read {}: {e}", inventory.display())],
        )
    })?;
    pick_text(&text, one_off_privileged_ok)
}

pub fn pick_text(
    text: &str,
    one_off_privileged_ok: bool,
) -> Result<(busfactory_depot_core::lab_host::Choice, Inventory), (u8, Vec<String>)> {
    let inventory = Inventory::from_toml(text)
        .map_err(|e| (exit::VALIDATION, vec![format!("the host inventory: {e}")]))?;
    let ask = |docker: &str, args: &[String]| -> Result<String, String> {
        let words: Vec<&str> = docker.split_whitespace().collect();
        let output = Command::new(words[0])
            .args(&words[1..])
            .args(args)
            .run_output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    };
    let today = today();
    let found = candidates(&inventory, &today, &ask);
    match choose(&lab_needs(), &found, &today, one_off_privileged_ok) {
        Ok(choice) => Ok((choice, inventory)),
        Err(refusals) => Err((
            exit::INFRASTRUCTURE,
            refusals
                .iter()
                .map(|r| format!("{}: {}", r.host, r.reason))
                .collect(),
        )),
    }
}

pub fn choice_json(choice: &busfactory_depot_core::lab_host::Choice) -> serde_json::Value {
    serde_json::json!({"host": choice.host, "cpu_sets": choice.cpu_sets, "why": choice.why})
}

pub fn run(inventory: &Path, one_off_privileged_ok: bool, env: bool, json: bool) -> u8 {
    match pick(inventory, one_off_privileged_ok) {
        Ok((choice, inventory)) => {
            let entry = &inventory.hosts[&choice.host];
            if env {
                print!(
                    "{}",
                    env_lines(&choice, entry.docker.as_deref(), entry.privileged_lab)
                );
            } else if json {
                println!("{}", choice_json(&choice));
            } else {
                println!(
                    "{} (CPU sets {})",
                    choice.why,
                    choice.cpu_sets.join(" and ")
                );
            }
            0
        }
        Err((code, lines)) => {
            lines.iter().for_each(|line| {
                if code == exit::VALIDATION {
                    eprintln!("depot: {line}");
                } else {
                    eprintln!("{line}");
                }
            });
            code
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_depot_core::lab_host::{choose, lab_needs};
    use std::cell::RefCell;

    const INVENTORY: &str = r#"
[hosts.big]
class = "pc"
privileged_lab = true
docker = "ssh big docker"

[hosts.mars]
class = "big"
excluded = { reason = "off limits" }

[hosts.broken]
class = "pc"
privileged_lab = true
docker = "ssh broken docker"
"#;

    fn answer(host: &str, args: &[String]) -> Result<String, String> {
        match (host, args[0].as_str()) {
            ("ssh broken docker", _) => Err("connection refused".into()),
            (_, "info") => {
                Ok(r#"{"Architecture":"x86_64","NCPU":16,"MemTotal":34359738368}"#.into())
            }
            (_, "ps") => Ok("abc\n".into()),
            (_, "inspect") => {
                Ok(r#"[{"HostConfig":{"CpusetCpus":"14-15","NanoCpus":0,"Memory":0}}]"#.into())
            }
            _ => Err("unexpected".into()),
        }
    }

    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(951_782_400), "2000-02-29");
        assert_eq!(civil_date(1_797_897_600 + 3_600), "2026-12-22");
    }

    #[test]
    fn every_inventory_host_is_asked_through_its_own_docker_and_failures_become_refusals() {
        let inventory = Inventory::from_toml(INVENTORY).unwrap();
        let asked = RefCell::new(Vec::<String>::new());
        let ask = |docker: &str, args: &[String]| {
            asked.borrow_mut().push(format!("{docker} {}", args[0]));
            answer(docker, args)
        };
        let found = candidates(&inventory, "2026-12-22", &ask);
        assert_eq!(found.len(), 3);
        let asked = asked.borrow();
        assert!(asked.contains(&"ssh big docker info".to_string()));
        assert!(
            !asked.iter().any(|a| a.starts_with("docker ")),
            "the excluded host is still probed or asked locally: {asked:?}"
        );
    }

    #[test]
    fn the_chooser_picks_the_probed_host_with_room_and_its_cpu_sets() {
        let inventory = Inventory::from_toml(INVENTORY).unwrap();
        let ask = |docker: &str, args: &[String]| answer(docker, args);
        let found = candidates(&inventory, "2026-12-22", &ask);
        let choice = choose(&lab_needs(), &found, "2026-12-22", false).unwrap();
        assert_eq!(choice.host, "big");
        assert_eq!(choice.cpu_sets, ["8-9", "10-13"]);
    }

    #[test]
    fn hosts_that_cannot_be_used_say_why() {
        let inventory = Inventory::from_toml(INVENTORY).unwrap();
        let ask = |docker: &str, args: &[String]| {
            if docker == "ssh big docker" {
                return Err("timed out".to_string());
            }
            answer(docker, args)
        };
        let found = candidates(&inventory, "2026-12-22", &ask);
        let refusals = choose(&lab_needs(), &found, "2026-12-22", false).unwrap_err();
        let by = |host: &str| {
            refusals
                .iter()
                .find(|r| r.host == host)
                .unwrap()
                .reason
                .clone()
        };
        assert_eq!(by("mars"), "excluded (off limits)");
        assert_eq!(by("broken"), "probe failed: connection refused");
        assert_eq!(by("big"), "probe failed: timed out");
    }

    #[test]
    fn up_sh_asks_the_chooser_before_it_reads_the_fixed_numbers() {
        let up = include_str!("../../../tools/depot-lab/up.sh");
        let chooser = up
            .find("lab-host --env")
            .expect("up.sh never asks lab-host");
        let lib = up.find("lib.sh").unwrap();
        assert!(chooser < lib);
        assert!(up.contains("DEPOT_LAB_PRIVILEGED_OK"));
        let example = include_str!("../../../tools/depot-lab/hosts.example.toml");
        assert!(Inventory::from_toml(example).is_ok());
    }
}
