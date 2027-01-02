use std::sync::Arc;
use std::time::Duration;

use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_tui::depot::{spawn, Update};
use serde_json::json;

#[test]
fn the_open_screen_is_fed_the_queue_blocks_and_the_closed_one_asks_nothing_972() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let config: DepotConfig = serde_json::from_value(json!({
            "queues": {"default": {"priority": 50}, "bench": {"buses": ["w1"]}}
        }))
        .unwrap();
        let client = Arc::new(FakeClient::new(config));
        let mut link = spawn(client, Duration::from_secs(2));
        let quiet = tokio::time::timeout(Duration::from_secs(30), link.updates.recv()).await;
        assert!(
            quiet.is_err(),
            "nothing is asked while the screen is closed"
        );

        link.set_open(true);
        let mut blocks = None;
        for _ in 0..4 {
            if let Some(Update::Queue(Ok(reply))) = link.updates.recv().await {
                blocks = Some(reply.queues.len());
                break;
            }
        }
        assert_eq!(blocks, Some(2));
    });
}
