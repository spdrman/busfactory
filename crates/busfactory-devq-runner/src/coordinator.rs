//! The runner's end of the protocol in [`busfactory_devq_core::report`]. The token never leaves over
//! plain HTTP (loopback aside), is never followed through a redirect and is never printed.

use std::path::Path;
use std::time::Duration;

use busfactory_devq_core::report::{CA_SECRET_PATH, RUNNER_API, TOKEN_SECRET_PATH};
use reqwest::{Certificate, Method, Response, Url};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

const TRIES: u32 = 4;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Coordinator {
    client: reqwest::Client,
    /// The same without a read timeout, which would also count while a large file is being sent.
    uploads: reqwest::Client,
    pub base: String,
    pub token: String,
    pub ca_pem: Option<String>,
}

impl Coordinator {
    pub fn connect(url: &str, attempt: &str) -> Result<Self, String> {
        let token_file =
            std::env::var_os("DEVQ_TOKEN_FILE").unwrap_or_else(|| TOKEN_SECRET_PATH.into());
        let token = std::fs::read_to_string(&token_file)
            .map_err(|e| format!("cannot read the job token: {e}"))?;
        let ca_file = std::env::var_os("DEVQ_CA_FILE").unwrap_or_else(|| CA_SECRET_PATH.into());
        let ca_pem = Path::new(&ca_file)
            .exists()
            .then(|| {
                std::fs::read_to_string(&ca_file).map_err(|e| format!("cannot read the CA: {e}"))
            })
            .transpose()?;
        let base = format!("{}{RUNNER_API}/{attempt}", url.trim_end_matches('/'));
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

    /// Retries what may pass by itself: no connection, or a 5xx.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Response, String> {
        let mut last = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200 << attempt)).await;
            }
            let mut request = self
                .client
                .request(method.clone(), format!("{}/{path}", self.base))
                .bearer_auth(&self.token);
            if let Some(body) = &body {
                request = request
                    .header("content-type", "application/json")
                    .timeout(REQUEST_TIMEOUT)
                    .body(body.clone());
            }
            match request.send().await {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    last = format!("{path}: HTTP {}", response.status().as_u16());
                    if !response.status().is_server_error() {
                        break;
                    }
                }
                Err(error) => last = format!("{path}: {error:?}"),
            }
        }
        Err(last)
    }

    pub async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let bytes = self
            .send(Method::GET, path, None)
            .await?
            .bytes()
            .await
            .map_err(|e| format!("{path}: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
    }

    /// Streams into `out`, giving up past `limit` bytes.
    pub async fn download(&self, path: &str, out: &Path, limit: u64) -> Result<(), String> {
        let mut response = self.send(Method::GET, path, None).await?;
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

    /// Sends a file's bytes. No deadline on the whole request: it takes as long as the file is big.
    pub async fn upload(&self, path: &str, file: &Path) -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..TRIES {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200 << attempt)).await;
            }
            let body = tokio::fs::File::open(file)
                .await
                .map_err(|e| format!("{path}: {e}"))?;
            let length = body
                .metadata()
                .await
                .map_err(|e| format!("{path}: {e}"))?
                .len();
            let sent = self
                .uploads
                .put(format!("{}/{path}", self.base))
                .bearer_auth(&self.token)
                .header("content-length", length)
                .body(reqwest::Body::wrap_stream(ReaderStream::new(body)))
                .send()
                .await;
            match sent {
                Ok(response) if response.status().is_success() => return Ok(()),
                Ok(response) => {
                    last = format!("{path}: HTTP {}", response.status().as_u16());
                    // 429: the coordinator still counts an earlier try of this attempt's as open.
                    let busy = response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS;
                    if !busy && !response.status().is_server_error() {
                        break;
                    }
                }
                Err(error) => last = format!("{path}: {error:?}"),
            }
        }
        Err(last)
    }

    pub async fn post<T: serde::Serialize + ?Sized>(
        &self,
        path: &str,
        body: &T,
    ) -> Result<(), String> {
        let body = serde_json::to_vec(body).map_err(|e| format!("{path}: {e}"))?;
        self.send(Method::POST, path, Some(body)).await.map(drop)
    }
}
