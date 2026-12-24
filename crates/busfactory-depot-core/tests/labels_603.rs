use busfactory_depot_core::config::{DepotConfig, JobSpec};
use busfactory_depot_core::JobRequest;

fn config(extra: &str) -> Result<DepotConfig, String> {
    DepotConfig::parse(extra).map_err(|e| e.message)
}

fn spec(profile: Option<&str>, requires: &[&str]) -> JobSpec {
    JobSpec {
        argv: vec!["true".into()],
        profile: profile.map(Into::into),
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        requires: requires.iter().map(|r| (*r).into()).collect(),
        ..JobSpec::default()
    }
}

#[test]
fn a_request_without_requirements_leaves_the_field_out() {
    let request = DepotConfig::default().request(spec(None, &[])).unwrap();
    let json = serde_json::to_value(&request).unwrap();
    assert!(json.get("requires").is_none(), "{json}");
}

#[test]
fn a_request_from_an_older_client_still_parses() {
    let request = DepotConfig::default().request(spec(None, &[])).unwrap();
    let mut json = serde_json::to_value(&request).unwrap();
    json.as_object_mut().unwrap().remove("requires");
    let back: JobRequest = serde_json::from_value(json).unwrap();
    assert!(back.requires.is_empty());
}

#[test]
fn node_labels_come_from_the_pool_config() {
    let c = config("[nodes.mars]\nlabels = [\"gpu\", \"fast-disk\"]\n").unwrap();
    assert_eq!(c.nodes["mars"].labels, ["gpu", "fast-disk"]);
}

#[test]
fn a_node_label_that_is_not_a_plain_name_fails_at_load() {
    let e = config("[nodes.mars]\nlabels = [\"GPU card\"]\n").unwrap_err();
    assert!(e.contains("GPU card"), "{e}");
}

#[test]
fn a_profile_may_require_labels_a_node_declares() {
    let c = config(
        "[nodes.mars]\nlabels = [\"gpu\"]\n[profiles.e2e-gpu]\ncpu = 4\nmemory = \"8GiB\"\nexecution_timeout_seconds = 60\nrequires = [\"gpu\"]\n",
    )
    .unwrap();
    let request = c.request(spec(Some("e2e-gpu"), &[])).unwrap();
    assert_eq!(request.requires, ["gpu"]);
}

#[test]
fn a_profile_that_requires_a_label_no_node_declares_fails_at_load() {
    let e = config(
        "[nodes.mars]\nlabels = [\"gpu\"]\n[profiles.e2e-gpu]\ncpu = 4\nmemory = \"8GiB\"\nexecution_timeout_seconds = 60\nrequires = [\"gpu-card\"]\n",
    )
    .unwrap_err();
    assert!(e.contains("gpu-card"), "{e}");
}

#[test]
fn flags_add_to_what_the_profile_requires_without_repeats() {
    let c = config(
        "[nodes.mars]\nlabels = [\"gpu\", \"fast-disk\"]\n[profiles.e2e-gpu]\ncpu = 4\nmemory = \"8GiB\"\nexecution_timeout_seconds = 60\nrequires = [\"gpu\"]\n",
    )
    .unwrap();
    let request = c
        .request(spec(Some("e2e-gpu"), &["fast-disk", "gpu"]))
        .unwrap();
    assert_eq!(request.requires, ["fast-disk", "gpu"]);
}

#[test]
fn a_requirement_that_is_not_a_plain_name_is_refused() {
    let e = DepotConfig::default()
        .request(spec(None, &["Has A Display"]))
        .unwrap_err();
    assert!(e.message.contains("Has A Display"), "{}", e.message);
}
