use std::cmp::Reverse;
use std::sync::LazyLock;

use base64::engine::general_purpose::STANDARD_NO_PAD;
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
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_KEY")
        || [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "CREDENTIAL",
            "PRIVATE_KEY",
            "API_KEY",
            "APIKEY",
            "ACCESS_KEY",
            "PASSPHRASE",
            "COOKIE",
        ]
        .iter()
        .any(|word| upper.contains(word))
}

#[derive(Clone, Debug, Default)]
pub struct Redactor {
    exact: Vec<String>,
}

impl Redactor {
    pub fn learn<S: AsRef<str>>(&mut self, values: impl IntoIterator<Item = S>) {
        for value in values {
            let value = value.as_ref();
            if value.len() < 8 {
                continue;
            }
            let mut forms = vec![
                value.to_string(),
                hex(value.as_bytes()),
                hex(value.as_bytes()).to_ascii_uppercase(),
            ];
            for offset in 0..3usize {
                let mut padded = vec![0u8; offset];
                padded.extend_from_slice(value.as_bytes());
                let encoded = STANDARD_NO_PAD.encode(&padded);
                let head = [0, 2, 3][offset];
                let tail = usize::from(padded.len() % 3 != 0);
                let core = encoded[head..encoded.len() - tail].to_string();
                forms.push(core.replace('+', "-").replace('/', "_"));
                forms.push(core);
            }
            for form in forms {
                if form.len() >= 8 && !self.exact.contains(&form) {
                    self.exact.push(form);
                }
            }
        }
        self.exact.sort_by_key(|form| Reverse(form.len()));
    }

    pub fn findings(&self, text: &str) -> Vec<&'static str> {
        let mut found = Vec::new();
        if self.exact.iter().any(|form| text.contains(form.as_str())) {
            found.push("known secret value");
        }
        found.extend(
            SHAPES
                .iter()
                .filter(|(_, shape)| shape.is_match(text))
                .map(|(kind, _)| *kind),
        );
        found
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for form in &self.exact {
            out = out.replace(form.as_str(), "[redacted]");
        }
        for (_, shape) in SHAPES.iter() {
            out = shape.replace_all(&out, "[redacted]").into_owned();
        }
        out
    }
}
