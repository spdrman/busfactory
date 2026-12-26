use std::collections::BTreeMap;

use busfactory_depot_core::probe::HostReport;
use serde_json::{json, Value};

pub(crate) fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

pub(crate) fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if invisible(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn say(template: &'static str, values: &[&str]) -> String {
    let mut out = String::new();
    let mut values = values.iter();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        let (quoted, width) = match rest[at..].chars().nth(1) {
            Some('}') => (true, 2),
            Some('!') if rest[at..].starts_with("{!}") => (false, 3),
            _ => {
                out.push_str(&rest[..=at]);
                rest = &rest[at + 1..];
                continue;
            }
        };
        out.push_str(&rest[..at]);
        let value = values.next().expect("a value for every placeholder");
        if quoted {
            out.push_str(&quote(value));
        } else {
            out.push_str(value);
        }
        rest = &rest[at + width..];
    }
    out.push_str(rest);
    out
}

pub(crate) fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, Value> = m.iter().map(|(k, v)| (k, sorted(v))).collect();
            json!(sorted)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

#[derive(Clone, Default)]
pub(crate) struct World {
    pub(crate) reports: Option<Vec<HostReport>>,
    pub(crate) guard: Option<crate::depot_fleet::GuardPlan>,
    pub(crate) bus: Option<(String, String)>,
    pub(crate) resolved: Option<Result<Value, String>>,
}

#[derive(Clone)]
pub(crate) struct Plan {
    pub(crate) tool: String,
    pub(crate) args: Value,
    pub(crate) given: Value,
    pub(crate) message: String,
    pub(crate) world: Option<World>,
}

impl Plan {
    pub(crate) fn fingerprint(&self) -> String {
        format!(
            "{}\u{0}{}\u{0}{}",
            self.tool,
            sorted(&self.args),
            self.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_quoted_and_what_cannot_be_seen_is_spelled_out() {
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(quote("x\ny"), "\"x\\ny\"");
        assert_eq!(
            quote("\u{2028}\u{2029}\u{ad}\u{2060}\u{e0041}\u{202e}"),
            "\"\\u{2028}\\u{2029}\\u{ad}\\u{2060}\\u{e0041}\\u{202e}\""
        );
    }

    #[test]
    fn a_template_keeps_its_text_and_quotes_every_value() {
        assert_eq!(
            say("send {} to {}.", &["a b", "c\"d"]),
            "send \"a b\" to \"c\\\"d\"."
        );
        let said = say("one {!} two {}", &[&quote("x"), "y"]);
        assert_eq!(said, "one \"x\" two \"y\"");
    }
}
