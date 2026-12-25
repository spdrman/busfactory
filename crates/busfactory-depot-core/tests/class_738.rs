use busfactory_depot_core::config::{DepotConfig, PassengerSpec};
use busfactory_depot_core::report::FinalReport;
use busfactory_depot_core::{ErrorCode, PassengerRequest};
use serde_json::json;

fn request(
    argv: &[&str],
    memory: &str,
    extra: impl FnOnce(&mut PassengerSpec),
) -> PassengerRequest {
    let mut spec = PassengerSpec {
        argv: argv.iter().map(|a| a.to_string()).collect(),
        cpu: Some("1".into()),
        memory: Some(memory.into()),
        ..PassengerSpec::default()
    };
    extra(&mut spec);
    DepotConfig::default().request(spec).unwrap()
}

#[test]
fn a_class_on_the_spec_reaches_the_request_738() {
    let request = request(&["bash", "-c", "x"], "1GiB", |s| {
        s.class = Some("lint".into())
    });
    assert_eq!(request.class.as_deref(), Some("lint"));
    assert_eq!(serde_json::to_value(&request).unwrap()["class"], "lint");
}

#[test]
fn a_request_without_a_class_does_not_carry_the_field_738() {
    let request = request(&["bash", "-c", "x"], "1GiB", |_| {});
    assert_eq!(request.class, None);
    assert!(serde_json::to_value(&request)
        .unwrap()
        .get("class")
        .is_none());
}

#[test]
fn a_class_that_is_not_a_plain_name_is_refused_738() {
    let spec = PassengerSpec {
        argv: vec!["bash".into(), "-c".into(), "x".into()],
        cpu: Some("1".into()),
        memory: Some("1GiB".into()),
        class: Some("Not A Name".into()),
        ..PassengerSpec::default()
    };
    let error = DepotConfig::default().request(spec).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("class"), "{}", error.message);
}

#[test]
fn a_report_without_the_anon_peak_still_reads_and_does_not_write_it_738() {
    let text = include_str!("golden/final_report.json");
    let report: FinalReport = serde_json::from_str(text).unwrap();
    assert_eq!(report.peak_anon_bytes, None);
    assert!(serde_json::to_value(&report)
        .unwrap()
        .get("peak_anon_bytes")
        .is_none());
}

#[test]
fn the_anon_peak_travels_in_the_report_738() {
    let text = include_str!("golden/final_report.json");
    let mut report: FinalReport = serde_json::from_str(text).unwrap();
    report.peak_anon_bytes = Some(1234);
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["peak_anon_bytes"], json!(1234));
    assert_eq!(
        serde_json::from_value::<FinalReport>(value).unwrap(),
        report
    );
}

#[test]
fn scripts_run_by_the_same_shell_look_alike_without_a_class_738() {
    let a = request(&["bash", "-c", "cargo test"], "1GiB", |_| {});
    let b = request(&["bash", "-c", "npm run build"], "1GiB", |_| {});
    assert_eq!(a.similarity_key(), b.similarity_key());
}

#[test]
fn passengers_without_a_profile_or_class_differ_by_the_resources_they_ask_738() {
    let a = request(&["bash", "-c", "x"], "1GiB", |_| {});
    let b = request(&["bash", "-c", "x"], "2GiB", |_| {});
    let c = request(&["bash", "-c", "x"], "1GiB", |s| s.cpu = Some("2".into()));
    let d = request(&["bash", "-c", "x"], "1GiB", |s| {
        s.image = Some("other".into())
    });
    assert_ne!(a.similarity_key(), b.similarity_key());
    assert_ne!(a.similarity_key(), c.similarity_key());
    assert_ne!(a.similarity_key(), d.similarity_key());
}

#[test]
fn a_class_tells_scripts_apart_and_ignores_the_words_738() {
    let lint = request(&["bash", "-c", "a"], "1GiB", |s| {
        s.class = Some("lint".into())
    });
    let lint_again = request(&["sh", "-c", "b"], "1GiB", |s| {
        s.class = Some("lint".into())
    });
    let build = request(&["bash", "-c", "a"], "1GiB", |s| {
        s.class = Some("build".into())
    });
    let none = request(&["bash", "-c", "a"], "1GiB", |_| {});
    assert_eq!(lint.similarity_key(), lint_again.similarity_key());
    assert_ne!(lint.similarity_key(), build.similarity_key());
    assert_ne!(lint.similarity_key(), none.similarity_key());
}

#[test]
fn a_class_does_not_merge_two_profiles_738() {
    let unit = request(&["bash", "-c", "a"], "1GiB", |s| {
        s.class = Some("lint".into());
        s.profile = Some("unit-test".into());
    });
    let other = request(&["bash", "-c", "a"], "1GiB", |s| {
        s.class = Some("lint".into());
        s.profile = Some("build".into());
    });
    assert_ne!(unit.similarity_key(), other.similarity_key());
}

#[test]
fn a_profile_passenger_without_a_class_keeps_its_first_two_words_738() {
    let test = request(&["cargo", "test", "-p", "a"], "1GiB", |s| {
        s.profile = Some("unit-test".into())
    });
    let same = request(&["cargo", "test", "-p", "b"], "1GiB", |s| {
        s.profile = Some("unit-test".into())
    });
    let clippy = request(&["cargo", "clippy"], "1GiB", |s| {
        s.profile = Some("unit-test".into())
    });
    assert_eq!(test.similarity_key(), same.similarity_key());
    assert_ne!(test.similarity_key(), clippy.similarity_key());
}
