use std::time::{Duration, Instant};

use busfactory_core::attach::{Attachments, Reported};

fn pulled(now: Instant) -> (Attachments, String) {
    let mut a = Attachments::new(true, true);
    let out = a
        .request_attach(
            "claude-code",
            None,
            &[],
            (None, None, None, None),
            &[],
            None,
            now,
        )
        .unwrap();
    let code = out["code"].as_str().unwrap().to_owned();
    a.accept(&code, now).unwrap();
    let token = a
        .dispatch(None, "review", "do it", Duration::from_secs(60), now)
        .unwrap();
    a.next_stop("claude-code", now).unwrap();
    (a, token)
}

fn usage(input: u64, output: u64, model: &str) -> Reported {
    Reported {
        input_tokens: Some(input),
        output_tokens: Some(output),
        model: Some(model.to_owned()),
    }
}

#[test]
fn tokens_and_model_reported_with_the_ack_show_as_reported_in_the_evidence() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    a.report_usage("claude-code", &token, &usage(1200, 340, "sonnet-x"), now)
        .unwrap();
    a.stop_ack("claude-code", &token, now).unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tokens"]["visibility"], "reported");
    assert_eq!(ev["tokens"]["input"], 1200);
    assert_eq!(ev["tokens"]["output"], 340);
    assert_eq!(ev["tokens"]["total"], 1540);
    assert_eq!(ev["model"]["visibility"], "reported");
    assert_eq!(ev["model"]["value"], "sonnet-x");
}

#[test]
fn usage_reported_with_the_result_replaces_what_the_ack_said() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    a.report_usage("claude-code", &token, &usage(10, 5, "m1"), now)
        .unwrap();
    a.report_usage("claude-code", &token, &usage(2000, 800, "m1"), now)
        .unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tokens"]["total"], 2800);
}

#[test]
fn nothing_reported_says_not_reported_and_never_a_zero() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    for key in ["tokens", "cost", "model", "tool_calls"] {
        assert_eq!(ev[key]["visibility"], "unavailable", "{key}");
        assert!(
            ev[key]["why"].as_str().unwrap().contains("not reported"),
            "{key}: {}",
            ev[key]
        );
        assert!(
            ev[key].get("total").is_none() && ev[key].get("count").is_none(),
            "{key}"
        );
    }
}

#[test]
fn only_one_side_reported_is_not_summed_into_a_total() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    let only_input = Reported {
        input_tokens: Some(50),
        output_tokens: None,
        model: None,
    };
    a.report_usage("claude-code", &token, &only_input, now)
        .unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tokens"]["visibility"], "reported");
    assert_eq!(ev["tokens"]["input"], 50);
    assert!(ev["tokens"]["output"].is_null());
    assert!(ev["tokens"]["total"].is_null());
    assert_eq!(ev["model"]["visibility"], "unavailable");
}

#[test]
fn tool_calls_are_counted_per_stop_and_listed_in_the_stop_row() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    a.tool_call("claude-code", &token, "Read", now).unwrap();
    a.tool_call("claude-code", &token, "Grep", now).unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tool_calls"]["count"], 2);
    let row = a.stops().iter().find(|s| s.token == token).unwrap().row();
    assert_eq!(row["tool_calls"], 2);
}

#[test]
fn a_stop_row_with_no_reports_says_not_reported() {
    let now = Instant::now();
    let (a, token) = pulled(now);
    let row = a.stops().iter().find(|s| s.token == token).unwrap().row();
    assert_eq!(row["tool_calls"], "not reported");
    assert_eq!(row["tokens"], "not reported");
}

#[test]
fn usage_from_someone_else_or_for_a_closed_stop_is_refused() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    assert!(a
        .report_usage("someone-else", &token, &usage(1, 1, "m"), now)
        .is_err());
    a.stop_result("claude-code", &token, "done", "ok", now)
        .unwrap();
    assert!(a
        .report_usage("claude-code", &token, &usage(1, 1, "m"), now)
        .is_err());
}

#[test]
fn a_result_that_sends_no_usage_keeps_what_the_ack_reported() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    a.report_usage("claude-code", &token, &usage(1200, 340, "sonnet-x"), now)
        .unwrap();
    a.stop_ack("claude-code", &token, now).unwrap();
    a.report_usage("claude-code", &token, &Reported::default(), now)
        .unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tokens"]["total"], 1540, "{ev}");
    assert_eq!(ev["model"]["value"], "sonnet-x", "{ev}");
}

#[test]
fn a_model_sent_with_the_ack_and_tokens_sent_with_the_result_are_both_kept() {
    let now = Instant::now();
    let (mut a, token) = pulled(now);
    let model_only = Reported {
        input_tokens: None,
        output_tokens: None,
        model: Some("sonnet-x".into()),
    };
    a.report_usage("claude-code", &token, &model_only, now)
        .unwrap();
    let tokens_only = Reported {
        input_tokens: Some(70),
        output_tokens: Some(30),
        model: None,
    };
    a.report_usage("claude-code", &token, &tokens_only, now)
        .unwrap();
    let ev = a
        .stop_result("claude-code", &token, "done", "ok", now)
        .unwrap()["evidence"]
        .clone();
    assert_eq!(ev["tokens"]["total"], 100, "{ev}");
    assert_eq!(ev["model"]["value"], "sonnet-x", "{ev}");
}
