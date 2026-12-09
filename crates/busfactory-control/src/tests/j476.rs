//! #476 (J6): what the capability cache asks of the session. A read of the state is not the
//! session's work, so it does not use up the lines a minute, and an ask that only wants the state
//! gives up in seconds when the loop is busy instead of holding a tool call for half a minute.

use super::*;

#[test]
fn j476_capability_reads_do_not_use_up_the_lines_a_minute() {
    let (_l, ep) = live("01JCJ4760000000000000000AA");
    let (mut s, mut r) = hello(&ep);
    for i in 0..LINES_PER_MINUTE + 20 {
        let v = ask_line(&mut s, &mut r, json!({"id": i, "op": "capabilities"}));
        assert_eq!(v["ok"], true, "read {i}: {v}");
    }
    // The session's own work still has its whole budget.
    let v = ask_line(&mut s, &mut r, json!({"id": 999, "op": "status"}));
    assert_eq!(v["ok"], true, "{v}");
}

#[test]
fn j476_a_quick_ask_gives_up_in_seconds_when_the_loop_does_not_answer() {
    let (_run, dir) = sessions();
    let rt = runtime();
    let id = "01JCJ4760000000000000000BB";
    let mut ep = Endpoint::open(&dir, id, &info(id)).unwrap();
    // The loop takes the call and never answers it (an editor is open).
    let (tx, _held) = mpsc::channel(16);
    {
        let _in = rt.enter();
        ep.serve(tx, Redactor::new()).unwrap();
    }
    let link = Link::new(dir, None);
    let started = std::time::Instant::now();
    let why = link
        .call_quick("editor", json!({"op": "capabilities"}))
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "gave up after {:?}: {why}",
        started.elapsed()
    );
    drop(ep);
}
