use std::future::Future;
use std::path::Path;
use std::time::Duration;

use busfactory_depot_core::report::{
    report_line, FinalReport, LogAck, LogChunk, CA_SECRET_PATH, PROTOCOL_HEADER, PROTOCOL_VERSION,
    RUNNER_API, TOKEN_SECRET_PATH,
};
use reqwest::{Certificate, Method, Response, StatusCode, Url};
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;
use tokio_util::io::ReaderStream;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

pub enum Failure {
    Retry(String),
    Fatal(String),
}

pub fn backoff(failures: u32) -> Duration {
    Duration::from_millis(200u64 << failures.min(10)).min(Duration::from_secs(30))
}

async fn persist<T, Fut: Future<Output = Result<T, Failure>>>(
    deadline: Instant,
    mut call: impl FnMut() -> Fut,
) -> Result<T, String> {
    let mut failures = 0;
    loop {
        match call().await {
            Ok(value) => return Ok(value),
            Err(Failure::Fatal(message)) => return Err(message),
            Err(Failure::Retry(message)) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(message);
                }
                tokio::time::sleep(backoff(failures).min(deadline - now)).await;
                failures += 1;
            }
        }
    }
}

fn refused(path: &str, status: StatusCode) -> Failure {
    let message = format!("{path}: HTTP {}", status.as_u16());
    if status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
    {
        Failure::Retry(message)
    } else {
        Failure::Fatal(message)
    }
}

fn unreachable(path: &str, error: &reqwest::Error) -> Failure {
    let message = format!("{path}: {error:?}");
    if message.to_lowercase().contains("certificate") {
        Failure::Fatal(message)
    } else {
        Failure::Retry(message)
    }
}

#[derive(Clone)]
pub struct Coordinator {
    client: reqwest::Client,
    uploads: reqwest::Client,
    pub base: String,
    pub token: String,
    pub ca_pem: Option<String>,
}

impl Coordinator {
    pub fn connect(url: &str, trip: &str) -> Result<Self, String> {
        let token_file =
            std::env::var_os("DEPOT_TOKEN_FILE").unwrap_or_else(|| TOKEN_SECRET_PATH.into());
        let token = std::fs::read_to_string(&token_file)
            .map_err(|e| format!("cannot read the passenger token: {e}"))?;
        let ca_file = std::env::var_os("DEPOT_CA_FILE").unwrap_or_else(|| CA_SECRET_PATH.into());
        let ca_pem = Path::new(&ca_file)
            .exists()
            .then(|| {
                std::fs::read_to_string(&ca_file).map_err(|e| format!("cannot read the CA: {e}"))
            })
            .transpose()?;
        let base = format!("{}{RUNNER_API}/{trip}", url.trim_end_matches('/'));
        Self::resume(&base, token.trim(), ca_pem.as_deref())
    }

    pub fn resume(base: &str, token: &str, ca_pem: Option<&str>) -> Result<Self, String> {
        let url = Url::parse(base).map_err(|e| format!("bad coordinator URL: {e}"))?;
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err("the coordinator URL has to be https".into());
        }
        let ca = ca_pem
            .map(|pem| Certificate::from_pem(pem.as_bytes()).map_err(|e| format!("bad CA: {e}")))
            .transpose()?;
        let builder = || {
            let builder = reqwest::Client::builder()
                .use_rustls_tls()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10));
            match &ca {
                Some(ca) => builder
                    .tls_built_in_root_certs(false)
                    .add_root_certificate(ca.clone()),
                None => builder,
            }
        };
        let no_client = |e: reqwest::Error| format!("no HTTP client: {e}");
        Ok(Self {
            client: builder()
                .read_timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(no_client)?,
            uploads: builder().build().map_err(no_client)?,
            base: base.to_string(),
            token: token.to_string(),
            ca_pem: ca_pem.map(str::to_string),
        })
    }

    async fn once(
        &self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Response, Failure> {
        let mut request = self
            .client
            .request(method, format!("{}/{path}", self.base))
            .bearer_auth(&self.token)
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .timeout(REQUEST_TIMEOUT)
                .body(body.to_vec());
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => Ok(response),
            Ok(response) => Err(refused(path, response.status())),
            Err(error) => Err(unreachable(path, &error)),
        }
    }

    pub async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        until: Instant,
    ) -> Result<T, String> {
        let response = persist(until, || self.once(Method::GET, path, None)).await?;
        let bytes = response.bytes().await.map_err(|e| format!("{path}: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
    }

    pub async fn download(
        &self,
        path: &str,
        out: &Path,
        limit: u64,
        until: Instant,
    ) -> Result<(), String> {
        let mut response = persist(until, || self.once(Method::GET, path, None)).await?;
        let mut file = tokio::fs::File::create(out)
            .await
            .map_err(|e| format!("{path}: {e}"))?;
        let mut total = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(|e| format!("{path}: {e}"))? {
            total += chunk.len() as u64;
            if total > limit {
                return Err(format!("{path}: more than {limit} bytes"));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("{path}: {e}"))?;
        }
        file.flush().await.map_err(|e| format!("{path}: {e}"))
    }

    pub async fn upload(&self, path: &str, file: &Path, until: Instant) -> Result<(), String> {
        persist(until, || async {
            let body = tokio::fs::File::open(file)
                .await
                .map_err(|e| Failure::Fatal(format!("{path}: {e}")))?;
            let length = body
                .metadata()
                .await
                .map_err(|e| Failure::Fatal(format!("{path}: {e}")))?
                .len();
            let sent = self
                .uploads
                .put(format!("{}/{path}", self.base))
                .bearer_auth(&self.token)
                .header(PROTOCOL_HEADER, PROTOCOL_VERSION)
                .header("content-length", length)
                .body(reqwest::Body::wrap_stream(ReaderStream::new(body)))
                .send()
                .await;
            match sent {
                Ok(response) if response.status().is_success() => Ok(()),
                Ok(response) => Err(refused(path, response.status())),
                Err(error) => Err(unreachable(path, &error)),
            }
        })
        .await
    }

    pub async fn post_logs(&self, batch: &[LogChunk]) -> Result<Option<u64>, Failure> {
        let body = serde_json::to_vec(batch).map_err(|e| Failure::Fatal(format!("logs: {e}")))?;
        let bytes = self
            .once(Method::POST, "logs", Some(&body))
            .await?
            .bytes()
            .await
            .map_err(|e| Failure::Retry(format!("logs: {e}")))?;
        Ok(serde_json::from_slice::<LogAck>(&bytes)
            .ok()
            .map(|ack| ack.stored_seq))
    }

    pub async fn report(
        &self,
        report: &FinalReport,
        until: Instant,
        mid_line: bool,
    ) -> Result<(), String> {
        let mut stdout = tokio::io::stdout();
        let _ = stdout
            .write_all(
                format!(
                    "{}{}\n",
                    if mid_line { "\n" } else { "" },
                    report_line(&self.token, report)
                )
                .as_bytes(),
            )
            .await;
        let _ = stdout.flush().await;
        let body = serde_json::to_vec(report).map_err(|e| format!("report: {e}"))?;
        persist(until, || self.once(Method::POST, "report", Some(&body)))
            .await
            .map(drop)
    }

    pub async fn resend(&self, report: &FinalReport) -> Result<(), String> {
        let body = serde_json::to_vec(report).map_err(|e| format!("report: {e}"))?;
        self.once(Method::POST, "report", Some(&body))
            .await
            .map(drop)
            .map_err(|failure| match failure {
                Failure::Fatal(message) | Failure::Retry(message) => message,
            })
    }
}
