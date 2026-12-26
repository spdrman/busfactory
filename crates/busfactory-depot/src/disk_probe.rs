use busfactory_core::process::Run;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_depot_core::config::{discover, DepotConfig};
use busfactory_depot_core::journal_disk::{
    choose, iscsi_backing_paths, parse_container_mounts, parse_probe_output, probe_from_reading,
    rank, shared_with, Ranked, VolumeProbe, PROBE_MOUNT, PROBE_SCRIPT,
};
use busfactory_depot_core::outcome::exit;
use busfactory_depot_core::{DepotError, ErrorCode};

pub const DEFAULT_PROBE_IMAGE: &str =
    "python:3.13-slim@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f";

const DISK_FILESYSTEMS: [&str; 10] = [
    "ext4", "ext3", "xfs", "btrfs", "zfs", "f2fs", "nfs", "nfs4", "cifs", "fuseblk",
];
const NOT_VOLUMES: [&str; 4] = ["/var/lib/docker", "/boot", "/etc", "/snap"];

pub fn probe_args(
    image: &str,
    mount: &str,
    rounds: usize,
    confined_as: Option<(&str, &str)>,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "--network",
        "none",
        "--cpus",
        "0.5",
        "--memory",
        "128m",
        "--memory-swap",
        "128m",
        "--pids-limit",
        "64",
        "--read-only",
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    if let Some((uid, gid)) = confined_as {
        args.extend(
            ["--cap-drop", "ALL", "--security-opt", "no-new-privileges"]
                .iter()
                .map(|a| a.to_string()),
        );
        args.extend(["--user".to_string(), format!("{uid}:{gid}")]);
    }
    args.extend([
        "-v".to_string(),
        format!("{mount}:{PROBE_MOUNT}"),
        image.to_string(),
        "python3".to_string(),
        "-c".to_string(),
        PROBE_SCRIPT.to_string(),
        rounds.to_string(),
    ]);
    args
}

fn sweep_stale_probe_directories(volume: &str) {
    let Ok(entries) = std::fs::read_dir(volume) else {
        return;
    };
    let limit = std::time::Duration::from_secs(3600);
    for entry in entries.flatten() {
        let named = entry
            .file_name()
            .to_string_lossy()
            .starts_with(".busfactory-probe-");
        let old = entry
            .metadata()
            .ok()
            .filter(|m| m.is_dir())
            .and_then(|m| m.modified().ok())
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > limit);
        if named && old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn probe_directory(volume: &str) -> Result<(PathBuf, String, String), String> {
    sweep_stale_probe_directories(volume);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = Path::new(volume).join(format!(".busfactory-probe-{}-{nanos}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("cannot make a probe directory below {volume}: {e}"))?;
    let owner = std::fs::metadata(&dir).map_err(|e| e.to_string())?;
    Ok((dir, owner.uid().to_string(), owner.gid().to_string()))
}

pub fn plan(volumes: &[String], rounds: usize) -> Vec<String> {
    let id = |flag: &str| {
        Command::new("id")
            .arg(flag)
            .run_output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_else(|| "<this server's id>".into())
    };
    let (uid, gid) = (id("-u"), id("-g"));
    volumes
        .iter()
        .map(|volume| {
            let mount = format!("{volume}/.busfactory-probe-<made when it runs>");
            let args = probe_args(DEFAULT_PROBE_IMAGE, &mount, rounds, Some((&uid, &gid)));
            format!("docker {}", args.join(" "))
        })
        .collect()
}

pub fn collect(
    docker: &dyn Fn(&[String]) -> Result<String, String>,
    image: &str,
    volumes: &[String],
    rounds: usize,
    iscsi_paths: &[String],
    confine: bool,
) -> (Vec<VolumeProbe>, Vec<String>) {
    let running = docker(&["ps".to_string(), "-q".to_string()]).unwrap_or_default();
    let ids: Vec<String> = running.split_whitespace().map(String::from).collect();
    let mounts = if ids.is_empty() {
        Vec::new()
    } else {
        let mut args = vec!["inspect".to_string()];
        args.extend(ids);
        docker(&args)
            .and_then(|json| parse_container_mounts(&json))
            .unwrap_or_default()
    };
    let mut probes = Vec::new();
    let mut failures = Vec::new();
    for volume in volumes {
        let reading = if confine {
            probe_directory(volume).and_then(|(dir, uid, gid)| {
                let mount = dir.to_string_lossy().into_owned();
                let out = docker(&probe_args(image, &mount, rounds, Some((&uid, &gid))));
                let _ = std::fs::remove_dir_all(&dir);
                out
            })
        } else {
            docker(&probe_args(image, volume, rounds, None))
        }
        .map(|out| parse_probe_output(&out));
        match reading {
            Err(e) => failures.push(format!("{volume}: {}", e.trim())),
            Ok(reading) => {
                let users = shared_with(volume, &mounts, iscsi_paths);
                match probe_from_reading(volume, &reading, users) {
                    Some(probe) => probes.push(probe),
                    None => failures.push(format!("{volume}: the probe printed no timings")),
                }
            }
        }
    }
    (probes, failures)
}

pub fn recommended<'a>(config: &DepotConfig, ranked: &'a [Ranked]) -> Option<&'a Ranked> {
    let pinned = config
        .server
        .journal_volume
        .as_ref()
        .and_then(|p| p.to_str());
    choose(ranked, pinned)
}

pub fn discover_volumes(mounts_text: &str) -> Vec<String> {
    mounts_text
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (path, filesystem) = (fields.get(1)?, fields.get(2)?);
            let real = DISK_FILESYSTEMS.contains(filesystem)
                && !NOT_VOLUMES.iter().any(|skip| path.starts_with(skip));
            real.then(|| path.to_string())
        })
        .collect()
}

pub struct Probed {
    pub body: serde_json::Value,
    pub lines: Vec<String>,
    pub any: bool,
}

pub fn probe(
    config: &DepotConfig,
    volumes: Vec<String>,
    image: Option<String>,
    rounds: usize,
    docker: Option<String>,
    iscsi_config: Option<PathBuf>,
    confine: bool,
) -> Result<Probed, DepotError> {
    let mut volumes = volumes;
    if volumes.is_empty() {
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
        volumes = discover_volumes(&mounts);
    }
    if volumes.is_empty() {
        return Err(DepotError::new(
            ErrorCode::InvalidArgument,
            "no volumes to probe here; name them with --volume",
        ));
    }
    let words: Vec<String> = docker
        .as_deref()
        .unwrap_or("docker")
        .split_whitespace()
        .map(String::from)
        .collect();
    let ask = |args: &[String]| -> Result<String, String> {
        let output = Command::new(&words[0])
            .args(&words[1..])
            .args(args)
            .run_output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    };
    let iscsi = iscsi_config
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| iscsi_backing_paths(&text))
        .unwrap_or_default();
    let image = image.unwrap_or_else(|| DEFAULT_PROBE_IMAGE.to_string());
    let (probes, failures) = collect(&ask, &image, &volumes, rounds, &iscsi, confine);
    let ranked = rank(&probes);
    let chosen = recommended(config, &ranked);
    let body = serde_json::json!({
        "volumes": probes,
        "ranking": ranked.iter().map(|r| &r.why).collect::<Vec<_>>(),
        "chosen": chosen.map(|r| &r.path),
        "pinned": config.server.journal_volume,
        "failures": failures,
    });
    let mut lines: Vec<String> = ranked
        .iter()
        .enumerate()
        .map(|(i, r)| format!("{}. {}", i + 1, r.why))
        .collect();
    lines.extend(failures.iter().map(|failure| format!("failed  {failure}")));
    lines.push(match (chosen, &config.server.journal_volume) {
        (Some(r), Some(_)) => format!("would use {} (pinned in the config)", r.path),
        (Some(r), None) => format!("would use {} (fastest and quietest)", r.path),
        (None, Some(pin)) => format!(
            "would use {} (pinned in the config, not probed)",
            pin.display()
        ),
        (None, None) => "nothing could be probed".to_string(),
    });
    Ok(Probed {
        body,
        lines,
        any: !probes.is_empty(),
    })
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
    let config = match DepotConfig::load(discover(config).as_deref()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("depot: {} [{}]", e.message, e.code.as_str());
            return exit::VALIDATION;
        }
    };
    let volumes = volumes
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    match probe(&config, volumes, image, rounds, docker, iscsi_config, false) {
        Ok(probed) => {
            if json {
                println!("{}", probed.body);
            } else {
                probed.lines.iter().for_each(|line| println!("{line}"));
            }
            if probed.any {
                0
            } else {
                exit::INFRASTRUCTURE
            }
        }
        Err(e) => {
            eprintln!("depot: {}", e.message);
            exit::VALIDATION
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_depot_core::journal_disk::rank;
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
    fn the_probe_image_is_named_by_the_digest_of_its_multi_arch_index_818c() {
        let (tag, digest) = DEFAULT_PROBE_IMAGE.split_once('@').expect("a digest");
        assert!(tag.starts_with("python:"), "{tag}");
        assert!(
            digest.starts_with("sha256:") && digest.len() == 71,
            "{digest}"
        );
    }

    #[test]
    fn the_probe_container_sees_one_volume_and_no_socket_and_no_network() {
        let args = probe_args("python:3.13-slim", "/volume2", 300, None);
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
                "inspect" => {
                    Ok(r#"[{"Name":"/retnd","Mounts":[{"Source":"/volume1/retnd"}]}]"#.into())
                }
                "run" if args.iter().any(|a| a == "/volume1:/probe") => Ok(fake_output(180.0)),
                "run" if args.iter().any(|a| a == "/volume2:/probe") => Ok(fake_output(4.0)),
                _ => Err("no such volume".into()),
            }
        };
        let volumes = [
            "/volume1".to_string(),
            "/volume2".to_string(),
            "/gone".to_string(),
        ];
        let (probes, failures) = collect(&docker, "img", &volumes, 100, &[], false);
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
            Ranked {
                path: "/a".into(),
                why: "a".into(),
            },
            Ranked {
                path: "/b".into(),
                why: "b".into(),
            },
        ];
        let mut config = DepotConfig::default();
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

    #[test]
    fn a_probe_directory_left_by_a_killed_probe_is_swept_at_the_next_probe_818b() {
        let volume = std::env::temp_dir().join(format!("bf-818b-{}", std::process::id()));
        let stale = volume.join(".busfactory-probe-1-1");
        let fresh = volume.join(".busfactory-probe-2-2");
        let other = volume.join("keep");
        for dir in [&stale, &fresh, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
        std::fs::File::open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let docker = |args: &[String]| -> Result<String, String> {
            Ok(if args[0] == "run" {
                fake_output(1.0)
            } else {
                String::new()
            })
        };
        let volumes = [volume.to_string_lossy().into_owned()];
        let _ = collect(&docker, "img", &volumes, 100, &[], true);
        assert!(!stale.exists(), "a probe directory three hours old stayed");
        assert!(
            fresh.exists() && other.exists(),
            "something that is not stale was removed"
        );
        std::fs::remove_dir_all(&volume).unwrap();
    }
}
