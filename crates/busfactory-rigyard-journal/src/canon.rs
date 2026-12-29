use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::schema::{Digest, Receipt, SchemaVersion};

pub fn canonical_json(value: &Value) -> Result<String> {
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out)
}

fn write_value(value: &Value, out: &mut String) -> Result<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if number.is_f64() {
                return Err(Error::Invalid(format!(
                    "{number} is not an integer, records carry integers only"
                )));
            }
            out.push_str(&number.to_string());
        }
        Value::String(text) => out.push_str(&serde_json::to_string(text)?),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key)?);
                out.push(':');
                write_value(&map[key], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

pub fn body_digest(receipt: &Value) -> Result<Digest> {
    let mut body = receipt.clone();
    let object = body
        .as_object_mut()
        .ok_or_else(|| Error::Invalid("a receipt is a JSON object".into()))?;
    object.remove("digest");
    object.remove("signature");
    Ok(Digest::of(canonical_json(&body)?.as_bytes()))
}

pub fn read_record<T: DeserializeOwned>(text: &str) -> Result<T> {
    let value: Value = serde_json::from_str(text)?;
    let version = value
        .get("schema_version")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Invalid("schema_version is missing".into()))?;
    SchemaVersion::try_from(version.to_string())
        .map_err(Error::Invalid)?
        .check_readable()?;
    Ok(serde_json::from_value(value)?)
}

pub fn verify_receipt(text: &str) -> Result<Receipt> {
    let value: Value = serde_json::from_str(text)?;
    let claimed = value.get("digest").and_then(Value::as_str);
    let actual = body_digest(&value)?;
    if claimed != Some(actual.as_str()) {
        return Err(Error::Invalid(format!(
            "receipt digest {claimed:?} does not match its content {}",
            actual.as_str()
        )));
    }
    read_record(text)
}
