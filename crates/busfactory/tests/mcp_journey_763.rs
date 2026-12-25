mod common;

use std::path::Path;
use std::process::Command;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_control::{private_dir, runtime_dir, Endpoint};
use busfactory_core::attach::Attachments;
use busfactory_core::config::Hooks;
use busfactory_core::remote::Remote;
use busfactory_core::state::value::{as_str, get};
use busfactory_core::{App, HookRunner, Limits, Orchestrator, Redactor};
use busfactory_graph::mini::MiniGraph;
use busfactory_testkit::{tui::NOW, xdg_temp};
use busfactory_tui::ui::Ui;
use busfactory_tui::Theme;
use common::mcp_client::{mcp_command, McpClient, Protocol};
use serde_json::{json, Value};
use tokio::sync::mpsc;

const ROUTE: &str = "description = \"Two attached stops\"\n\n\
    [[stop]]\nid = \"one\"\ndriver = \"explore\"\nruntime = \"attached\"\nprompt = \"One {{input}}\"\n\n\
    [[stop]]\nid = \"two\"\ndriver = \"explore\"\nruntime = \"attached\"\nprompt = \"Two {{prev.summary}}\"\n";

struct Loop {
    log: Arc<Mutex<Vec<String>>>,
    keyboard: std_mpsc::Sender<String>,
    notes: Arc<Mutex<Vec<Result<String, String>>>>,
    journey: Arc<Mutex<Option<String>>>,
    _stop: std_mpsc::Sender<()>,
}

fn short_run() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ab")
        .tempdir_in("/tmp")
        .unwrap()
}

fn start(run: &Path, id: &str) -> (Endpoint, Loop) {
    let dir = runtime_dir(Some(run.as_os_str()), run, run);
    private_dir(&dir).unwrap();
    let info = json!({"id": id, "cwd": "~/app", "lead": "lead", "model": "sonnet", "started": "2026-11-15T10:00:00Z"});
    let mut ep = Endpoint::open(&dir, id, &info).unwrap();
    let (tx, mut rx) = mpsc::channel::<Remote>(16);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    {
        let _in = rt.enter();
        ep.serve(tx, Redactor::new()).unwrap();
    }
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let notes: Arc<Mutex<Vec<Result<String, String>>>> = Arc::default();
    let journey: Arc<Mutex<Option<String>>> = Arc::default();
    let (keyboard, typed) = std_mpsc::channel::<String>();
    let (stop, stopped) = std_mpsc::channel::<()>();
    let (log2, notes2, journey2) = (log.clone(), notes.clone(), journey.clone());
    std::thread::spawn(move || {
        let mut app = App::new(MiniGraph::new(), || NOW);
        let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
        app.keys.extend(keys);
        let mut ui = Ui::new(Theme::recording());
        ui.attach = Attachments::new(true, true);
        let project = tempfile::tempdir().unwrap();
        let routes = project.path().join(".busfactory/routes");
        std::fs::create_dir_all(&routes).unwrap();
        std::fs::write(routes.join("xl.toml"), ROUTE).unwrap();
        let (events, held) = mpsc::channel(64);
        std::mem::forget(held);
        let hooks = Arc::new(HookRunner::new(
            &Hooks::default(),
            vec![],
            project.path().to_path_buf(),
            "s".into(),
            None,
            None,
        ));
        let tool = Arc::new(busfactory_core::tools::RunRoute::new(
            Orchestrator::new(Limits::default(), events),
            hooks,
            vec![routes],
            None,
            None,
            None,
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        let id = rt.block_on(async { tool.run_without_lead("xl", "go", &cancel).to_string() });
        *journey2.lock().unwrap() = Some(id);
        ui.leadless = Some((tool, cancel));
        let mut stop = |app: &mut App<MiniGraph>, m| app.step(m);
        rt.block_on(async {
            while stopped.try_recv().is_err() {
                tokio::select! {
                    Some(event) = rx.recv() => {
                        busfactory_tui::remote::handle(&mut app, &mut ui, event, false, &mut stop).unwrap();
                    }
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
                while let Ok(line) = typed.try_recv() {
                    let out = busfactory_tui::remote::keyboard(&line, &mut app, &mut ui, Instant::now(), &mut stop);
                    notes2.lock().unwrap().push(out.expect("an /attach line"));
                }
                *log2.lock().unwrap() = app
                    .store
                    .log_rows(200)
                    .iter()
                    .filter_map(|r| get(r, "text").and_then(as_str).map(str::to_owned))
                    .collect();
            }
        });
    });
    (
        ep,
        Loop {
            log,
            keyboard,
            notes,
            journey,
            _stop: stop,
        },
    )
}

fn driver(home: &Path, run: &Path, p: Protocol) -> McpClient {
    let mut cmd: Command = mcp_command(
        home,
        &[
            "--allow",
            "attach",
            "--allow",
            "attach-run",
            "--confirm",
            "never",
        ],
    );
    cmd.env("XDG_RUNTIME_DIR", run);
    let mut c = McpClient::spawn(cmd, p, home);
    if p == Protocol::V2025_11_25 {
        c.initialize_legacy().expect("initialize");
    }
    c
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..300 {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("never saw {what}");
}

fn screen_code(l: &Loop) -> String {
    wait_for("a code on screen", || {
        l.log.lock().unwrap().iter().any(|t| t.contains("code "))
    });
    let log = l.log.lock().unwrap().join("\n");
    let at = log.rfind("code ").unwrap() + 5;
    log[at..at + 4].to_owned()
}

fn typed(l: &Loop, line: &str) -> Result<String, String> {
    let before = l.notes.lock().unwrap().len();
    l.keyboard.send(line.into()).unwrap();
    wait_for(line, || l.notes.lock().unwrap().len() > before);
    l.notes.lock().unwrap()[before].clone()
}

#[test]
fn the_journey_id_the_session_writes_is_the_one_the_client_reads_and_sends_back() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let run = short_run();
        let (_ep, l) = start(run.path(), "01JCJRN0000000000000000000");
        let mut c = driver(home.path(), run.path(), p);
        let attached = c
            .call("busfactory_attach", json!({"label": "reviewer"}))
            .expect("busfactory_attach");
        assert_ne!(attached["isError"], true, "{p:?}: {attached}");
        let code = screen_code(&l);
        typed(&l, &format!("/attach accept {code}")).unwrap();
        wait_for("the journey", || l.journey.lock().unwrap().is_some());
        let id = l.journey.lock().unwrap().clone().unwrap();

        let all = c
            .call("attached_journey_status", json!({}))
            .expect("attached_journey_status");
        assert_ne!(all["isError"], true, "{p:?}: {all}");
        let rows = all["structuredContent"]["journeys"]
            .as_array()
            .expect("journeys");
        assert_eq!(rows.len(), 1, "{all}");
        assert_eq!(rows[0]["journey"], id.as_str(), "{all}");
        assert_eq!(rows[0]["route"], "xl", "{all}");

        let one = c
            .call("attached_journey_status", json!({"journey": id}))
            .expect("attached_journey_status");
        assert_ne!(one["isError"], true, "{p:?}: {one}");
        assert_eq!(
            one["structuredContent"]["journeys"][0]["journey"],
            id.as_str(),
            "{one}"
        );

        let missing = c
            .call(
                "attached_journey_status",
                json!({"journey": "no-such-journey"}),
            )
            .expect("an isError");
        assert_eq!(missing["isError"], true, "{missing}");

        let cancelled: Value = c
            .call("attached_journey_cancel", json!({"journey": id}))
            .expect("attached_journey_cancel");
        assert_eq!(cancelled["isError"], true, "{p:?}: {cancelled}");
        assert!(cancelled.to_string().contains(&id), "{cancelled}");

        let (done, _) = c.finish();
        assert!(done.status.success(), "{p:?}: {}", done.stderr);
    }
}
