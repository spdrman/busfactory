use serde::Serialize;

pub fn with_registered(body: &impl Serialize, registered: bool) -> serde_json::Value {
    let _ = (body, registered);
    serde_json::Value::Null
}
