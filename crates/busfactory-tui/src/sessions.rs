//! The file side of `/sessions` and `/tap` (#355), the way `runs` is for `/runs`. The reducer
//! cannot read files or start `claude agents --json`, so a `Command::Sessions` reaches the
//! terminal loop, which calls `apply` and steps what comes back: the text (`Msg::RecordedRunsLoaded`,
//! the same screen `/runs` uses) and the screen to open. The text is `busfactory_tap::show`'s, the
//! same `busfactory sessions` prints, cleaned of anything a terminal would act on. Read-only: nothing
//! here sends to a session.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_core::Redactor;
use tokio::sync::mpsc;

use busfactory_core::{Command, Msg, Screen, SessionsQuery};
use busfactory_tap::codex::Codex;
use busfactory_tap::others::Other;
use busfactory_tap::{show, Env};

/// What `query` shows. `state` is busfactory's state directory, `config` Claude Code's, `codex` the
/// Codex home when there is one, `others` the other clients installed; `lister` is the
/// `claude agents --json` call, passed in so a test never needs the CLI.
pub fn apply(
    query: &SessionsQuery,
    state: &Path,
    config: &Path,
    codex: Option<&Path>,
    others: &[Other],
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    redactor: &Redactor,
) -> Vec<Msg> {
    if config.as_os_str().is_empty() {
        return vec![Msg::IoError {
            context: "/sessions: cannot tell where Claude Code keeps its config: set CLAUDE_CONFIG_DIR or HOME".into(),
            error: String::new(),
        }];
    }
    let env = Env {
        state: state.to_owned(),
        config: config.to_owned(),
    };
    let codex = codex.map(|home| Codex { home: home.into() });
    let shown = match query {
        SessionsQuery::List => {
            let text = show::list_with(&env, lister, codex.as_ref(), redactor);
            show::others_list(text, others, redactor).map(|t| ("sessions".to_owned(), t))
        }
        SessionsQuery::Tap(s) => show::tap_with(&env, lister, codex.as_ref(), redactor, s)
            .or_else(|why| show::other_tap(&env, others, redactor, s).ok_or(why))
            .map(|t| (format!("tap {}", busfactory_trace::view::clean(s, 40)), t)),
    };
    match shown {
        Ok((title, text)) => vec![
            Msg::RecordedRunsLoaded { title, text },
            Msg::Command(Command::OpenScreen(Screen::Runs)),
        ],
        Err(why) => vec![Msg::IoError {
            context: format!("/sessions: {}", busfactory_trace::view::clean(&why, 200)),
            error: String::new(),
        }],
    }
}

/// What the loop knows about where things are: busfactory's state directory, the CLI's config
/// directory (`None` when neither `CLAUDE_CONFIG_DIR` nor `HOME` is set) and the session's redactor.
#[derive(Clone)]
pub struct Setup {
    pub state: PathBuf,
    pub config: Option<PathBuf>,
    /// `CODEX_HOME`, else `~/.codex`.
    pub codex: Option<PathBuf>,
    /// The other clients installed here (#348).
    pub others: Vec<Other>,
    pub redactor: Redactor,
}

/// Runs `apply` on a thread of its own and sends what it made to `tx`, so `claude agents --json`
/// never holds the screen. Returns at once.
pub fn spawn(
    query: &SessionsQuery,
    setup: &Setup,
    lister: Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>,
    tx: mpsc::Sender<Msg>,
) {
    let (query, setup) = (query.clone(), setup.clone());
    std::thread::spawn(move || {
        let config = setup.config.clone().unwrap_or_default();
        for m in apply(
            &query,
            &setup.state,
            &config,
            setup.codex.as_deref(),
            &setup.others,
            &*lister,
            &setup.redactor,
        ) {
            if tx.blocking_send(m).is_err() {
                return;
            }
        }
    });
}
