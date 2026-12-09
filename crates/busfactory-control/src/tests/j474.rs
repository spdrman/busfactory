//! #474 (J5): what a second client is told when the session is taken, and how the keyboard ends
//! a connection from the session's side.

use super::*;

#[test]
fn j474_the_refusal_names_the_command_that_releases_the_controller() {
    let (_l, ep) = live("01JCJ4740000000000000000AA");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (_first, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(answer["ok"], true);
    let (_second, answer) = raw_hello(&ep.socket(), token.trim());
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("/attach revoke raw"), "{error}");
}

#[test]
fn j474_a_kick_closes_the_connection_and_frees_the_session() {
    let (l, ep) = live("01JCJ4740000000000000000BB");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let (mut first, mut reader) = hello(&ep);
    let before = ask_line(&mut first, &mut reader, json!({"op": "status"}));
    assert_eq!(before["ok"], true, "{before}");

    // Someone else's name is no business of this connection.
    let _ = ep.kick_handle().send("another".into());
    let still = ask_line(&mut first, &mut reader, json!({"op": "status"}));
    assert_eq!(still["ok"], true, "{still}");

    ep.kick_handle().send("raw".into()).unwrap();
    assert!(
        wait_for(&l.seen, "disconnected raw"),
        "{:?}",
        l.seen.lock().unwrap()
    );
    let mut line = String::new();
    let n = std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0);
    assert!(
        n == 0 || line.contains("released"),
        "the connection is closed: {line:?}"
    );
    let (_next, answer) = raw_hello(&ep.socket(), token.trim());
    assert_eq!(
        answer["ok"], true,
        "the session is free for the next client: {answer}"
    );
}
