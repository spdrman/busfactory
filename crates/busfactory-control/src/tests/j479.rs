//! #479 (J8): the control socket keeps every client that passes the uid and token checks, each on
//! its own connection. The controller slot is still one at a time (#274): the first call that needs
//! it takes it, and it is freed when that client leaves.

use super::*;

/// A connection that says hello as `name`, and the first line back.
fn named(ep: &Endpoint, name: &str) -> (UnixStream, BufReader<UnixStream>, Value) {
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let mut s = UnixStream::connect(ep.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(
        s,
        "{}",
        json!({"hello": 1, "token": token.trim(), "client": name})
    )
    .unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    (s, r, serde_json::from_str(&line).unwrap_or(Value::Null))
}

fn joined(ep: &Endpoint, name: &str) -> (UnixStream, BufReader<UnixStream>) {
    let (s, r, answer) = named(ep, name);
    assert_eq!(answer["ok"], true, "{name}: {answer}");
    (s, r)
}

#[test]
fn j479_two_clients_stay_connected_and_only_one_controls() {
    let (l, ep) = live("01JCJ4790000000000000000AA");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (mut b, mut br) = joined(&ep, "claude-b");
    let first = ask_line(
        &mut a,
        &mut ar,
        json!({"id": 1, "op": "send", "text": "go"}),
    );
    assert_eq!(first["ok"], true, "{first}");
    // The second one is still connected and may read, but it may not control.
    let second = ask_line(
        &mut b,
        &mut br,
        json!({"id": 2, "op": "send", "text": "me too"}),
    );
    assert_eq!(second["ok"], false, "{second}");
    let error = second["error"].as_str().unwrap();
    assert!(
        error.contains("another client (claude-a) controls this session"),
        "{error}"
    );
    assert!(error.contains("/attach revoke claude-a"), "{error}");
    let read = ask_line(&mut b, &mut br, json!({"id": 3, "op": "status"}));
    assert_eq!(read["ok"], true, "{read}");
    let again = ask_line(
        &mut a,
        &mut ar,
        json!({"id": 4, "op": "command", "line": "/help"}),
    );
    assert_eq!(
        again["ok"], true,
        "the controller keeps controlling: {again}"
    );
    let seen = l.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|x| x == "connected claude-a")
            && seen.iter().any(|x| x == "connected claude-b"),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|x| x.starts_with("disconnected")),
        "nobody was dropped: {seen:?}"
    );
    assert!(
        !seen.iter().any(|x| x.starts_with("call claude-b Send")),
        "the refused send never reached the session: {seen:?}"
    );
}

#[test]
fn j479_the_slot_is_taken_by_the_first_control_call_and_freed_when_that_client_leaves() {
    let (l, ep) = live("01JCJ4790000000000000000BB");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    // Each of these is the first control call of its kind, and takes the slot.
    for (i, op) in [
        json!({"op": "send", "text": "go"}),
        json!({"op": "command", "line": "/help"}),
        json!({"op": "cancel", "shift": "lead"}),
        json!({"op": "permission", "prompt": "1", "decision": "deny"}),
        json!({"op": "transcript"}),
        json!({"op": "capability", "client_token": "cl-x", "capability": "run", "on": true}),
        json!({"op": "tool", "action": "list"}),
        json!({"op": "present", "title": "t"}),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("taker-{i}");
        let (mut s, mut r) = joined(&ep, &name);
        let mut line = op.clone();
        line["id"] = json!(i);
        let got = ask_line(&mut s, &mut r, line);
        assert_eq!(got["ok"], true, "{name} {op}: {got}");
        // Now another client cannot control, whichever op it was.
        let (mut o, mut or) = joined(&ep, &format!("other-{i}"));
        let refused = ask_line(&mut o, &mut or, json!({"id": 1, "op": "send", "text": "x"}));
        assert_eq!(
            refused["ok"], false,
            "{op} did not take the slot: {refused}"
        );
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains(&format!("another client ({name})")),
            "{refused}"
        );
        drop((s, r, o, or));
        assert!(wait_for(&l.seen, &format!("disconnected other-{i}")));
        assert!(wait_for(&l.seen, &format!("disconnected {name}")));
    }
    // Leaving frees the slot: the other client's next control call works.
    let (mut c, mut cr) = joined(&ep, "claude-c");
    assert_eq!(
        ask_line(
            &mut c,
            &mut cr,
            json!({"id": 1, "op": "send", "text": "go"})
        )["ok"],
        true
    );
    drop((c, cr));
    assert!(wait_for(&l.seen, "disconnected claude-c"));
    let got = ask_line(
        &mut a,
        &mut ar,
        json!({"id": 9, "op": "send", "text": "now me"}),
    );
    assert_eq!(
        got["ok"], true,
        "the slot was freed when claude-c left: {got}"
    );
}

#[test]
fn j479_attach_and_capability_reads_never_take_the_slot() {
    let (_l, ep) = live("01JCJ4790000000000000000CC");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (mut b, mut br) = joined(&ep, "claude-b");
    for (i, op) in [
        json!({"op": "attach", "label": "a"}),
        json!({"op": "resume", "client_token": "cl-x"}),
        json!({"op": "next_stop"}),
        json!({"op": "stop_ack", "token": "st-1"}),
        json!({"op": "stop_tool_call", "token": "st-1", "name": "Read"}),
        json!({"op": "stop_result", "token": "st-1", "status": "done", "summary": "ok"}),
        json!({"op": "capabilities", "base": [], "tools": [], "depot": false}),
        json!({"op": "status"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut line = op.clone();
        line["id"] = json!(i);
        let got = ask_line(&mut a, &mut ar, line);
        assert_eq!(got["ok"], true, "{op}: {got}");
    }
    // None of them took the slot, so the other client controls.
    let got = ask_line(
        &mut b,
        &mut br,
        json!({"id": 1, "op": "send", "text": "go"}),
    );
    assert_eq!(
        got["ok"], true,
        "a client that only attached and read held the slot: {got}"
    );
    // And the first one is now the one that is refused when it tries to control.
    let refused = ask_line(
        &mut a,
        &mut ar,
        json!({"id": 2, "op": "send", "text": "go"}),
    );
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("another client (claude-b)"),
        "{refused}"
    );
}

#[test]
fn j479_a_second_connection_under_a_connected_name_is_refused() {
    let (l, ep) = live("01JCJ4790000000000000000DD");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (_s, _r, answer) = named(&ep, "claude-a");
    assert_eq!(answer["ok"], false, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(
        error.contains("claude-a") && error.contains("--client-name"),
        "the refusal names the flag: {error}"
    );
    assert!(error.contains("BUSFACTORY_CLIENT_NAME"), "{error}");
    // The first connection is untouched, and nothing reached the session for the refused one.
    assert_eq!(
        ask_line(&mut a, &mut ar, json!({"id": 1, "op": "status"}))["ok"],
        true
    );
    let seen = l.seen.lock().unwrap().clone();
    assert_eq!(
        seen.iter()
            .filter(|x| x.starts_with("connected claude-a"))
            .count(),
        1,
        "{seen:?}"
    );
    // A different name is fine, and the name is free again once its owner leaves.
    let (_b, _br) = joined(&ep, "claude-b");
    drop((a, ar));
    assert!(wait_for(&l.seen, "disconnected claude-a"));
    let (_again, _ar) = joined(&ep, "claude-a");
}

#[test]
fn j479_each_connection_has_its_own_line_limit() {
    let (_l, ep) = live("01JCJ4790000000000000000EE");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (mut b, mut br) = joined(&ep, "claude-b");
    let mut refused = 0;
    for i in 0..LINES_PER_MINUTE + 2 {
        let v = ask_line(&mut a, &mut ar, json!({"id": i, "op": "status"}));
        if v["ok"] == false {
            assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
            refused += 1;
        }
    }
    assert_eq!(refused, 2, "the first client used up its own lines");
    let v = ask_line(&mut b, &mut br, json!({"id": 1, "op": "status"}));
    assert_eq!(v["ok"], true, "the second client has lines of its own: {v}");
}

#[test]
fn j479_connections_are_capped() {
    let (_l, ep) = live("01JCJ4790000000000000000FF");
    let mut open = Vec::new();
    for i in 0..32 {
        open.push(joined(&ep, &format!("client-{i}")));
    }
    let (_s, _r, answer) = named(&ep, "one-too-many");
    assert_eq!(answer["ok"], false, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("32"), "{error}");
}

#[test]
fn j479_stop_results_do_not_use_up_the_controllers_changes() {
    let (_l, ep) = live("01JCJ4790000000000000000ZZ");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (mut b, mut br) = joined(&ep, "claude-b");
    for i in 0..CHANGES_PER_MINUTE {
        let v = ask_line(
            &mut a,
            &mut ar,
            json!({"id": i, "op": "stop_result", "token": "st-1", "status": "done", "summary": "ok"}),
        );
        assert_eq!(v["ok"], true, "{v}");
    }
    let v = ask_line(
        &mut b,
        &mut br,
        json!({"id": 1, "op": "send", "text": "go"}),
    );
    assert_eq!(
        v["ok"], true,
        "another client's stop results used up the changes of the one that controls: {v}"
    );
}

#[test]
fn j479_a_connections_own_stop_results_are_still_limited() {
    let (_l, ep) = live("01JCJ4790000000000000000YY");
    let (mut a, mut ar) = joined(&ep, "claude-a");
    let (mut b, mut br) = joined(&ep, "claude-b");
    for i in 0..CHANGES_PER_MINUTE {
        let v = ask_line(
            &mut a,
            &mut ar,
            json!({"id": i, "op": "stop_result", "token": "st-1", "status": "done", "summary": "ok"}),
        );
        assert_eq!(v["ok"], true, "{v}");
    }
    let v = ask_line(
        &mut a,
        &mut ar,
        json!({"id": 99, "op": "stop_result", "token": "st-1", "status": "done", "summary": "ok"}),
    );
    assert_eq!(v["ok"], false, "{v}");
    assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
    let v = ask_line(
        &mut b,
        &mut br,
        json!({"id": 1, "op": "stop_result", "token": "st-2", "status": "done", "summary": "ok"}),
    );
    assert_eq!(
        v["ok"], true,
        "the other connection has changes of its own: {v}"
    );
}
