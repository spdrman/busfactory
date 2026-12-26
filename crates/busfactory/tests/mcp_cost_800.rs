#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_testkit::{xdg_temp, Xdg};
use common::mcp_client::{McpClient, Protocol};
use common::{command, stderr};
use serde_json::{json, Value};

const PER_MESSAGE: f64 = 0.05;

fn answers(mut stream: TcpStream, posts: &AtomicUsize, hangs_at: usize) {
    let mut asked = Vec::new();
    let mut part = [0u8; 16 * 1024];
    loop {
        let head = asked.windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(head) = head {
            let text = String::from_utf8_lossy(&asked[..head]).to_lowercase();
            let length = text
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "));
            let length: usize = length.map_or(0, |n| n.trim().parse().unwrap());
            if asked.len() >= head + 4 + length {
                break;
            }
        }
        match stream.read(&mut part) {
            Ok(n) if n > 0 => asked.extend_from_slice(&part[..n]),
            _ => return,
        }
    }
    let (kind, body) = if asked.starts_with(b"GET ") {
        (
            "application/json",
            json!({ "object": "list", "data": [] }).to_string(),
        )
    } else {
        let n = posts.fetch_add(1, Ordering::SeqCst) + 1;
        if n == hangs_at {
            std::thread::sleep(Duration::from_secs(600));
        }
        let call = json!({ "name": "read", "arguments": "{\"path\":\"README.md\"}" });
        let call =
            json!([{ "index": 0, "id": format!("c{n}"), "type": "function", "function": call }]);
        let chunk = |choices: Value, usage: Value| {
            let all = json!({ "id": "x", "object": "chat.completion.chunk", "model": "m1", "choices": choices, "usage": usage });
            format!("data: {all}\n\n")
        };
        let part = |delta: Value, ends: Value| json!([{ "index": 0, "delta": delta, "finish_reason": ends }]);
        let body = chunk(
            part(
                json!({ "role": "assistant", "tool_calls": call }),
                Value::Null,
            ),
            Value::Null,
        ) + &chunk(part(json!({}), json!("tool_calls")), Value::Null)
            + &chunk(
                json!([]),
                json!({ "prompt_tokens": 0, "completion_tokens": 100_000, "total_tokens": 100_000 }),
            )
            + "data: [DONE]\n\n";
        ("text/event-stream", body)
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
}

fn home(hangs_at: usize) -> (Xdg, Arc<AtomicUsize>) {
    let home = xdg_temp();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let posts = Arc::new(AtomicUsize::new(0));
    let seen = posts.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || answers(stream, &seen, hangs_at));
        }
    });
    let put = |file: &str, text: String| {
        let file = home.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    put(
        ".config/busfactory/config.toml",
        format!(
            "[defaults]\nmodel = \"m1\"\n\n[[account]]\nname = \"local\"\nprovider = \"openai-compatible\"\nbase_url = \"http://{at}/v1\"\nauth = {{ none = true }}\n"
        ),
    );
    let price = json!({ "input_per_mtok": 0.0, "output_per_mtok": PER_MESSAGE * 10.0, "cache_read_per_mtok": null, "cache_write_per_mtok": null });
    let model = json!({ "id": "m1", "context_window": 100_000_000, "max_output": 200_000, "family": "x", "deprecated": false, "price": price });
    put(
        ".config/busfactory/providers/openai-compatible/models.json",
        json!({ "models": [model] }).to_string(),
    );
    put("proj/README.md", "read me".to_owned());
    put(
        "proj/.busfactory/drivers/rich.md",
        "---\nname: rich\ndescription: d\ntools: read\nmax_cost_usd: 9\n---\nlook\n".to_owned(),
    );
    let stop =
        |id: &str| format!("[[stop]]\nid = \"{id}\"\ndriver = \"rich\"\nprompt = \"look\"\n");
    put(
        "proj/.busfactory/routes/chain.toml",
        format!("description = \"d\"\n\n{}\n{}", stop("a"), stop("b")),
    );
    (home, posts)
}

fn client(home: &Path, flags: &[&str], cost: Value) -> McpClient {
    let mut server = command(home);
    server.args(["mcp", "--allow", "run"]).args(flags);
    server.env(
        "PATH",
        format!("{}:/usr/bin:/bin", home.join("bin").display()),
    );
    let mut client = McpClient::spawn(server, Protocol::V2025_11_25, home);
    client.capabilities = json!({ "elicitation": { "form": {} } });
    client.answer_elicitation = Some(Box::new(move |form| {
        let title = form["requestedSchema"]["properties"]["name"]["title"].as_str();
        let name = if title == Some("Driver name") {
            "rich"
        } else {
            "chain"
        };
        let mut content = json!({ "name": name });
        if !cost.is_null() {
            content["max_cost_usd"] = cost.clone();
        }
        json!({ "action": "accept", "content": content })
    }));
    client.initialize_legacy().unwrap();
    client
}

fn calls() -> [(&'static str, Value); 2] {
    let route = json!({ "name": "chain", "scope": "project", "input": "x" });
    let driver = json!({ "name": "rich", "input": "x" });
    [("route_run", route), ("driver_run", driver)]
}

fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(began.elapsed() < Duration::from_secs(60), "never: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn over(client: &mut McpClient, started: &Value) -> Value {
    let about = json!({ "execution": started["structuredContent"]["execution"] });
    until("the run is over", || {
        let status = client.call("execution_status", about.clone()).unwrap();
        let status = status["structuredContent"].clone();
        (!status["exit_code"].is_null()).then_some(status)
    })
}

#[test]
fn issue_800_the_limit_typed_in_the_mcp_form_ends_a_headless_run_and_all_its_drivers() {
    for (tool, args) in calls() {
        let (home, posts) = home(usize::MAX);
        let mut client = client(home.path(), &["--max-cost-usd", "1"], json!(0.12));
        let started = client.call(tool, args).unwrap();
        let ended = over(&mut client, &started);
        assert_ne!(ended["exit_code"], 0, "{tool}: {ended}");
        let sent = posts.load(Ordering::SeqCst);
        let cost = ended["usage"]["cost_usd"].as_f64().unwrap();
        assert!(
            (cost - sent as f64 * PER_MESSAGE).abs() < 1e-9,
            "{tool} {sent}: {ended}"
        );
        assert!(cost > 0.12, "{tool}: {ended}");
        assert!(cost < 0.12 + 2.0 * PER_MESSAGE, "{tool}: {ended}");
        assert_eq!(
            started["structuredContent"]["max_cost_usd"], 0.12,
            "{tool}: {started}"
        );
    }
}

#[test]
fn issue_800_a_cost_the_form_does_not_allow_starts_nothing() {
    let (home, posts) = home(usize::MAX);
    for cost in [
        json!(0),
        json!(-1),
        json!("0.5"),
        json!("a lot"),
        json!(1.01),
        Value::Null,
    ] {
        let mut client = client(home.path(), &["--max-cost-usd", "1"], cost.clone());
        for (tool, args) in calls() {
            let said = client.call(tool, args).unwrap();
            assert_eq!(said["isError"], true, "{tool} {cost}: {said}");
            let why = "missing or not between 0 and 1 USD, so nothing was started";
            assert!(said.to_string().contains(why), "{tool} {cost}: {said}");
        }
    }
    assert_eq!(posts.load(Ordering::SeqCst), 0);
}

#[test]
fn issue_800_the_form_offers_no_more_than_the_limit_of_the_config() {
    let (home, _) = home(usize::MAX);
    let settings = home.path().join("proj/.busfactory/settings.toml");
    std::fs::write(settings, "[limits]\nmax_cost_usd = 0.08\n").unwrap();
    let mut client = client(home.path(), &["--max-cost-usd", "1"], json!(0.5));
    let [(tool, args), _] = calls();
    let said = client.call(tool, args).unwrap();
    assert!(
        said.to_string().contains("between 0 and 0.08 USD"),
        "{said}"
    );
    let form = &client.elicitations[0]["requestedSchema"]["properties"]["max_cost_usd"];
    assert_eq!(form["maximum"], 0.08, "{form}");
}

fn killed_at_the_third_message(home: &Path, posts: &AtomicUsize) -> String {
    let mut going = command(home);
    going.args(["route", "run", "chain", "x"]);
    going.env("BUSFACTORY_MAX_COST_USD", "0.12");
    let mut going = going.spawn().unwrap();
    until("it works", || {
        (posts.load(Ordering::SeqCst) == 3).then_some(())
    });
    going.kill().unwrap();
    going.wait().unwrap();
    let runs = home.join(".local/state/busfactory/route-runs");
    let id = std::fs::read_dir(runs).unwrap().flatten().next().unwrap();
    id.file_name().into_string().unwrap()
}

#[test]
fn issue_800_the_form_of_a_resume_says_that_earlier_spending_does_not_count() {
    let (home, posts) = home(3);
    let id = killed_at_the_third_message(home.path(), &posts);
    let mut client = client(home.path(), &["--max-cost-usd", "1"], json!(0.5));
    client
        .call("journey_resume", json!({ "journey_id": id }))
        .unwrap();
    let form = &client.elicitations[0]["requestedSchema"]["properties"]["max_cost_usd"];
    assert_eq!(
        form["description"],
        "Stops once the cost it knows of reaches this. Each working shift or CLI can go over by one message. What was spent before the resume doesn't count for it. 1 USD is the highest limit you can give."
    );
}

#[test]
fn issue_800_a_headless_journey_keeps_its_limit_over_a_kill() {
    let (home, posts) = home(3);
    let id = killed_at_the_third_message(home.path(), &posts);
    let out = command(home.path())
        .args(["route", "resume", &id, "--not-applied", "a"])
        .env("BUSFACTORY_MAX_COST_USD", "9")
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0), "{}", stderr(&out));
    let sent = posts.load(Ordering::SeqCst);
    assert!((4..=5).contains(&sent), "{sent} messages: {}", stderr(&out));
}

#[test]
fn issue_800_nothing_is_left_of_the_servers_cap_after_it_was_spent() {
    let (home, _) = home(usize::MAX);
    let mut client = client(home.path(), &["--max-cost-usd", "0.1"], json!(0.1));
    let [(route, args), (driver, name)] = calls();
    let started = client.call(route, args).unwrap();
    over(&mut client, &started);
    let next = client.call(driver, name).unwrap();
    assert!(next.to_string().contains("the cost cap is spent"), "{next}");
}

fn stop(id: &str, runtime: &str) -> String {
    format!("[[stop]]\nid = \"{id}\"\ndriver = \"explore\"\nruntime = \"{runtime}\"\nprompt = \"look\"\n\n")
}

fn chain(home: &Path, stops: &[(&str, &str)]) {
    let stops: String = stops
        .iter()
        .map(|(id, runtime)| stop(id, runtime))
        .collect();
    let file = home.join("proj/.busfactory/routes/chain.toml");
    std::fs::write(file, format!("description = \"d\"\n\n{stops}")).unwrap();
}

#[test]
fn issue_800_the_form_says_what_the_number_can_stop_in_this_route() {
    let (home, _) = home(usize::MAX);
    let first = "Stops once the cost it knows of reaches this. Each working shift or CLI can go over by one message.";
    let whole = "Headless Claude Code stops (b) can go over by the whole stop.";
    let silent = "Codex and Gemini stops (c, d) report no cost, so this can't stop them.";
    let most = "1 USD is the highest limit you can give.";
    let [(route, args), (driver, rich)] = calls();
    let mut client = client(home.path(), &["--max-cost-usd", "1"], json!(5));
    let mut asked = |tool: &str, args: &Value| {
        client.call(tool, args.clone()).unwrap();
        let form = client.elicitations.last().unwrap();
        let about = &form["requestedSchema"]["properties"]["max_cost_usd"]["description"];
        about.as_str().unwrap().to_owned()
    };
    let (own, claude) = (("a", "busfactory"), ("b", "cli.claude"));
    let (codex, gemini) = (("c", "cli.codex"), ("d", "cli.gemini"));
    for (stops, says) in [
        (vec![own], format!("{first} {most}")),
        (vec![own, claude], format!("{first} {whole} {most}")),
        (vec![claude, codex, gemini], format!("{first} {whole} {silent} {most}")),
        (vec![codex, gemini], format!("This number can't stop anything in this route: Codex and Gemini stops (c, d) report no cost. What does hold: each try of a stop ends after 30 minutes at most. {most}")),
    ] {
        chain(home.path(), &stops);
        assert_eq!(asked(route, &args), says);
    }
    assert_eq!(asked(driver, &rich), format!("{first} {most}"));
    let any = "Headless Claude Code stops can go over by the whole stop. Codex and Gemini stops report no cost, so this can't stop them.";
    let general = json!({ "name": "general", "input": "x" });
    assert_eq!(asked(driver, &general), format!("{first} {any} {most}"));
    chain(home.path(), &[("a", "nothing")]);
    assert_eq!(asked(route, &args), format!("{first} {any} {most}"));
}

fn claude_that_costs(home: &Path, usd: f64) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let open = || std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&bin, open()).unwrap();
    let recorded = repo.join("fixtures/claude-code/spike-281");
    for (from, to) in [
        ("01-version.txt", "version.txt"),
        ("02-help.txt", "help.txt"),
    ] {
        std::fs::copy(recorded.join(from), bin.join(to)).unwrap();
    }
    let package = repo.join("examples/extensions/reference-cli");
    let stream = std::fs::read_to_string(package.join("fixtures/basic.jsonl")).unwrap();
    let paid = stream.lines().map(|line| {
        let mut line: Value = serde_json::from_str(line).unwrap();
        if line["type"] == "result" {
            line["total_cost_usd"] = json!(usd);
        }
        format!("{line}\n")
    });
    std::fs::write(bin.join("stream.jsonl"), paid.collect::<String>()).unwrap();
    let script = format!(
        "#!/bin/sh\nD='{}'\ncase \"$1\" in --version) cat \"$D/version.txt\"; exit 0;; --help) cat \"$D/help.txt\"; exit 0;; esac\ncat > /dev/null\necho started >> \"$D/started\"\ncat \"$D/stream.jsonl\"\n",
        bin.display()
    );
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(bin.join("claude"), open()).unwrap();
    let registry = home.join("registry").display().to_string();
    let package = package.display().to_string();
    for args in [
        ["publish", &package],
        ["install", "org.devshell.busfactory.reference-cli"],
    ] {
        let mut install = command(home);
        install
            .args(["extensions", "--registry", &registry])
            .args(args);
        let out = install.output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn issue_800_headless_claude_stops_count_and_none_starts_over_the_limit() {
    let (home, _) = home(usize::MAX);
    claude_that_costs(home.path(), 0.42);
    let stops = ["a", "b", "c", "d"].map(|id| (id, "cli.claude"));
    chain(home.path(), &stops);
    let mut client = client(home.path(), &["--max-cost-usd", "1"], json!(0.5));
    let [(tool, args), _] = calls();
    let started = client.call(tool, args).unwrap();
    let ended = over(&mut client, &started);
    let began = std::fs::read_to_string(home.path().join("bin/started")).unwrap();
    assert_eq!(began.lines().count(), 2, "{ended}");
    assert_ne!(ended["exit_code"], 0, "{ended}");
    let cost = ended["usage"]["cost_usd"].as_f64().unwrap();
    assert!((0.84..0.95).contains(&cost), "{ended}");
}
