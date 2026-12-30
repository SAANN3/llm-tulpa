use std::sync::Arc;

use crate::plugins::events::PluginEvents;

use sea_orm::prelude::DateTimeUtc;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{broadcast, Semaphore};
use utoipa::ToSchema;

use crate::services::{
    chat_store::{ChatStore, QueueItem, ToolCallOut},
    error::ErrorService,
    event_bus::{EventBus, ServerEvent},
    file_store::FileStore,
    job_store::JobStore,
    llm::{LlmProviders, ThinkChoice},
    permission_store::PermissionStore,
    settings_store::SettingsStore,
    stt::SttService,
    tool_selection_store::ToolSelectionStore,
    tools::ToolService,
};
use crate::facade::launch::LaunchFacade;
use crate::plugins::registry::PluginRegistry;
use crate::services::memory_store::MemoryStore;
use crate::facade::one_shot::OneShot;
use crate::tools::base::ToolContext;
use crate::tools::subagent::SubagentHandle;

mod chats;
pub(crate) use chats::ChatStart;
pub(crate) mod compaction;
mod context;
mod history;
mod live;
mod model_call;
mod notices;
mod pending;
mod prompts;
mod run_tracker;
mod runner;
mod suggestion;
mod subagent_run;
mod tool_calls;
mod turn;

use compaction::Compaction;
use context::ContextReader;
pub use context::{ContextBreakdown, ContextPart, ContextPartKind};
use history::History;
use notices::Notices;
use tool_calls::ToolCalls;
use suggestion::Suggestion;
use turn::Turn;
pub use pending::{AgentScopeGrant, AgentToolCall, AgentToolPermission, Allowance, Decision};
pub use runner::{ReplySoFarOut, RunEnded, StartedTurn, StopTarget, TurnState, TurnStatus, Policy as RunPolicy};
pub use run_tracker::RunHandle;
use runner::TurnRunner;
use model_call::ModelCall;
pub use prompts::default_system_prompt;



/// A sub-agent's result goes into its parent's notice in full up to this share of the context window,
/// turned into a size at `INLINED_RESULT_CHARS_PER_TOKEN` characters a token. The result is what the whole
/// run was for, so it's inlined instead of left for a tool call — but a single message bigger than the
/// window can't be compacted away, so a cap is the backstop. It scales with the context length like the
/// compaction thresholds do; the sub-agent's own prompt is what asks it to keep results short.
const INLINED_RESULT_FRACTION: f64 = 0.15;
const INLINED_RESULT_CHARS_PER_TOKEN: f64 = 3.0;

/// The agent's public face: starts, answers, stops and reads a chat's turn, and wires the components that do
/// the work (see "The agent and its turn runner" in `backend/TOOLS.md`). Holds its own `Arc` clones of the
/// stores rather than borrowing from `AppState`, so it can be used independently of any particular request's
/// `State` extraction.
#[derive(Clone)]
pub struct Agent {
    /// Provider, launch profile, call parameters and the turn's claim on the model server, and what
    /// is done with a reply that can't be used.
    model: ModelCall,
    /// The loop of a turn, one run per chat.
    runner: TurnRunner,
    chat_store: Arc<ChatStore>,
    /// The services the agent itself reaches (files, events), and the template `ToolCalls` makes each
    /// tool's real, per-call context from. See `ToolContext`'s own doc comment for why it isn't `AppState`.
    tool_context: ToolContext,
    /// The model's tool calls: which are pending, whether each is permitted, running them.
    tool_calls: ToolCalls,
    /// What fills a chat's context, measured the way a turn builds its prompt.
    context: ContextReader,
    /// Per-user settings: auto-confirm for a sub-agent's run.
    settings_store: Arc<SettingsStore>,
    /// Copies a parent chat's listed tool names onto the sub-agent's chat.
    tool_selection: Arc<ToolSelectionStore>,
    /// One permit: sub-agents run one at a time. They all use the same model on the same GPU, and
    /// two of them taking turns would each evict the other's cached prompt on every call — slower
    /// for both than running back to back.
    subagent_slot: Arc<Semaphore>,
}

impl Agent {
    // One parameter per service the agent depends on — it's a wiring point, so it grows
    // with the services rather than with anything that would be clearer grouped.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        providers: LlmProviders,
        chat_store: Arc<ChatStore>,
        tools: Arc<ToolService>,
        file_store: Arc<FileStore>,
        job_store: Arc<JobStore>,
        events: Arc<EventBus>,
        plugin_events: Arc<PluginEvents>,
        stt: Arc<SttService>,
        permission_store: Arc<PermissionStore>,
        settings_store: Arc<SettingsStore>,
        tool_selection: Arc<ToolSelectionStore>,
        launch: Arc<LaunchFacade>,
        plugins: Option<Arc<PluginRegistry>>,
        memory_store: Option<Arc<MemoryStore>>,
        context_length: u64,
    ) -> Self {
        // `chat_id: 0` here is a placeholder — never read as-is, always replaced via
        // `copy_with_chat_id` before a tool actually sees this context. `providers`
        // is cloned (an `Arc` bump) rather than moved directly, since `Agent` itself also
        // holds its own copy below.
        let tool_context =
            ToolContext {
                file_store,
                providers: providers.clone(),
                job_store: job_store.clone(),
                chat_store: chat_store.clone(),
                events,
                stt,
                chat_id: 0,
                user_id: 0,
                model: String::new(),
                provider: String::new(),
                subagents: Arc::new(SubagentHandle::new()),
                memory: memory_store.clone(),
                settings: settings_store.clone(),
            };
        let history = History::new(chat_store.clone(), settings_store.clone(), plugins, memory_store.clone());
        let model = ModelCall::new(providers.clone(), launch, context_length);
        let context = ContextReader::new(chat_store.clone(), tool_selection.clone(), tools.clone(), history.clone(), model.clone(), settings_store.clone());
        let compaction = Compaction::new(
            chat_store.clone(),
            tool_selection.clone(),
            settings_store.clone(),
            memory_store,
            tools.clone(),
            model.clone(),
            history.clone(),
            OneShot::new(providers),
            plugin_events.clone(),
        );
        let tool_calls = ToolCalls::new(chat_store.clone(), tools.clone(), tool_selection.clone(), permission_store, tool_context.clone(), model.clone(), plugin_events.clone());
        let turn = Turn::new(
            chat_store.clone(),
            tool_selection.clone(),
            tools.clone(),
            tool_context.events.clone(),
            history.clone(),
            model.clone(),
            compaction.clone(),
            tool_calls.clone(),
        );
        let notices = Notices::new(
            chat_store.clone(),
            job_store,
            (context_length as f64 * INLINED_RESULT_FRACTION * INLINED_RESULT_CHARS_PER_TOKEN) as u64,
        );
        let suggestion = Suggestion::new(
            chat_store.clone(),
            tool_selection.clone(),
            settings_store.clone(),
            tools.clone(),
            tool_context.events.clone(),
            history.clone(),
            model.clone(),
        );
        let runner = TurnRunner::new(
            chat_store.clone(),
            settings_store.clone(),
            tool_context.file_store.clone(),
            tool_context.events.clone(),
            history,
            notices,
            tool_calls.clone(),
            turn,
            suggestion,
            plugin_events,
        );
        Self {
            model,
            runner,
            tool_calls,
            chat_store,
            tool_context,
            context,
            settings_store,
            tool_selection,
            subagent_slot: Arc::new(Semaphore::new(1)),
        }
    }

    /// Stores `prompt` (plus `images`, if any — base64-encoded, no data-URL prefix — and `file_ids`, if
    /// any) as a `user` message and starts a run that answers it, returning at once: the loop of model
    /// calls and tool calls goes on in the background (see `TurnRunner`). The prompt is saved before any
    /// model call, so a failed or slow one never loses what the user sent. `think` is forwarded to the
    /// model provider as-is. While the chat's turn is still going, the prompt waits and starts once that turn finishes.
    pub async fn start_turn(
        &self,
        chat_id: i64,
        prompt: String,
        images: Vec<String>,
        file_ids: Vec<i64>,
        think: Option<ThinkChoice>,
        policy: RunPolicy,
    ) -> Result<StartedTurn, ErrorService> {
        self.remember_think(chat_id, think.as_ref()).await;
        self.runner.start_prompt(chat_id, prompt, images, file_ids, think, policy).await
    }

    /// Keeps the level a turn was asked with on the chat, so the composer offers it again next time. Best-effort: a turn
    /// is not held up by a failure to remember it.
    async fn remember_think(&self, chat_id: i64, think: Option<&ThinkChoice>) {
        let Some(think) = think else {
            return;
        };
        if let Err(e) = self.chat_store.set_think_level(chat_id, &think.name()).await {
            tracing::warn!(chat_id, "could not save the chat's thinking level: {e:?}");
        }
    }

    /// Has the model answer again where it answered last, in the background, and replaces that answer
    /// with the new one — see `TurnRunner::start_regenerate` for what qualifies.
    pub async fn start_regenerate(&self, chat_id: i64, message_id: i64, think: Option<ThinkChoice>) -> Result<(), ErrorService> {
        self.remember_think(chat_id, think.as_ref()).await;
        self.runner.start_regenerate(chat_id, message_id, think).await
    }

    /// Answers the permission prompt a chat is waiting at and continues its turn in the background.
    pub async fn answer(&self, chat_id: i64, decisions: Vec<Decision>, think: Option<ThinkChoice>, policy: RunPolicy) -> Result<RunHandle, ErrorService> {
        self.runner.start_answer(chat_id, decisions, think, policy).await
    }

    /// Stops the chat's run: the model call in flight is dropped. A tool already running finishes.
    pub async fn stop(&self, chat_id: i64, target: StopTarget, started_at: Option<DateTimeUtc>) -> Result<(), ErrorService> {
        self.runner.stop(chat_id, target, started_at).await
    }

    pub async fn queue_compaction(&self, chat_id: i64) -> Result<i64, ErrorService> {
        self.runner.post(chat_id, QueueItem::Compact).await
    }

    /// Drops one prompt waiting behind this chat's turn.
    pub async fn drop_queued(&self, chat_id: i64, id: i64) -> Result<(), ErrorService> {
        self.runner.drop_queued(chat_id, id).await
    }

    /// Starts prompts that were still waiting when the process came back up.
    pub async fn resume_queued(&self) {
        self.runner.resume_queued().await;
    }

    /// Whether the chat has a run going on.
    pub fn has_run(&self, chat_id: i64) -> bool {
        self.runner.has_run(chat_id)
    }

    /// What fills the chat's context: the prompt its next turn would send, part by part.
    pub async fn context(&self, chat_id: i64) -> Result<ContextBreakdown, ErrorService> {
        self.context.breakdown(chat_id).await
    }

    /// The user's corrections to what the chat remembers past a fold: the summary, the key facts (the
    /// goal stays the summarizer's) and the model's notes. Each changes the front of the prompt, so the
    /// model server reads the whole prompt once more on the next turn. Refused (409) while the chat has
    /// a run going on, whose next step would otherwise be sent a prompt the user is still changing.
    pub async fn edit_summary(&self, chat_id: i64, summary: String) -> Result<(), ErrorService> {
        self.refuse_while_running(chat_id)?;
        Ok(self.chat_store.edit_summary(chat_id, summary).await?)
    }

    /// See `edit_summary`.
    pub async fn edit_key_facts(&self, chat_id: i64, facts: Vec<String>) -> Result<(), ErrorService> {
        self.refuse_while_running(chat_id)?;
        Ok(self.chat_store.edit_key_facts(chat_id, facts).await?)
    }

    /// See `edit_summary`. Blank clears the notes; notes the model wrote that aren't in the prompt yet are
    /// replaced too, since the user's text is the newest word.
    pub async fn edit_notes(&self, chat_id: i64, notes: Option<String>) -> Result<(), ErrorService> {
        self.refuse_while_running(chat_id)?;
        Ok(self.chat_store.edit_notes(chat_id, notes).await?)
    }

    fn refuse_while_running(&self, chat_id: i64) -> Result<(), ErrorService> {
        if self.has_run(chat_id) {
            return Err(ErrorService::new(axum::http::StatusCode::CONFLICT, "the chat has a run going on"));
        }
        Ok(())
    }

    /// The chats with a run going on, in no particular order. Whose they are is for the caller to check.
    pub fn running_chat_ids(&self) -> Vec<i64> {
        self.runner.running_chat_ids()
    }

    /// What the chat's turn is doing: nothing, running (since when, how many tokens so far), or
    /// waiting at a permission prompt (which calls).
    pub async fn turn_state(&self, chat_id: i64) -> Result<TurnState, ErrorService> {
        self.runner.state(chat_id).await
    }

    /// Stores `prompt` and answers it with one model call and no tools: a messaging plugin's agent,
    /// whose reply is sent back to the messaging app by its caller.
    pub async fn reply(
        &self,
        chat_id: i64,
        prompt: String,
        images: Vec<String>,
        think: Option<ThinkChoice>,
    ) -> Result<ChatOut, ErrorService> {
        self.runner.reply_once(chat_id, prompt, images, think).await
    }

    /// The same permission preview used by a model-requested tool call, without starting a turn.
    pub async fn inspect_tool_call(
        &self,
        chat_id: i64,
        name: String,
        arguments: Value,
        scopes: &[Value],
    ) -> Result<AgentToolCall, ErrorService> {
        self.tool_calls
            .inspect_explicit(chat_id, name, arguments, scopes)
            .await
    }

    pub async fn allow_tool_scope(
        &self,
        chat_id: i64,
        name: String,
        scope: Value,
    ) -> Result<(), ErrorService> {
        self.tool_calls.allow_scope(chat_id, name, scope).await
    }

    /// Records an explicit call and uses the ordinary tool pipeline; no model turn is started.
    pub async fn call_tool(
        &self,
        chat_id: i64,
        call: ToolCallOut,
        scopes: &[Value],
        auto_confirm: bool,
    ) -> Result<UseToolOut, ErrorService> {
        self.tool_calls
            .run_explicit(chat_id, call, scopes, auto_confirm)
            .await
    }
    /// Makes a finished background job (or sub-agent) start a run on its chat by itself, with no browser
    /// open: its notice reaches the model and the model answers. Called once, for the agent whose chats
    /// are the users' own (the messaging plugins' agent has no tools and so no jobs).
    pub fn bind_job_waker(self: &Arc<Self>) {
        let runner = self.runner.clone();
        let mut events = self.tool_context.events.subscribe();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(ServerEvent::JobFinished { chat_id, .. }) => {
                        if let Err(e) = runner.wake(chat_id).await {
                            tracing::warn!(chat_id, "couldn't start a run for a finished job: {}", e.message.as_deref().unwrap_or("unknown error"));
                        }
                    }
                    // Events are hints (see `ServerEvent`): one that was missed only delays a notice until the
                    // chat's next turn
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
}

#[derive(Serialize, ToSchema)]
pub struct CanUseTool {
    pub can_use: bool,
    pub tools: Vec<AgentToolCall>,
}

#[derive(Serialize, ToSchema)]
pub struct ChatOut {
    /// The persisted assistant message's own id — lets a client that already has this
    /// reply (from the live response, before any reload) key UI state against it (e.g.
    /// which messages have their thinking trace expanded) the same way it would for a
    /// message that came back from `GET /chats/messages`, instead of that state being a
    /// no-op until the next full fetch assigns a real id.
    pub id: i64,
    pub content: String,
    #[schema(value_type = String, format = "date-time")]
    pub created_at: DateTimeUtc,
    pub can_use_tools: bool,
    pub tool_calls: Vec<AgentToolCall>,
    /// The model's reasoning trace for this reply, when `think` was requested and the
    /// model produced one.
    pub thinking: Option<String>,
    /// How long the Ollama call for this reply took, in milliseconds — see
    /// `NewMessage::thought_duration_ms` for what this does and doesn't measure. Always
    /// set (unlike the same-named field on `Message`/`NewMessage`) — a step times
    /// every call it makes, there's no path through it that skips this.
    pub thought_duration_ms: i64,
    /// Mirrors `NewMessage::file_ids` for this reply — a `ui.attach_file` call earlier
    /// in the same turn, resolved onto this (the turn's final, non-tool-calling) reply.
    /// Without this, a freshly-arrived reply couldn't show its attachment until the
    /// chat was reloaded from `GET /chats/messages`, which is the only other place
    /// `file_ids` comes from.
    pub file_ids: Vec<i64>,
    /// Background-job notices persisted just before this reply, oldest first — messages
    /// the client should show in the chat ahead of `content`, in this order. Empty
    /// unless a job finished since the previous turn.
    pub notices: Vec<NoticeOut>,
    /// This reply's own Ollama `eval_count` — how many tokens generating it cost. `null`
    /// only when Ollama didn't report one (older Ollama without `num_ctx`/metrics).
    /// Mirrors the `eval_tokens` column persisted with the same message.
    pub eval_tokens: Option<i64>,
    /// The prompt size Ollama measured for this reply's call — the running context
    /// usage right after this reply was generated. Same source as `chats.last_prompt_tokens`.
    pub prompt_tokens: Option<i64>,
    /// The id the user's own message was stored under — set only on the reply to `chat`, which is
    /// the one call that adds a message of the user's. A client that showed that message before
    /// the reply came back has no id for it yet, and needs one to act on it (edit, delete).
    pub user_message_id: Option<i64>,
}

/// One `notice` message: the backend telling the chat a background job ended.
#[derive(Serialize, ToSchema)]
pub struct NoticeOut {
    pub content: String,
    #[schema(value_type = String, format = "date-time")]
    pub created_at: DateTimeUtc,
}

#[derive(Serialize, ToSchema)]
pub struct UseToolOut {
    /// The persisted `tool` message's own id — same reason as `ChatOut::id`: lets a
    /// client key UI state (whether this call's output is expanded) against a message
    /// it only has from the live response, without waiting for a reload to assign one.
    pub id: i64,
    pub success: bool,
    /// Set when `success` is `false` specifically because the call wasn't permitted
    /// (no/insufficient scope) — distinct from `success: false` with `denied: false`,
    /// which means the tool ran and genuinely failed. Lets a caller (e.g. the UI) tell
    /// the two apart without matching on `err`'s text.
    pub denied: bool,
    pub tool_name: String,
    pub err: Option<String>,
    /// What the tool itself returned — the same value persisted as the `tool` message's
    /// content. On failure this is the error message wrapped as a JSON string, same as
    /// what got persisted.
    #[schema(value_type = Object)]
    pub content: Value,
    #[schema(value_type = String, format = "date-time")]
    pub created_at: DateTimeUtc,
    pub tools: Vec<AgentToolCall>,
}

