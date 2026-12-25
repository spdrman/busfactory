//! #499: a route the chain runner will not walk but the route scheduler runs says how to start it, so
//! `/route journey` in a session that cannot schedule does not just stop at "nothing was started".

use busfactory_core::route;

const SCHEDULED: &str = "description = \"Plan, then build in a worktree\"\n\n\
    [[stop]]\nid = \"plan\"\ndriver = \"plan\"\nprompt = \"Plan {{input}}\"\n\n\
    [[stop]]\nid = \"build\"\ndriver = \"explore\"\nparent = \"plan\"\nisolation = \"git_worktree\"\n\
    prompt = \"Build {{prev.summary}}\"\n";
const NEITHER: &str = "description = \"One stop on openrouter\"\n\n\
    [[stop]]\ndriver = \"plan\"\nruntime = \"openrouter\"\nprompt = \"Plan this: {{input}}\"\n";

#[test]
fn j499_load_of_a_route_scheduler_route_says_to_run_it_with_the_cli() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("project/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("planviewer.toml"), SCHEDULED).unwrap();
    std::fs::write(dir.join("hosted.toml"), NEITHER).unwrap();
    let dirs = route::dirs(
        &root.path().join("project"),
        Some(&root.path().join("config")),
    );
    let why = route::load(&dirs, "planviewer").unwrap_err();
    assert!(why.contains("nothing was started"), "{why}");
    assert!(
        why.contains("busfactory route journey planviewer <input>"),
        "{why}"
    );
    // A route neither runner can start gets no such advice.
    let why = route::load(&dirs, "hosted").unwrap_err();
    assert!(!why.contains("busfactory route journey"), "{why}");
}
