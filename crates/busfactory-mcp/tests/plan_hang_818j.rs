mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use busfactory_core::process::Run as _;
use busfactory_core::Redactor;
use busfactory_mcp::{Caps, ConfirmConfig};
use serde_json::json;

#[test]
fn a_plan_that_hangs_does_not_hold_the_other_calls_of_the_server_818j() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let program = home.path().join("hang.sh");
    std::fs::write(&program, "#!/bin/sh\nsleep 4\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = server
        .with_commands(program)
        .with_confirm(ConfirmConfig::default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let began = Instant::now();
    let args = json!({"name": "ship"});
    let (form, answered_at) = runtime.block_on(async {
        tokio::join!(server.confirmation_form_async("route_run", &args), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            began.elapsed()
        })
    });
    assert!(form.is_none());
    assert!(
        answered_at < Duration::from_secs(2),
        "another call waited {answered_at:?} behind the plan"
    );
}

#[test]
fn a_caller_that_leaves_ends_the_plan_child_818j() {
    let (server, home) = common::server(Caps::default(), Redactor::new());
    let program = home.path().join("hang.sh");
    let pid = home.path().join("pid");
    std::fs::write(
        &program,
        format!("#!/bin/sh\necho $$ > {}\nexec sleep 25\n", pid.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = server
        .with_commands(program)
        .with_confirm(ConfirmConfig::default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let args = json!({"name": "ship"});
    runtime.block_on(async {
        let left = tokio::time::timeout(
            Duration::from_millis(500),
            server.confirmation_form_async("route_run", &args),
        )
        .await;
        assert!(left.is_err());
    });
    let child: u32 = std::fs::read_to_string(&pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let began = Instant::now();
    while std::process::Command::new("kill")
        .args(["-0", child.to_string().as_str()])
        .run_status()
        .unwrap()
        .success()
    {
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "the plan child {child} still runs"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
