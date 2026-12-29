mod common;

use busfactory_rigyard_trust::authority::{worker_proof, Authority};
use busfactory_rigyard_trust::Refusal;
use common::*;

#[test]
fn i01_a_spoofed_or_stale_grant_is_rejected() {
    let (authority, alice, bob) = authority();
    let ok = authority.authorize(ALICE, &alice, "busfactory", "build-box", NOW);
    record("I01 a genuine grant is accepted", ok.is_ok());

    let mut other_project = alice.clone();
    other_project.grant.project = "payroll".into();
    let mut longer = alice.clone();
    longer.grant.expires_ms += 1_000_000;
    let mut stolen_mac = bob.clone();
    stolen_mac.grant.principal = "alice".into();
    let mut bad_mac = alice.clone();
    bad_mac.mac = "0".repeat(64);
    let mut other_authority = Authority::new([0x99; 32]);
    other_authority.enroll("operator", true, OPERATOR).unwrap();
    other_authority.enroll("alice", false, ALICE).unwrap();
    other_authority.register_rig("build-box", RIG_KEY);
    let forged = other_authority
        .issue(OPERATOR, "alice", "busfactory", "build-box", NOW + LATER)
        .unwrap();

    for (name, grant) in [
        ("a grant with another project written in", other_project),
        ("a grant with a longer expiry written in", longer),
        ("a grant whose principal was swapped", stolen_mac),
        ("a grant with a made-up seal", bad_mac),
        ("a grant sealed by another coordinator", forged),
    ] {
        let refusal = authority
            .authorize(ALICE, &grant, "busfactory", "build-box", NOW)
            .err()
            .expect("rejected");
        record(
            &format!("I02 rejects {name}"),
            refusal == Refusal::SpoofedGrant,
        );
    }

    let expired = authority
        .authorize(ALICE, &alice, "busfactory", "build-box", NOW + LATER)
        .err();
    record(
        "I03 rejects an expired grant",
        expired == Some(Refusal::ExpiredGrant),
    );
    let wrong_owner = authority
        .authorize(BOB, &alice, "busfactory", "build-box", NOW)
        .err();
    record(
        "I04 rejects another principal using the grant",
        wrong_owner == Some(Refusal::NotCovered("principal")),
    );
    let wrong_project = authority
        .authorize(ALICE, &alice, "payroll", "build-box", NOW)
        .err();
    record(
        "I05 rejects a project the grant does not name",
        wrong_project == Some(Refusal::NotCovered("project")),
    );
    let wrong_rig = authority
        .authorize(ALICE, &alice, "busfactory", "other-box", NOW)
        .err();
    record(
        "I06 rejects a rig the grant does not name",
        wrong_rig == Some(Refusal::NotCovered("rig")),
    );
    let no_token = authority
        .authorize("", &alice, "busfactory", "build-box", NOW)
        .err();
    record(
        "I07 rejects an unknown credential",
        no_token == Some(Refusal::Unauthenticated),
    );
    let mut off_by_one = ALICE.to_string();
    off_by_one.push('x');
    record(
        "I08 rejects a credential that is one character off",
        authority.authenticate(&off_by_one).err() == Some(Refusal::Unauthenticated),
    );
}

#[test]
fn i10_only_an_operator_issues_and_revocation_takes_effect() {
    let (mut auth, alice, _bob) = authority();
    let refused = auth
        .issue(ALICE, "alice", "busfactory", "build-box", NOW + LATER)
        .err();
    record(
        "I10 a person cannot grant themselves trust",
        refused == Some(Refusal::OperatorOnly("issue a grant")),
    );
    let weak = auth.enroll("carol", false, "short").err();
    record(
        "I11 a short token is refused at enrollment",
        weak == Some(Refusal::WeakSecret("token")),
    );

    auth.revoke_grant(alice.grant.serial);
    let revoked = auth
        .authorize(ALICE, &alice, "busfactory", "build-box", NOW)
        .err();
    record(
        "I12 a revoked grant stops working",
        revoked == Some(Refusal::RevokedGrant),
    );

    let (mut auth, alice, _bob) = common::authority();
    auth.revoke_principal("alice");
    record(
        "I13 a revoked principal cannot authenticate",
        auth.authenticate(ALICE).err() == Some(Refusal::Unauthenticated),
    );
    record(
        "I14 and cannot use the grant",
        auth.authorize(ALICE, &alice, "busfactory", "build-box", NOW)
            .is_err(),
    );

    let (mut auth, alice, _bob) = common::authority();
    auth.revoke_rig("build-box");
    record(
        "I15 a revoked rig is no longer covered",
        auth.authorize(ALICE, &alice, "busfactory", "build-box", NOW)
            .err()
            == Some(Refusal::NotCovered("rig")),
    );
}

#[test]
fn i20_a_worker_has_to_prove_its_identity_with_the_rig_key_on_a_nonce_we_issued() {
    let (mut authority, _alice, _bob) = authority();
    let nonce = authority.challenge();
    let proof = worker_proof(&RIG_KEY, "build-box", nonce.as_bytes());
    record(
        "I20 the right key proves the rig",
        authority.verify_worker("build-box", &nonce, &proof).is_ok(),
    );
    record(
        "I21 the same proof cannot be replayed",
        authority.verify_worker("build-box", &nonce, &proof).err()
            == Some(Refusal::WorkerUnproven("build-box".into())),
    );
    let nonce = authority.challenge();
    let spoof = worker_proof(&[0x55; 32], "build-box", nonce.as_bytes());
    record(
        "I22 a worker with another key is rejected",
        authority
            .verify_worker("build-box", &nonce, &spoof)
            .is_err(),
    );
    let (first, second) = (authority.challenge(), authority.challenge());
    let for_first = worker_proof(&RIG_KEY, "build-box", first.as_bytes());
    record(
        "I23 a proof for one nonce does not pass for another",
        authority
            .verify_worker("build-box", &second, &for_first)
            .is_err(),
    );
    let invented = "0".repeat(32);
    record(
        "I24 a nonce this coordinator never issued is refused",
        authority
            .verify_worker(
                "build-box",
                &invented,
                &worker_proof(&RIG_KEY, "build-box", invented.as_bytes()),
            )
            .is_err(),
    );
    let nonce = authority.challenge();
    record(
        "I25 a proof for another rig name does not pass",
        authority
            .verify_worker(
                "other-box",
                &nonce,
                &worker_proof(&RIG_KEY, "other-box", nonce.as_bytes()),
            )
            .is_err(),
    );
    authority.revoke_rig("build-box");
    let nonce = authority.challenge();
    record(
        "I26 a revoked rig fails even with the right key",
        authority
            .verify_worker(
                "build-box",
                &nonce,
                &worker_proof(&RIG_KEY, "build-box", nonce.as_bytes()),
            )
            .is_err(),
    );
}

#[test]
fn i30_a_job_cannot_claim_somebody_elses_identity() {
    let mut world = World::new();
    let grant = world.alice.clone();
    let claimed = job("alice", "spoof", 5);
    let root = world.root.clone();
    let refusal = world
        .gate
        .submit(BOB, &grant, claimed, &root, &client_env(), None, NOW)
        .err()
        .expect("rejected");
    record(
        "I30 bob's credential with alice's grant is rejected",
        refusal == Refusal::NotCovered("principal"),
    );

    let bob_grant = world.bob.clone();
    let claimed = job("alice", "spoof2", 6);
    let refusal = world
        .gate
        .submit(BOB, &bob_grant, claimed, &root, &client_env(), None, NOW)
        .err()
        .expect("rejected");
    record(
        "I31 a job naming alice under bob's credential and grant is rejected",
        refusal
            == Refusal::SpoofedIdentity {
                claimed: "alice".into(),
                actual: "bob".into(),
            },
    );
    record("I32 nothing was journaled", world.jobs_written() == 0);

    let sent = world.submit().unwrap();
    let stored = world
        .gate
        .journal
        .job(sent.submitted.job_id)
        .unwrap()
        .unwrap();
    record(
        "I33 the stored trust digests come from the grant and not from the client",
        stored.trust.project_trust_digest.is_some()
            && stored.trust.rig.unwrap().trust_digest != digest("placeholder"),
    );
}

#[test]
fn i40_cross_user_cancel_and_log_read_fail() {
    let mut world = World::new();
    let sent = world.submit().unwrap();
    let job_id = world.job_id(&sent);
    world
        .gate
        .append_log(job_id, "stdout", "alice's own output")
        .unwrap();

    let read = world.gate.read_log(BOB, job_id).err();
    record(
        "I40 bob cannot read alice's log",
        read == Some(Refusal::NoAccess),
    );
    let cancel = world.gate.cancel(BOB, job_id, NOW).err();
    record(
        "I41 bob cannot cancel alice's job",
        cancel == Some(Refusal::NoAccess),
    );
    record(
        "I42 and the journal holds no cancel request",
        world
            .gate
            .journal
            .cancel_requested_ms(job_id)
            .unwrap()
            .is_none(),
    );
    let missing = world.gate.cancel(BOB, uuid::Uuid::nil(), NOW).err();
    record(
        "I43 a job that does not exist reads the same as one that is not yours",
        missing == Some(Refusal::NoAccess),
    );
    record(
        "I44 an unknown credential cannot read",
        world.gate.read_log("nobody-nobody-nobody", job_id).err() == Some(Refusal::Unauthenticated),
    );

    record(
        "I45 alice reads her own log",
        world
            .gate
            .read_log(ALICE, job_id)
            .unwrap()
            .contains("alice's own output"),
    );
    record(
        "I46 an operator reads it too",
        world.gate.read_log(OPERATOR, job_id).is_ok(),
    );
    record(
        "I47 an operator may cancel",
        world.gate.cancel(OPERATOR, job_id, NOW).unwrap(),
    );
    record(
        "I48 the owner's second cancel changes nothing",
        !world.gate.cancel(ALICE, job_id, NOW + 1).unwrap(),
    );
}
