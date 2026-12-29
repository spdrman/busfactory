import subprocess
import sys

CRATE = "crates/busfactory-rigyard-offrig/"
DISPATCH = CRATE + "src/dispatch.rs"
WRAP = CRATE + "src/bin/rigyard-wrap.rs"

MUTATIONS = [
    ("M01", DISPATCH, "if !ledger.active()?.iter().any(|open| open == admitted) {", "if false {",
     "reservation is not checked against the ledger", ["unsupported_863", "reservation"]),
    ("M02", DISPATCH, ".is_some_and(|p| *p != rig)", ".is_some_and(|_| false)",
     "a pinned target that differs from the rig is ignored", ["unsupported_863", "alias_on_the_reserved_host"]),
    ("M03", DISPATCH, "if !on_reserved_host\n", "if false\n",
     "the rig need not be an alias of the reserved host", ["unsupported_863", "ledger_placed"]),
    ("M04", DISPATCH, "if job.placement.allow_fallback {", "if false {",
     "a job that allows fallback is dispatched", ["unsupported_863", "allows_fallback"]),
    ("M05", DISPATCH, "entry.redacted || credential_name(name) || ", "entry.redacted || ",
     "a credential named variable is forwarded", ["unsupported_863", "trust_policy_denies"]),
    ("M06", DISPATCH, "if !cwd.starts_with(&base) {", "if false {",
     "a working directory may leave the workspace through a link", ["unsupported_863", "outside_the_workspace"]),
    ("M07", DISPATCH, "if let Err(reason) = self.pin.verify(&self.offrig) {", "if let Err(reason) = Ok::<(), Unsupported>(()) {",
     "the adapter does not check the pin", ["pin_863", "extra_byte"]),
    ("M08", DISPATCH, "if !digest.eq_ignore_ascii_case(&self.sha256) {", "if false {",
     "the checksum is not compared", ["pin_863", "extra_byte"]),
    ("M09", WRAP, "if let Err(reason) = strict.pin.verify(Path::new(program)) {", "if let Err(reason) = Ok::<(), Unsupported>(()) {",
     "the wrapper does not check the pin again", ["pin_863", "checks_the_pin_again"]),
    ("M10", WRAP, "if named != [strict.rig.as_str()] || intended.ok().as_deref() != Some(strict.rig.as_str()) {", "if false {",
     "the wrapper does not compare the rig with the persisted intent", ["pin_863", "persisted_intent"]),
    ("M11", WRAP, ".env_clear()\n            .envs(clean_env());", ".envs(clean_env());",
     "the client inherits the environment of Rigyard", ["dispatch_863", "clean_environment"]),
    ("M12", DISPATCH, "if self.store.holds_reservation(attempt_id)? {", "if false {",
     "a quarantined or open attempt gives its reservation back", ["reservation_863"]),
    ("M13", DISPATCH, "if self.store.adopt(attempt_id).is_err() {", "if true {",
     "a second dispatcher or an orphan intent is an error, not a resume", ["restart_863", "two_dispatchers", "handle_row"]),
    ("M14", WRAP, ".current_dir(&strict.cwd)\n            .env_clear()", ".env_clear()",
     "the client starts in the directory of the wrapper", ["unsupported_863", "inside_the_workspace"]),
    ("M15", DISPATCH, 'env.push(("OFFRIG_NO_TELEMETRY".into(), "1".into()));', "",
     "telemetry is not switched off", ["dispatch_863", "clean_environment"]),
    ("M16", WRAP, "seen.cancel_requested = true;", "seen.cancel_requested = asked;",
     "a deadline stop is not read as a stop request", ["dispatch_863", "outlives_its_limit"]),
    ("M17", DISPATCH, '|| name.starts_with("OFFRIG_")', "",
     "a job may set an OFFRIG_ variable", ["unsupported_863", "adapter_owns"]),
    ("M18", DISPATCH, ".any(|word| !redactor.findings(word).is_empty())", ".any(|_| false)",
     "a secret in the command line is sent", ["unsupported_863", "command_line"]),
]


def run(test, filters):
    command = ["cargo", "test", "--locked", "-p", "busfactory-rigyard-offrig", "--test", test, "--", "--test-threads=4"] + filters
    done = subprocess.run(command, capture_output=True, text=True)
    text = done.stdout + done.stderr
    failed = 0
    ran = 0
    for line in text.splitlines():
        if line.startswith("test result:") and " failed" in line:
            ran += int(line.split(";")[0].split()[-2]) + int(line.split(";")[1].split()[0])
            failed += int(line.split(";")[1].split()[0])
    built = "could not compile" not in text
    return done.returncode, failed, built, ran


def main():
    subprocess.run(["cargo", "build", "--locked", "-p", "busfactory-rigyard-offrig", "--examples"], check=True)
    caught = 0
    total = 0
    for ident, path, old, new, what, selection in MUTATIONS:
        if selection is None:
            continue
        original = open(path).read()
        if original.count(old) != 1:
            print(f"MUTATION|{ident}|ANCHOR-NOT-FOUND|{original.count(old)}", flush=True)
            continue
        test, filters = selection[0], selection[1:]
        try:
            open(path, "w").write(original.replace(old, new))
            code, failed, built, ran = run(test, filters)
        finally:
            open(path, "w").write(original)
        result = "BUILD-ERROR" if not built else ("NO-TEST-RAN" if ran == 0 else ("CAUGHT" if code != 0 and failed > 0 else "SURVIVED"))
        total += 1
        caught += result == "CAUGHT"
        print(f"MUTATION|{ident}|{result}|failed={failed}|{what}", flush=True)
    print(f"MUTATION-TOTAL|{caught} of {total} caught", flush=True)
    sys.exit(0)


main()
