use std::path::{Path, PathBuf};

use busfactory_devq_core::config::DevqConfig;
use busfactory_devq_core::journal_disk::{Ranked, VolumeProbe};

pub const DEFAULT_PROBE_IMAGE: &str = "python:3.13-slim";

pub fn probe_args(image: &str, volume: &str, rounds: usize) -> Vec<String> {
    let _ = (image, volume, rounds);
    todo!()
}

pub fn collect(
    docker: &dyn Fn(&[String]) -> Result<String, String>,
    image: &str,
    volumes: &[String],
    rounds: usize,
    iscsi_paths: &[String],
) -> (Vec<VolumeProbe>, Vec<String>) {
    let _ = (docker, image, volumes, rounds, iscsi_paths);
    todo!()
}

pub fn recommended<'a>(config: &DevqConfig, ranked: &'a [Ranked]) -> Option<&'a Ranked> {
    let _ = (config, ranked);
    todo!()
}

pub fn discover_volumes(mounts_text: &str) -> Vec<String> {
    let _ = mounts_text;
    todo!()
}

pub fn run(
    config: Option<&Path>,
    json: bool,
    volumes: Vec<PathBuf>,
    image: Option<String>,
    rounds: usize,
    docker: Option<String>,
    iscsi_config: Option<PathBuf>,
) -> u8 {
    let _ = (config, json, volumes, image, rounds, docker, iscsi_config);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_devq_core::journal_disk::rank;
    use std::cell::RefCell;

    fn fake_output(p99_ms: f64) -> String {
        let mut text = String::new();
        for i in 1..=100 {
            text.push_str(&format!("fsync_ms {}\n", p99_ms * f64::from(i) / 100.0));
        }
        text.push_str("free_bytes 1073741824\nfilesystem ext4\nio_some_avg60 3.0\n");
        text
    }

    #[test]
    fn the_probe_container_sees_one_volume_and_no_socket_and_no_network() {
        let args = probe_args("python:3.13-slim", "/volume2", 300);
        assert_eq!(args[0], "run");
        assert!(args.contains(&"--rm".to_string()));
        let mounts: Vec<&String> = args
            .iter()
            .enumerate()
            .filter(|(_, a)| a.as_str() == "-v")
            .map(|(i, _)| &args[i + 1])
            .collect();
        assert_eq!(mounts, ["/volume2:/probe"]);
        let network = args.iter().position(|a| a == "--network").unwrap();
        assert_eq!(args[network + 1], "none");
        assert!(args.iter().all(|a| !a.contains("docker.sock")));
        assert!(args.contains(&"python:3.13-slim".to_string()));
        assert_eq!(args.last().unwrap(), "300");
        assert!(args.iter().any(|a| a.contains("os.fsync")));
    }

    #[test]
    fn every_volume_is_probed_and_the_failures_are_named() {
        let asked = RefCell::new(Vec::<Vec<String>>::new());
        let docker = |args: &[String]| -> Result<String, String> {
            asked.borrow_mut().push(args.to_vec());
            match args[0].as_str() {
                "ps" => Ok("abc\n".into()),
                "inspect" => Ok(r#"[{"Name":"/retnd","Mounts":[{"Source":"/volume1/retnd"}]}]"#.into()),
                "run" if args.iter().any(|a| a == "/volume1:/probe") => Ok(fake_output(180.0)),
                "run" if args.iter().any(|a| a == "/volume2:/probe") => Ok(fake_output(4.0)),
                _ => Err("no such volume".into()),
            }
        };
        let volumes = ["/volume1".to_string(), "/volume2".to_string(), "/gone".to_string()];
        let (probes, failures) = collect(&docker, "img", &volumes, 100, &[]);
        assert_eq!(probes.len(), 2);
        assert_eq!(probes[0].path, "/volume1");
        assert_eq!(probes[0].shared_with, ["retnd"]);
        assert!(probes[1].shared_with.is_empty());
        assert_eq!(failures.len(), 1);
        assert!(failures[0].starts_with("/gone: "));
        let ranked = rank(&probes);
        assert_eq!(ranked[0].path, "/volume2");
    }

    #[test]
    fn a_pin_in_the_config_beats_the_ranking() {
        let probes = [];
        let _ = rank(&probes);
        let ranked = vec![
            Ranked { path: "/a".into(), why: "a".into() },
            Ranked { path: "/b".into(), why: "b".into() },
        ];
        let mut config = DevqConfig::default();
        assert_eq!(recommended(&config, &ranked).unwrap().path, "/a");
        config.server.journal_volume = Some("/b".into());
        assert_eq!(recommended(&config, &ranked).unwrap().path, "/b");
        config.server.journal_volume = Some("/elsewhere".into());
        assert!(recommended(&config, &ranked).is_none());
    }

    #[test]
    fn real_disks_are_found_in_proc_mounts() {
        let text = "proc /proc proc rw 0 0\n/dev/sda1 / ext4 rw 0 0\n/dev/md0 /volume1 btrfs rw 0 0\ntmpfs /run tmpfs rw 0 0\noverlay /var/lib/docker/overlay2/x/merged overlay rw 0 0\n/dev/md1 /volume2 ext4 rw 0 0\n";
        assert_eq!(discover_volumes(text), ["/", "/volume1", "/volume2"]);
    }
}
