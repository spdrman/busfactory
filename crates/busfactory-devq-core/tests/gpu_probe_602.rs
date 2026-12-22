use busfactory_devq_core::worker::parse_cards;
use busfactory_devq_core::GpuProbe;

const TWO_CARDS: &str = "GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-4f2a1c9e-1111-2222-3333-444455556666)\nGPU 1: NVIDIA GeForce RTX 4060 (UUID: GPU-9b8c7d6e-aaaa-bbbb-cccc-ddddeeeeffff)\n";

#[test]
fn the_card_query_output_gives_one_uuid_per_card() {
    assert_eq!(
        parse_cards(TWO_CARDS),
        [
            "GPU-4f2a1c9e-1111-2222-3333-444455556666",
            "GPU-9b8c7d6e-aaaa-bbbb-cccc-ddddeeeeffff"
        ]
    );
}

#[test]
fn partitions_and_noise_are_not_counted_as_cards() {
    let text = "NVIDIA-SMI has failed\n  MIG 1g.5gb Device 0: (UUID: MIG-1234)\nGPU 0: NVIDIA A100 (UUID: GPU-aa)\n";
    assert_eq!(parse_cards(text), ["GPU-aa"]);
}

#[test]
fn a_node_that_lists_every_card_is_healthy() {
    let probe = GpuProbe::from_query(Ok(TWO_CARDS.into()), 2);
    assert_eq!(probe.cards.len(), 2);
    assert_eq!(probe.error, None);
}

#[test]
fn a_node_that_lists_fewer_cards_than_expected_is_not() {
    let probe = GpuProbe::from_query(Ok(TWO_CARDS.into()), 3);
    let error = probe.error.unwrap();
    assert!(error.contains("2 of 3"), "{error}");
}

#[test]
fn a_failed_query_is_unhealthy_and_keeps_the_reason() {
    let probe = GpuProbe::from_query(
        Err(
            "the card query failed: Failed to initialize NVML: Driver/library version mismatch"
                .into(),
        ),
        1,
    );
    assert!(probe.cards.is_empty());
    assert!(probe.error.unwrap().contains("version mismatch"));
}

#[test]
fn an_empty_answer_when_a_card_is_expected_is_unhealthy() {
    let probe = GpuProbe::from_query(Ok(String::new()), 1);
    assert!(probe.error.is_some());
}
