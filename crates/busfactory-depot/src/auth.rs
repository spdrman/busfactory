//! Who is calling. Tokens live in a file only the coordinator's account can read; a request
//! carries one as a bearer token, and every passenger belongs to the principal that submitted it.

use std::io::Write;
use std::path::Path;

use busfactory_depot_core::{DepotError, ErrorCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// An authenticated caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub name: String,
    /// Sees and manages everybody's passengers; others only their own.
    pub operator: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    principal: String,
    token: String,
    #[serde(default)]
    operator: bool,
    #[serde(default)]
    load_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenFile {
    tokens: Vec<Entry>,
}

/// Token digests only: the tokens themselves are dropped once read.
pub struct Tokens {
    callers: Vec<([u8; 32], Principal)>,
    load_reporters: Vec<[u8; 32]>,
}

fn invalid(message: String) -> DepotError {
    DepotError::new(ErrorCode::InvalidConfig, message)
}

/// A new file nobody else can read.
fn write_private(path: &Path, contents: &str) -> Result<(), DepotError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut f| f.write_all(contents.as_bytes()))
        .map_err(|e| invalid(format!("cannot write {}: {e}", path.display())))
}

impl Tokens {
    /// `{"tokens":[{"principal":"ci","token":"...","operator":false}]}`. Refused when others can
    /// read it.
    pub fn load(path: &Path) -> Result<Self, DepotError> {
        let cannot = |e: std::io::Error| invalid(format!("cannot read {}: {e}", path.display()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .map_err(cannot)?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                return Err(invalid(format!(
                    "{} can be read by others; chmod 600 it",
                    path.display()
                )));
            }
        }
        let text = std::fs::read_to_string(path).map_err(cannot)?;
        // The parser's message may quote the file, so it is not passed on.
        let file: TokenFile = serde_json::from_str(&text).map_err(|e| {
            invalid(format!(
                "{}: not a token file (line {})",
                path.display(),
                e.line()
            ))
        })?;
        if file
            .tokens
            .iter()
            .any(|t| t.token.len() < 16 || t.principal.is_empty())
        {
            return Err(invalid(format!(
                "{}: every entry needs a principal and a token of at least 16 characters",
                path.display()
            )));
        }
        let (reporters, callers): (Vec<Entry>, Vec<Entry>) =
            file.tokens.into_iter().partition(|t| t.load_only);
        Ok(Self {
            callers: callers
                .into_iter()
                .map(|t| {
                    let digest = Sha256::digest(t.token.as_bytes()).into();
                    (
                        digest,
                        Principal {
                            name: t.principal,
                            operator: t.operator,
                        },
                    )
                })
                .collect(),
            load_reporters: reporters
                .into_iter()
                .map(|t| Sha256::digest(t.token.as_bytes()).into())
                .collect(),
        })
    }

    /// For a coordinator without `server.tokens_file`: `<state>/tokens.json`, made on first start
    /// with one operator, `local`, whose token is also put in `<state>/client.token`.
    pub fn load_or_create(state_dir: &Path) -> Result<Self, DepotError> {
        let path = state_dir.join("tokens.json");
        if !path.exists() {
            let token: String = rand::random::<[u8; 32]>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let client = state_dir.join("client.token");
            if !client.exists() {
                write_private(&client, &token)?;
            }
            let token = std::fs::read_to_string(&client)
                .map_err(|e| invalid(format!("cannot read {}: {e}", client.display())))?;
            let guard = state_dir.join("guard.token");
            if !guard.exists() {
                let load_token: String = rand::random::<[u8; 32]>()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                write_private(&guard, &load_token)?;
            }
            let load_token = std::fs::read_to_string(&guard)
                .map_err(|e| invalid(format!("cannot read {}: {e}", guard.display())))?;
            let file = TokenFile {
                tokens: vec![
                    Entry {
                        principal: "local".into(),
                        token: token.trim().into(),
                        operator: true,
                        load_only: false,
                    },
                    Entry {
                        principal: "guard".into(),
                        token: load_token.trim().into(),
                        operator: false,
                        load_only: true,
                    },
                ],
            };
            write_private(
                &path,
                &serde_json::to_string_pretty(&file).unwrap_or_default(),
            )?;
        }
        Self::load(&path)
    }

    pub fn reports_load(&self, header: Option<&str>) -> bool {
        let Some(token) = header.and_then(|h| h.strip_prefix("Bearer ")) else {
            return false;
        };
        let digest: [u8; 32] = Sha256::digest(token.trim().as_bytes()).into();
        self.load_reporters
            .iter()
            .fold(false, |found, known| found | bool::from(known.ct_eq(&digest)))
    }

    /// The caller behind an `Authorization` header. Compares digests in constant time.
    pub fn check(&self, header: Option<&str>) -> Result<Principal, DepotError> {
        let refused =
            || DepotError::new(ErrorCode::Unauthenticated, "a valid bearer token is needed");
        let token = header
            .and_then(|h| h.strip_prefix("Bearer "))
            .ok_or_else(refused)?;
        let digest: [u8; 32] = Sha256::digest(token.trim().as_bytes()).into();
        self.callers
            .iter()
            .fold(None, |found, (known, who)| {
                if bool::from(known.ct_eq(&digest)) {
                    Some(who)
                } else {
                    found
                }
            })
            .cloned()
            .ok_or_else(refused)
    }
}
