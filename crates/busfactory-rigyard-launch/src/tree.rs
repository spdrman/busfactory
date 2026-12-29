use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::report::Peaks;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub state: char,
    pub comm: String,
    pub rss_bytes: u64,
    pub threads: u32,
}

fn status_number(status: &str, key: &str) -> u64 {
    status
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|rest| rest.trim_start_matches(':').split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

pub fn descendants(proc_dir: &Path, root: i32) -> Vec<Proc> {
    let Ok(entries) = fs::read_dir(proc_dir) else {
        return Vec::new();
    };
    let mut children: BTreeMap<i32, Vec<(i32, String, char)>> = BTreeMap::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(text) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (text.find('('), text.rfind(')')) else {
            continue;
        };
        if text[..open].trim().parse::<i32>().is_err() {
            continue;
        }
        let comm = text[open + 1..close].to_owned();
        let mut rest = text[close + 1..].split_whitespace();
        let Some(state) = rest.next().and_then(|s| s.chars().next()) else {
            continue;
        };
        let Some(ppid) = rest.next().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        children.entry(ppid).or_default().push((pid, comm, state));
    }
    let mut found = Vec::new();
    let mut queue = vec![root];
    while let Some(parent) = queue.pop() {
        for (pid, comm, state) in children.remove(&parent).unwrap_or_default() {
            let status = fs::read_to_string(proc_dir.join(pid.to_string()).join("status"))
                .unwrap_or_default();
            found.push(Proc {
                pid,
                ppid: parent,
                state,
                comm,
                rss_bytes: status_number(&status, "VmRSS") * 1024,
                threads: u32::try_from(status_number(&status, "Threads")).unwrap_or(u32::MAX),
            });
            queue.push(pid);
        }
    }
    found.sort_by_key(|p| p.pid);
    found
}

impl Peaks {
    pub fn observe(&mut self, procs: &[Proc]) {
        self.samples += 1;
        let live: Vec<&Proc> = procs.iter().filter(|p| p.state != 'Z').collect();
        self.procs = self
            .procs
            .max(u32::try_from(live.len()).unwrap_or(u32::MAX));
        self.threads = self.threads.max(live.iter().map(|p| p.threads).sum());
        self.rss_bytes = self.rss_bytes.max(live.iter().map(|p| p.rss_bytes).sum());
        let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
        for p in live {
            *counts.entry(p.comm.as_str()).or_default() += 1;
        }
        for (comm, count) in counts {
            let peak = self.by_comm.entry(comm.to_owned()).or_insert(0);
            *peak = (*peak).max(count);
        }
    }
}
