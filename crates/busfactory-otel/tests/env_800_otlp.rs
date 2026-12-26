use busfactory_otel::Destination;

const SECRET: &str = "planted-secret-9f3a";

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    }
}

fn from(pairs: &[(&str, &str)]) -> Result<Option<Destination>, String> {
    Destination::from_env(env(pairs))
}

#[test]
fn nothing_set_or_an_empty_endpoint_means_off() {
    assert!(from(&[]).unwrap().is_none());
    assert!(from(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "  ")])
        .unwrap()
        .is_none());
    assert!(from(&[("OTEL_EXPORTER_OTLP_HEADERS", "a=b")])
        .unwrap()
        .is_none());
}

#[test]
fn https_and_loopback_are_accepted_and_the_traces_path_is_added() {
    for (endpoint, want) in [
        (
            "https://collector.example.com",
            "https://collector.example.com/v1/traces",
        ),
        (
            "https://collector.example.com/otlp/",
            "https://collector.example.com/otlp/v1/traces",
        ),
        ("http://127.0.0.1:4318", "http://127.0.0.1:4318/v1/traces"),
        ("http://127.9.9.9:4318", "http://127.9.9.9:4318/v1/traces"),
        ("http://[::1]:4318", "http://[::1]:4318/v1/traces"),
        ("http://localhost:4318", "http://localhost:4318/v1/traces"),
    ] {
        let d = from(&[("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)])
            .unwrap_or_else(|e| panic!("{endpoint}: {e}"))
            .unwrap();
        assert_eq!(d.endpoint, want);
        assert!(d.timeout.as_millis() > 0 && d.timeout.as_secs() <= 10);
    }
}

#[test]
fn plain_http_to_anything_but_loopback_is_refused() {
    for endpoint in [
        "http://collector.example.com:4318",
        "http://203.0.113.9:4318",
        "http://127.0.0.1.example.com:4318",
        "http://localhost.example.com",
        "http://[::ffff:203.0.113.9]:4318",
        "http://0.0.0.0:4318",
        "ftp://127.0.0.1/x",
        "file:///etc/passwd",
        "not a url",
    ] {
        let why = from(&[("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)]).unwrap_err();
        assert!(
            why.contains("OTEL_EXPORTER_OTLP_ENDPOINT"),
            "{endpoint}: {why}"
        );
        assert!(
            !why.contains("example.com") && !why.contains("203.0.113"),
            "{why}"
        );
    }
}

#[test]
fn a_user_name_or_password_in_the_address_is_refused_without_echoing_it() {
    let endpoint = format!("https://user:{SECRET}@collector.example.com");
    let why = from(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint)]).unwrap_err();
    assert!(!why.contains(SECRET), "{why}");
}

#[test]
fn headers_are_split_percent_decoded_and_kept_apart_from_messages() {
    let d = from(&[
        (
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "https://collector.example.com",
        ),
        (
            "OTEL_EXPORTER_OTLP_HEADERS",
            &format!("authorization=Bearer%20{SECRET}, x-team = blue"),
        ),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(
        d.headers,
        vec![
            ("authorization".to_owned(), format!("Bearer {SECRET}")),
            ("x-team".to_owned(), "blue".to_owned()),
        ]
    );
    assert!(!format!("{d:?}").contains(SECRET));
}

#[test]
fn a_bad_header_is_refused_and_its_value_is_not_in_the_message() {
    for headers in [
        format!("no-equals-sign-{SECRET}"),
        format!("bad name={SECRET}"),
        format!("x-a=line%0Abreak{SECRET}"),
        format!("x-a={SECRET}{}", "y".repeat(5000)),
        (0..40)
            .map(|i| format!("x-h{i}={SECRET}"))
            .collect::<Vec<_>>()
            .join(","),
    ] {
        let why = from(&[
            (
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "https://collector.example.com",
            ),
            ("OTEL_EXPORTER_OTLP_HEADERS", &headers),
        ])
        .unwrap_err();
        assert!(why.contains("OTEL_EXPORTER_OTLP_HEADERS"), "{why}");
        assert!(!why.contains(SECRET), "{why}");
    }
}

#[test]
fn only_the_standard_variables_count() {
    let d = from(&[
        (
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "https://collector.example.com",
        ),
        ("BUSFACTORY_OTLP_ENDPOINT", "https://collector.example.com"),
    ])
    .unwrap();
    assert!(d.is_none());
}
