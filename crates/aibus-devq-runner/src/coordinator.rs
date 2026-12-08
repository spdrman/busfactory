//! The runner's end of the protocol in [`aibus_devq_core::report`]. The token never leaves over
//! plain HTTP (loopback aside), is never followed through a redirect and is never printed.

use std::path::Path;
use std::time::Duration;

use aibus_devq_core::report::{CA_SECRET_PATH, RUNNER_API, TOKEN_SECRET_PATH};
use reqwest::{Certificate, Method, Response, Url};
use tokio::io::AsyncWriteExt;

const TRIES: u32 = 4;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Coordinator {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl Coordinator {
    pub fn connect(url: &str, attempt: &str) -> Result<Self, String> {
        let url = Url::parse(url).map_err(|e| format!("bad coordinator URL: {e}"))?;
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err("the coordinator URL has to be https".into());
        }
        let token_file =
            std::env::var_os("DEVQ_TOKEN_FILE").unwrap_or_else(|| TOKEN_SECRET_PATH.into());
        let token = std::fs::read_to_string(&token_file)
            .map_err(|e| format!("cannot read the job token: {e}"))?;
        let mut builder = reqwest::Client::builder()
            .use_rustls_tls()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(REQUEST_TIMEOUT);
        let ca_file = std::env::var_os("DEVQ_CA_FILE").unwrap_or_else(|| CA_SECRET_PATH.into());
        if Path::new(&ca_file).exists() {
            let pem = std::fs::read(&ca_file).map_err(|e| format!("cannot read the CA: {e}"))?;
            let ca = Certificate::from_pem(&pem).map_err(|e| format!("bad CA: {e}"))?;
            builder = builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(ca);
        }
        Ok(Self {
            client: builder
                .build()
                .map_err(|e| format!("no HTTP client: {e}"))?,
            base: format!(
                "{}{RUNNER_API}/{attempt}",
                url.as_str().trim_end_matches('/')
            ),
            token: token.trim().to_string(),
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

    pub async fn post<T: serde::Serialize + ?Sized>(
        &self,
        path: &str,
        body: &T,
    ) -> Result<(), String> {
        let body = serde_json::to_vec(body).map_err(|e| format!("{path}: {e}"))?;
        self.send(Method::POST, path, Some(body)).await.map(drop)
    }
}
