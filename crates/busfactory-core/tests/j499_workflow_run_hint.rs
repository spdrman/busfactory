//! #499: a workflow the chain runner will not walk but the scheduler runs says how to start it, so
//! `/workflow run` in a session that cannot schedule does not just stop at "nothing was started".

use busfactory_core::workflow;

const SCHEDULED: &str = "description = \"Plan, then build in a worktree\"\n\n\
    [[step]]\nid = \"plan\"\nagent = \"plan\"\nprompt = \"Plan {{input}}\"\n\n\
    [[step]]\nid = \"build\"\nagent = \"explore\"\nparent = \"plan\"\nisolation = \"git_worktree\"\n\
    prompt = \"Build {{prev.summary}}\"\n";
const NEITHER: &str = "description = \"One step on openrouter\"\n\n\
    [[step]]\nagent = \"plan\"\nruntime = \"openrouter\"\nprompt = \"Plan this: {{input}}\"\n";

#[test]
fn j499_load_of_a_scheduler_workflow_says_to_run_it_with_the_cli() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("project/.busfactory/workflows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("planviewer.toml"), SCHEDULED).unwrap();
    std::fs::write(dir.join("hosted.toml"), NEITHER).unwrap();
    let dirs = workflow::dirs(
        &root.path().join("project"),
        Some(&root.path().join("config")),
    );
    let why = workflow::load(&dirs, "planviewer").unwrap_err();
    assert!(why.contains("nothing was started"), "{why}");
    assert!(
        why.contains("busfactory workflow run planviewer <input>"),
        "{why}"
    );
    // A workflow neither runner can start gets no such advice.
    let why = workflow::load(&dirs, "hosted").unwrap_err();
    assert!(!why.contains("busfactory workflow run"), "{why}");
}
