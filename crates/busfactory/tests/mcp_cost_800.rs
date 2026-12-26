#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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

#[test]
fn issue_800_a_headless_journey_keeps_its_limit_over_a_kill() {
    let (home, posts) = home(3);
    let mut going = command(home.path());
    going.args(["route", "run", "chain", "x"]);
    going.env("BUSFACTORY_MAX_COST_USD", "0.12");
    let mut going = going.spawn().unwrap();
    until("it works", || {
        (posts.load(Ordering::SeqCst) == 3).then_some(())
    });
    going.kill().unwrap();
    going.wait().unwrap();
    let runs = home.path().join(".local/state/busfactory/route-runs");
    let id = std::fs::read_dir(runs).unwrap().flatten().next().unwrap();
    let id = id.file_name().into_string().unwrap();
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
