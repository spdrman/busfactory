use super::*;

fn register(passenger: &str) -> Value {
    json!({
        "id": passenger,
        "op": "depot_register",
        "passenger": passenger,
        "trip": "a1",
        "submitter": "claude-a",
        "profile": "rust",
        "argv": ["cargo", "test", "-p", "busfactory-control"],
        "workspace": "/work/app"
    })
}

#[test]
fn j551_a_register_reaches_the_session_as_its_own_ask_and_takes_the_controller_slot() {
    let (l, ep) = live("01JCJ5510000000000000000AA");
    let (mut s, mut r) = hello(&ep);
    let v = ask_line(&mut s, &mut r, register("passenger1"));
    assert_eq!(v["ok"], true, "{v}");
    assert!(
        wait_for(&l.seen, "DepotRegister"),
        "{:?}",
        l.seen.lock().unwrap()
    );
    assert!(
        wait_for(&l.seen, "controls raw"),
        "{:?}",
        l.seen.lock().unwrap()
    );
    let seen = l.seen.lock().unwrap().join("\n");
    for part in ["passenger1", "a1", "claude-a", "rust", "cargo", "/work/app"] {
        assert!(seen.contains(part), "{part} missing: {seen}");
    }
}

#[test]
fn j551_a_register_with_a_missing_field_is_refused_before_the_session_hears_of_it() {
    let (l, ep) = live("01JCJ5510000000000000000BB");
    let (mut s, mut r) = hello(&ep);
    for field in [
        "passenger",
        "trip",
        "submitter",
        "profile",
        "argv",
        "workspace",
    ] {
        let mut v = register("passenger1");
        v.as_object_mut().unwrap().remove(field);
        let answer = ask_line(&mut s, &mut r, v);
        assert_eq!(answer["ok"], false, "{field}: {answer}");
        assert!(
            answer["error"].as_str().unwrap().contains(field),
            "{answer}"
        );
    }
    let mut v = register("passenger1");
    v["argv"] = json!("cargo test");
    let answer = ask_line(&mut s, &mut r, v);
    assert_eq!(answer["ok"], false, "{answer}");
    let mut v = register("");
    v["job"] = json!("");
    let answer = ask_line(&mut s, &mut r, v);
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(!l
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|x| x.contains("DepotRegister")));
}

#[test]
fn j551_a_register_from_another_user_or_without_the_token_never_reaches_the_session() {
    let (l, ep) = live_with("01JCJ5510000000000000000CC", |ep| {
        ep.uid = ep.uid.wrapping_add(1)
    });
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let mut s = UnixStream::connect(ep.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = writeln!(
        s,
        "{}",
        json!({"hello": 1, "token": token.trim(), "client": "raw"})
    );
    let _ = writeln!(s, "{}", register("passenger1"));
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    assert!(!line.contains("\"ok\":true"), "{line}");

    let (l2, ep2) = live("01JCJ5510000000000000000DD");
    let (mut s, _) = raw_hello(&ep2.socket(), "not-the-token");
    let _ = writeln!(s, "{}", register("passenger1"));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        l.seen.lock().unwrap().is_empty(),
        "{:?}",
        l.seen.lock().unwrap()
    );
    assert!(
        l2.seen.lock().unwrap().is_empty(),
        "{:?}",
        l2.seen.lock().unwrap()
    );
}

#[test]
fn j551_a_second_client_cannot_register_while_another_controls() {
    let (l, ep) = live("01JCJ5510000000000000000EE");
    let (mut a, mut ar) = named_pair(&ep, "claude-a");
    let (mut b, mut br) = named_pair(&ep, "claude-b");
    let first = ask_line(&mut a, &mut ar, register("passenger1"));
    assert_eq!(first["ok"], true, "{first}");
    let second = ask_line(&mut b, &mut br, register("passenger2"));
    assert_eq!(second["ok"], false, "{second}");
    assert!(
        second["error"]
            .as_str()
            .unwrap()
            .contains("another client (claude-a) controls this session"),
        "{second}"
    );
    let seen = l.seen.lock().unwrap().join("\n");
    assert!(
        seen.contains("passenger1") && !seen.contains("passenger2"),
        "{seen}"
    );
}

fn named_pair(ep: &Endpoint, name: &str) -> (UnixStream, BufReader<UnixStream>) {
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
    (s, r)
}

#[test]
fn j551_registering_shares_the_changes_budget_with_send() {
    let (_l, ep) = live("01JCJ5510000000000000000FF");
    let (mut s, mut r) = hello(&ep);
    let mut refused = 0;
    for i in 0..CHANGES_PER_MINUTE + 3 {
        let v = if i % 2 == 0 {
            ask_line(&mut s, &mut r, register(&format!("job{i}")))
        } else {
            ask_line(&mut s, &mut r, json!({"id": i, "op": "send", "text": "go"}))
        };
        if v["ok"] == false {
            assert!(v["error"].as_str().unwrap().contains("rate limit"), "{v}");
            refused += 1;
        }
    }
    assert_eq!(refused, 3);
}

#[test]
fn j551_a_register_past_the_line_cap_is_refused_and_the_connection_closed() {
    let (l, ep) = live("01JCJ5510000000000000000GG");
    let (mut s, mut r) = hello(&ep);
    let mut v = register("passenger1");
    v["argv"] = json!(vec!["x".repeat(1024); 500]);
    let _ = writeln!(s, "{v}");
    let mut line = String::new();
    let _ = r.read_line(&mut line);
    assert!(
        line.contains("\"ok\":false") && line.contains("bytes"),
        "{line}"
    );
    assert!(wait_for(&l.seen, "disconnected raw"));
    assert!(!l.seen.lock().unwrap().iter().any(|x| x.starts_with("call")));
}

#[test]
fn j551_the_unknown_op_error_lists_depot_register() {
    let (_l, ep) = live("01JCJ5510000000000000000HH");
    let (mut s, mut r) = hello(&ep);
    let v = ask_line(&mut s, &mut r, json!({"id": 1, "op": "nope"}));
    assert!(
        v["error"].as_str().unwrap().contains("depot_register"),
        "{v}"
    );
}
