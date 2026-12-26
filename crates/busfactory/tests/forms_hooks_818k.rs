#![cfg(unix)]
mod common;
use busfactory_testkit::xdg_temp;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const EL: &str = r#"{"elicitation":{"form":{}}}"#;
fn put(p: &Path, t: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, t).unwrap();
}
fn def(name: &str, extra: &str) -> String {
    format!("---\nname: {name}\ndescription: d\n{extra}---\nbody\n")
}
fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
fn verdict(r: &Value) -> &'static str {
    let s = r.to_string();
    if s.contains("changed since you approved") || s.contains("changed after the question") {
        "REFUSED-AS-CHANGED"
    } else if r["isError"] == true {
        "ERROR"
    } else if r.is_null() {
        "NO-FORM"
    } else if !r.is_object() {
        "RPC-ERROR"
    } else {
        "RAN"
    }
}
fn status(c: &mut McpClient, r: &Value) -> Value {
    let id = r["structuredContent"]["execution"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    if id.is_empty() {
        return Value::Null;
    }
    let t = Instant::now();
    let mut last = Value::Null;
    while t.elapsed() < Duration::from_secs(40) {
        last = c
            .call(
                "execution_status",
                json!({"execution": id, "wait_ms": 5000}),
            )
            .unwrap_or_else(|e| json!(e.message));
        let s = last["structuredContent"]["status"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        if !matches!(s.as_str(), "starting" | "running" | "") {
            break;
        }
    }
    last["structuredContent"].clone()
}
fn go(
    cmd: std::process::Command,
    home: &Path,
    p: Protocol,
    tool: &str,
    args: &Value,
    typed: &str,
    mut change: Box<dyn FnMut() + Send>,
) -> (String, Value, Value) {
    let mut c = McpClient::spawn(cmd, p, home);
    c.capabilities = serde_json::from_str(EL).unwrap();
    let n = typed.to_owned();
    let (form, r) = if p == Protocol::V2025_11_25 {
        c.initialize_legacy().unwrap();
        c.answer_elicitation = Some(Box::new(move |_| {
            change();
            json!({"action":"accept","content":{"name":n,"max_cost_usd":1}})
        }));
        let r = c
            .call(tool, args.clone())
            .unwrap_or_else(|e| json!(e.message));
        (
            c.elicitations
                .last()
                .map(|e| e["message"].as_str().unwrap_or("").to_owned())
                .unwrap_or("NO FORM".into()),
            r,
        )
    } else {
        let first = c
            .call(tool, args.clone())
            .unwrap_or_else(|e| json!(e.message));
        if first["requestState"].is_null() {
            return (
                format!("NO FORM {}", cut(&first.to_string(), 500)),
                Value::Null,
                Value::Null,
            );
        }
        change();
        let st = first["requestState"].clone();
        let r = c.request("tools/call", json!({"name":tool,"arguments":args,"requestState":st,"inputResponses":{"confirm":{"action":"accept","content":{"name":n,"max_cost_usd":1}}}})).unwrap_or_else(|e| json!(e.message));
        (
            first["inputRequests"]["confirm"]["params"]["message"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
            r,
        )
    };
    let s = status(&mut c, &r);
    (form, r, s)
}
fn plans(home: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(home.join(".local/state/busfactory/route-runs"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if e.path().join("plan.json").exists() {
            out.push(e.path());
        }
    }
    out
}

const TWO: &str = "description = \"d\"\n\n[[stop]]\nid = \"a\"\ndriver = \"explore\"\nprompt = \"look at {{input}}\"\n\n[[stop]]\nid = \"b\"\ndriver = \"explore\"\nprompt = \"build {{prev.summary}}\"\n\n[[connection]]\nfrom = \"a\"\nto = \"b\"\n\n[limits]\nmax_parallel = 1\n";
fn cut_off(h: &Path) -> (PathBuf, String) {
    put(&h.join("proj/.busfactory/routes/two.toml"), TWO);
    let flag = h.join("flag");
    put(&h.join(".config/busfactory/config.toml"), &format!("[hooks]\npre_tool_use = [{{ matcher = \"ls\", command = \"test -e {} || sleep 30\", timeout = 60 }}]\n", flag.display()));
    let mut c = common::command(h);
    c.args(["--json", "route", "run", "two", "the bug"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut k = c.spawn().unwrap();
    let t = Instant::now();
    while plans(h).is_empty() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(1500));
    k.kill().unwrap();
    k.wait().unwrap();
    put(&flag, "");
    let d = plans(h).pop().unwrap();
    let id = d.file_name().unwrap().to_str().unwrap().to_owned();
    (d, id)
}

#[test]
fn k1_forms_show_the_hooks_that_run() {
    let mut wrong = Vec::new();
    for p in Protocol::BOTH {
        for tool in ["driver_run", "route_run", "driver_eval", "journey_resume"] {
            for (cfgh, drvh) in [(false, false), (true, false), (false, true), (true, true)] {
                let home = xdg_temp();
                let h = home.path().to_owned();
                let b = h.join("proj/.busfactory");
                let d = def(
                    "explore",
                    &if drvh {
                        "hooks:\n  stop:\n    - command: touch DRIVERHOOK\n".to_owned()
                    } else {
                        String::new()
                    },
                );
                put(&b.join("drivers/explore.md"), &d);
                let (id, typed) = if tool == "journey_resume" {
                    (cut_off(&h).1, "two")
                } else {
                    (
                        String::new(),
                        if tool == "route_run" {
                            "ship"
                        } else {
                            "explore"
                        },
                    )
                };
                put(
                    &b.join("routes/ship.toml"),
                    "description = \"d\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"go\"\n",
                );
                put(
                    &b.join("evals/explore/a.toml"),
                    "prompt = \"map\"\ndone_when = \"true\"\n",
                );
                put(
                    &h.join(".config/busfactory/config.toml"),
                    &if cfgh {
                        format!("[hooks]\nstop = [{{ command = \"touch {}\" }}]\nsession_start = [{{ command = \"touch {}\" }}]\n", h.join("CONFIGHOOK").display(), h.join("SECONDHOOK").display())
                    } else {
                        "[ui]\n".to_owned()
                    },
                );
                let args = match tool {
                    "driver_run" => json!({"name":"explore","input":"x"}),
                    "route_run" => json!({"name":"ship","scope":"project","input":"x"}),
                    "driver_eval" => json!({"name":"explore"}),
                    _ => json!({"journey_id": id}),
                };
                let (form, r, _) = go(
                    mcp_command(
                        &h,
                        &[
                            "--allow",
                            if tool == "driver_eval" {
                                "driver-eval"
                            } else {
                                "run"
                            },
                        ],
                    ),
                    &h,
                    p,
                    tool,
                    &args,
                    typed,
                    Box::new(|| {}),
                );
                let cfg_line = form.contains("A hook of the config runs on \"stop\": \"touch ")
                    && form.contains("CONFIGHOOK")
                    && form.contains("SECONDHOOK");
                let drv_line = form.contains(if tool == "driver_eval" {
                    "A hook of the driver runs on \"stop\": \"touch DRIVERHOOK\""
                } else {
                    "A hook of it runs on \"stop\": \"touch DRIVERHOOK\""
                });
                let ok = form.starts_with("Confirm")
                    && cfg_line == cfgh
                    && drv_line == drvh
                    && (cfgh || !form.contains("hook of the config"))
                    && (drvh || !form.contains("DRIVERHOOK"))
                    && form.contains("the scripts a hook calls");
                if !ok {
                    wrong.push(format!("{p:?} {tool} {cfgh} {drvh}: {form}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
