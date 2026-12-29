mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use busfactory_rigyard_trust::writeback::{apply, Change};
use busfactory_rigyard_trust::Refusal;
use common::*;

fn outside(world: &World) -> std::path::PathBuf {
    let dir = world.dir.path().join("outside");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("secret.txt"), "outside-original").unwrap();
    dir
}

fn untouched(dir: &Path) -> bool {
    fs::read_to_string(dir.join("secret.txt")).unwrap() == "outside-original"
        && fs::read_dir(dir).unwrap().count() == 1
}

#[test]
fn s01_every_symlink_that_leaves_the_workspace_is_refused_in_sync() {
    type Plant = Box<dyn Fn(&Path, &Path)>;
    let cases: Vec<(&str, Plant)> = vec![
        (
            "absolute",
            Box::new(|root: &Path, _: &Path| {
                symlink("/etc/passwd", root.join("src/passwd")).unwrap()
            }),
        ),
        (
            "relative",
            Box::new(|root: &Path, _: &Path| {
                symlink("../../outside/secret.txt", root.join("src/up")).unwrap()
            }),
        ),
        (
            "chain",
            Box::new(|root: &Path, _: &Path| {
                symlink("b", root.join("src/a")).unwrap();
                symlink("../../outside", root.join("src/b")).unwrap();
            }),
        ),
        (
            "dot-dot through a link",
            Box::new(|root: &Path, _: &Path| {
                fs::create_dir_all(root.join("src/d")).unwrap();
                symlink("../..", root.join("src/d/up")).unwrap();
                symlink("d/up/..", root.join("src/link")).unwrap();
            }),
        ),
        (
            "directory link",
            Box::new(|root: &Path, _: &Path| {
                symlink("../../outside", root.join("src/vendor")).unwrap()
            }),
        ),
        (
            "dangling",
            Box::new(|root: &Path, _: &Path| {
                symlink("../../outside/nope", root.join("src/missing")).unwrap()
            }),
        ),
        (
            "absolute into the workspace",
            Box::new(|root: &Path, _: &Path| {
                symlink(root.join("src/lib.rs"), root.join("src/abs")).unwrap()
            }),
        ),
    ];
    let paths = [
        "src/passwd",
        "src/up",
        "src/a",
        "src/link",
        "src/vendor",
        "src/missing",
        "src/abs",
    ];
    for ((name, plant), path) in cases.iter().zip(paths) {
        let mut world = World::new();
        let out = outside(&world);
        plant(&world.root, &out);
        let refusal = world.submit().err().expect("refused");
        record(
            &format!("S01 sync refuses the {name} link"),
            refusal == Refusal::SymlinkEscape(path.into()),
        );
        record(
            &format!("S02 {name}: nothing journaled, nothing sent"),
            world.jobs_written() == 0 && !world.dir.path().join("rig").exists(),
        );
    }
}

#[test]
fn s03_a_link_that_is_the_listed_directory_itself_is_refused() {
    let mut world = World::new();
    let out = outside(&world);
    fs::remove_dir_all(world.root.join("src")).unwrap();
    symlink(&out, world.root.join("src")).unwrap();
    let refusal = world.submit().err().expect("refused");
    record(
        "S03 a src that is a link to the outside is refused",
        refusal == Refusal::SymlinkEscape("src".into()),
    );
}

#[test]
fn s04_links_that_stay_inside_and_a_root_reached_through_a_link_are_accepted() {
    let mut world = World::new();
    symlink("lib.rs", world.root.join("src/alias")).unwrap();
    symlink("../Cargo.toml", world.root.join("src/manifest")).unwrap();
    let through = world.dir.path().join("ws-link");
    symlink(&world.root, &through).unwrap();
    world.root = through;
    let sent = world.submit().expect("accepted");
    let links: Vec<&str> = sent
        .staged
        .entries
        .iter()
        .filter(|e| matches!(e.kind, busfactory_rigyard_trust::stage::Kind::Link { .. }))
        .map(|e| e.path.as_str())
        .collect();
    record(
        "S04 inside links are carried as links",
        links == ["src/alias", "src/manifest"],
    );
    record(
        "S05 a workspace path that is itself a link works",
        sent.staged.entries.len() == 6,
    );
}

fn world_with_base() -> (
    World,
    busfactory_rigyard_trust::gate::Sent,
    std::path::PathBuf,
) {
    let mut world = World::new();
    let out = outside(&world);
    let sent = world.submit().unwrap();
    (world, sent, out)
}

fn try_apply(
    world: &World,
    sent: &busfactory_rigyard_trust::gate::Sent,
    changes: &[Change],
) -> busfactory_rigyard_trust::Result<busfactory_rigyard_trust::writeback::Applied> {
    apply(
        &world.root,
        &sent.staged,
        changes,
        &world.dir.path().join("preserve"),
        &world.gate.policy,
        &world.gate.redactor,
    )
}

#[test]
fn s10_write_back_refuses_links_that_leave_and_writes_through_links() {
    let (world, sent, out) = world_with_base();
    symlink(&out, world.root.join("src/out")).unwrap();
    symlink("lib.rs", world.root.join("src/final")).unwrap();
    symlink("../../outside", world.root.join("src/hop")).unwrap();
    let write = |path: &str| Change::Write {
        path: path.into(),
        bytes: b"pwned".to_vec(),
        executable: false,
    };
    let cases: Vec<(&str, Vec<Change>, Refusal)> = vec![
        (
            "a new link that points outside",
            vec![Change::Link {
                path: "src/evil".into(),
                target: "../../outside/secret.txt".into(),
            }],
            Refusal::SymlinkEscape("src/evil".into()),
        ),
        (
            "a new absolute link",
            vec![Change::Link {
                path: "src/abs".into(),
                target: "/etc/passwd".into(),
            }],
            Refusal::SymlinkEscape("src/abs".into()),
        ),
        (
            "a write through an existing link to the outside",
            vec![write("src/out/pwn.txt")],
            Refusal::SymlinkEscape("src/out/pwn.txt".into()),
        ),
        (
            "a write onto an existing link",
            vec![write("src/final")],
            Refusal::SymlinkEscape("src/final".into()),
        ),
        (
            "a delete through a link to the outside",
            vec![Change::Delete {
                path: "src/hop/secret.txt".into(),
            }],
            Refusal::SymlinkEscape("src/hop/secret.txt".into()),
        ),
        (
            "a write through a link made in the same batch",
            vec![
                Change::Link {
                    path: "src/via".into(),
                    target: ".".into(),
                },
                write("src/via/x.txt"),
            ],
            Refusal::SymlinkEscape("src/via/x.txt".into()),
        ),
    ];
    for (name, changes, expected) in cases {
        let refusal = try_apply(&world, &sent, &changes).expect_err("refused");
        record(
            &format!("S10 write-back refuses {name}"),
            refusal == expected,
        );
    }
    record("S11 nothing outside the workspace changed", untouched(&out));
    record(
        "S12 the workspace has no new file",
        !world.root.join("src/evil").exists()
            && !world.root.join("src/abs").exists()
            && !world.root.join("src/via").exists(),
    );
}

#[test]
fn s20_write_back_refuses_paths_that_are_not_plain_or_are_denied_and_applies_nothing() {
    let (world, sent, out) = world_with_base();
    let write = |path: &str| Change::Write {
        path: path.into(),
        bytes: b"x".to_vec(),
        executable: false,
    };
    for (name, path, expected) in [
        (
            "parent directory",
            "../escape.txt",
            Refusal::BadPath("../escape.txt".into()),
        ),
        (
            "absolute path",
            "/tmp/ry10-escape",
            Refusal::BadPath("/tmp/ry10-escape".into()),
        ),
        (
            "current directory",
            "./src/x.rs",
            Refusal::BadPath("./src/x.rs".into()),
        ),
        (
            "dot segment inside",
            "src/./x.rs",
            Refusal::BadPath("src/./x.rs".into()),
        ),
        (
            "dot segment ahead of a denied name",
            ".docker/./config.json",
            Refusal::BadPath(".docker/./config.json".into()),
        ),
        (
            "empty segment",
            "src//x.rs",
            Refusal::BadPath("src//x.rs".into()),
        ),
        (
            "git directory in other letters",
            ".GIT/hooks/pre-commit",
            Refusal::DeniedPath(".GIT/hooks/pre-commit".into()),
        ),
        (
            "git hook",
            ".git/hooks/pre-commit",
            Refusal::DeniedPath(".git/hooks/pre-commit".into()),
        ),
        ("dotenv", ".env", Refusal::DeniedPath(".env".into())),
        (
            "ssh key",
            ".ssh/authorized_keys",
            Refusal::DeniedPath(".ssh/authorized_keys".into()),
        ),
    ] {
        let batch = vec![write("src/ok.rs"), write(path)];
        let refusal = try_apply(&world, &sent, &batch).expect_err("refused");
        record(
            &format!("S20 write-back refuses a {name}"),
            refusal == expected,
        );
    }
    record(
        "S21 a refused batch applies none of its files",
        !world.root.join("src/ok.rs").exists(),
    );
    record(
        "S22 the outside is untouched",
        untouched(&out) && !Path::new("/tmp/ry10-escape").exists(),
    );
}

#[test]
fn s30_remote_output_holding_a_credential_is_not_written_back() {
    let (world, sent, _) = world_with_base();
    let leaked = Change::Write {
        path: "src/generated.rs".into(),
        bytes: format!("const T: &str = \"{}\";", canary::LOG).into_bytes(),
        executable: false,
    };
    let refusal = try_apply(&world, &sent, &[leaked]).expect_err("refused");
    record(
        "S30 a canary in a returned file is refused",
        refusal
            == Refusal::SecretFound {
                place: "src/generated.rs".into(),
                kind: "GitHub token",
            },
    );
    record(
        "S31 and not written",
        !world.root.join("src/generated.rs").exists(),
    );
}

#[test]
fn s40_two_links_made_in_one_batch_cannot_be_composed_into_an_escape() {
    let (world, sent, out) = world_with_base();
    let batch = vec![
        Change::Link {
            path: "src/d".into(),
            target: ".".into(),
        },
        Change::Link {
            path: "src/up".into(),
            target: "d/../..".into(),
        },
    ];
    let refusal = try_apply(&world, &sent, &batch).expect_err("refused");
    record(
        "S40 a link whose target runs through a link of the same batch is refused",
        refusal == Refusal::SymlinkEscape("src/up".into()),
    );
    record(
        "S41 and neither link was made",
        !world.root.join("src/d").exists()
            && !world.root.join("src/up").exists()
            && untouched(&out),
    );
}
