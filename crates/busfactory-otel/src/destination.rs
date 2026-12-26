use std::net::IpAddr;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use reqwest::Url;

use crate::Destination;

const ENDPOINT: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
const HEADERS: &str = "OTEL_EXPORTER_OTLP_HEADERS";
const HEADERS_MAX: usize = 16;
const HEADERS_BYTES: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(3);

fn unescape(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let pair = raw.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(pair, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn headers_from(raw: &str) -> Result<Vec<(String, String)>, String> {
    let bad = || format!("{HEADERS} is not a list of name=value pairs a collector can take");
    if raw.len() > HEADERS_BYTES {
        return Err(format!("{HEADERS} is longer than {HEADERS_BYTES} bytes"));
    }
    let mut headers = Vec::new();
    for pair in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').ok_or_else(bad)?;
        let (name, value) = (name.trim(), unescape(value.trim()).ok_or_else(bad)?);
        HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?;
        HeaderValue::from_str(&value).map_err(|_| bad())?;
        headers.push((name.to_owned(), value));
    }
    if headers.len() > HEADERS_MAX {
        return Err(format!("{HEADERS} has more than {HEADERS_MAX} headers"));
    }
    Ok(headers)
}

impl Destination {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Destination>, String> {
        let Some(base) = get(ENDPOINT)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        else {
            return Ok(None);
        };
        let mut url = Url::parse(&base).map_err(|_| format!("{ENDPOINT} is not a web address"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(format!(
                "{ENDPOINT} must not carry a user name or password, put them in {HEADERS}"
            ));
        }
        let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !(url.scheme() == "https" || (url.scheme() == "http" && loopback)) {
            return Err(format!(
                "{ENDPOINT} must be an https address, or http to this machine"
            ));
        }
        let path = format!("{}/v1/traces", url.path().trim_end_matches('/'));
        url.set_path(&path);
        let headers = match get(HEADERS).filter(|v| !v.trim().is_empty()) {
            Some(raw) => headers_from(&raw)?,
            None => Vec::new(),
        };
        Ok(Some(Destination {
            endpoint: url.to_string(),
            headers,
            timeout: TIMEOUT,
        }))
    }
}
