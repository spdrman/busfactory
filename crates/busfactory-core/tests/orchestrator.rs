//! B2.1: the limits behind `model:orchestrator:runnable`, `@driver-<name>`, the `assign_driver`
//! schema, and how the executor hands runs to the spawner. Graph level: nothing here runs a
//! provider (tests/delegation.rs does).

mod common;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use busfactory_core::config::Config;
use busfactory_core::driver::discover::discover;
use busfactory_core::state::value::{as_i64, as_list, as_str, get};
use busfactory_core::*;
use busfactory_graph::Graph;
use busfactory_testkit::{xdg_temp, Xdg};
use common::*;

fn wired() -> (A, Rc<RefCell<Vec<Effect>>>) {
    let mut a = app();
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    a.effects = Effects::new(move |e| sink.borrow_mut().push(e));
    (a, log)
}

/// A delegate from the user (or from `parent`) with an id the test picked.
fn ask(a: &mut A, n: u128, parent: Option<ShiftId>, account: Option<&str>) -> ShiftId {
    let shift = rid(100 + n);
    a.step(Msg::Command(Command::AssignDriver {
        driver: "driver".parse().unwrap(),
        prompt: format!("task {n}"),
        background: true,
        isolation: Isolation::None,
        parent,
        shift: Some(shift),
        model: None,
        account: account.map(|x| AccountName(x.into())),
    }))
    .unwrap();
    shift
}

fn start_with(a: &mut A, shift: ShiftId, parent: Option<ShiftId>, account: &str) {
    a.step(Msg::ShiftStarted {
        shift,
        driver: "driver".parse().unwrap(),
        role: Role::Driver,
        parent,
        model: ModelId("m".into()),
        account: AccountName(account.into()),
    })
    .unwrap();
}

fn runnable(a: &A) -> Vec<String> {
    let v = a.graph.read_key("model:orchestrator:runnable").unwrap();
    as_list(v)
        .iter()
        .map(|r| as_str(get(r, "shift").unwrap()).unwrap().to_owned())
        .collect()
}

fn status(a: &A, shift: ShiftId) -> String {
    as_str(
        a.graph
            .read_key(&format!("model:shift:{shift}:status"))
            .unwrap(),
    )
    .unwrap()
    .to_owned()
}

fn count(a: &A, k: &str) -> i64 {
    let c = a.graph.read_key("model:orchestrator:counts").unwrap();
    as_i64(get(c, k).unwrap()).unwrap()
}

fn limits(f: impl FnOnce(&mut Limits)) -> Limits {
    let mut l = Limits::default();
    f(&mut l);
    l
}

fn spawns(log: &Rc<RefCell<Vec<Effect>>>) -> usize {
    log.borrow()
        .iter()
        .filter(|e| matches!(e, Effect::Spawn(_)))
        .count()
}

// ---- the five checks of `runnable` -------------------------------------------------------

#[test]
fn defaults_are_3_8_4_and_500() {
    let l = Limits::default();
    assert_eq!(
        (
            l.max_spawn_depth,
            l.max_concurrent_shifts,
            l.max_per_account,
            l.max_shifts_per_session
        ),
        (3, 8, 4, 500)
    );
    let a = app();
    let node = a.graph.read_key("model:limits").unwrap();
    let n = |k: &str| as_i64(get(node, k).unwrap()).unwrap();
    assert_eq!(
        (
            n("max_spawn_depth"),
            n("max_concurrent_shifts"),
            n("max_per_account"),
            n("max_shifts_per_session")
        ),
        (3, 8, 4, 500)
    );
}

#[test]
fn check_1_the_parent_has_to_be_alive() {
    let mut a = app();
    let parent = ask(&mut a, 1, None, None);
    let child = ask(&mut a, 2, Some(parent), None);
    assert_eq!(
        runnable(&a),
        [parent.to_string()],
        "the parent is only queued"
    );
    start_with(&mut a, parent, None, "acct");
    assert_eq!(runnable(&a), [child.to_string()], "the parent runs now");
}

#[test]
fn a_shift_whose_parent_ended_is_cancelled_and_never_listed() {
    let mut a = app();
    a.set_limits(&limits(|l| l.max_concurrent_shifts = 1))
        .unwrap();
    let parent = ask(&mut a, 1, None, None);
    start_with(&mut a, parent, None, "acct");
    // The only slot is taken, so the child waits in the queue ...
    let child = ask(&mut a, 2, Some(parent), None);
    let grandchild = ask(&mut a, 3, Some(child), None);
    assert!(runnable(&a).is_empty());
    assert_eq!(status(&a, child), "queued");
    // ... and the parent ends before it gets a slot.
    a.step(Msg::ShiftFinished {
        shift: parent,
        result: ShiftResult {
            shift_id: parent,
            driver: "driver".parse().unwrap(),
            status: ShiftStatus::Completed,
            turns: 1,
            usage: Default::default(),
            summary: String::new(),
            summary_file: None,
            duration: Default::default(),
            error: None,
            worktree: None,
            verified: false,
        },
    })
    .unwrap();
    assert_eq!(status(&a, child), "cancelled");
    assert_eq!(
        status(&a, grandchild),
        "cancelled",
        "and the queue below it"
    );
    assert!(runnable(&a).is_empty());

    // A delegate that names an ended parent is cancelled on arrival.
    let late = ask(&mut a, 4, Some(parent), None);
    assert_eq!(status(&a, late), "cancelled");
    assert!(runnable(&a).is_empty());
}

#[test]
fn cancelling_a_queued_parent_cancels_its_queued_children() {
    let mut a = app();
    let parent = ask(&mut a, 1, None, None);
    let child = ask(&mut a, 2, Some(parent), None);
    a.step(Msg::Command(Command::Cancel { shift: parent }))
        .unwrap();
    assert_eq!(status(&a, child), "cancelled");
    assert_eq!(count(&a, "failed"), 2);
}

#[test]
fn check_2_depth_is_limited_to_max_spawn_depth() {
    let mut a = app();
    start_with(&mut a, R(), None, "acct");
    let mut parent = R();
    let mut chain = vec![];
    for i in 1..=3u128 {
        let child = rid(10 + i);
        start_with(&mut a, child, Some(parent), "acct");
        chain.push(child);
        parent = child;
    }
    // chain[1] is at depth 2: a child of it is at depth 3, which is allowed ...
    let ok = ask(&mut a, 1, Some(chain[1]), None);
    assert_eq!(runnable(&a), [ok.to_string()]);
    // ... and a child of chain[2] (depth 3) would be at depth 4.
    let _too_deep = ask(&mut a, 2, Some(chain[2]), None);
    assert_eq!(runnable(&a), [ok.to_string()], "depth 4 is held back");
    // The same shift is fine when the limit is raised.
    a.set_limits(&limits(|l| l.max_spawn_depth = 4)).unwrap();
    assert_eq!(runnable(&a).len(), 2);
}

#[test]
fn check_3_concurrency_is_limited_to_max_concurrent_runs() {
    let mut a = app();
    a.set_limits(&limits(|l| l.max_concurrent_shifts = 3))
        .unwrap();
    start_with(&mut a, R(), None, "acct");
    let shifts: Vec<ShiftId> = (1..=4).map(|i| ask(&mut a, i, None, None)).collect();
    assert_eq!(runnable(&a).len(), 2, "one slot is the lead's");
    start_with(&mut a, shifts[0], None, "acct");
    assert_eq!(runnable(&a), [shifts[1].to_string()]);
    start_with(&mut a, shifts[1], None, "acct");
    assert!(runnable(&a).is_empty());
    assert_eq!(count(&a, "queued"), 2);
    assert_eq!(count(&a, "running"), 3);
}

#[test]
fn check_4_each_account_has_its_own_slots() {
    let mut a = app();
    let mut l = limits(|l| l.max_per_account = 2);
    l.per_account.insert("small".into(), 1);
    a.set_limits(&l).unwrap();
    let s1 = ask(&mut a, 1, None, Some("small"));
    let s2 = ask(&mut a, 2, None, Some("small"));
    let b1 = ask(&mut a, 3, None, Some("big"));
    let b2 = ask(&mut a, 4, None, Some("big"));
    let b3 = ask(&mut a, 5, None, Some("big"));
    // "small" has one slot (its own entry), "big" the default of two.
    let want: Vec<String> = [s1, b1, b2].iter().map(ToString::to_string).collect();
    assert_eq!(runnable(&a), want);
    start_with(&mut a, s1, None, "small");
    start_with(&mut a, b1, None, "big");
    start_with(&mut a, b2, None, "big");
    assert!(runnable(&a).is_empty(), "{s2} and {b3} wait for a slot");
    assert_eq!(status(&a, s2), "queued");
}

#[test]
fn check_5_the_session_total_is_limited() {
    // Queueing stops at the cap ...
    let mut a = app();
    a.set_limits(&limits(|l| l.max_shifts_per_session = 3))
        .unwrap();
    for i in 1..=4 {
        ask(&mut a, i, None, None);
    }
    assert_eq!(count(&a, "queued"), 3, "the fourth is not queued");

    // ... and `runnable` holds back what would be one shift too many (a snapshot taken under a
    // higher limit and resumed under a lower one).
    let mut a = app();
    let shifts: Vec<ShiftId> = (1..=3).map(|i| ask(&mut a, i, None, None)).collect();
    start_with(&mut a, shifts[0], None, "acct");
    a.set_limits(&limits(|l| l.max_shifts_per_session = 2))
        .unwrap();
    assert_eq!(runnable(&a), [shifts[1].to_string()]);
    a.set_limits(&limits(|l| l.max_shifts_per_session = 1))
        .unwrap();
    assert!(runnable(&a).is_empty());
}

#[test]
fn the_ninth_shift_stays_queued_and_runnable_excludes_it() {
    let (mut a, log) = wired();
    start_with(&mut a, R(), None, "acct");
    let kids: Vec<ShiftId> = (1..=8).map(|i| ask(&mut a, i, None, None)).collect();
    // The lead plus seven are the eight; the eighth child is the ninth shift.
    assert_eq!(spawns(&log), 7);
    for k in &kids[..7] {
        start_with(&mut a, *k, None, "acct");
    }
    assert_eq!(count(&a, "running"), 8);
    assert_eq!(status(&a, kids[7]), "queued");
    assert!(runnable(&a).is_empty());
    assert_eq!(spawns(&log), 7, "nothing more was handed to the spawner");
    assert_eq!(count(&a, "queued"), 1);

    // A slot frees up and the ninth goes.
    a.step(Msg::ShiftFinished {
        shift: kids[0],
        result: ShiftResult {
            shift_id: kids[0],
            driver: "driver".parse().unwrap(),
            status: ShiftStatus::Completed,
            turns: 1,
            usage: Default::default(),
            summary: String::new(),
            summary_file: None,
            duration: Default::default(),
            error: None,
            worktree: None,
            verified: false,
        },
    })
    .unwrap();
    assert_eq!(runnable(&a), [kids[7].to_string()]);
    assert_eq!(spawns(&log), 8);
}

#[test]
fn counts_has_running_queued_done_and_failed() {
    let mut a = app();
    let shifts: Vec<ShiftId> = (1..=5).map(|i| ask(&mut a, i, None, None)).collect();
    for r in &shifts[..4] {
        start_with(&mut a, *r, None, "acct");
    }
    let finish = |a: &mut A, shift: ShiftId, status| {
        a.step(Msg::ShiftFinished {
            shift,
            result: ShiftResult {
                shift_id: shift,
                driver: "driver".parse().unwrap(),
                status,
                turns: 1,
                usage: Default::default(),
                summary: String::new(),
                summary_file: None,
                duration: Default::default(),
                error: None,
                worktree: None,
                verified: false,
            },
        })
        .unwrap()
    };
    finish(&mut a, shifts[0], ShiftStatus::Completed);
    finish(&mut a, shifts[1], ShiftStatus::Partial);
    finish(&mut a, shifts[2], ShiftStatus::Failed);
    let got: Vec<i64> = ["running", "queued", "done", "failed"]
        .iter()
        .map(|k| count(&a, k))
        .collect();
    assert_eq!(got, [1, 1, 2, 1]);
}

// ---- limits from config and the environment ----------------------------------------------

#[test]
fn the_environment_overrides_depth_and_concurrency() {
    let cfg = Config::default();
    let none = |_: &str| None;
    assert_eq!(Limits::resolve(&cfg, none).unwrap(), Limits::default());

    let env = |k: &str| match k {
        "BUSFACTORY_MAX_SPAWN_DEPTH" => Some("1".to_owned()),
        "BUSFACTORY_MAX_CONCURRENT_SHIFTS" => Some("2".to_owned()),
        _ => None,
    };
    let l = Limits::resolve(&cfg, env).unwrap();
    assert_eq!((l.max_spawn_depth, l.max_concurrent_shifts), (1, 2));
    assert_eq!(l.max_shifts_per_session, 500, "the rest is untouched");

    let mut cfg = Config::default();
    cfg.limits.max_concurrent_shifts = 5;
    cfg.limits.max_spawn_depth = 2;
    let l = Limits::resolve(&cfg, none).unwrap();
    assert_eq!(
        (l.max_spawn_depth, l.max_concurrent_shifts),
        (2, 5),
        "config"
    );
    let l = Limits::resolve(&cfg, env).unwrap();
    assert_eq!(
        (l.max_spawn_depth, l.max_concurrent_shifts),
        (1, 2),
        "env over config"
    );

    let bad = |_: &str| Some("lots".to_owned());
    let e = Limits::resolve(&cfg, bad).unwrap_err();
    assert!(e.to_string().contains("BUSFACTORY_MAX_SPAWN_DEPTH"), "{e}");
    assert_eq!(e.exit_code(), 2);
}

#[test]
fn each_accounts_rate_limit_is_its_slot_count() {
    let mut cfg = Config::default();
    cfg.accounts.push(busfactory_core::config::Account {
        name: "work".into(),
        ..Default::default()
    });
    cfg.accounts[0].rate.max_concurrent = 2;
    let l = Limits::resolve(&cfg, |_| None).unwrap();
    assert_eq!(l.per_account, BTreeMap::from([("work".to_owned(), 2)]));
}

// ---- @driver-<name> -----------------------------------------------------------------------

#[test]
fn a_mention_is_the_name_and_the_rest() {
    let m = |t: &str| parse_mention(t).map(|(a, r)| (a.to_string(), r.to_owned()));
    assert_eq!(
        m("@driver-code-reviewer look at src/auth.rs"),
        Some(("code-reviewer".into(), "look at src/auth.rs".into()))
    );
    assert_eq!(
        m("  @driver-explore\n  find it"),
        Some(("explore".into(), "find it".into()))
    );
    assert_eq!(
        m("@driver-explore"),
        Some(("explore".into(), String::new()))
    );
    assert_eq!(m("please @driver-explore this"), None, "only at the start");
    assert_eq!(m("@driver-Bad name"), None, "not a valid name");
    assert_eq!(m("@driver- nothing"), None);
    assert_eq!(m("@explore this"), None);
}

#[test]
fn mentions_anywhere_are_one_delegate_each_and_one_at_the_start_still_takes_the_rest() {
    let m = |t: &str| -> Vec<(String, String)> {
        parse_mentions(t)
            .into_iter()
            .map(|(a, r)| (a.to_string(), r.to_owned()))
            .collect()
    };
    assert_eq!(
        m("@driver-explore find it"),
        [("explore".into(), "find it".into())]
    );
    assert!(
        m("please @driver-explore this").is_empty(),
        "one mention, not at the start, is no delegate"
    );
    let both = "Use @driver-docs, and @driver-review.";
    assert_eq!(
        m(both),
        [("docs".into(), both.into()), ("review".into(), both.into())]
    );
    assert_eq!(
        m("@driver-explore x @driver-explore y").len(),
        1,
        "the same name twice is one delegate"
    );
    assert!(m("@driver-Bad @driver-worse").is_empty());
    assert!(
        m("mail me@driver-explore.com and you@driver-plan.org").is_empty(),
        "inside a word is not a mention"
    );
}

#[test]
fn a_mention_in_a_prompt_is_a_forced_background_delegate_of_the_lead() {
    let mut a = app();
    a.step(Msg::SubmitPrompt {
        text: "hello".into(),
    })
    .unwrap();
    let lead = as_str(&as_list(a.graph.read_key("model:shifts:order").unwrap())[0].clone())
        .unwrap()
        .parse::<ShiftId>()
        .unwrap();
    start_with(&mut a, lead, None, "acct");
    a.step(Msg::SubmitPrompt {
        text: "@driver-explore find the parser".into(),
    })
    .unwrap();
    let order = as_list(a.graph.read_key("model:shifts:order").unwrap()).to_vec();
    assert_eq!(order.len(), 2);
    let child = as_str(&order[1]).unwrap();
    let meta = a
        .graph
        .read_key(&format!("model:shift:{child}:meta"))
        .unwrap();
    assert_eq!(as_str(get(meta, "driver").unwrap()), Some("explore"));
    assert_eq!(
        as_str(get(meta, "parent").unwrap()),
        Some(lead.to_string().as_str())
    );
    assert_eq!(
        get(meta, "background"),
        Some(&busfactory_graph::Value::Bool(true))
    );
    assert_eq!(
        as_str(get(meta, "prompt").unwrap()),
        Some("find the parser")
    );
    assert_eq!(
        runnable(&a),
        [child.to_owned()],
        "the lead is alive, so it can start"
    );
}

#[test]
fn two_mentions_in_a_prompt_start_two_delegates_of_the_lead() {
    let mut a = app();
    a.step(Msg::SubmitPrompt {
        text: "hello".into(),
    })
    .unwrap();
    let lead = as_str(&as_list(a.graph.read_key("model:shifts:order").unwrap())[0].clone())
        .unwrap()
        .parse::<ShiftId>()
        .unwrap();
    start_with(&mut a, lead, None, "acct");
    a.step(Msg::SubmitPrompt {
        text: "Use @driver-explore and @driver-plan on the parser".into(),
    })
    .unwrap();
    let order = as_list(a.graph.read_key("model:shifts:order").unwrap()).to_vec();
    assert_eq!(order.len(), 3, "the lead and one delegate per mention");
    let drivers: Vec<String> = order[1..]
        .iter()
        .map(|id| {
            let meta = a
                .graph
                .read_key(&format!("model:shift:{}:meta", as_str(id).unwrap()))
                .unwrap();
            assert_eq!(
                as_str(get(meta, "parent").unwrap()),
                Some(lead.to_string().as_str())
            );
            as_str(get(meta, "driver").unwrap()).unwrap().to_owned()
        })
        .collect();
    assert_eq!(drivers, ["explore", "plan"]);
}

// ---- the schema ---------------------------------------------------------------------------

fn defs_with_reviewer() -> (Xdg, Vec<DriverDef>) {
    let dir = xdg_temp();
    let drivers = dir.path().join(".busfactory/drivers");
    std::fs::create_dir_all(&drivers).unwrap();
    std::fs::write(
        drivers.join("code-reviewer.md"),
        "---\nname: code-reviewer\ndescription: Reviews a diff for bugs.\nrole: driver\n---\nReview it.\n",
    )
    .unwrap();
    let found = discover(None, dir.path(), None, &[], &[]).unwrap();
    let defs = found.drivers.values().cloned().collect();
    (dir, defs)
}

#[test]
fn the_delegate_tool_matches_01_section_4_1() {
    let (_dir, defs) = defs_with_reviewer();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let orch = Orchestrator::new(Limits::default(), tx);
    orch.set_roster(Roster::of(defs.iter()));
    let spec = Tool::spec(&AssignDriver::new(orch.clone()));

    assert_eq!(spec.name, "assign_driver");
    let s = &spec.schema;
    assert_eq!(s["required"], serde_json::json!(["driver", "prompt"]));
    let props = s["properties"].as_object().unwrap();
    let keys: Vec<&str> = props.keys().map(String::as_str).collect();
    for k in [
        "driver",
        "prompt",
        "background",
        "isolation",
        "model",
        "account",
    ] {
        assert!(keys.contains(&k), "{k}");
    }
    assert_eq!(props["background"]["default"], serde_json::json!(true));
    assert_eq!(
        props["isolation"]["enum"],
        serde_json::json!(["none", "worktree"])
    );
    let drivers: Vec<&str> = props["driver"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for a in ["explore", "plan", "general", "code-reviewer"] {
        assert!(drivers.contains(&a), "{a} in {drivers:?}");
    }
    assert!(!drivers.contains(&"lead"), "drivers only");
    assert!(!drivers.contains(&"instructor"), "drivers only");

    // The description carries the shared roster text: every non-built-in, none of the others.
    let roster = busfactory_core::driver::roster::text(defs.iter());
    assert!(roster.contains("- code-reviewer: Reviews a diff for bugs."));
    assert!(spec.description.contains(&roster));
    assert!(
        !roster.contains("- explore:"),
        "the shared roster text is still non-built-ins only"
    );
    // The built-in drivers show a one-line description too, not just a name (#390).
    assert!(
        spec.description
            .contains("- explore: Read-only codebase search"),
        "{}",
        spec.description
    );
    assert!(
        spec.description.contains("- plan: Read-only research"),
        "{}",
        spec.description
    );
}

// ---- the executor hands runs over ---------------------------------------------------------

#[test]
fn spawn_specs_carry_the_model_and_account_the_caller_asked_for() {
    let (mut a, log) = wired();
    a.step(Msg::Command(Command::AssignDriver {
        driver: "driver".parse().unwrap(),
        prompt: "p".into(),
        background: false,
        isolation: Isolation::Worktree,
        parent: None,
        shift: Some(rid(5)),
        model: Some("opus".into()),
        account: Some(AccountName("work".into())),
    }))
    .unwrap();
    let log = log.borrow();
    let Some(Effect::Spawn(spec)) = log.iter().find(|e| matches!(e, Effect::Spawn(_))) else {
        panic!("no spawn");
    };
    assert_eq!(spec.shift, rid(5), "the caller's id is kept");
    assert_eq!(spec.model.as_deref(), Some("opus"));
    assert_eq!(spec.account, Some(AccountName("work".into())));
    assert_eq!(spec.isolation, Isolation::Worktree);
}

#[test]
fn a_command_that_arrives_twice_queues_one_shift() {
    let mut a = app();
    let shift = ask(&mut a, 1, None, None);
    let again = ask(&mut a, 1, None, None);
    assert_eq!(shift, again);
    assert_eq!(count(&a, "queued"), 1);
}

#[test]
fn background_moves_a_shift_to_the_background_and_a_definition_can_force_it() {
    let mut a = app();
    a.step(Msg::DriversReloaded {
        defs: {
            let (_d, mut defs) = defs_with_reviewer();
            defs.iter_mut()
                .find(|d| d.name.as_str() == "code-reviewer")
                .unwrap()
                .background = true;
            defs
        },
        warnings: vec![],
    })
    .unwrap();
    let meta_bg = |a: &A, shift: ShiftId| {
        get(
            a.graph
                .read_key(&format!("model:shift:{shift}:meta"))
                .unwrap(),
            "background",
        )
        .cloned()
    };
    // The definition says background: true, the caller says false.
    let forced = rid(7);
    a.step(Msg::Command(Command::AssignDriver {
        driver: "code-reviewer".parse().unwrap(),
        prompt: "p".into(),
        background: false,
        isolation: Isolation::None,
        parent: None,
        shift: Some(forced),
        model: None,
        account: None,
    }))
    .unwrap();
    assert_eq!(
        meta_bg(&a, forced),
        Some(busfactory_graph::Value::Bool(true))
    );

    let fg = ask_fg(&mut a, 8);
    assert_eq!(meta_bg(&a, fg), Some(busfactory_graph::Value::Bool(false)));
    a.step(Msg::Command(Command::Background { shift: fg }))
        .unwrap();
    assert_eq!(meta_bg(&a, fg), Some(busfactory_graph::Value::Bool(true)));
}

fn ask_fg(a: &mut A, n: u128) -> ShiftId {
    let shift = rid(100 + n);
    a.step(Msg::Command(Command::AssignDriver {
        driver: "driver".parse().unwrap(),
        prompt: "p".into(),
        background: false,
        isolation: Isolation::None,
        parent: None,
        shift: Some(shift),
        model: None,
        account: None,
    }))
    .unwrap();
    shift
}

#[test]
fn no_spawn_effect_is_lost_when_the_executor_has_no_spawner() {
    // Without an orchestrator the sink still gets `Spawn`, once, as before.
    let (mut a, log) = wired();
    let shift = ask(&mut a, 1, None, None);
    a.step(Msg::Tick).unwrap();
    assert_eq!(spawns(&log), 1);
    start_with(&mut a, shift, None, "acct");
    assert_eq!(status(&a, shift), "starting");
}
