use sea_orm::prelude::DateTimeUtc;
use serde::Serialize;
use tokio::sync::broadcast;
use utoipa::ToSchema;

use crate::services::llm::{Generation, PromptProgress};
use crate::facade::blueprint::events::BlueprintEvent;

/// How many undelivered events a slow subscriber may fall behind by before it starts
/// missing the oldest ones. Events are tiny and come a few at a time (a run's messages and tool
/// calls, a finished background job), so this only ever matters for a connection stalled for a long time.
const CHANNEL_CAPACITY: usize = 256;

/// Something the backend tells every connected frontend about, outside any request it
/// was asked to answer — see `GET /api/live`. Deliberately just a hint that something
/// changed (which chat, which job), never the content itself: the actual data is always
/// read back through the normal API, so a missed or duplicated event can't leave a
/// client with wrong data, only a late refresh. The one exception is `ReplyPiece`, which carries
/// the text of a reply being written, for show only: the complete reply is read back as a stored
/// message all the same, and replaces whatever the pieces showed (missed pieces only show less).
///
/// Adding an event is adding a variant here and nothing else on the backend: every
/// event goes out on the same stream as an unnamed SSE message whose JSON carries its
/// `type`, and anything that wants to publish one already has the bus — routes through
/// `AppState::events`, tools through `ToolContext::events`, a service through the
/// `Arc<EventBus>` handed to its constructor (see `JobStore`). The frontend side is one
/// line in the `ServerEvent` union in `hooks/useServerEvents.ts`.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Blueprint { event: BlueprintEvent },
    /// A background job stopped on its own (exited, or was lost) and hasn't been
    /// reported to its chat's model yet — see `JobStore::claim_unnotified`.
    JobFinished { chat_id: i64, job_id: i64 },
    /// A model call in `chat_id`'s turn just finished, generating `eval_tokens` tokens
    /// (its Ollama `eval_count`) at a running context usage of `prompt_tokens` (its
    /// Ollama `prompt_eval_count`, `None` when Ollama didn't report one) — a spend hint
    /// for the live "thinking" indicator and, via `prompt_tokens`, the only way the
    /// context-usage bar in the header can move *during* a multi-tool-call turn: a
    /// turn's own `ChatOut` (with the same two numbers) only reaches the frontend once
    /// the whole turn is done, but several Ollama calls can happen inside one turn (a
    /// tool call, then another, then the final reply), each with its own numbers. The
    /// counts arrive in model-call granularity, not per token: Ollama is called
    /// non-streaming, so each jumps by a chunk each time a call returns. Clients sum the
    /// `eval_tokens` deltas for the duration of one turn but take `prompt_tokens` as-is
    /// (it's already cumulative, not a delta).
    TurnProgress { chat_id: i64, eval_tokens: u64, prompt_tokens: Option<u64>, step: u32 },
    /// A run (the backend's loop of model calls and tool calls for one chat) started.
    RunStarted {
        chat_id: i64,
        /// The chat that started this one as a sub-agent, so a page with no row for it can show the work on that one.
        parent_chat_id: Option<i64>,
        #[schema(value_type = String, format = "date-time")]
        started_at: DateTimeUtc,
    },
    /// Messages were stored in the chat (the user's, a reply, a tool result, a notice): read the ones
    /// newer than the last one the client has.
    MessagesChanged { chat_id: i64 },
    /// A prompt was added to, taken from, or dropped out of the chat's waiting queue. Read `GET /api/agent/turn`.
    QueueChanged { chat_id: i64 },
    /// A tool call is about to run.
    ToolStarted { chat_id: i64, tool_name: String },
    /// The run on the chat ended, and why. For `waiting_for_permission`, `GET /api/agent/turn` says what is asked.
    RunEnded {
        chat_id: i64,
        reason: RunEndReason,
        detail: Option<String>,
        /// When the run started, and the tokens its model calls generated: "stopped after 2m 10s, 3.4k tokens".
        #[schema(value_type = String, format = "date-time")]
        started_at: DateTimeUtc,
        eval_tokens: u64,
        /// The HTTP status the failure would have had (423 when the model server is in use by someone else).
        status: Option<u16>,
    },
    /// The user created a chat (not a sub-agent's or a plugin's): the chat list of their other open pages gets it.
    ChatCreated { chat_id: i64 },
    /// The chat holds a new suggestion of what the user might write next: read it with `GET /api/chats?id=`.
    SuggestionReady { chat_id: i64 },
    /// The user renamed a chat; `name` is what it is called now.
    ChatRenamed { chat_id: i64, name: String },
    /// The user deleted a chat. The stream still delivers this one: a deleted chat is the user's all the same.
    ChatDeleted { chat_id: i64 },
    /// Messages were taken out of the chat (a rewind, or the reply a regenerate replaced): pages showing it drop them.
    MessagesRemoved { chat_id: i64, message_ids: Vec<i64> },
    /// What the model wrote since the last piece of the reply it is writing in `chat_id`'s turn (its thinking, its
    /// text), for a page that shows replies as they are written. Sent a few times a second while the reply is
    /// written, not per token. `reply` numbers the run's model calls and `seq` the reply's pieces from 1, so a page
    /// that joined midway (from `GET /api/agent/turn`'s `reply`) or missed one can tell. For show only; see the note
    /// on `ServerEvent`.
    ReplyPiece { chat_id: i64, reply: u32, seq: u32, thinking: String, text: String },
    /// The reply being written in `chat_id`'s turn was unusable and is asked for again: what its pieces showed goes.
    ReplyRestart { chat_id: i64 },
    /// The user looked at the chat: its note of how the last run ended (`unseen_end`) was cleared. Sent only when
    /// there was one to clear, so every other open page of the same user drops it too.
    ChatSeen { chat_id: i64 },
    /// What the model call in flight in `chat_id`'s run is doing, as a whole snapshot each time: reading the prompt
    /// (it takes a while on a long chat) or generating, with the speed so far. `None` once the call is over. Sent as
    /// the server reports it, the speed a few times a second. For show only, like `ReplyPiece`.
    CallProgress { chat_id: i64, call: Option<CallStatus> },
    /// The lists of steps the work going on in `chat_id`'s run is made of (a compaction, a plan), oldest first, each step
    /// with how it is going: every list there is, as a whole snapshot each time, empty once none is left. Work that
    /// starts while other work goes on (a fold in the middle of a plan) is a list of its own beside it. A snapshot each
    /// time, so a page that missed one is right after the next. Sent whenever a step changes: its state, what it says,
    /// how far it has got, or the model call it makes.
    RunSteps { chat_id: i64, lists: Vec<StepList> },
    /// The model server started loading, became ready, stopped or failed. Not about any one chat:
    /// everyone is told, so a page can say "the model is being applied, don't close it".
    ModelState {
        state: ModelStateKind,
        /// The launch profile that is loading or loaded
        profile_id: Option<i64>,
        /// The model's file name
        model: Option<String>,
        /// Why it failed or stopped, when there is something to say
        detail: Option<String>,
    },
}

/// What a model call is for: the reply itself, or one of the three calls a compaction makes
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    Reply,
    /// The question that asks what to remember about the user, before a fold
    Memory,
    /// The question that makes the model write its working notes before a fold
    Notes,
    Summary,
    Facts,
}

/// The model call in flight: what it is for and how far it has got
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
pub struct CallStatus {
    pub kind: CallKind,
    /// Set once the server has reported on the prompt; `None` from a server that doesn't (Ollama)
    pub prompt: Option<PromptProgress>,
    /// Set once the first token is out
    pub generation: Option<Generation>,
}

/// Work made of steps, as a page lists them: what the work is called and its steps in order
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct StepList {
    /// Names the list within its run
    pub id: u64,
    pub title: String,
    pub steps: Vec<RunStep>,
}

/// One step of a `StepList`. Nothing in it is specific to what the step does: a page draws any step from these fields.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct RunStep {
    /// Names the step within its list
    pub id: String,
    /// What the page calls it
    pub label: String,
    pub state: StepState,
    /// What the step is doing or came to, in a few words: why it was skipped or failed, what it produced
    pub detail: Option<String>,
    /// How far the step has got, when it can count its work
    pub progress: Option<StepProgress>,
    /// The model call the step makes: how far it has got while it runs, what it came to once it ended. Kept with the
    /// step, so a page opened in the middle of the work shows what the finished steps did.
    pub call: Option<CallStatus>,
}

/// How much of a step's work is done
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct StepProgress {
    pub done: u64,
    /// Not known for work that has no end in sight
    pub total: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
    /// Not needed this time (the notes of a chat without tools, a fold that wasn't reached)
    Skipped,
}

/// Why a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    /// A manual fold finished without producing a chat reply.
    Compacted,
    /// The model replied without asking for a tool.
    Answered,
    /// A model call or a store failed; `detail` says what.
    Failed,
    /// The user stopped it.
    Stopped,
    /// The user's step limit was reached and the model was asked to conclude.
    StepLimit,
    /// A tool call needs the user's permission; the run continues with their answer.
    WaitingForPermission,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelStateKind {
    Loading,
    Ready,
    Stopped,
    Failed,
    /// Somebody's request is waiting for the model to be free of the turn that has it
    Queued,
}

impl ServerEvent {
    /// Explicit ownership for events that are not attached to a chat.
    pub fn user_id(&self) -> Option<i64> {
        match self {
            Self::Blueprint { event } => Some(event.user_id()),
            _ => None,
        }
    }

    /// The chat this event is about, or `None` for a global or explicitly user-scoped event. The bus is shared by
    /// every connected user, so the event stream (`routes/events/stream.rs`) delivers a chat's event
    /// only to the owner of that chat — a new variant has to say which chat (and so which user) it
    /// concerns, or be deliberately global, or the stream has no way to keep it from everyone else.
    pub fn chat_id(&self) -> Option<i64> {
        match self {
            ServerEvent::JobFinished { chat_id, .. } => Some(*chat_id),
            ServerEvent::TurnProgress { chat_id, .. } => Some(*chat_id),
            ServerEvent::RunStarted { chat_id, .. } => Some(*chat_id),
            ServerEvent::MessagesChanged { chat_id } => Some(*chat_id),
            ServerEvent::QueueChanged { chat_id } => Some(*chat_id),
            ServerEvent::ToolStarted { chat_id, .. } => Some(*chat_id),
            ServerEvent::RunEnded { chat_id, .. } => Some(*chat_id),
            ServerEvent::ChatSeen { chat_id } => Some(*chat_id),
            ServerEvent::MessagesRemoved { chat_id, .. } => Some(*chat_id),
            ServerEvent::ReplyPiece { chat_id, .. } => Some(*chat_id),
            ServerEvent::ReplyRestart { chat_id } => Some(*chat_id),
            ServerEvent::CallProgress { chat_id, .. } => Some(*chat_id),
            ServerEvent::RunSteps { chat_id, .. } => Some(*chat_id),
            ServerEvent::ChatCreated { chat_id } => Some(*chat_id),
            ServerEvent::ChatRenamed { chat_id, .. } => Some(*chat_id),
            ServerEvent::SuggestionReady { chat_id } => Some(*chat_id),
            ServerEvent::ChatDeleted { chat_id } => Some(*chat_id),
            ServerEvent::ModelState { .. } | ServerEvent::Blueprint { .. } => None,
        }
    }
}

/// One-to-many fan-out of `ServerEvent`s to whoever is connected right now. Nothing is
/// buffered for a client that isn't connected — an event with no subscribers is simply
/// dropped, which is fine because every event is only a hint (see `ServerEvent`) and
/// whatever it points at is still there to be found the next time that client asks.
pub struct EventBus {
    sender: broadcast::Sender<ServerEvent>,
}

impl EventBus {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self { sender }
    }

    pub fn publish(&self, event: ServerEvent) {
        // `Err` only means nobody is subscribed right now — see the type's doc comment.
        let _ = self.sender.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.sender.subscribe()
    }
}
