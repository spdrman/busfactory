use busfactory_devq::swarm::held_back;
use busfactory_devq_core::resources::ResourceRequest;

fn request(cpus: u64, gib: u64) -> ResourceRequest {
    ResourceRequest {
        nano_cpus: cpus * 1_000_000_000,
        memory_bytes: gib << 30,
    }
}

#[test]
fn the_coordinators_node_loses_the_reserve_on_top_of_its_guard() {
    assert_eq!(
        held_back(request(1, 4), request(1, 4), true),
        request(2, 8)
    );
}

#[test]
fn any_other_node_keeps_only_its_guard() {
    assert_eq!(
        held_back(request(1, 4), request(1, 4), false),
        request(1, 4)
    );
}
