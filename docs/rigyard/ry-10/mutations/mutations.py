#!/usr/bin/python3 -I
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]
SRC = ROOT / "crates" / "busfactory-rigyard-trust" / "src"

MUTATIONS = [
    ("M01", "a link that leaves the tree is accepted in sync", "stage.rs", "if escapes(self.root, dir, &target) {", "if false {", ["symlink_862"]),
    ("M02", "a new link that leaves the tree is accepted in write-back", "writeback.rs", "if crosses_new_link || escapes(&root, &parent, target) {", "if crosses_new_link || false {", ["symlink_862"]),
    ("M03", "a write goes through a link and onto a link", "writeback.rs", "if through_new_link || (is_link && (!last || matches!(change, Change::Write { .. }))) {", "if false {", ["symlink_862"]),
    ("M04", "a write-back path in a secret location is accepted", "writeback.rs", "Verdict::Denied => return Err(Refusal::DeniedPath(path.into())),", "Verdict::Denied => work.push(change),", ["symlink_862"]),
    ("M05", "known secret values are not looked for in files", "redact.rs", "if self.exact.iter().any(|form| text.contains(form.as_str())) {", "if false {", ["canary_862"]),
    ("M06", "redaction leaves known secret values in place", "redact.rs", "out = out.replace(form.as_str(), \"[redacted]\");", "out = out.replace(form.as_str(), form.as_str());", ["canary_862"]),
    ("M07", ".env is no longer a denied location", "policy.rs", "\"**/.env\",", "\"**/.envX\",", ["canary_862","policy_862"]),
    ("M08", "file contents are not scanned before sending", "stage.rs", "self.scan(&relative, &String::from_utf8_lossy(&bytes))?;", "let _ = &bytes;", ["canary_862"]),
    ("M09", "credential-named variables on the allow-list are forwarded", "gate.rs", "if credential_name(name) || !self.redactor.findings(value).is_empty() {", "if false {", ["canary_862"]),
    ("M10", "the stored log is not redacted", "gate.rs", "writeln!(file, \"{stream}: {}\", self.redactor.redact(text))?;", "writeln!(file, \"{stream}: {}\", text)?;", ["canary_862"]),
    ("M11", "the receipt message is not redacted", "gate.rs", "evidence.outcome.message = evidence.outcome.message.as_ref().map(clean);", "evidence.outcome.message = evidence.outcome.message.as_ref().map(|m| m.clone());", ["canary_862"]),
    ("M12", "the grant seal is not checked", "authority.rs", "if !same(&self.seal(grant), &sealed.mac) {", "if false {", ["identity_862"]),
    ("M13", "an expired grant still works", "authority.rs", "if now_ms >= grant.expires_ms {", "if false {", ["identity_862"]),
    ("M14", "a job may name any principal", "gate.rs", "if job.principal.name != caller.name {", "if false {", ["identity_862"]),
    ("M15", "anybody may cancel and read any job", "gate.rs", "if caller.operator || job.principal.name == caller.name {", "if true {", ["identity_862"]),
    ("M16", "a cache entry is accepted for another project", "cache.rs", "&& header.project == scope.project", "&& true", ["cache_862"]),
    ("M17", "the cache seal is not checked", "cache.rs", "let genuine = same(&self.mac(&header), &header.mac)", "let genuine = true", ["cache_862"]),
    ("M18", "a write-back over a changed path goes through", "writeback.rs", "if current != synced && current != remote {", "if false {", ["lanes_862"]),
    ("M19", "a second claim of a live lane is accepted", "lanes.rs", "if live.contains_key(&key) {", "if false {", ["lanes_862"]),
    ("M20", "two write-backs may run at once", "writeback.rs", "Err(TryLockError::WouldBlock) => return Err(Refusal::WriteBackBusy),", "Err(TryLockError::WouldBlock) => {}", ["lanes_862"]),
    ("M21", "a link that runs through a link of the same batch is accepted", "writeback.rs", "if crosses_new_link || escapes(&root, &parent, target) {", "if escapes(&root, &parent, target) {", ["symlink_862"]),
    ("M22", "a lane of another project is accepted", "gate.rs", " || lane.project != job.trust.project", " || false", ["lanes_862"]),
    ("M23", "a worker nonce can be replayed", "authority.rs", "self.issued_nonces.remove(nonce)", "self.issued_nonces.contains(nonce)", ["identity_862"]),
    ("M24", "secret locations are matched case sensitively", "policy.rs", ".any(|pattern| matches(pattern, &folded))", ".any(|pattern| matches(pattern, &path))", ["canary_862","policy_862","symlink_862"]),
    ("M25", "dot segments in write-back paths are accepted", "writeback.rs", ".all(|part| !matches!(part, \"\" | \".\" | \"..\"))", ".all(|part| !matches!(part, \"..\"))", ["symlink_862"]),
    ("M26", "the write-back lock is keyed on the preserve directory again", "writeback.rs", "let lock = File::open(&root)?;", "let lock = { std::fs::create_dir_all(preserve)?; OpenOptions::new().create(true).write(true).truncate(false).open(preserve.join(\".lock\"))? };", ["lanes_862"]),
    ("M27", "base64 at other alignments is not looked for", "redact.rs", "for offset in 0..3usize {", "for offset in 0..1usize {", ["canary_862"]),
]


def run(targets):
    command = ["cargo", "test", "--locked", "-p", "busfactory-rigyard-trust", "--no-fail-fast"]
    for target in targets:
        command += ["--test", target]
    done = subprocess.run(command, capture_output=True, text=True, cwd=ROOT)
    text = done.stdout + done.stderr
    failed = re.findall(r"^test (\S+) \.\.\. FAILED$", text, re.M)
    built = "could not compile" not in text
    return failed, built


def main():
    survivors = []
    for ident, description, name, old, new, targets in MUTATIONS:
        path = SRC / name
        original = path.read_text()
        if original.count(old) != 1:
            print(f"MUTATION|{ident}|NOT APPLIED|0|{name}", flush=True)
            sys.exit(2)
        path.write_text(original.replace(old, new))
        try:
            failed, built = run(targets)
        finally:
            path.write_text(original)
        verdict = "caught" if built and failed else ("did not build" if not built else "SURVIVED")
        print(f"MUTATION|{ident}|{verdict}|{len(failed)}|{description}|{','.join(failed)}", flush=True)
        if verdict != "caught":
            survivors.append(ident)
    caught = len(MUTATIONS) - len(survivors)
    print(f"MUTATION|summary|{caught} of {len(MUTATIONS)} caught|{','.join(survivors)}", flush=True)
    sys.exit(1 if survivors else 0)


main()
