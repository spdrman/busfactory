use std::collections::BTreeMap;

use crate::bus::BusInfo;
use crate::config::Queue;
use crate::request::PassengerRequest;

pub fn target_of(
    _request: &PassengerRequest,
    _queues: &BTreeMap<String, Queue>,
    _queue: &str,
    _buses: &[BusInfo],
) -> String {
    String::new()
}
