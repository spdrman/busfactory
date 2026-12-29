use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use busfactory_core::live::{
    frame, CliEnd, CliError, CliEvent, CliHost, CliLaunch, CliState, Hook, LiveCli, Screen,
    SessionStart, Signal, Usage, Watch,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};

#[derive(Clone, Debug)]
pub enum Play {
    Hook(Value),
    Usage(Usage),
    Screen(Vec<String>),
    AwaitPrompt,
    AwaitPerson,
    UsageWhileStopping(Usage),
    Exit(CliEnd),
}

struct Inner {
    watch: Watch,
    screen: Screen,
    prompts: VecDeque<String>,
    keys: Vec<Vec<u8>>,
    at_the_end: Option<Usage>,
}

pub struct FakeCli {
    pub launch: CliLaunch,
    inner: Mutex<Inner>,
    wake: Notify,
    events: mpsc::Sender<CliEvent>,
}

impl FakeCli {
    pub fn keys(&self) -> Vec<Vec<u8>> {
        self.inner.lock().unwrap().keys.clone()
    }

    async fn signal(&self, signal: Signal) {
        let events = self.inner.lock().unwrap().watch.apply(signal);
        for event in events {
            let _ = self.events.send(event).await;
        }
    }

    async fn hook(&self, mut event: Value) {
        if event["session_id"].is_null() {
            let (SessionStart::New(id) | SessionStart::Resume(id)) = self.launch.session;
            event["session_id"] = json!(id);
        }
        let hook = Hook::parse(event.to_string().as_bytes()).expect("a scripted hook event");
        self.signal(Signal::Hook(hook)).await;
    }

    async fn play(&self, script: Vec<Play>) {
        let mut answered = 0;
        for step in script {
            match step {
                Play::Hook(event) => self.hook(event).await,
                Play::Usage(usage) => {
                    let _ = self.events.send(CliEvent::Usage { usage }).await;
                }
                Play::UsageWhileStopping(usage) => {
                    self.inner.lock().unwrap().at_the_end = Some(usage);
                }
                Play::Screen(lines) => {
                    let screen = &mut self.inner.lock().unwrap().screen;
                    screen.revision += 1;
                    screen.lines = lines;
                }
                Play::AwaitPrompt => loop {
                    let prompt = self.inner.lock().unwrap().prompts.pop_front();
                    if let Some(prompt) = prompt {
                        let event =
                            json!({ "hook_event_name": "UserPromptSubmit", "prompt": prompt });
                        self.hook(event).await;
                        break;
                    }
                    self.wake.notified().await;
                },
                Play::AwaitPerson => {
                    while self.inner.lock().unwrap().keys.len() <= answered {
                        self.wake.notified().await;
                    }
                    answered += 1;
                }
                Play::Exit(end) => self.signal(Signal::Ended(end)).await,
            }
        }
    }
}

#[async_trait::async_trait]
impl LiveCli for FakeCli {
    fn pid(&self) -> u32 {
        0
    }

    fn state(&self) -> CliState {
        self.inner.lock().unwrap().watch.state().clone()
    }

    fn screen(&self) -> Screen {
        self.inner.lock().unwrap().screen.clone()
    }

    fn resize(&self, _cols: u16, _rows: u16) -> Result<(), CliError> {
        Ok(())
    }

    async fn prompt(&self, delivery: uuid::Uuid, stop: &str, text: &str) -> Result<(), CliError> {
        let typed = frame(delivery, stop, text)?;
        {
            let mut inner = self.inner.lock().unwrap();
            match inner.watch.state() {
                CliState::Idle => {}
                CliState::Ended { .. } => return Err(CliError::Ended),
                other => return Err(CliError::NotIdle(other.clone())),
            }
            inner
                .prompts
                .push_back([typed.head, typed.paste, typed.tail].concat());
        }
        self.wake.notify_one();
        Ok(())
    }

    async fn person_typed(&self, bytes: &[u8]) -> Result<(), CliError> {
        if matches!(self.state(), CliState::Ended { .. }) {
            return Err(CliError::Ended);
        }
        self.inner.lock().unwrap().keys.push(bytes.to_vec());
        self.signal(Signal::PersonTyped).await;
        self.wake.notify_one();
        Ok(())
    }

    async fn stop(&self, _grace: Duration) -> CliEnd {
        let usage = self.inner.lock().unwrap().at_the_end.take();
        if let Some(usage) = usage {
            let _ = self.events.send(CliEvent::Usage { usage }).await;
        }
        self.signal(Signal::Ended(CliEnd::Stopped)).await;
        match self.state() {
            CliState::Ended { end } => end,
            _ => CliEnd::Stopped,
        }
    }
}

#[derive(Default)]
pub struct FakeCliHost {
    scripts: Mutex<VecDeque<Vec<Play>>>,
    started: Mutex<Vec<Arc<FakeCli>>>,
}

impl FakeCliHost {
    pub fn new(scripts: impl IntoIterator<Item = Vec<Play>>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into_iter().collect()),
            started: Mutex::default(),
        }
    }

    pub fn started(&self) -> Vec<Arc<FakeCli>> {
        self.started.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl CliHost for FakeCliHost {
    async fn start(
        &self,
        launch: CliLaunch,
        events: mpsc::Sender<CliEvent>,
    ) -> Result<Arc<dyn LiveCli>, CliError> {
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| CliError::Refused("the fake has no script left".to_owned()))?;
        let (SessionStart::New(session) | SessionStart::Resume(session)) = launch.session;
        let cli = Arc::new(FakeCli {
            launch,
            inner: Mutex::new(Inner {
                watch: Watch::new(session),
                screen: Screen::default(),
                prompts: VecDeque::new(),
                keys: Vec::new(),
                at_the_end: None,
            }),
            wake: Notify::new(),
            events,
        });
        self.started.lock().unwrap().push(cli.clone());
        let player = cli.clone();
        tokio::spawn(async move { player.play(script).await });
        Ok(cli)
    }
}
