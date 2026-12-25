//! What the lead's shift needs to consult the instructor and the navigator (01 section 7): their models
//! and accounts, their settings, and the shift log every shift of the session writes to.
//!
//! An `Assist` is built at startup and shared by every shift's `ShiftDeps`. Only the lead consults
//! anyone; the other shifts just keep the shift log.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use busfactory_provider::{
    ChatRequest, ChatResponse, Provider, ProviderError, ProviderErrorKind, StreamChunk,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::credentials::CredentialSource;
use crate::driver::DriverDef;
use crate::ids::{AccountName, JunctionId, ModelId};
use crate::instructor::ShiftLog;
use crate::msg::ModelTarget;
use crate::run::Fallback;
use crate::run::STREAM_CAPACITY;

/// A model on an account: how the instructor and the navigator reach theirs. Each has its own, apart
/// from the lead's.
#[derive(Clone)]
pub struct Seat {
    pub provider: Arc<dyn Provider>,
    pub creds: Arc<dyn CredentialSource>,
    pub model: ModelId,
    pub account: AccountName,
    /// Where a request goes when `account` fails before answering (F9).
    pub fallback: Option<Arc<Fallback>>,
}

#[derive(Clone)]
pub struct InstructorSeat {
    pub seat: Seat,
    /// The `instructor` definition: its prompt, tool list and custom checkpoints.
    pub def: DriverDef,
    /// The built-in checkpoints `[instructor] checkpoints` leaves on.
    pub enabled: Vec<String>,
    pub packet_max_tokens: u64,
}

#[derive(Clone)]
pub struct NavigatorSeat {
    pub seat: Seat,
    /// The `navigator` definition's prompt.
    pub system: String,
    pub threshold: f32,
    pub max_per_turn: u32,
    /// `navigator.label`: what the notes the navigator leaves in the conversation call it.
    pub label: String,
}

pub struct Assist {
    pub instructor: Option<InstructorSeat>,
    pub navigator: Option<NavigatorSeat>,
    pub shift_log: ShiftLog,
    junctions: AtomicU64,
    /// What `/instructor` and `/navigator` chose, over the seats above: `None` is no choice yet,
    /// `Some(None)` is the seat turned off.
    chosen_instructor: Mutex<Option<Option<Seat>>>,
    chosen_navigator: Mutex<Option<Option<Seat>>>,
}

impl Assist {
    pub fn new(instructor: Option<InstructorSeat>, navigator: Option<NavigatorSeat>) -> Arc<Self> {
        Arc::new(Self {
            instructor,
            navigator,
            shift_log: ShiftLog::default(),
            junctions: AtomicU64::new(0),
            chosen_instructor: Mutex::default(),
            chosen_navigator: Mutex::default(),
        })
    }

    /// `/instructor` or `/navigator`: from the next consultation on, the seat uses `seat`, or is off
    /// for `None`. A seat the session started without cannot be switched on this way, since it
    /// has no definition to speak from.
    pub fn switch(&self, target: ModelTarget, seat: Option<Seat>) {
        let slot = match target {
            ModelTarget::Instructor => &self.chosen_instructor,
            ModelTarget::Navigator => &self.chosen_navigator,
            ModelTarget::Lead | ModelTarget::Run(_) => return,
        };
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(seat);
    }

    /// The instructor as it is now: its definition with the model it was last switched to, or
    /// `None` when it was never configured or has been turned off.
    pub fn instructor_now(&self) -> Option<InstructorSeat> {
        let base = self.instructor.as_ref()?;
        match &*self
            .chosen_instructor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            None => Some(base.clone()),
            Some(None) => None,
            Some(Some(seat)) => Some(InstructorSeat {
                seat: seat.clone(),
                ..base.clone()
            }),
        }
    }

    pub fn navigator_now(&self) -> Option<NavigatorSeat> {
        let base = self.navigator.as_ref()?;
        match &*self
            .chosen_navigator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            None => Some(base.clone()),
            Some(None) => None,
            Some(Some(seat)) => Some(NavigatorSeat {
                seat: seat.clone(),
                ..base.clone()
            }),
        }
    }

    /// The next junction number: the session's lifetime count of navigator questions.
    pub fn next_junction(&self) -> JunctionId {
        JunctionId(self.junctions.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

/// One completion on `seat`. Returns the response and the logprobs the provider streamed. When
/// the seat's account fails with a kind its fallback answers to, the same request goes to the
/// next account (F9); the lead is not waiting on this beyond the one extra request.
pub async fn complete(
    seat: &Seat,
    req: ChatRequest,
    cancel: &CancellationToken,
) -> Result<(ChatResponse, Vec<(String, f32)>), ProviderError> {
    let mut tried = vec![seat.account.clone()];
    let mut on = (
        seat.provider.clone(),
        seat.creds.clone(),
        seat.account.clone(),
        req.model.clone(),
    );
    loop {
        let mut req = req.clone();
        req.model = on.3.clone();
        let e = match complete_on(&on.0, &*on.1, req, cancel).await {
            Ok(done) => return Ok(done),
            Err(e) => e,
        };
        let Some(to) = seat
            .fallback
            .as_ref()
            .and_then(|f| f.next(&on.2, &tried, &e))
        else {
            return Err(e);
        };
        tried.push(to.account.clone());
        on = (to.provider, to.creds, to.account, to.model);
    }
}

async fn complete_on(
    provider: &Arc<dyn Provider>,
    creds: &dyn CredentialSource,
    req: ChatRequest,
    cancel: &CancellationToken,
) -> Result<(ChatResponse, Vec<(String, f32)>), ProviderError> {
    let creds = creds
        .credential()
        .map_err(|e| ProviderError::new(ProviderErrorKind::Auth, e.to_string()))?;
    let (out, mut chunks) = mpsc::channel(STREAM_CAPACITY);
    let call = provider.stream(&creds, req, out, cancel.clone());
    tokio::pin!(call);
    let mut logprobs = Vec::new();
    let mut keep = |chunk| {
        if let StreamChunk::Logprob { token, logprob } = chunk {
            logprobs.push((token, logprob));
        }
    };
    let resp = loop {
        tokio::select! {
            r = &mut call => break r,
            Some(chunk) = chunks.recv() => keep(chunk),
        }
    };
    while let Ok(chunk) = chunks.try_recv() {
        keep(chunk);
    }
    resp.map(|r| (r, logprobs))
}
