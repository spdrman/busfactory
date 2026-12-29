#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use busfactory_rigyard_journal::schema::AppliedLimits;
use busfactory_rigyard_launch::cgroup::{detect, Cgroup, Events, Host};
use busfactory_rigyard_launch::spec::Level;
use common::*;
use tempfile::TempDir;

struct Fake {
    dir: TempDir,
    host: Host,
    base: PathBuf,
}

fn fake(controllers: &str, enabled: &str, own: &str) -> Fake {
    let dir = tempfile::tempdir().unwrap();
    let mount = dir.path().join("cg");
    let proc_dir = dir.path().join("proc");
    let base = mount.join(own.trim_start_matches('/'));
    fs::create_dir_all(&base).unwrap();
    fs::write(mount.join("cgroup.controllers"), controllers).unwrap();
    fs::write(base.join("cgroup.controllers"), controllers).unwrap();
    fs::write(base.join("cgroup.subtree_control"), enabled).unwrap();
    fs::create_dir_all(proc_dir.join("self")).unwrap();
    fs::write(proc_dir.join("self/cgroup"), format!("0::{own}\n")).unwrap();
    fs::write(
        proc_dir.join("self/stat"),
        "1 (x) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0\n",
    )
    .unwrap();
    Fake {
        host: Host {
            cgroup_mount: mount,
            proc_dir,
        },
        base,
        dir,
    }
}

fn leaf(f: &Fake) -> PathBuf {
    f.base.join(spec(CPU).name())
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap().trim().to_owned()
}

#[test]
fn protection_levels_are_ordered_none_reduced_hard_858() {
    assert!(Level::None < Level::Reduced && Level::Reduced < Level::Hard);
}

#[test]
fn a_delegated_cgroup_gets_a_leaf_with_every_limit_written_858() {
    let f = fake("cpu memory pids io", "", "/");
    let mut s = spec(CPU + CPU / 2);
    s.memory_bytes = 512 * MIB;
    s.pids_max = Some(200);
    let found = detect(&f.host, &s);
    assert_eq!(found.level, Level::Hard, "{:?}", found.reasons);
    assert!(found.reasons.is_empty());
    let dir = leaf(&f);
    assert_eq!(read(&dir.join("memory.max")), "536870912");
    assert_eq!(read(&dir.join("memory.swap.max")), "0");
    assert_eq!(read(&dir.join("memory.oom.group")), "1");
    assert_eq!(read(&dir.join("cpu.max")), "150000 100000");
    assert_eq!(read(&dir.join("pids.max")), "200");
    assert_eq!(found.cgroup.unwrap().path, dir);
}

#[test]
fn the_applied_limits_are_read_back_from_the_files_858() {
    let f = fake("cpu memory pids", "", "/");
    let mut s = spec(2 * CPU);
    s.memory_bytes = GIB;
    let group = Cgroup::create(&f.host, &s).unwrap();
    assert_eq!(
        group.applied(),
        AppliedLimits {
            memory_max_bytes: Some(GIB),
            memory_swap_max_bytes: Some(0),
            cpu_quota_us: Some(200_000),
            cpu_period_us: Some(100_000),
            pids_max: Some(1024),
        }
    );
}

#[test]
fn only_the_missing_controllers_are_enabled_for_children_858() {
    let all = fake("cpu memory pids", "", "/");
    detect(&all.host, &spec(CPU));
    let written = read(&all.base.join("cgroup.subtree_control"));
    assert!(written.contains("+cpu") && written.contains("+memory") && written.contains("+pids"));

    let part = fake("cpu memory pids", "memory", "/");
    detect(&part.host, &spec(CPU));
    let written = read(&part.base.join("cgroup.subtree_control"));
    assert!(
        written.contains("+cpu") && written.contains("+pids"),
        "{written}"
    );
    assert!(!written.contains("+memory"), "{written}");

    let done = fake("cpu memory pids", "cpu memory pids", "/");
    let found = detect(&done.host, &spec(CPU));
    assert_eq!(found.level, Level::Hard);
    assert_eq!(
        read(&done.base.join("cgroup.subtree_control")),
        "cpu memory pids"
    );
}

#[test]
fn the_leaf_goes_under_the_cgroup_the_process_lives_in_858() {
    let f = fake(
        "cpu memory pids",
        "cpu memory pids",
        "/user.slice/session-4.scope",
    );
    let found = detect(&f.host, &spec(CPU));
    assert_eq!(found.level, Level::Hard, "{:?}", found.reasons);
    assert_eq!(found.cgroup.unwrap().path, leaf(&f));
    assert!(leaf(&f).starts_with(f.host.cgroup_mount.join("user.slice/session-4.scope")));
}

#[test]
fn a_missing_memory_controller_means_reduced_and_names_the_file_858() {
    let f = fake("cpu pids", "", "/");
    let found = detect(&f.host, &spec(CPU));
    assert_eq!(found.level, Level::Reduced);
    assert!(found.cgroup.is_none());
    let text = found.reasons.join(" | ");
    assert!(
        text.contains("memory") && text.contains("cgroup.controllers"),
        "{text}"
    );
    assert!(!leaf(&f).exists());
}

#[test]
fn no_cgroup_v2_mount_means_reduced_with_the_path_named_858() {
    let f = fake("cpu memory pids", "", "/");
    let absent = Host {
        cgroup_mount: f.dir.path().join("elsewhere"),
        proc_dir: f.host.proc_dir.clone(),
    };
    let found = detect(&absent, &spec(CPU));
    assert_eq!(found.level, Level::Reduced);
    assert!(
        found.reasons[0].contains("cgroup v2 is not mounted at"),
        "{:?}",
        found.reasons
    );
    assert!(found.reasons[0].contains("elsewhere"));
}

#[test]
fn a_mount_that_is_not_v2_means_reduced_858() {
    let f = fake("cpu memory pids", "", "/");
    fs::remove_file(f.host.cgroup_mount.join("cgroup.controllers")).unwrap();
    let found = detect(&f.host, &spec(CPU));
    assert_eq!(found.level, Level::Reduced);
    assert!(
        found.reasons[0].contains("not mounted"),
        "{:?}",
        found.reasons
    );
}

#[test]
fn a_leaf_that_cannot_be_created_means_reduced_with_the_error_858() {
    let f = fake("cpu memory pids", "cpu memory pids", "/");
    fs::write(leaf(&f), "in the way").unwrap();
    let found = detect(&f.host, &spec(CPU));
    assert_eq!(found.level, Level::Reduced);
    let text = found.reasons.join(" | ");
    assert!(
        text.contains("cannot create") && text.contains("rigyard-"),
        "{text}"
    );
}

#[test]
fn a_failed_setup_leaves_no_leaf_behind_858() {
    let f = fake("cpu memory pids", "", "/");
    fs::remove_file(f.base.join("cgroup.subtree_control")).unwrap();
    fs::create_dir(f.base.join("cgroup.subtree_control")).unwrap();
    let found = detect(&f.host, &spec(CPU));
    assert_eq!(found.level, Level::Reduced);
    assert!(!leaf(&f).exists(), "leaf left behind");
    assert!(found.reasons.join(" ").contains("cgroup.subtree_control"));
}

#[test]
fn a_host_without_a_process_table_is_none_858() {
    let f = fake("cpu memory pids", "", "/");
    let blind = Host {
        cgroup_mount: f.host.cgroup_mount.clone(),
        proc_dir: f.dir.path().join("no-proc"),
    };
    let found = detect(&blind, &spec(CPU));
    assert_eq!(found.level, Level::None);
    assert!(found.cgroup.is_none());
    assert!(found.reasons.join(" ").contains("no-proc"));
    assert!(!leaf(&f).exists());
}

#[test]
fn memory_events_are_read_per_allocation_858() {
    let f = fake("cpu memory pids", "cpu memory pids", "/");
    let mut a = spec(CPU);
    let mut b = spec(CPU);
    a.job_id = jid(10);
    b.job_id = jid(11);
    let ga = Cgroup::create(&f.host, &a).unwrap();
    let gb = Cgroup::create(&f.host, &b).unwrap();
    assert_ne!(ga.path, gb.path);
    fs::write(
        ga.path.join("memory.events"),
        "low 0\nhigh 0\nmax 4\noom 2\noom_kill 1\noom_group_kill 1\n",
    )
    .unwrap();
    assert_eq!(
        ga.events(),
        Events {
            oom: 2,
            oom_kill: 1,
            oom_group_kill: 1
        }
    );
    assert_eq!(gb.events(), Events::default());
}

#[test]
fn the_process_list_comes_from_cgroup_procs_858() {
    let f = fake("cpu memory pids", "cpu memory pids", "/");
    let group = Cgroup::create(&f.host, &spec(CPU)).unwrap();
    assert!(group.pids().is_empty());
    fs::write(group.procs_path(), "11\n42\n7\n").unwrap();
    assert_eq!(group.pids(), vec![11, 42, 7]);
    assert_eq!(group.procs_path(), group.path.join("cgroup.procs"));
}

#[test]
fn kill_writes_one_to_cgroup_kill_when_the_kernel_has_it_858() {
    let f = fake("cpu memory pids", "cpu memory pids", "/");
    let group = Cgroup::create(&f.host, &spec(CPU)).unwrap();
    fs::write(group.path.join("cgroup.kill"), "0").unwrap();
    group.kill().unwrap();
    assert_eq!(read(&group.path.join("cgroup.kill")), "1");
}

#[test]
fn kill_falls_back_to_signalling_every_listed_process_858() {
    let f = fake("cpu memory pids", "cpu memory pids", "/");
    let group = Cgroup::create(&f.host, &spec(CPU)).unwrap();
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    fs::write(group.procs_path(), format!("{}\n", child.id())).unwrap();
    assert!(!group.path.join("cgroup.kill").exists());
    group.kill().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(9)
    );
}
