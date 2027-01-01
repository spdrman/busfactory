mod common;

use std::fs;

use busfactory_rigyard_trust::cache::{Cache, Scope};
use busfactory_rigyard_trust::Refusal;
use common::*;

const KEY: [u8; 32] = [0x33; 32];

fn scope(project: &str, principal: &str) -> Scope {
    Scope {
        project: project.into(),
        principal: principal.into(),
    }
}

fn entry_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for scope_dir in fs::read_dir(dir).unwrap() {
        let scope_dir = scope_dir.unwrap().path();
        if scope_dir.file_name().unwrap() == "quarantine" {
            continue;
        }
        for entry in fs::read_dir(scope_dir).unwrap() {
            found.push(entry.unwrap().path());
        }
    }
    found.sort();
    found
}

#[test]
fn k01_an_entry_from_project_a_is_never_used_by_project_b() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path(), KEY).unwrap();
    let inputs = digest("same inputs");
    cache
        .put(&scope("a", "alice"), &inputs, b"build output of a")
        .unwrap();

    record(
        "K01 the owner scope gets its entry back",
        cache.get(&scope("a", "alice"), &inputs).unwrap().as_deref()
            == Some(&b"build output of a"[..]),
    );
    record(
        "K02 another project with identical inputs gets a miss",
        cache.get(&scope("b", "alice"), &inputs).unwrap().is_none(),
    );
    record(
        "K03 another principal on the same project gets a miss",
        cache.get(&scope("a", "bob"), &inputs).unwrap().is_none(),
    );
    record(
        "K04 other inputs in the same scope get a miss",
        cache
            .get(&scope("a", "alice"), &digest("other inputs"))
            .unwrap()
            .is_none(),
    );
}

#[test]
fn k10_an_entry_copied_into_another_scope_is_detected_and_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path(), KEY).unwrap();
    let inputs = digest("same inputs");
    cache
        .put(&scope("a", "alice"), &inputs, b"build output of a")
        .unwrap();
    let from = entry_files(dir.path()).remove(0);
    cache
        .put(&scope("b", "alice"), &digest("seed b"), b"seed")
        .unwrap();
    let target_dir = entry_files(dir.path())
        .into_iter()
        .map(|p| p.parent().unwrap().to_path_buf())
        .find(|d| d != from.parent().unwrap())
        .unwrap();
    fs::copy(&from, target_dir.join(from.file_name().unwrap())).unwrap();

    let refusal = cache.get(&scope("b", "alice"), &inputs).err();
    record(
        "K10 the copied entry fails its check",
        matches!(refusal, Some(Refusal::CacheTampered(_))),
    );
    record(
        "K11 it is moved out of the lookup path",
        cache.get(&scope("b", "alice"), &inputs).unwrap().is_none(),
    );
    record(
        "K12 it is kept for inspection",
        fs::read_dir(dir.path().join("quarantine")).unwrap().count() == 1,
    );
    record(
        "K13 the original is intact",
        cache.get(&scope("a", "alice"), &inputs).unwrap().is_some(),
    );
}

#[test]
fn k20_every_kind_of_tampering_is_detected() {
    let inputs = digest("inputs");
    type Damage = Box<dyn Fn(Vec<u8>) -> Vec<u8>>;
    let cases: Vec<(&str, Damage)> = vec![
        (
            "a flipped byte in the body",
            Box::new(|mut raw: Vec<u8>| {
                let last = raw.len() - 1;
                raw[last] ^= 1;
                raw
            }),
        ),
        (
            "a truncated body",
            Box::new(|mut raw: Vec<u8>| {
                raw.truncate(raw.len() - 3);
                raw
            }),
        ),
        (
            "a body swapped for another",
            Box::new(|raw: Vec<u8>| {
                let at = raw.iter().position(|b| *b == b'\n').unwrap();
                let mut out = raw[..=at].to_vec();
                out.extend_from_slice(b"poisoned output");
                out
            }),
        ),
        (
            "a body and content digest both rewritten",
            Box::new(|raw: Vec<u8>| {
                let at = raw.iter().position(|b| *b == b'\n').unwrap();
                let header = String::from_utf8(raw[..at].to_vec()).unwrap();
                let old = busfactory_rigyard_journal::schema::Digest::of(&raw[at + 1..]);
                let new = busfactory_rigyard_journal::schema::Digest::of(b"poisoned output");
                let mut out = header.replace(old.as_str(), new.as_str()).into_bytes();
                out.push(b'\n');
                out.extend_from_slice(b"poisoned output");
                out
            }),
        ),
        (
            "a header with no body",
            Box::new(|raw: Vec<u8>| {
                let at = raw.iter().position(|b| *b == b'\n').unwrap();
                raw[..at].to_vec()
            }),
        ),
        (
            "garbage",
            Box::new(|_: Vec<u8>| b"not an entry at all".to_vec()),
        ),
        ("an empty file", Box::new(|_: Vec<u8>| Vec::new())),
    ];
    for (name, damage) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), KEY).unwrap();
        cache
            .put(&scope("a", "alice"), &inputs, b"genuine output")
            .unwrap();
        let path = entry_files(dir.path()).remove(0);
        let raw = fs::read(&path).unwrap();
        fs::write(&path, damage(raw)).unwrap();
        let refusal = cache.get(&scope("a", "alice"), &inputs).err();
        record(
            &format!("K20 detects {name}"),
            matches!(refusal, Some(Refusal::CacheTampered(_))),
        );
        record(
            &format!("K21 {name}: the next lookup is a miss and not a poisoned hit"),
            cache.get(&scope("a", "alice"), &inputs).unwrap().is_none(),
        );
    }
}

#[test]
fn k30_an_entry_made_with_another_key_is_not_trusted_and_purge_removes_a_scope() {
    let dir = tempfile::tempdir().unwrap();
    let forger = Cache::open(dir.path(), [0x44; 32]).unwrap();
    let inputs = digest("inputs");
    forger
        .put(&scope("a", "alice"), &inputs, b"forged")
        .unwrap();
    let cache = Cache::open(dir.path(), KEY).unwrap();
    record(
        "K30 an entry sealed with another key fails",
        matches!(
            cache.get(&scope("a", "alice"), &inputs).err(),
            Some(Refusal::CacheTampered(_))
        ),
    );

    cache.put(&scope("a", "alice"), &inputs, b"one").unwrap();
    cache
        .put(&scope("a", "alice"), &digest("two"), b"two")
        .unwrap();
    cache
        .put(&scope("b", "alice"), &inputs, b"other project")
        .unwrap();
    record(
        "K31 purge reports what it removed",
        cache.purge(&scope("a", "alice")).unwrap() == 2,
    );
    record(
        "K32 the purged scope is empty",
        cache.get(&scope("a", "alice"), &inputs).unwrap().is_none(),
    );
    record(
        "K33 other scopes keep their entries",
        cache.get(&scope("b", "alice"), &inputs).unwrap().is_some(),
    );
    record(
        "K34 purging an empty scope is fine",
        cache.purge(&scope("a", "alice")).unwrap() == 0,
    );
}
