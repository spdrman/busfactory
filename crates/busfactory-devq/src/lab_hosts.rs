use std::path::Path;

use busfactory_devq_core::lab_host::{Candidate, Inventory};

pub fn civil_date(unix_seconds: u64) -> String {
    let _ = unix_seconds;
    todo!()
}

pub fn candidates(
    inventory: &Inventory,
    today: &str,
    ask: &dyn Fn(&str, &[String]) -> Result<String, String>,
) -> Vec<Candidate> {
    let _ = (inventory, today, ask);
    todo!()
}

pub fn run(inventory: &Path, one_off_privileged_ok: bool, env: bool, json: bool) -> u8 {
    let _ = (inventory, one_off_privileged_ok, env, json);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_devq_core::lab_host::{choose, lab_needs};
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
            (_, "info") => Ok(r#"{"Architecture":"x86_64","NCPU":16,"MemTotal":34359738368}"#.into()),
            (_, "ps") => Ok("abc\n".into()),
            (_, "inspect") => Ok(r#"[{"HostConfig":{"CpusetCpus":"14-15","NanoCpus":0,"Memory":0}}]"#.into()),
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
        assert!(!asked.iter().any(|a| a.starts_with("docker ")), "the excluded host is still probed or asked locally: {asked:?}");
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
        let by = |host: &str| refusals.iter().find(|r| r.host == host).unwrap().reason.clone();
        assert_eq!(by("mars"), "excluded (off limits)");
        assert_eq!(by("broken"), "probe failed: connection refused");
        assert_eq!(by("big"), "probe failed: timed out");
    }

    #[test]
    fn up_sh_asks_the_chooser_before_it_reads_the_fixed_numbers() {
        let up = include_str!("../../../tools/devq-lab/up.sh");
        let chooser = up.find("lab-host --env").expect("up.sh never asks lab-host");
        let lib = up.find("lib.sh").unwrap();
        assert!(chooser < lib);
        assert!(up.contains("DEVQ_LAB_PRIVILEGED_OK"));
        let example = include_str!("../../../tools/devq-lab/hosts.example.toml");
        assert!(Inventory::from_toml(example).is_ok());
    }
}
