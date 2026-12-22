use busfactory_devq_core::config::Server;

#[test]
fn no_runner_means_no_grace_and_a_runner_gets_ten_minutes_unless_told_otherwise() {
    let mut server = Server::default();
    assert_eq!(server.report_grace(), 0);
    server.worker_url = Some("https://coordinator:8787".into());
    assert_eq!(server.report_grace(), 600);
    server.report_grace_seconds = Some(21_600);
    assert_eq!(server.report_grace(), 21_600);
    server.worker_url = None;
    assert_eq!(server.report_grace(), 0);
}
