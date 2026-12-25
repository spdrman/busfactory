use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    Status {},
    NextStop {},
    Note { text: String },
    Gate { question: String },
    Result { completed: bool, summary: String },
}

#[derive(Debug)]
pub struct Asked {
    pub cli: Uuid,
    pub ask: Ask,
    pub reply: oneshot::Sender<Result<Value, String>>,
}
