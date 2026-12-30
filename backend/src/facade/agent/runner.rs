//! The backend's loop of a turn: one run per chat that asks the model, runs the tools it asks for,
//! and asks again until the model answers, the user stops it, a step limit is reached, or a tool
//! needs the user's permission. The browser only starts a run, answers a permission prompt and
//! watches (events and `state`); a closed tab doesn't stop anything.
//!
//! Nothing here waits for a person: a tool call that needs permission ends the run in the state
//! *waiting for permission* (read back from the stored chat), and the answer starts a new run.

use crate::plugins::events::{PluginEvent, PluginEventKind, PluginEvents};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::Mutex as AsyncMutex;

use axum::http::StatusCode;
use sea_orm::prelude::DateTimeUtc;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::notices::Notices;
use super::prompts;
use super::run_tracker::{RunHandle, RunTracker};
use super::suggestion::Suggestion;
use super::tool_calls::ToolCalls;
use super::turn::{Step, StepOut, Turn};
use super::history::History;
use super::pending::{AgentToolCall, Allowance, Decision};
use super::ChatOut;
use tokio::sync::oneshot;
use crate::services::chat_store::{ChatStore, MessageTimings, NewMessage, QueueItem, QueuedMessage, QueuedPrompt};
use crate::services::error::ErrorService;
use crate::services::event_bus::{CallStatus, EventBus, RunEndReason, ServerEvent, StepList};
use crate::services::file_store::FileStore;
use crate::services::llm::ThinkChoice;
use crate::services::settings_store::SettingsStore;
use crate::tools::llm::return_agent::ReturnAgentTool;

/// Model calls a sub-agent gets before its run is cut off. A sub-agent that keeps calling tools
/// without ever answering would otherwise run for as long as the model keeps going, holding the
/// only GPU while the chat that delegated to it waits.
const SUBAGENT_MAX_MODEL_CALLS: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Idle,
    Running,
    /// A tool call needs the user's permission; see `TurnState::pending`.
    WaitingForPermission,
}

/// How the last run on a chat ended, kept until the next one starts so a page that was closed meanwhile
/// can still say why nothing is going on.
#[derive(Clone, Serialize, ToSchema)]
pub struct RunEnded {
    pub reason: RunEndReason,
    /// What failed, for `failed`.
    pub detail: Option<String>,
    #[schema(value_type = String, format = "date-time")]
    pub ended_at: DateTimeUtc,
    /// When the run started and the tokens its model calls generated: "stopped after 2m 10s, 3.4k tokens".
    #[schema(value_type = String, format = "date-time")]
    pub started_at: DateTimeUtc,
    pub eval_tokens: u64,
    /// The HTTP status a `failed` run would have had: 423 means the model server is in use by someone else.
    pub status: Option<u16>,
}

/// What a chat's turn is doing, for a page that was just opened or reloaded.
#[derive(Serialize, ToSchema)]
pub struct TurnState {
    pub status: TurnStatus,
    /// When the run started (while running).
    #[schema(value_type = Option<String>, format = "date-time")]
    pub started_at: Option<DateTimeUtc>,
    /// When the model call in flight started; `None` while a tool runs or between calls.
    #[schema(value_type = Option<String>, format = "date-time")]
    pub call_started_at: Option<DateTimeUtc>,
    /// Tokens the run's finished model calls generated so far.
    pub eval_tokens: u64,
    /// The prompt size the run's last finished model call measured.
    pub prompt_tokens: Option<u64>,
    /// The step the run is on (1 for the first model call) and the user's step limit, when one is set.
    pub step: u32,
    pub step_limit: Option<u32>,
    /// The tool call that is running and since when; both `None` while a model call is in flight.
    pub running_tool: Option<String>,
    #[schema(value_type = Option<String>, format = "date-time")]
    pub tool_started_at: Option<DateTimeUtc>,
    /// While waiting for the user: the tool calls the model asked for that are not run yet, in
    /// order. `Decision::index` points into this list.
    pub pending: Vec<AgentToolCall>,
    pub last_end: Option<RunEnded>,
    /// What the model call in flight has written so far, while it writes; the `reply_piece` events numbered after
    /// `seq` continue it.
    pub reply: Option<ReplySoFarOut>,
    /// What the model call in flight is doing, as last reported (see `ServerEvent::CallProgress`).
    pub call: Option<CallStatus>,
    /// The lists of steps of the work going on (a compaction, a plan), oldest first (see `ServerEvent::RunSteps`).
    pub steps: Vec<StepList>,
    /// Prompts sent while this chat's turn was still going, oldest first. Each starts on its own once the turn
    /// has finished, including a wait for permission. Images are a count: the bytes stay in the queue until the run starts.
    pub queued: Vec<QueuedMessage>,
}

/// A reply being written, as far as its pieces were sent (see `ServerEvent::ReplyPiece`).
#[derive(Serialize, ToSchema)]
pub struct ReplySoFarOut {
    pub number: u32,
    pub seq: u32,
    pub thinking: String,
    pub text: String,
}

/// What `start_prompt` returns at once: the run goes on in the background.
pub struct StartedTurn {
    /// `0` while `queued`: the prompt is not stored yet.
    pub user_message_id: i64,
    pub queued: bool,
    /// Present for a run that started. A queued prompt's handle is already closed.
    pub run: RunHandle,
}

#[derive(Clone, Copy, Default, serde::Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StopTarget {
    #[default]
    Current,
    Queue,
    All,
}

/// Who a run is for, which decides what happens at a tool call that needs permission.
#[derive(Clone, Copy)]
pub enum Policy {
    /// A user's chat: the run ends and waits for the user's answer, unless they have auto-confirm on.
    Attended,
    /// A configured service chat: the caller drives continuations, without suggestions or job wake-ups.
    Service,
    /// A sub-agent's chat: nobody can be asked, so what the escalation offers is granted with auto-confirm
    /// and the call is refused without it. The run also ends at `llm.return_agent`.
    Subagent,
}

/// What a run starts with.
enum Start {
    Compact,
    /// The user's prompt, already stored.
    Prompt { request: Option<i64> },
    /// A finished background job (or sub-agent): its notice is the reason for the run.
    Wake,
    /// The model answers again where it answered last, and the old reply (`replace`) goes once the
    /// new one is stored.
    Regenerate { replace: i64 },
    /// The user's answers to the pending tool calls; they run, then the model is asked again.
    Answer { decisions: Vec<Decision> },
    /// A sub-agent's run continues from what its chat holds.
    Subagent,
}

/// How a run ended.
enum RunEnd {
    Compacted { changed: bool },
    Answered(String),
    StepLimit,
    Stopped,
    WaitingForPermission,
    Failed(ErrorService),
    /// A wake-up with nothing to report: no run took place.
    NothingToDo,
    /// A sub-agent's result (see `SubagentResult`).
    Subagent(SubagentResult),
}

/// How a sub-agent's run ended.
pub(super) enum SubagentResult {
    /// The text it handed back with `llm.return_agent`, or, when it just stopped calling tools,
    /// its last message.
    Answer(String),
    /// It didn't reach an answer (it ran out of model calls, or stopped with nothing to say). The
    /// text says why and carries whatever it had written last, if anything.
    Incomplete(String),
}

/// A sub-agent's attempt to hand its result back that the tool refused (a missing `output`, say).
struct FailedReturn {
    /// What the tool said.
    error: String,
    /// What the sub-agent wrote alongside the call — usually the answer it meant to return.
    attempt: String,
}

/// What running the pending tool calls came to.
enum ToolsOutcome {
    /// Every pending call ran. `returned` is the sub-agent's `llm.return_agent` outcome, if it called it.
    Done { returned: Option<Returned> },
    NeedsPermission,
    Stopped,
}

enum Returned {
    Answer(String),
    Refused(String),
}

/// The claim a run has on its chat until it ends. Dropping it frees the chat — on any exit, a panic included.
struct RunSlot {
    runs: Arc<Mutex<HashMap<i64, RunTracker>>>,
    chat_id: i64,
    run: RunTracker,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        self.runs.lock().unwrap().remove(&self.chat_id);
    }
}

#[derive(Default)]
struct TurnProgress {
    steps: u32,
    plugin_request: Option<i64>,
}

#[derive(Clone)]
pub(super) struct TurnRunner {
    chat_store: Arc<ChatStore>,
    settings_store: Arc<SettingsStore>,
    file_store: Arc<FileStore>,
    events: Arc<EventBus>,
    plugin_events: Arc<PluginEvents>,
    history: History,
    notices: Notices,
    tool_calls: ToolCalls,
    turn: Turn,
    /// Writes what the user might say next, after a run that answered.
    suggestion: Suggestion,
    /// The chats with a run going on: one at a time per chat.
    runs: Arc<Mutex<HashMap<i64, RunTracker>>>,
    /// Serialize a queue change with the handoff between popping a prompt and starting it.
    queues: Arc<Mutex<HashMap<i64, Weak<AsyncMutex<()>>>>>,
    /// The `think` choice each chat's last run started with: a run the backend starts itself (a
    /// finished job) uses the one the user last chose.
    thinks: Arc<Mutex<HashMap<i64, Option<ThinkChoice>>>>,
    last_ends: Arc<Mutex<HashMap<i64, RunEnded>>>,
    /// The model calls a chat's turn has made so far, kept across a wait for permission: the user's step limit is
    /// for the turn, and each answer starts a new run.
    turn_progress: Arc<Mutex<HashMap<i64, TurnProgress>>>,
}

impl TurnRunner {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        chat_store: Arc<ChatStore>,
        settings_store: Arc<SettingsStore>,
        file_store: Arc<FileStore>,
        events: Arc<EventBus>,
        history: History,
        notices: Notices,
        tool_calls: ToolCalls,
        turn: Turn,
        suggestion: Suggestion,
        plugin_events: Arc<PluginEvents>,
    ) -> Self {
        Self {
            chat_store,
            settings_store,
            file_store,
            events,
            history,
            notices,
            tool_calls,
            turn,
            suggestion,
            plugin_events,
            runs: Arc::new(Mutex::new(HashMap::new())),
            queues: Arc::new(Mutex::new(HashMap::new())),
            thinks: Arc::new(Mutex::new(HashMap::new())),
            last_ends: Arc::new(Mutex::new(HashMap::new())),
            turn_progress: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    // ---- starting, stopping, reading ----

    fn queue_lock(&self, chat_id: i64) -> Arc<AsyncMutex<()>> {
        let mut queues = self.queues.lock().unwrap();
        if let Some(lock) = queues.get(&chat_id).and_then(Weak::upgrade) {
            return lock;
        }
        queues.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(AsyncMutex::new(()));
        queues.insert(chat_id, Arc::downgrade(&lock));
        lock
    }

    /// Stores the user's prompt and starts a run that answers it. While the chat's turn is still going
    /// (a run, or a wait for permission), the prompt waits and starts on its own once that turn has
    /// finished. Two tabs can both send; the later one waits behind the earlier.
    pub(super) async fn start_prompt(
        &self,
        chat_id: i64,
        prompt: String,
        images: Vec<String>,
        file_ids: Vec<i64>,
        think: Option<ThinkChoice>,
        policy: Policy,
    ) -> Result<StartedTurn, ErrorService> {
        self.check_chat_policy(chat_id, policy).await?;
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        let item = QueuedPrompt { prompt, images, file_ids, think, ..Default::default() };
        if matches!(policy, Policy::Attended) && (self.has_run(chat_id) || self.waiting_for_permission(chat_id).await?
            || self.chat_store.has_queued_prompt(chat_id).await?) {
            self.enqueue(chat_id, QueueItem::Prompt(item)).await?;
            return Ok(StartedTurn { user_message_id: 0, queued: true, run: RunHandle::closed() });
        }
        self.begin_prompt(self.claim(chat_id)?, item, None, policy).await
    }

    async fn enqueue(&self, chat_id: i64, item: QueueItem) -> Result<i64, ErrorService> {
        let id = self.chat_store.enqueue_prompt(chat_id, item).await?;
        self.events.publish(ServerEvent::QueueChanged { chat_id });
        Ok(id)
    }

    /// The queue id lets a plugin match the eventual answer even if another run is still in progress.
    pub(super) async fn post(&self, chat_id: i64, item: QueueItem) -> Result<i64, ErrorService> {
        self.check_chat_policy(chat_id, Policy::Attended).await?;
        let guard = self.queue_lock(chat_id).lock_owned().await;
        let id = self.enqueue(chat_id, item).await?;
        drop(guard);
        self.wake_queue(chat_id);
        Ok(id)
    }

    fn wake_queue(&self, chat_id: i64) {
        let runner = self.clone();
        tokio::spawn(async move { runner.promote_queue(chat_id).await });
    }

    async fn begin_prompt(&self, slot: RunSlot, item: QueuedPrompt, queue_id: Option<i64>, policy: Policy) -> Result<StartedTurn, ErrorService> {
        let chat_id = slot.chat_id;
        // A call a crash cut short gets its result before this message, so the history stays in order
        if matches!(policy, Policy::Service) {
            self.tool_calls.cancel_pending(chat_id).await?;
        } else {
            self.tool_calls.settle_interrupted(chat_id).await?;
        }

        let request = item.plugin_source.as_ref().and(queue_id);
        let think = item.think.clone();
        let stored = self.store_prompt(chat_id, item, queue_id).await?;
        let run = self.spawn(slot, think, Start::Prompt { request }, policy);
        Ok(StartedTurn { user_message_id: stored, queued: false, run })
    }

    /// Drain history-only messages in order, then start at most one run. A failed
    /// delivery keeps its original position and id until the message transaction commits.
    async fn promote_queue(&self, chat_id: i64) {
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        if self.has_run(chat_id) || self.waiting_for_permission(chat_id).await.unwrap_or(true) {
            return;
        }
        if let Err(e) = self.deliver_waiting(chat_id).await {
            tracing::warn!(chat_id, "queued message delivery failed: {}", e.message.as_deref().unwrap_or("unknown error"));
        }
    }

    async fn deliver_waiting(&self, chat_id: i64) -> Result<(), ErrorService> {
        while let Some((id, item)) = self.chat_store.next_queued_prompt(chat_id).await? {
            self.check_chat_policy(chat_id, Policy::Attended).await?;
            let QueueItem::Prompt(item) = item else {
                let slot = self.claim(chat_id)?;
                if !self.chat_store.delete_queued_prompt(chat_id, id).await? { continue; }
                self.suggestion.cancel(chat_id);
                self.events.publish(ServerEvent::QueueChanged { chat_id });
                self.spawn(slot, None, Start::Compact, Policy::Attended);
                break;
            };
            if item.append_role.is_none() {
                self.begin_prompt(self.claim(chat_id)?, item, Some(id), Policy::Attended).await?;
                break;
            }
            self.suggestion.cancel(chat_id);
            self.store_prompt(chat_id, item, Some(id)).await?;
        }
        Ok(())
    }

    /// Starts whatever was still waiting when the process came back up.
    pub(super) async fn resume_queued(&self) {
        let Ok(chats) = self.chat_store.chats_with_queued_prompts().await else {
            return;
        };
        for chat_id in chats {
            self.promote_queue(chat_id).await;
        }
    }

    /// Has the model answer again where it answered last, and replaces that answer with the new one. Only a
    /// plain final reply qualifies: the chat's newest message, from the assistant, with no tool calls,
    /// straight after the user's own message (so no tool ran in between, which would be run again or
    /// answered differently) and newer than the compaction boundary (an older one is no longer part of the
    /// history the model is sent), in an ordinary chat — not a sub-agent's and not a messaging plugin's.
    /// `message_id` is the reply the caller is looking at, so a stale view of the chat can't replace a
    /// different message.
    ///
    /// The old reply is deleted only after the new one is stored: a model that is down or fails leaves the
    /// chat as it was. The history sent is the stored one minus that reply, and job notices are left for
    /// the next step to flush — one flushed now would land between the old and the new reply.
    pub(super) async fn start_regenerate(&self, chat_id: i64, message_id: i64, think: Option<ThinkChoice>) -> Result<(), ErrorService> {
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        let slot = self.claim(chat_id)?;
        self.check_regenerable(chat_id, message_id).await?;
        self.spawn(slot, think, Start::Regenerate { replace: message_id }, Policy::Attended);
        Ok(())
    }

    async fn check_regenerable(&self, chat_id: i64, message_id: i64) -> Result<(), ErrorService> {
        let not_regenerable = |why: &str| ErrorService::new(StatusCode::CONFLICT, format!("that reply can't be regenerated: {why}"));

        let chat = self.chat_store.chat(chat_id).await?;
        // A sub-agent's chat is driven by the backend, and a plugin's reply has already gone out to
        // the messaging app, where a replacement here would never arrive.
        if chat.is_service {
            return Err(not_regenerable("a service chat is driven by its own runtime"));
        }
        if chat.parent_chat_id.is_some() {
            return Err(not_regenerable("a sub-agent's chat runs on its own"));
        }
        if self.chat_store.is_plugin_chat(chat_id).await? {
            return Err(not_regenerable("its reply has already been sent to a messaging app"));
        }
        let (newest, _) = self.chat_store.messages(chat_id, 2, 0).await?;
        let [reply, before] = newest.as_slice() else {
            return Err(not_regenerable("it isn't a reply to a message"));
        };
        if reply.id != message_id {
            return Err(not_regenerable("it isn't the newest message"));
        }
        if reply.role != "assistant" || reply.plugin_source.is_some() || !reply.tool_calls.is_empty() {
            return Err(not_regenerable("only a plain reply can be"));
        }
        if before.role != "user" {
            return Err(not_regenerable("it doesn't directly follow a message of yours"));
        }
        if chat.summary_up_to_message_id.is_some_and(|boundary| reply.id <= boundary) {
            return Err(not_regenerable("it is already folded into the chat's summary"));
        }
        Ok(())
    }

    /// Service chats are driven by their owning runtime. A messaging plugin's chat is answered by the plugin's own agent (no tools, its own runs) and its replies go
    /// back to the messaging app: a run started here would run beside that agent's, with tools, and its reply would
    /// never reach the app.
    async fn check_chat_policy(&self, chat_id: i64, policy: Policy) -> Result<(), ErrorService> {
        let chat = self.chat_store.chat(chat_id).await?;
        let service = matches!(policy, Policy::Service);
        if chat.is_service != service || (service && chat.agent_policy.is_none()) {
            return Err(ErrorService::new(StatusCode::CONFLICT, "this chat is driven by a different runtime"));
        }
        if self.chat_store.is_plugin_chat(chat_id).await? {
            return Err(ErrorService::new(StatusCode::CONFLICT, "this chat belongs to a messaging plugin: write to it from the messaging app"));
        }
        Ok(())
    }

    /// Starts a run from the user's answers to the permission prompt the chat is waiting at.
    pub(super) async fn start_answer(
        &self,
        chat_id: i64,
        decisions: Vec<Decision>,
        think: Option<ThinkChoice>,
        policy: Policy,
    ) -> Result<RunHandle, ErrorService> {
        self.check_chat_policy(chat_id, policy).await?;
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        let slot = self.claim(chat_id)?;
        let pending = self.tool_calls.can_use(chat_id).await?.tools;
        if pending.is_empty() {
            return Err(ErrorService::new(StatusCode::CONFLICT, "the chat has no tool call waiting for an answer"));
        }
        for decision in &decisions {
            let call = pending.get(decision.index).ok_or_else(|| {
                ErrorService::new(StatusCode::BAD_REQUEST, format!("there is no pending tool call number {}", decision.index))
            })?;
            call.check_decision(decision).map_err(|e| {
                ErrorService::new(StatusCode::BAD_REQUEST, format!("pending tool call number {}: {e}", decision.index))
            })?;
        }
        Ok(self.spawn(slot, think, Start::Answer { decisions }, policy))
    }

    /// Starts a run because a background job (or sub-agent) of the chat finished, when nothing else is
    /// going on in it: no run, and no tool call waiting for permission (a new message would supersede it, so
    /// its notice waits for the user's answer instead).
    pub(super) async fn wake(&self, chat_id: i64) -> Result<(), ErrorService> {
        let chat = self.chat_store.chat(chat_id).await?;
        // Service and sub-agent chats are driven by their own runtime; a messaging plugin's reply would reach nobody
        if chat.is_service || chat.parent_chat_id.is_some() || self.chat_store.is_plugin_chat(chat_id).await? {
            return Ok(());
        }
        // Nothing to report: not worth taking the chat from a prompt that arrives at the same moment
        if !self.notices.has_pending(chat_id).await? {
            return Ok(());
        }
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        let Ok(slot) = self.claim(chat_id) else { return Ok(()) };
        if self.waiting_for_permission(chat_id).await? {
            return Ok(());
        }
        self.tool_calls.settle_interrupted(chat_id).await?;
        let think = self.thinks.lock().unwrap().get(&chat_id).cloned().flatten();
        self.spawn(slot, think, Start::Wake, Policy::Attended);
        Ok(())
    }

    /// Whether the chat has a run going on.
    pub(super) fn has_run(&self, chat_id: i64) -> bool {
        self.runs.lock().unwrap().contains_key(&chat_id)
    }

    /// The chats with a run going on, whose end is not yet recorded.
    pub(super) fn running_chat_ids(&self) -> Vec<i64> {
        self.runs.lock().unwrap().iter().filter(|(_, run)| !run.snapshot().ended).map(|(chat_id, _)| *chat_id).collect()
    }

    /// Stops the chat's run: the model call in flight is dropped and nothing of it is stored. A tool that is
    /// already running finishes.
    pub(super) async fn stop(&self, chat_id: i64, target: StopTarget, started_at: Option<DateTimeUtc>) -> Result<(), ErrorService> {
        let queue = self.queue_lock(chat_id).lock_owned().await;
        let run = self.runs.lock().unwrap().get(&chat_id).cloned();
        // Another tab or a slow confirmation can outlive the displayed run.
        if let Some(expected) = started_at {
            let actual = run.as_ref().map(|run| run.snapshot().started_at).or_else(|| {
                self.last_ends.lock().unwrap().get(&chat_id)
                    .filter(|end| matches!(end.reason, RunEndReason::WaitingForPermission))
                    .map(|end| end.started_at)
            });
            if actual != Some(expected) {
                return Err(ErrorService::new(StatusCode::CONFLICT, "the current run has changed"));
            }
        }
        if matches!(target, StopTarget::Queue | StopTarget::All) {
            self.chat_store.clear_queued_prompts(chat_id).await?;
            self.events.publish(ServerEvent::QueueChanged { chat_id });
            if matches!(target, StopTarget::Queue) {
                return Ok(());
            }
        }
        if let Some(run) = run {
            run.stop();
            return Ok(());
        }
        // A permission pause has no active run, but still owns pending calls and a model claim.
        let slot = self.claim(chat_id)?;
        if self.tool_calls.pending_tool_calls(chat_id).await?.is_empty() {
            if matches!(target, StopTarget::All) {
                return Ok(());
            }
            return Err(ErrorService::new(StatusCode::CONFLICT, "the chat has no run to stop"));
        }
        self.turn.release(chat_id);
        self.turn_progress.lock().unwrap().remove(&chat_id);
        self.tool_calls.cancel_pending(chat_id).await?;
        self.chat_store.clear_unseen_end(chat_id).await?;
        self.last_ends.lock().unwrap().remove(&chat_id);
        slot.run.mark_ended();
        self.events.publish(ServerEvent::MessagesChanged { chat_id });
        drop(slot);
        drop(queue);
        self.promote_queue(chat_id).await;
        Ok(())
    }

    /// Drops one prompt waiting behind this chat's turn.
    pub(super) async fn drop_queued(&self, chat_id: i64, id: i64) -> Result<(), ErrorService> {
        let _queue = self.queue_lock(chat_id).lock_owned().await;
        if !self.chat_store.delete_queued_prompt(chat_id, id).await? {
            return Err(ErrorService::new(StatusCode::NOT_FOUND, "that queued message is gone"));
        }
        self.events.publish(ServerEvent::QueueChanged { chat_id });
        // The removed head may have been blocking delivery (e.g. a deleted attachment).
        self.wake_queue(chat_id);
        Ok(())
    }

    /// What the chat's turn is doing.
    pub(super) async fn state(&self, chat_id: i64) -> Result<TurnState, ErrorService> {
        let last_end = self.last_ends.lock().unwrap().get(&chat_id).cloned();
        // A run whose end is recorded is over, even in the instant before its claim on the chat is dropped
        let run = self.runs.lock().unwrap().get(&chat_id).cloned().filter(|run| !run.snapshot().ended);
        if let Some(run) = run {
            let snapshot = run.snapshot();
            return Ok(TurnState {
                status: TurnStatus::Running,
                started_at: Some(snapshot.started_at),
                call_started_at: snapshot.call_started_at,
                eval_tokens: snapshot.eval_tokens,
                prompt_tokens: snapshot.prompt_tokens,
                step: snapshot.step,
                step_limit: snapshot.step_limit,
                running_tool: snapshot.running_tool,
                tool_started_at: snapshot.tool_started_at,
                pending: vec![],
                last_end,
                reply: (snapshot.reply.seq > 0).then(|| ReplySoFarOut {
                    number: snapshot.reply.number,
                    seq: snapshot.reply.seq,
                    thinking: snapshot.reply.thinking,
                    text: snapshot.reply.text,
                }),
                call: snapshot.call,
                steps: snapshot.steps,
                queued: self.chat_store.queued_messages(chat_id).await?,
            });
        }
        // Only for a chat with no run: while one goes on, a pending call is just between the model's
        // reply and its tool, and settling it as interrupted would be wrong
        let pending = self.tool_calls.can_use(chat_id).await?.tools;
        let waiting = Self::needs_permission(&pending);
        Ok(TurnState {
            status: if waiting { TurnStatus::WaitingForPermission } else { TurnStatus::Idle },
            started_at: None,
            call_started_at: None,
            eval_tokens: 0,
            prompt_tokens: None,
            step: 0,
            step_limit: None,
            running_tool: None,
            tool_started_at: None,
            pending: if waiting { pending } else { vec![] },
            last_end,
            reply: None,
            call: None,
            steps: vec![],
            queued: self.chat_store.queued_messages(chat_id).await?,
        })
    }

    /// Stores the prompt and answers it with a single model call, for a chat whose model has no tools
    /// (a messaging plugin's): nothing to loop over, nobody to stop it, no run to show.
    pub(super) async fn reply_once(
        &self,
        chat_id: i64,
        prompt: String,
        images: Vec<String>,
        think: Option<ThinkChoice>,
    ) -> Result<ChatOut, ErrorService> {
        self.store_user_message(chat_id, prompt, images, vec![]).await?;
        self.turn.make_room(chat_id, think.clone(), 0, None).await;
        let notices = self.notices.flush_job_notices(chat_id).await?;
        let messages = self.history.for_chat(chat_id, self.turn.prompt_has_tools(chat_id).await?).await?;
        let step = Step { chat_id, messages, think, notices, can_auto_continue: true, step_limit: None, run: RunTracker::new() };
        self.turn.step(step).await?.into_reply()
    }

    /// Runs a sub-agent's chat with `prompt` until it hands back an answer, stops, or runs out of model
    /// calls. Nothing here can ask the user anything: see `Policy::Subagent`.
    pub(super) async fn run_subagent(
        &self,
        chat_id: i64,
        prompt: String,
        think: Option<ThinkChoice>,
        auto_confirm: bool,
    ) -> Result<SubagentResult, ErrorService> {
        let slot = self.claim(chat_id)?;
        self.store_user_message(chat_id, prompt, vec![], vec![]).await?;
        let run = slot.run.clone();
        // A page that has the sub-agent's chat open follows it like any run
        self.announce_start(chat_id, &run).await;
        let end = self.run(chat_id, think, Start::Subagent, Policy::Subagent, auto_confirm, None, run.clone()).await;
        let _ = self.finish(chat_id, &end, &run).await;
        drop(slot);
        match end {
            RunEnd::Subagent(result) => Ok(result),
            RunEnd::Failed(e) => Err(e),
            RunEnd::Stopped => Ok(SubagentResult::Incomplete("the sub-agent was stopped".to_string())),
            RunEnd::Answered(_) | RunEnd::Compacted { .. } | RunEnd::StepLimit | RunEnd::WaitingForPermission | RunEnd::NothingToDo => {
                Ok(SubagentResult::Incomplete("the sub-agent's run ended without a result".to_string()))
            }
        }
    }

    // ---- the run ----

    fn claim(&self, chat_id: i64) -> Result<RunSlot, ErrorService> {
        let mut runs = self.runs.lock().unwrap();
        if runs.contains_key(&chat_id) {
            return Err(ErrorService::new(StatusCode::CONFLICT, "the chat already has a run going on"));
        }
        let run = RunTracker::new();
        runs.insert(chat_id, run.clone());
        // The model is wanted for the run, and a line written for the reply before it would be stale
        self.suggestion.cancel(chat_id);
        Ok(RunSlot { runs: self.runs.clone(), chat_id, run })
    }

    fn spawn(&self, slot: RunSlot, think: Option<ThinkChoice>, start: Start, policy: Policy) -> RunHandle {
        let (sender, completion) = oneshot::channel();
        let runner = self.clone();
        let chat_id = slot.chat_id;
        self.thinks.lock().unwrap().insert(chat_id, think.clone());
        tokio::spawn(async move {
            let run = slot.run.clone();
            // A wake-up announces itself once it knows there is a notice to answer
            if !matches!(start, Start::Wake) {
                // The previous run's ending is no longer news
                runner.last_ends.lock().unwrap().remove(&chat_id);
                if let Start::Prompt { request } = &start {
                    runner.turn_progress.lock().unwrap().insert(chat_id, TurnProgress { steps: 0, plugin_request: *request });
                } else if !matches!(start, Start::Answer { .. }) {
                    runner.turn_progress.lock().unwrap().remove(&chat_id);
                }
                runner.announce_start(chat_id, &run).await;
            }
            // In a task of its own: a panic in the run ends it as a failure the page is told about, instead of
            // freeing the chat in silence while every page keeps showing a run that is gone
            let inner = {
                let runner = runner.clone();
                let run = run.clone();
                tokio::spawn(async move { runner.run_user_run(chat_id, think, start, policy, run).await })
            };
            let end = match inner.await {
                Ok(end) => end,
                Err(e) => {
                    tracing::error!(chat_id, "a run crashed: {e}");
                    RunEnd::Failed(ErrorService::internal("the run crashed"))
                }
            };
            // A job that ended during the run's last model call found the chat busy and was not woken for:
            // look again once the chat is free (a wake-up with nothing to report ends at once)
            let look_again = matches!(policy, Policy::Attended) && matches!(end, RunEnd::Answered(_) | RunEnd::Compacted { .. } | RunEnd::StepLimit);
            // The end is recorded and told before the chat is free, so a new run's start can't come first; the state
            // already says idle (the run is marked ended), which is what a page asking on `RunEnded` needs
            let ended = runner.finish(chat_id, &end, &run).await;
            // After a user's run that answered, not a stop, a failure or a sub-agent's run
            if matches!(policy, Policy::Attended) && matches!(end, RunEnd::Answered(_)) {
                runner.suggestion.start(chat_id);
            }
            let hold_for_permission = matches!(end, RunEnd::WaitingForPermission);
            drop(slot);
            if let Some(ended) = ended { let _ = sender.send(ended); }
            if look_again {
                if let Err(e) = runner.wake(chat_id).await {
                    tracing::warn!(chat_id, "couldn't look for jobs finished during the run: {}", e.message.as_deref().unwrap_or("unknown error"));
                }
            }
            // A wait for permission is still this turn. Anything else has finished, so the next
            // prompt the user sent during it can start — unless a job wake-up just took the chat.
            if !hold_for_permission && !runner.has_run(chat_id) {
                runner.promote_queue(chat_id).await;
            }
        });
        RunHandle { completion }
    }

    async fn run_user_run(&self, chat_id: i64, think: Option<ThinkChoice>, start: Start, policy: Policy, run: RunTracker) -> RunEnd {
        let user_id = match self.chat_store.chat(chat_id).await {
            Ok(chat) => chat.user_id,
            Err(e) => return RunEnd::Failed(e.into()),
        };
        run.set_user_id(user_id);
        let auto_confirm = self.settings_store.auto_confirm(user_id).await.unwrap_or(false);
        let max_steps = self.settings_store.max_turn_steps(user_id).await.unwrap_or(None);
        if !matches!(policy, Policy::Subagent) {
            run.set_step_limit(max_steps);
        }
        self.run(chat_id, think, start, policy, auto_confirm, max_steps, run).await
    }

    /// Records how a run ended and tells whoever is watching.
    async fn finish(&self, chat_id: i64, end: &RunEnd, run: &RunTracker) -> Option<RunEnded> {
        let request = self.turn_progress.lock().unwrap().get(&chat_id).and_then(|p| p.plugin_request);
        // Only a wait for permission keeps the turn going (its claim on the model server and its step count)
        if !matches!(end, RunEnd::WaitingForPermission) {
            self.turn.release(chat_id);
            self.turn_progress.lock().unwrap().remove(&chat_id);
        }
        let (reason, detail, status) = match end {
            RunEnd::Compacted { changed } => (
                RunEndReason::Compacted, (!changed).then(|| "No older turns to compact.".to_string()), None,
            ),
            RunEnd::Answered(_) => (RunEndReason::Answered, None, None),
            RunEnd::StepLimit => (RunEndReason::StepLimit, None, None),
            RunEnd::Stopped => (RunEndReason::Stopped, None, None),
            RunEnd::WaitingForPermission => (RunEndReason::WaitingForPermission, None, None),
            RunEnd::Failed(e) => {
                let status = e.http_code.as_u16();
                let detail = e.message.clone().unwrap_or_else(|| "the run failed".to_string());
                tracing::warn!(chat_id, "run failed: {detail}");
                (RunEndReason::Failed, Some(detail), Some(status))
            }
            RunEnd::Subagent(SubagentResult::Answer(_)) => (RunEndReason::Answered, None, None),
            // It stopped without handing anything back (out of calls, never returned): shown as a failed run
            RunEnd::Subagent(SubagentResult::Incomplete(text)) => {
                let detail: String = text.chars().take(300).collect();
                (RunEndReason::Failed, Some(detail), None)
            }
            // Nothing happened, so there is nothing to report
            RunEnd::NothingToDo => {
                run.mark_ended();
                return None;
            }
        };
        let run = {
            run.mark_ended();
            run.snapshot()
        };
        let ended = RunEnded { reason, detail: detail.clone(), ended_at: chrono::Utc::now(), started_at: run.started_at, eval_tokens: run.eval_tokens, status };
        self.last_ends.lock().unwrap().insert(chat_id, ended.clone());
        // Stored before the event goes out: a page that reads the chat list on `run_ended` must find it
        self.record_end(chat_id, reason).await;
        if let Some(user_id) = run.user_id {
            let reply = match end {
                RunEnd::Answered(text) if request.is_some() => Some(text.as_str()),
                _ => None,
            };
            self.plugin_events.fire(PluginEvent::RunFinished { user_id, chat_id, state: &ended, queue_id: request, reply }).await;
        }
        self.events.publish(ServerEvent::RunEnded { chat_id, reason, detail, started_at: run.started_at, eval_tokens: run.eval_tokens, status });
        Some(ended)
    }

    /// Notes how a run ended for the chat's owner to find (`chats.unseen_end`). A run the user stopped has nothing to
    /// tell them. Best effort: the note is a convenience, and a run that ended must not fail over it.
    async fn record_end(&self, chat_id: i64, reason: RunEndReason) {
        let name = match reason {
            RunEndReason::Answered => "answered",
            RunEndReason::Failed => "failed",
            RunEndReason::StepLimit => "step_limit",
            RunEndReason::WaitingForPermission => "waiting_for_permission",
            RunEndReason::Stopped | RunEndReason::Compacted => return,
        };
        if let Err(e) = self.chat_store.set_unseen_end(chat_id, name).await {
            tracing::warn!(chat_id, "couldn't record how the run ended: {e:?}");
        }
    }

    /// A run starts on the chat: what the one before left unseen is no longer news, and pages are told (with the chat
    /// that started this one, for a sub-agent, so they can show the work there).
    async fn announce_start(&self, chat_id: i64, run: &RunTracker) {
        if let Err(e) = self.chat_store.clear_unseen_end(chat_id).await {
            tracing::warn!(chat_id, "couldn't clear how the last run ended: {e:?}");
        }
        // A chat that can't be read has no parent to name; the run itself fails on the same read a moment later
        let chat = self.chat_store.chat(chat_id).await.ok();
        let parent_chat_id = chat.as_ref().and_then(|chat| chat.parent_chat_id);
        if let Some(chat) = &chat { run.set_user_id(chat.user_id); }
        self.events.publish(ServerEvent::RunStarted { chat_id, parent_chat_id, started_at: run.snapshot().started_at });
        if self.plugin_events.has_subscribers(PluginEventKind::RunStarted).await {
            if let (Some(chat), Ok(state)) = (chat, self.state(chat_id).await) {
                self.plugin_events.fire(PluginEvent::RunStarted { user_id: chat.user_id, chat_id, parent_chat_id, state: &state }).await;
            }
        }
    }

    /// The loop. A step is a model call and what comes of it; after a reply that asks for tools the
    /// tools run and the next step follows.
    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        chat_id: i64,
        think: Option<ThinkChoice>,
        start: Start,
        policy: Policy,
        auto_confirm: bool,
        max_steps: Option<u32>,
        run: RunTracker,
    ) -> RunEnd {
        match self.run_steps(chat_id, think, start, policy, auto_confirm, max_steps, run).await {
            Ok(end) => end,
            Err(e) => RunEnd::Failed(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_steps(
        &self,
        chat_id: i64,
        think: Option<ThinkChoice>,
        start: Start,
        policy: Policy,
        auto_confirm: bool,
        max_steps: Option<u32>,
        run: RunTracker,
    ) -> Result<RunEnd, ErrorService> {
        let mut first = true;
        let mut replace = None;
        let mut wake = false;
        // An answer continues the turn it answers: the step limit counts the whole turn
        let mut steps = if matches!(start, Start::Answer { .. }) { self.turn_progress.lock().unwrap().get(&chat_id).map_or(0, |p| p.steps) } else { 0 };
        match start {
            Start::Compact => {
                let changed = self.turn.compact_now(chat_id, &run).await?;
                return Ok(if run.is_stopped() { RunEnd::Stopped } else { RunEnd::Compacted { changed } });
            }
            Start::Answer { decisions } => {
                // The answers come first: the calls they are about run before the model is asked anything
                match self.run_tools(chat_id, policy, auto_confirm, Some(&decisions), &run).await? {
                    ToolsOutcome::Stopped => return Ok(RunEnd::Stopped),
                    ToolsOutcome::NeedsPermission => return Ok(RunEnd::WaitingForPermission),
                    ToolsOutcome::Done { .. } => {}
                }
            }
            Start::Regenerate { replace: old } => replace = Some(old),
            Start::Wake => wake = true,
            Start::Prompt { .. } | Start::Subagent => {}
        }

        let mut failed_return: Option<FailedReturn> = None;
        let mut reminded = false;
        loop {
            if run.is_stopped() {
                return Ok(RunEnd::Stopped);
            }

            // A reply that replaces another is stored before the old one goes, and a notice flushed now would
            // land between them: it is left for the next step
            let notices = if replace.is_some() { vec![] } else { self.notices.flush_job_notices(chat_id).await? };
            if wake && first {
                if notices.is_empty() {
                    return Ok(RunEnd::NothingToDo);
                }
                self.last_ends.lock().unwrap().remove(&chat_id);
                self.announce_start(chat_id, &run).await;
            }
            // Not for a regenerate: its prompt is the one the old reply was made from, minus that reply, and
            // folding now could fold the very reply (and its question) that is about to be replaced
            if replace.is_none() {
                self.turn.make_room(chat_id, think.clone(), 0, Some(&run)).await;
            }
            if !notices.is_empty() {
                self.events.publish(ServerEvent::MessagesChanged { chat_id });
            }
            let mut messages = self.history.for_chat(chat_id, self.turn.prompt_has_tools(chat_id).await?).await?;
            if replace.is_some() {
                // The reply being replaced is still stored; the model must not see it
                messages.pop();
            }

            let step_limit = match policy {
                Policy::Attended | Policy::Service => max_steps.filter(|limit| steps + 1 >= *limit),
                Policy::Subagent => None,
            };
            run.set_step(steps + 1);
            let step = Step {
                chat_id,
                messages,
                think: think.clone(),
                notices,
                can_auto_continue: true,
                step_limit,
                run: run.clone(),
            };
            let out = match self.turn.step(step).await? {
                StepOut::Stopped => return Ok(RunEnd::Stopped),
                StepOut::Reply(out) => out,
            };
            steps += 1;
            self.turn_progress.lock().unwrap().entry(chat_id).or_default().steps = steps;
            first = false;
            if let Some(old) = replace.take() {
                self.chat_store.delete_message(chat_id, old).await?;
                self.events.publish(ServerEvent::MessagesRemoved { chat_id, message_ids: vec![old] });
            }
            self.events.publish(ServerEvent::MessagesChanged { chat_id });

            if !out.can_use_tools {
                if matches!(policy, Policy::Subagent) {
                    // Stopping after a refused `llm.return_agent` isn't an answer: the last message is
                    // usually just "I will call it now". It gets one reminder, then what it wrote is
                    // handed over as it stands.
                    if let Some(failed) = &failed_return {
                        if reminded {
                            let text = prompts::subagent_never_returned(&failed.error, &failed.attempt, &out.content);
                            return Ok(RunEnd::Subagent(SubagentResult::Incomplete(text)));
                        }
                        reminded = true;
                        self.remind_to_return(chat_id, &failed.error).await?;
                        continue;
                    }
                    let result = match out.content.trim() {
                        "" => SubagentResult::Incomplete("the sub-agent stopped without writing an answer".to_string()),
                        answer => SubagentResult::Answer(answer.to_string()),
                    };
                    return Ok(RunEnd::Subagent(result));
                }
                return Ok(if step_limit.is_some() { RunEnd::StepLimit } else { RunEnd::Answered(out.content) });
            }

            match self.run_tools(chat_id, policy, auto_confirm, None, &run).await? {
                ToolsOutcome::Stopped => return Ok(RunEnd::Stopped),
                ToolsOutcome::NeedsPermission => return Ok(RunEnd::WaitingForPermission),
                ToolsOutcome::Done { returned } => match returned {
                    Some(Returned::Answer(answer)) => return Ok(RunEnd::Subagent(SubagentResult::Answer(answer))),
                    Some(Returned::Refused(error)) => {
                        failed_return = Some(FailedReturn { error, attempt: out.content.clone() });
                    }
                    None => {}
                },
            }

            if matches!(policy, Policy::Subagent) && steps >= SUBAGENT_MAX_MODEL_CALLS {
                let text = prompts::subagent_out_of_calls(SUBAGENT_MAX_MODEL_CALLS as usize, &out.content);
                return Ok(RunEnd::Subagent(SubagentResult::Incomplete(text)));
            }
        }
    }

    // ---- tools ----

    /// Whether any of these calls is refused for want of a permission the user could give.
    fn needs_permission(pending: &[AgentToolCall]) -> bool {
        pending.iter().any(|call| call.offered_grant().is_some())
    }

    async fn waiting_for_permission(&self, chat_id: i64) -> Result<bool, ErrorService> {
        Ok(Self::needs_permission(&self.tool_calls.can_use(chat_id).await?.tools))
    }

    /// Runs every tool call the model's last reply asked for, in order, recording each result. What a call
    /// that needs permission does depends on who is asking: with `decisions` (the user's answers) they are
    /// applied first; with auto-confirm everything the calls' escalations offer is granted up front (all
    /// of them, each call until it offers nothing more, then the calls run — the reason `allow_scope` merges deltas
    /// instead of overwriting); otherwise an attended run stops here and a sub-agent's call is refused. A successful `llm.return_agent`
    /// ends the sub-agent's calls: whatever is queued behind it never executes.
    async fn run_tools(
        &self,
        chat_id: i64,
        policy: Policy,
        auto_confirm: bool,
        decisions: Option<&[Decision]>,
        run: &RunTracker,
    ) -> Result<ToolsOutcome, ErrorService> {
        let pending = self.tool_calls.pending_tool_calls(chat_id).await?;
        let mut views = Vec::with_capacity(pending.len());
        for call in pending {
            views.push(self.tool_calls.to_agent_tool_call(chat_id, call.tool_name, call.arguments).await?);
        }

        // The call the run has to wait at, when an attended run meets one that needs the user's permission
        let mut stop_before: Option<usize> = None;
        // One-time scopes, by the position of the call they are for
        let mut one_time: HashMap<usize, Value> = HashMap::new();
        match decisions {
            Some(decisions) => {
                for decision in decisions {
                    let Some(scope) = views.get(decision.index).and_then(|view| view.offered_grant()).map(|grant| grant.scope.clone()) else {
                        continue;
                    };
                    match decision.allowance {
                        Allowance::Permanent => {
                            self.tool_calls.allow_scope(chat_id, views[decision.index].name.clone(), scope).await?;
                        }
                        Allowance::OnlyNow => {
                            one_time.insert(decision.index, scope);
                        }
                        Allowance::Deny => {}
                    }
                }
            }
            None if Self::needs_permission(&views) => {
                if auto_confirm {
                    for view in &views {
                        self.tool_calls.grant_what_is_offered(chat_id, view).await?;
                    }
                } else if !matches!(policy, Policy::Subagent) {
                    // The calls before the first one that needs the user run now, in the order they were asked,
                    // and the run waits there: pausing before them would leave them pending, and a read of the
                    // chat would take them for calls a crash had cut short
                    stop_before = views.iter().position(|view| view.offered_grant().is_some());
                }
            }
            None => {}
        }

        let unattended = matches!(policy, Policy::Subagent);
        let mut returned = None;
        for index in 0..views.len() {
            if run.is_stopped() {
                return Ok(ToolsOutcome::Stopped);
            }
            if stop_before == Some(index) {
                return Ok(ToolsOutcome::NeedsPermission);
            }
            self.events.publish(ServerEvent::ToolStarted { chat_id, tool_name: views[index].name.clone() });
            run.tool_started(&views[index].name);
            let result = self.tool_calls.run_next_tool(chat_id, one_time.remove(&index), unattended).await;
            run.tool_finished();
            let out = result?;
            self.events.publish(ServerEvent::MessagesChanged { chat_id });

            if out.tool_name == ReturnAgentTool::NAME {
                if out.success {
                    let answer = match out.content {
                        Value::String(text) => text,
                        other => other.to_string(),
                    };
                    return Ok(ToolsOutcome::Done { returned: Some(Returned::Answer(answer)) });
                }
                returned = Some(Returned::Refused(out.err.unwrap_or_else(|| "the call was refused".to_string())));
            }
            if out.tools.is_empty() {
                break;
            }
        }
        Ok(ToolsOutcome::Done { returned })
    }

    // ---- messages the runner writes ----

    async fn store_user_message(
        &self,
        chat_id: i64,
        prompt: String,
        images: Vec<String>,
        file_ids: Vec<i64>,
    ) -> Result<i64, ErrorService> {
        self.store_prompt(chat_id, QueuedPrompt { prompt, images, file_ids, ..Default::default() }, None).await
    }

    async fn store_prompt(&self, chat_id: i64, item: QueuedPrompt, queue_id: Option<i64>) -> Result<i64, ErrorService> {
        let QueuedPrompt { prompt, images, file_ids, append_role, .. } = item;
        // An upload made before the chat existed becomes this chat's on delivery.
        if !file_ids.is_empty() {
            let user_id = self.chat_store.chat(chat_id).await?.user_id;
            for &file_id in &file_ids {
                self.file_store.attach_to_chat(file_id, chat_id, user_id).await?;
            }
        }
        let stored = self
            .chat_store
            .store_message(NewMessage {
                chat_id,
                role: append_role.unwrap_or_else(|| "user".to_string()),
                content: prompt,
                tool_name: None,
                thinking: None,
                thought_duration_ms: None,
                tool_success: None,
                tool_denied: false,
                tool_calls: vec![],
                images,
                file_ids,
                prompt_tokens: None,
                eval_tokens: None,
                timings: MessageTimings::default(),
            }, queue_id)
            .await?;
        if queue_id.is_some() {
            self.events.publish(ServerEvent::QueueChanged { chat_id });
        }
        self.events.publish(ServerEvent::MessagesChanged { chat_id });
        Ok(stored.id)
    }

    /// Tells the sub-agent its `llm.return_agent` call was refused and it isn't done. Stored as a
    /// `notice` (sent to the model as a user turn, shown as a muted marker), the same way the
    /// continuation prompt after a cut-off thought is.
    async fn remind_to_return(&self, chat_id: i64, error: &str) -> Result<(), ErrorService> {
        self.chat_store
            .new_message(NewMessage {
                chat_id,
                role: "notice".to_string(),
                content: prompts::return_reminder(error),
                tool_name: None,
                thinking: None,
                thought_duration_ms: None,
                tool_success: None,
                tool_denied: false,
                tool_calls: vec![],
                images: vec![],
                file_ids: vec![],
                prompt_tokens: None,
                eval_tokens: None,
                timings: MessageTimings::default(),
            })
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::agent::{AgentScopeGrant, AgentToolPermission};
    use serde_json::json;

    fn call(name: &str, permission: AgentToolPermission) -> AgentToolCall {
        AgentToolCall { permission, name: name.to_string(), arguments: json!({}) }
    }

    fn denied(escalation: bool) -> AgentToolPermission {
        AgentToolPermission::Denied {
            reason: "not allowed".to_string(),
            escalation: escalation.then(|| AgentScopeGrant { scope: json!({}), ui_message: "Allow?".to_string() }),
        }
    }

    #[test]
    fn only_a_refusal_the_user_could_lift_makes_a_run_wait() {
        assert!(!TurnRunner::needs_permission(&[]));
        assert!(!TurnRunner::needs_permission(&[call("storage.write_file", AgentToolPermission::Allowed)]));
        // A hard refusal is recorded for the model, nobody is asked
        assert!(!TurnRunner::needs_permission(&[call("storage.write_file", denied(false))]));
        assert!(TurnRunner::needs_permission(&[call("storage.write_file", AgentToolPermission::Allowed), call("storage.write_file", denied(true))]));
    }
}
