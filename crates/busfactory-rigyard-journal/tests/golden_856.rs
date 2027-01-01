mod common;

use std::path::PathBuf;

use busfactory_rigyard_journal::canon::{body_digest, canonical_json, read_record, verify_receipt};
use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_journal::Error;
use common::*;
use schemars::schema_for;
use serde_json::{json, Value};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn schemas() -> Vec<(&'static str, Value)> {
    vec![
        ("job", serde_json::to_value(schema_for!(Job)).unwrap()),
        (
            "attempt",
            serde_json::to_value(schema_for!(Attempt)).unwrap(),
        ),
        (
            "receipt",
            serde_json::to_value(schema_for!(Receipt)).unwrap(),
        ),
    ]
}

fn read_golden(relative: &str) -> String {
    let path = golden_dir().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "golden file missing: {}. Run the ignored test print_goldens, review the output and check the files in",
            path.display()
        )
    })
}

#[test]
fn every_record_matches_its_golden_file_byte_for_byte() {
    for (name, value) in records() {
        assert_eq!(
            pretty(&value),
            read_golden(&format!("records/{name}.json")),
            "record {name} changed"
        );
    }
}

#[test]
fn every_golden_reads_back_into_its_type_and_writes_the_same_bytes() {
    for (name, _) in records() {
        let text = read_golden(&format!("records/{name}.json"));
        let again = if name.starts_with("job") {
            serde_json::to_value(read_record::<Job>(&text).unwrap()).unwrap()
        } else if name.starts_with("attempt") {
            serde_json::to_value(read_record::<Attempt>(&text).unwrap()).unwrap()
        } else {
            serde_json::to_value(verify_receipt(&text).unwrap()).unwrap()
        };
        assert_eq!(
            pretty(&again),
            text,
            "record {name} does not survive a read and a write"
        );
    }
}

#[test]
fn the_json_schema_files_match_the_types() {
    for (name, schema) in schemas() {
        assert_eq!(
            pretty(&schema),
            read_golden(&format!("schema/{name}.schema.json")),
            "the JSON Schema of {name} changed"
        );
    }
}

#[test]
fn a_silent_change_to_a_field_is_caught() {
    let golden: Value = serde_json::from_str(&read_golden("records/job_full.json")).unwrap();
    let text = pretty(&golden);
    let mut removed = golden.clone();
    removed.as_object_mut().unwrap().remove("lane");
    let mut renamed = golden.clone();
    let wave = renamed.as_object_mut().unwrap().remove("wave").unwrap();
    renamed
        .as_object_mut()
        .unwrap()
        .insert("waves".into(), wave);
    let mut retyped = golden.clone();
    retyped["limits"]["execution_timeout_seconds"] = json!("3600");
    let mut added = golden.clone();
    added
        .as_object_mut()
        .unwrap()
        .insert("extra".into(), json!(null));
    for (what, changed) in [
        ("removed", removed),
        ("renamed", renamed),
        ("retyped", retyped),
        ("added", added),
    ] {
        assert_ne!(pretty(&changed), text, "a {what} field went unnoticed");
    }
    let mut typed_out = golden.clone();
    typed_out.as_object_mut().unwrap().remove("command");
    assert!(read_record::<Job>(&typed_out.to_string()).is_err());
    let mut retyped_out = golden.clone();
    retyped_out["limits"]["execution_timeout_seconds"] = json!("3600");
    assert!(read_record::<Job>(&retyped_out.to_string()).is_err());
}

#[test]
fn the_delivery_list_is_carried() {
    let load = |name: &str| -> Value {
        serde_json::from_str(&read_golden(&format!("records/{name}.json"))).unwrap()
    };
    let job = load("job_full");
    let attempt = load("attempt_launch_confirmed");
    let receipt = load("receipt_attestation");
    let delivery: [(&str, &Value, &str); 19] = [
        ("job", &job, "/job_id"),
        ("attempt", &attempt, "/attempt_id"),
        ("principal", &job, "/principal/name"),
        ("wave", &job, "/wave"),
        ("lane", &job, "/lane"),
        ("command", &job, "/command/argv"),
        ("input digest", &job, "/input/digest"),
        ("environment", &job, "/env/0/name"),
        ("environment redaction mark", &job, "/env/1/redacted"),
        ("toolchain", &job, "/toolchain/name"),
        ("target", &attempt, "/intent/target/name"),
        ("timings", &receipt, "/timings/ended_ms"),
        ("artifacts", &receipt, "/artifacts/files/0/digest"),
        ("outcome", &receipt, "/outcome/class"),
        ("image digest started", &receipt, "/launch/image_digest"),
        (
            "limits as applied",
            &receipt,
            "/launch/applied_limits/memory_max_bytes",
        ),
        (
            "paths left out of the luggage",
            &receipt,
            "/artifacts/left_out/0",
        ),
        ("log digest", &receipt, "/logs/0/digest"),
        (
            "host-wide limit counter",
            &attempt,
            "/intent/host_limit/limit_in_force",
        ),
    ];
    for (what, record, pointer) in delivery {
        assert!(
            record.pointer(pointer).is_some(),
            "{what} is not carried at {pointer}"
        );
    }
    for (what, pointer) in [
        ("bus arch", "/target/arch"),
        ("signature envelope", "/signature/key_id"),
        ("receipt digest", "/digest"),
    ] {
        assert!(
            receipt.pointer(pointer).is_some(),
            "{what} is not carried at {pointer}"
        );
    }
}

#[test]
fn versions_are_read_by_the_compatibility_rule() {
    assert_eq!(SchemaVersion::CURRENT.major, 1);
    assert_eq!(String::from(SchemaVersion::CURRENT), "1.0");
    for bad in ["1", "1.", ".1", "1.x", "+1.0", "1.0.0", "", "v1.0"] {
        assert!(
            SchemaVersion::try_from(bad.to_string()).is_err(),
            "{bad:?} parsed"
        );
    }
    let mut newer_minor: Value =
        serde_json::from_str(&read_golden("records/job_full.json")).unwrap();
    newer_minor["schema_version"] = json!("1.7");
    newer_minor["added_in_1_7"] = json!({"anything": [1, 2, 3]});
    let job = read_record::<Job>(&newer_minor.to_string()).unwrap();
    let mut expected = job_full();
    expected.schema_version = SchemaVersion { major: 1, minor: 7 };
    assert_eq!(job, expected);
    let mut newer_major = newer_minor.clone();
    newer_major["schema_version"] = json!("2.0");
    newer_major["command"] = json!("a different shape");
    match read_record::<Job>(&newer_major.to_string()) {
        Err(Error::UnsupportedSchema { found, supported }) => {
            assert_eq!((found.as_str(), supported), ("2.0", 1));
        }
        other => panic!("a higher major must be refused by version, got {other:?}"),
    }
    let mut no_version = newer_minor.clone();
    no_version.as_object_mut().unwrap().remove("schema_version");
    assert!(matches!(
        read_record::<Job>(&no_version.to_string()),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn an_unknown_reason_or_evidence_kind_reads_as_unrecognized_never_as_success() {
    let mut value: Value =
        serde_json::from_str(&read_golden("records/receipt_unknown.json")).unwrap();
    value["outcome"]["unknown_reason"] = json!("a_reason_added_in_1_9");
    value["outcome"]["end_evidence"] = json!("an_evidence_added_in_1_9");
    value["schema_version"] = json!("1.9");
    let receipt: Receipt = read_record(&value.to_string()).unwrap();
    assert_eq!(receipt.outcome.class, OutcomeClass::Unknown);
    assert_eq!(
        receipt.outcome.unknown_reason,
        Some(UnknownReason::Unrecognized)
    );
    assert_eq!(receipt.outcome.end_evidence, EndEvidence::Unrecognized);
    assert!(receipt.outcome.validate(TargetKind::Local, false).is_err());
    value["outcome"]["class"] = json!("a_class_added_in_1_9");
    assert!(read_record::<Receipt>(&value.to_string()).is_err());
}

#[test]
fn canonical_bytes_do_not_depend_on_key_order_and_refuse_floats() {
    let a: Value = serde_json::from_str(r#"{"b":[1,{"y":2,"x":1}],"a":"é","c":null}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"c":null,"a":"é","b":[1,{"x":1,"y":2}]}"#).unwrap();
    assert_eq!(canonical_json(&a).unwrap(), canonical_json(&b).unwrap());
    assert_eq!(
        canonical_json(&a).unwrap(),
        r#"{"a":"é","b":[1,{"x":1,"y":2}],"c":null}"#
    );
    assert!(canonical_json(&json!({"x": 1.5})).is_err());
    assert!(canonical_json(&json!({"x": 1.0})).is_err());
}

#[test]
fn a_receipt_digest_is_stable_and_tied_to_every_field_but_the_signature() {
    let receipt = receipt_attestation();
    let value = serde_json::to_value(&receipt).unwrap();
    let again = serde_json::to_value(receipt_attestation()).unwrap();
    assert_eq!(
        canonical_json(&value).unwrap(),
        canonical_json(&again).unwrap()
    );
    let digest = body_digest(&value).unwrap();
    assert_eq!(receipt.digest.as_ref(), Some(&digest));
    let mut no_signature = value.clone();
    no_signature["signature"] = Value::Null;
    assert_eq!(body_digest(&no_signature).unwrap(), digest);
    let mut tampered = value.clone();
    tampered["launch"]["applied_limits"]["memory_max_bytes"] = json!(6_442_450_945u64);
    assert_ne!(body_digest(&tampered).unwrap(), digest);
    assert!(verify_receipt(&canonical_json(&value).unwrap()).is_ok());
    assert!(verify_receipt(&canonical_json(&tampered).unwrap()).is_err());
    let mut unknown_field = value.clone();
    unknown_field["added_in_1_1"] = json!(true);
    assert!(
        verify_receipt(&canonical_json(&unknown_field).unwrap()).is_err(),
        "a field this reader does not know still counts towards the digest"
    );
}

#[test]
#[ignore]
fn print_goldens() {
    for (name, value) in records() {
        println!("=== records/{name}.json\n{}=== end", pretty(&value));
    }
    for (name, schema) in schemas() {
        println!("=== schema/{name}.schema.json\n{}=== end", pretty(&schema));
    }
}
