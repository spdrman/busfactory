use std::cmp::Reverse;
use std::sync::LazyLock;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use regex::Regex;

use crate::mac::hex;

static SHAPES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        (
            "GitHub token",
            r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,})",
        ),
        ("GitLab token", r"\bglpat-[A-Za-z0-9_-]{16,}"),
        ("Slack token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}"),
        ("API key", r"\bsk-[A-Za-z0-9_-]{16,}"),
        ("AWS access key", r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
        ("Google API key", r"\bAIza[0-9A-Za-z_-]{35}"),
        ("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        (
            "URL with credentials",
            r"[A-Za-z][A-Za-z0-9+.-]*://[^\s/:@]+:[^\s/@]+@",
        ),
        ("bearer token", r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{20,}"),
        ("registry auth token", r"_authToken=\S{8,}"),
    ]
    .into_iter()
    .map(|(kind, pattern)| (kind, Regex::new(pattern).expect("a shape pattern compiles")))
    .collect()
});

pub fn credential_name(name: &str) -> bool {
    todo!()
}

#[derive(Clone, Debug, Default)]
pub struct Redactor {
    exact: Vec<String>,
}

impl Redactor {
    pub fn learn<S: AsRef<str>>(&mut self, values: impl IntoIterator<Item = S>) {
        todo!()
    }

    pub fn findings(&self, text: &str) -> Vec<&'static str> {
        todo!()
    }

    pub fn redact(&self, text: &str) -> String {
        todo!()
    }
}
