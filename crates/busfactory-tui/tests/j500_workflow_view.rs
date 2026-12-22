//! #500: `/workflow show` on the Workflows screen puts the same view as `workflow_show_in_session`
//! above the file: the distribution numbers and the tree with its critical path.

mod common;

use std::time::{Duration, SystemTime};

use busfactory_core::*;
use busfactory_tui::workflows::{apply, WorkflowFiles};
use busfactory_tui::Theme;
use common::*;
use crossterm::event::KeyCode as K;

const FAN: &str = "description = \"Plan, two lanes, join\"\n\n\
    [[step]]\nid = \"plan\"\nagent = \"plan\"\nprompt = \"Plan {{input}}\"\n\n\
    [[step]]\nid = \"left\"\nagent = \"explore\"\nparent = \"plan\"\nprompt = \"Left of {{prev.summary}}\"\n\n\
    [[step]]\nid = \"right\"\nagent = \"explore\"\nparent = \"plan\"\nprompt = \"Right of {{prev.summary}}\"\n\n\
    [limits]\nmax_parallel = 2\n";

#[test]
fn j500_show_adds_the_distribution_and_the_tree_to_the_file() {
    let root = tempfile::tempdir().unwrap();
    let mut app = session();
    with_agents(&mut app, &["explore", "plan"]);
    let dir = root.path().join("project/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fan.toml"), FAN).unwrap();
    let files = WorkflowFiles {
        dirs: workflow::dirs(
            &root.path().join("project"),
            Some(&root.path().join("config")),
        ),
        cap: 32_768,
        redactor: Redactor::default(),
    };
    let mut r = Rig::new(app, (140, 50), Theme::recording());
    r.type_text("/workflow show fan");
    for m in r.key(K::Enter) {
        if let Msg::Command(Command::WorkflowFile(op)) = m {
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            for a in apply(&op, &r.app, &files, at) {
                r.app.step(a).unwrap();
            }
        }
    }
    r.settle();
    let text = r.text();
    for want in [
        "3 steps.",
        "Per agent: explore 2, plan 1.",
        "Leaves nobody reads: 1.",
        "Critical path marked with *.",
    ] {
        assert!(text.contains(want), "{want} is not on the screen:\n{text}");
    }
    assert!(text.contains("left") && text.contains("right"), "{text}");
}
