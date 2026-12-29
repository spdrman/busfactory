use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn address(raw: &str) -> String {
    let Some((host, port)) = raw.split_once(':') else {
        return raw.to_owned();
    };
    let port = u16::from_str_radix(port, 16).unwrap_or(0);
    if host.len() == 8 {
        let b = u32::from_str_radix(host, 16).unwrap_or(0).to_le_bytes();
        format!("{}.{}.{}.{}:{port}", b[0], b[1], b[2], b[3])
    } else {
        format!("[{host}]:{port}")
    }
}

fn socket_owners(proc_dir: &Path, pids: &[(i32, String)]) -> BTreeMap<u64, (i32, String)> {
    let mut owners = BTreeMap::new();
    for (pid, comm) in pids {
        let Ok(fds) = fs::read_dir(proc_dir.join(pid.to_string()).join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(target) = fs::read_link(fd.path()) else {
                continue;
            };
            let inode = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:["))
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok());
            if let Some(inode) = inode {
                owners.insert(inode, (*pid, comm.clone()));
            }
        }
    }
    owners
}

pub fn connections(proc_dir: &Path, pids: &[(i32, String)]) -> Vec<String> {
    let owners = socket_owners(proc_dir, pids);
    if owners.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (proto, table) in [
        ("tcp", "net/tcp"),
        ("tcp", "net/tcp6"),
        ("udp", "net/udp"),
        ("udp", "net/udp6"),
    ] {
        let Ok(text) = fs::read_to_string(proc_dir.join(table)) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 {
                continue;
            }
            let Some((pid, comm)) = fields[9].parse::<u64>().ok().and_then(|i| owners.get(&i))
            else {
                continue;
            };
            let connected = if proto == "tcp" {
                fields[3] != "0A"
            } else {
                fields[2].rsplit(':').next() != Some("0000")
            };
            if connected {
                found.push(format!(
                    "{proto} {} -> {} pid {pid} {comm}",
                    address(fields[1]),
                    address(fields[2])
                ));
            }
        }
    }
    found.sort();
    found.dedup();
    found
}
