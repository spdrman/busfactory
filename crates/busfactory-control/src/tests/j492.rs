//! #492: a guard, not a reproduction (it passes without the fix): a client that asks and goes away is
//! reported to the session as call, then disconnect, in that order, and the same name connects
//! again at once, which is what the session's kept request relies on. The behaviour that was
//! broken lives in the session (busfactory-core and busfactory-tui j492 tests).

use super::*;

#[test]
fn j492_a_client_that_asks_and_leaves_can_come_back_under_the_same_name() {
    let (l, ep) = live("01JCJ4920000000000000000AA");
    let token = std::fs::read_to_string(ep.token_file()).unwrap();
    let mut first = UnixStream::connect(ep.socket()).unwrap();
    first
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let hello = json!({"hello": 1, "token": token.trim(), "client": "probe"});
    writeln!(first, "{hello}").unwrap();
    let mut reader = BufReader::new(first.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let asked = ask_line(&mut first, &mut reader, json!({"id": 1, "op": "status"}));
    assert_eq!(asked["ok"], true, "{asked}");
    drop(reader);
    drop(first);
    assert!(
        wait_for(&l.seen, "disconnected probe"),
        "{:?}",
        l.seen.lock().unwrap()
    );
    let mut second = UnixStream::connect(ep.socket()).unwrap();
    second
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    writeln!(second, "{hello}").unwrap();
    let mut line = String::new();
    BufReader::new(second.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(
        line.contains("true"),
        "the second hello is accepted: {line}"
    );
    for _ in 0..100 {
        if l.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|x| *x == "connected probe")
            .count()
            == 2
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let seen = l.seen.lock().unwrap().clone();
    let at = |what: &str| seen.iter().position(|x| x.starts_with(what));
    assert!(
        at("call probe") < at("disconnected probe"),
        "the call reached the session before the disconnect: {seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|x| *x == "connected probe").count(),
        2,
        "connected again under the same name: {seen:?}"
    );
}
