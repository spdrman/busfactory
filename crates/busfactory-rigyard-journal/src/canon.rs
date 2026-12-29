use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::Result;
use crate::schema::{Digest, Receipt};

pub fn canonical_json(_value: &Value) -> Result<String> {
    todo!("RY-04")
}

pub fn body_digest(_receipt: &Value) -> Result<Digest> {
    todo!("RY-04")
}

pub fn read_record<T: DeserializeOwned>(_text: &str) -> Result<T> {
    todo!("RY-04")
}

pub fn verify_receipt(_text: &str) -> Result<Receipt> {
    todo!("RY-04")
}
