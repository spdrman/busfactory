use super::*;

#[test]
fn j553_cancel_and_retry_are_not_ops_on_the_socket() {
    let (l, ep) = live("01JCJ5530000000000000000AA");
    let (mut s, mut r) = hello(&ep);
    for op in ["depot_cancel", "depot_retry"] {
        let v = ask_line(
            &mut s,
            &mut r,
            json!({"id": op, "op": op, "passenger": "passenger1"}),
        );
        assert_eq!(v["ok"], false, "{v}");
        assert!(v.to_string().contains("unknown op"), "{v}");
    }
    assert!(!l.seen.lock().unwrap().join("\n").contains("Depot"));
}
