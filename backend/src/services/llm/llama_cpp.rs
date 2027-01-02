//! llama.cpp's own server (`llama-server`) as a model provider, over its OpenAI-compatible
//! `/v1/chat/completions` and its `/props`, `/slots` and `/metrics` endpoints, converted to and
//! from the shared types in `types.rs`.
//!
//! Translation contract, confirmed empirically against a real server before it was written (see
//! project memory for the transcripts), not assumed from docs alone:
//!   - `think` -> `chat_template_kwargs.enable_thinking`; a graduated level is also sent, exactly as
//!     given, as `chat_template_kwargs.reasoning_effort`. Plain `true` sends no effort: forcing a
//!     default level was tried and reverted.
//!   - The reply-length cap -> `max_tokens` (the exact field that caps generation).
//!   - `tools` pass through unchanged: Ollama's tool-definition schema is OpenAI's.
//!   - Outgoing tool-call arguments (a real JSON value on our side) become the JSON *string* OpenAI
//!     expects; incoming ones are parsed back into a value, so downstream code sees real fields
//!     and not a string that happens to hold JSON.
//!   - `tool_call_id`, which OpenAI's tool-result messages require, is synthesized per assistant
//!     message and matched to the `tool` messages that follow it purely by order. That is safe
//!     because the agent never round-trips a real id: it matches results by tool name and position.
//!   - Images (base64, no data-URL prefix) become `image_url` content parts with a data URL.
//!   - `timings.{prompt,predicted}_ms` (float milliseconds) become nanosecond durations.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use futures_util::StreamExt;
use chrono::SecondsFormat;
use serde::Deserialize;
use serde_json::{json, Value};

use super::budget::OutputBudget;
use super::prefix_watch::PrefixWatch;
use super::provider::LlmProvider;
use super::template::{ensure_thinking_split, extract_tool_call_markers, parse_thinking_capability};
use super::tool_defs::{tool_definitions, ToolDefinition};
use super::types::{
    CallParams, ChatMessage, ChatResponse, GenerateResponse, LaunchRequest, LlamaServerStats, LlmErrors, LocalModel,
    LocalModelDetails, ModelToolCall, ModelToolCallFunction, OnPiece, PromptProgress, ReplyPiece, ResponseMetrics, RunningModel,
    RunningModels, Sampling, ThinkChoice, ThinkingCapability, Generation,
};
use crate::services::error::ErrorService;
use crate::services::gguf::read_gguf_info;
use crate::services::llama_runtime::{CallGuard, LlamaRuntime};
use crate::services::model_folder::ModelFolder;
use crate::tools::base::Tool;

/// The name this provider is registered under (`llm_providers.name`) and labels its errors with.
pub const PROVIDER: &str = "llama-cpp";

pub struct LlamaCppProvider {
    runtime: Arc<LlamaRuntime>,
    /// Where the model files are, so a model's chat template can be read from its own header without
    /// the server running.
    model_dir: Arc<ModelFolder>,
    client: reqwest::Client,
    budget: OutputBudget,
    prefix_watch: PrefixWatch,
}

impl LlamaCppProvider {
    /// `default_context` is the context window used to cap a reply when a call doesn't name the
    /// model's own (`CallParams::context_length`).
    pub fn new(runtime: Arc<LlamaRuntime>, model_dir: Arc<ModelFolder>, default_context: u64) -> Self {
        Self {
            runtime,
            model_dir,
            // No client-wide timeout: each request carries one scaled to its own reply-length cap.
            client: reqwest::Client::builder().build().expect("failed to build llama.cpp http client"),
            budget: OutputBudget::new(default_context),
            prefix_watch: PrefixWatch::default(),
        }
    }

    fn base_url(&self) -> String {
        self.runtime.active_base_url()
    }

    /// Sends one `/v1/chat/completions` request and returns the decoded reply.
    async fn complete(&self, payload: Value, num_predict: i32) -> Result<CompletionResponse, LlmErrors> {
        let url = format!("{}/v1/chat/completions", self.base_url());
        let started_at = Instant::now();
        tracing::info!("calling llama-server /v1/chat/completions");
        let res = self
            .client
            .post(&url)
            .timeout(OutputBudget::timeout_for(num_predict))
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "llama-server /v1/chat/completions request failed");
                LlmErrors::RequestFailed(PROVIDER, e.to_string())
            })?;

        // `send` only errors on transport failures: an HTTP error status still comes back `Ok`, and
        // its body isn't the shape decoded below.
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            tracing::error!(%status, body, "llama-server /v1/chat/completions returned a non-success status");
            return Err(LlmErrors::UnexpectedStatus(PROVIDER, status, body));
        }
        let mut decoded: CompletionResponse = decode_response(res).await?;
        // OpenAI-compatible engines that omit llama.cpp's `timings` still have a wall-clock reply time.
        if decoded.timings.as_ref().and_then(|t| t.predicted_ms).is_none()
            && decoded.usage.as_ref().and_then(|u| u.completion_tokens).is_some_and(|n| n > 0)
        {
            let elapsed_ms = started_at.elapsed().as_secs_f64() * 1000.0;
            if elapsed_ms > 0.0 {
                decoded.timings.get_or_insert_with(Timings::default).predicted_ms = Some(elapsed_ms);
            }
        }
        log_metrics(&decoded);
        Ok(decoded)
    }

    /// `complete`, with the reply streamed: each piece goes to `on_piece` as it arrives, and the pieces are put
    /// back together into the same `CompletionResponse` the whole reply decodes to, so everything after this
    /// works on it exactly as on a reply that came in one piece. The request and the server's work are the same;
    /// only how the answer travels differs.
    async fn complete_streaming(&self, mut payload: Value, num_predict: i32, on_piece: OnPiece<'_>) -> Result<CompletionResponse, LlmErrors> {
        stream_flags(&mut payload);
        let url = format!("{}/v1/chat/completions", self.base_url());
        let started_at = Instant::now();
        tracing::info!("calling llama-server /v1/chat/completions (streamed)");
        let res = self
            .client
            .post(&url)
            .timeout(OutputBudget::timeout_for(num_predict))
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "llama-server /v1/chat/completions request failed");
                LlmErrors::RequestFailed(PROVIDER, e.to_string())
            })?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            tracing::error!(%status, body, "llama-server /v1/chat/completions returned a non-success status");
            return Err(LlmErrors::UnexpectedStatus(PROVIDER, status, body));
        }

        let mut assembled = StreamedReply::new(started_at);
        // Bytes, not text, until a whole line is in: a character can be split between two network chunks
        let mut pending: Vec<u8> = Vec::new();
        let mut body = res.bytes_stream();
        'read: while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| LlmErrors::RequestFailed(PROVIDER, e.to_string()))?;
            pending.extend_from_slice(&chunk);
            while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                let Some(data) = line.trim().strip_prefix("data:") else { continue };
                let data = data.trim();
                if data == "[DONE]" {
                    break 'read;
                }
                let event: StreamChunk = serde_json::from_str(data).map_err(|e| {
                    tracing::error!("failed to decode a llama-server stream chunk: {e}\nchunk = {data}");
                    LlmErrors::DecodeFailed(PROVIDER, e.to_string())
                })?;
                assembled.add(event, on_piece);
            }
        }
        let decoded = assembled.into_response();
        log_metrics(&decoded);
        Ok(decoded)
    }

    async fn get_text(&self, path: &str, timeout_secs: u64) -> Result<String, LlmErrors> {
        let url = format!("{}{path}", self.base_url());
        let res = self
            .client
            .get(&url)
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .send()
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "llama-server {path} request failed");
                LlmErrors::RequestFailed(PROVIDER, e.to_string())
            })?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            tracing::error!(%status, body, "llama-server {path} returned a non-success status");
            return Err(LlmErrors::UnexpectedStatus(PROVIDER, status, body));
        }
        res.text().await.map_err(|e| LlmErrors::DecodeFailed(PROVIDER, e.to_string()))
    }

    /// The model's chat template. Read from the model file's own header, so it is known without
    /// loading the model (opening a chat must not start the GPU); a running server's `/props` answers
    /// when the file can't be read (an external server, a model outside the model directory).
    ///
    /// `None` is an answer too: a readable file that carries no template has none, whatever a
    /// server would say.
    async fn template(&self, model: &str) -> Result<Option<String>, LlmErrors> {
        if let Some(dir) = self.model_dir.get() {
            let path = dir.join(model);
            let from_file = tokio::task::spawn_blocking(move || read_gguf_info(&path).ok().map(|info| info.chat_template))
                .await
                .ok()
                .flatten();
            if let Some(template) = from_file {
                return Ok(template);
            }
        }
        Ok(Some(self.props().await?.chat_template))
    }

    async fn props(&self) -> Result<Props, LlmErrors> {
        let text = self.get_text("/props", 30).await?;
        serde_json::from_str(&text).map_err(|e| {
            tracing::error!("failed to decode llama-server /props: {e}\nbody = {text}");
            LlmErrors::DecodeFailed(PROVIDER, e.to_string())
        })
    }
}

#[async_trait]
impl LlmProvider for LlamaCppProvider {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    async fn chat(
        &self,
        messages: Vec<ChatMessage>,
        new_message: Option<ChatMessage>,
        tools: &[&dyn Tool],
        think: Option<ThinkChoice>,
        model: &str,
        known_prompt_tokens: Option<u64>,
        params: &CallParams,
        on_piece: Option<OnPiece<'_>>,
    ) -> Result<ChatResponse, LlmErrors> {
        // Held per call even when the caller holds the turn, so a call that names no launch still
        // finds a server running.
        let _claim = self.acquire(params.launch.as_ref()).await.map_err(LlmErrors::Unavailable)?;
        let definitions = tool_definitions(tools);
        // The tool schemas are part of the prompt, so they cost context too: counted from the exact
        // JSON that goes on the wire.
        let tool_overhead_tokens = if definitions.is_empty() {
            0
        } else {
            OutputBudget::tool_overhead_tokens(serde_json::to_string(&definitions).unwrap_or_default().len())
        };
        let definitions = (!definitions.is_empty()).then_some(definitions);

        let mut messages = messages;
        if let Some(new_message) = new_message {
            messages.push(new_message);
        }

        let num_predict = self.budget.for_chat(&messages, tool_overhead_tokens, known_prompt_tokens, params.context_length);
        let num_predict = params.max_reply_tokens.map_or(num_predict, |cap| num_predict.min(cap));
        self.prefix_watch.check(model, &definitions, &messages);

        let wire_model = self.runtime.active_wire_model(model);
        let payload = build_payload(&wire_model, openai_messages(&messages), think, num_predict, definitions.as_deref(), &params.sampling);
        let decoded = match on_piece {
            Some(on_piece) => self.complete_streaming(payload, num_predict, on_piece).await?,
            None => self.complete(payload, num_predict).await?,
        };
        Ok(decoded.into_chat_response(model))
    }

    async fn generate(
        &self,
        prompt: String,
        think: Option<bool>,
        model: &str,
        params: &CallParams,
    ) -> Result<GenerateResponse, LlmErrors> {
        let _claim = self.acquire(params.launch.as_ref()).await.map_err(LlmErrors::Unavailable)?;
        let num_predict = self.budget.for_generate(&prompt, params.context_length);
        let messages = vec![json!({"role": "user", "content": prompt})];
        let think = Some(ThinkChoice::Enabled(think.unwrap_or(true)));
        let wire_model = self.runtime.active_wire_model(model);
        let decoded = self.complete(build_payload(&wire_model, messages, think, num_predict, None, &params.sampling), num_predict).await?;

        let message = decoded.choices.into_iter().next().map(|c| c.message).unwrap_or_default();
        let (thinking, response) =
            ensure_thinking_split(message.reasoning_content.filter(|t| !t.is_empty()), message.content.unwrap_or_default());
        Ok(GenerateResponse { model: model.to_string(), created_at: now_rfc3339(), response, thinking })
    }

    async fn acquire(&self, launch: Option<&LaunchRequest>) -> Result<CallGuard, ErrorService> {
        self.runtime.acquire(launch).await
    }

    async fn thinking_capability(&self, model: &str) -> Result<ThinkingCapability, LlmErrors> {
        Ok(match self.template(model).await? {
            Some(template) => parse_thinking_capability(&template),
            None => ThinkingCapability::Unsupported,
        })
    }

    async fn tool_call_markers(&self, model: &str) -> Vec<String> {
        match self.template(model).await {
            Ok(Some(template)) => extract_tool_call_markers(&template),
            Ok(None) | Err(_) => vec![],
        }
    }

    /// What the server's `/props` says it was started with, falling back to the active custom
    /// engine's declared `supports_vision` flag when `/props` is absent.
    async fn accepts_images(&self, _model: &str) -> Option<bool> {
        if let Some(vision) = self.props().await.ok().and_then(|p| p.modalities).and_then(|m| m.vision) {
            return Some(vision);
        }
        self.runtime.active_engine().and_then(|e| e.supports_vision())
    }

    /// The one model a running llama-server serves: it has no registry to list.
    async fn list_local_models(&self) -> Result<Vec<LocalModel>, LlmErrors> {
        let props = self.props().await?;
        let name = props.model_file().unwrap_or_else(|| "local".to_string());
        let quantization_level = props.model_ftype.as_deref().map(|f| f.split(" - ").next().unwrap_or(f).trim().to_string());
        Ok(vec![LocalModel {
            name,
            size: None,
            details: Some(LocalModelDetails { family: None, parameter_size: None, quantization_level }),
        }])
    }

    /// What the server has loaded (always exactly its one model while it runs), its context, and what
    /// it has done since it started. `/slots`, `/metrics`, and (for custom OpenAI-compatible engines)
    /// `/props` are optional on the server's side and degrade gracefully when absent.
    async fn running_models(&self) -> Result<RunningModels, LlmErrors> {
        let props = match self.props().await {
            Ok(props) => props,
            Err(err) => {
                if let Some(engine) = self.runtime.active_engine().filter(|e| !matches!(e, super::types::EngineSpec::BuiltinLlama)) {
                    let name = engine.wire_model_override().unwrap_or_else(|| engine.name()).to_string();
                    return Ok(RunningModels {
                        models: vec![RunningModel {
                            name,
                            size: None,
                            size_vram: None,
                            expires_at: None,
                            context_length: engine.context_length(),
                        }],
                        llama_server: None,
                    });
                }
                return Err(err);
            }
        };
        let name = props.model_file().unwrap_or_else(|| "local".to_string());
        let context_length = props.default_generation_settings.as_ref().and_then(|g| g.n_ctx);

        let mut stats = LlamaServerStats {
            model_file: props.model_file(),
            slots_total: props.total_slots,
            ..Default::default()
        };
        if let Ok(text) = self.get_text("/slots", 5).await {
            if let Ok(slots) = serde_json::from_str::<Vec<Value>>(&text) {
                stats.slots_processing =
                    Some(slots.iter().filter(|s| s.get("is_processing").and_then(Value::as_bool) == Some(true)).count() as u64);
            }
        }
        if let Ok(text) = self.get_text("/metrics", 5).await {
            let gauges = prometheus_gauges(&text);
            // Lifetime averages from the totals: the server's own "per second" gauges describe only its
            // last measuring window, so they read 0 whenever it is idle.
            let per_second = |tokens: &str, seconds: &str| {
                let total_seconds = gauges.get(&format!("llamacpp:{seconds}")).copied().unwrap_or(0.0);
                (total_seconds > 0.0).then(|| gauges.get(&format!("llamacpp:{tokens}")).copied().unwrap_or(0.0) / total_seconds)
            };
            stats.prompt_tokens_total = gauges.get("llamacpp:prompt_tokens_total").copied();
            stats.prompt_tokens_cached_total = gauges.get("llamacpp:prompt_tokens_cached_total").copied();
            stats.prompt_tokens_per_second = per_second("prompt_tokens_total", "prompt_seconds_total");
            stats.predicted_tokens_total = gauges.get("llamacpp:tokens_predicted_total").copied();
            stats.predicted_tokens_per_second = per_second("tokens_predicted_total", "tokens_predicted_seconds_total");
            stats.draft_tokens_total = gauges.get("llamacpp:spec_decode_num_draft_tokens_total").copied();
            stats.draft_tokens_accepted_total = gauges.get("llamacpp:spec_decode_num_accepted_tokens_total").copied();
        }

        Ok(RunningModels {
            models: vec![RunningModel { name, size: None, size_vram: None, expires_at: None, context_length }],
            llama_server: Some(stats),
        })
    }
}

/// What a streamed request adds to the payload of a plain one
fn stream_flags(payload: &mut Value) {
    payload["stream"] = json!(true);
    // The token counts come in a last chunk of their own only when asked for
    payload["stream_options"] = json!({"include_usage": true});
    // Without these the server says nothing until the first token: how far it has got reading the prompt, and
    // the speed so far with every chunk (the figures `timings` carries once, at the end, otherwise)
    payload["return_progress"] = json!(true);
    payload["timings_per_token"] = json!(true);
}

/// Reads the response body as text before parsing it, so a parse failure can still log what the
/// server actually sent — a bare decode error doesn't say what the body looked like.
async fn decode_response<T: serde::de::DeserializeOwned>(res: reqwest::Response) -> Result<T, LlmErrors> {
    let body_text = res.text().await.map_err(|e| LlmErrors::DecodeFailed(PROVIDER, e.to_string()))?;
    serde_json::from_str(&body_text).map_err(|e| {
        tracing::error!("failed to decode llama-server response: {e}\nbody = {body_text}");
        LlmErrors::DecodeFailed(PROVIDER, e.to_string())
    })
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// History messages in OpenAI's shape. See the module docs for the `tool_call_id` rule:
/// `pending_tool_ids` is the per-assistant-message queue, consumed in order by the `tool` messages
/// that follow it, exactly mirroring how the agent itself matches them.
fn openai_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    let mut pending_tool_ids: VecDeque<String> = VecDeque::new();

    for (idx, message) in messages.iter().enumerate() {
        if message.role == "tool" {
            let tool_call_id = pending_tool_ids.pop_front().unwrap_or_else(|| format!("call_unmatched_{idx}"));
            out.push(json!({"role": "tool", "tool_call_id": tool_call_id, "content": message.content}));
            continue;
        }

        let content = match message.images.as_deref().filter(|images| !images.is_empty()) {
            Some(images) => {
                let mut parts: Vec<Value> = Vec::new();
                if !message.content.is_empty() {
                    parts.push(json!({"type": "text", "text": message.content}));
                }
                for b64 in images {
                    parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b64}")}}));
                }
                Value::Array(parts)
            }
            None => Value::String(message.content.clone()),
        };
        let mut out_message = json!({"role": message.role, "content": content});

        if let Some(calls) = message.tool_calls.as_deref().filter(|calls| !calls.is_empty()) {
            pending_tool_ids.clear();
            let synthesized: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(i, call)| {
                    let id = format!("call_{idx}_{i}");
                    pending_tool_ids.push_back(id.clone());
                    json!({
                        "id": id,
                        "type": "function",
                        "function": {"name": call.function.name, "arguments": call.function.arguments.to_string()},
                    })
                })
                .collect();
            out_message["tool_calls"] = Value::Array(synthesized);
        }
        out.push(out_message);
    }
    out
}

/// The request body. `think` mirrors `ThinkChoice`: `Enabled(false)` disables thinking, `Enabled(true)`
/// (or none) enables it at the model's own default effort, and an explicit effort is forwarded as given.
/// The off selector is the boolean disable switch.
fn build_payload(
    model: &str,
    messages: Vec<Value>,
    think: Option<ThinkChoice>,
    num_predict: i32,
    tools: Option<&[ToolDefinition]>,
    sampling: &Sampling,
) -> Value {
    let kwargs = match think {
        None => json!({"enable_thinking": true}),
        Some(ThinkChoice::Enabled(enabled)) => json!({"enable_thinking": enabled}),
        // Qwen rejects an explicit off paired with enable_thinking=true.
        Some(ThinkChoice::Level(level)) if level == "off" => json!({"enable_thinking": false}),
        Some(ThinkChoice::Level(level)) => json!({"enable_thinking": true, "reasoning_effort": level}),
    };

    let mut payload = json!({
        "model": model,
        "stream": false,
        "messages": messages,
        "chat_template_kwargs": kwargs,
        "max_tokens": num_predict,
    });
    if let Some(tools) = tools.filter(|tools| !tools.is_empty()) {
        payload["tools"] = serde_json::to_value(tools).unwrap_or(Value::Null);
    }
    // Sampling is sent only when set: a missing value leaves the server's own default in force.
    let optional = [
        ("temperature", sampling.temperature.map(|v| json!(v))),
        ("top_p", sampling.top_p.map(|v| json!(v))),
        ("top_k", sampling.top_k.map(|v| json!(v))),
        ("min_p", sampling.min_p.map(|v| json!(v))),
        ("repeat_penalty", sampling.repeat_penalty.map(|v| json!(v))),
        ("presence_penalty", sampling.presence_penalty.map(|v| json!(v))),
        ("seed", sampling.seed.map(|v| json!(v))),
    ];
    for (key, value) in optional {
        if let Some(value) = value {
            payload[key] = value;
        }
    }
    payload
}

#[derive(Deserialize, Default)]
struct CompletionResponse {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    timings: Option<Timings>,
}

#[derive(Deserialize, Default)]
struct Choice {
    #[serde(default)]
    message: WireMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct WireMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default, alias = "reasoning")]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<WireToolCall>>,
}

#[derive(Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: Option<String>,
    function: WireFunction,
}

#[derive(Deserialize)]
struct WireFunction {
    #[serde(default)]
    name: String,
    /// A JSON *string* on the wire, so it is parsed back into a value (see the module docs).
    #[serde(default)]
    arguments: Option<Value>,
}

/// One chunk of a streamed reply: the piece each field gained since the last chunk. The last chunks carry no
/// pieces, only how the reply finished and (asked for with `include_usage`) the token counts and timings.
#[derive(Deserialize, Default)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    timings: Option<Timings>,
    /// Sent before the first token, once per batch of the prompt the server reads
    #[serde(default)]
    prompt_progress: Option<WirePromptProgress>,
}

#[derive(Deserialize)]
struct WirePromptProgress {
    total: u64,
    #[serde(default)]
    cache: u64,
    processed: u64,
    #[serde(default)]
    time_ms: u64,
}

#[derive(Deserialize, Default)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default, alias = "reasoning")]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCall>>,
}

/// A piece of one tool call: `index` says which call it continues; the id and name come once, the arguments'
/// JSON text in pieces to be joined.
#[derive(Deserialize)]
struct StreamToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<StreamFunction>,
}

#[derive(Deserialize, Default)]
struct StreamFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// A streamed reply put back together, piece by piece
struct StreamedReply {
    content: String,
    reasoning: String,
    /// By the index the server numbers them with: (id, name, the arguments' JSON text)
    tool_calls: Vec<(Option<String>, String, String)>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    timings: Option<Timings>,
    /// Client-side clock used as fallback when an engine does not send llama.cpp's per-token `timings`.
    started_at: Instant,
    first_token_at: Option<Instant>,
    saw_server_live_timings: bool,
    fallback_deltas: u64,
    fallback_chars: usize,
}

impl Default for StreamedReply {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl StreamedReply {
    fn new(started_at: Instant) -> Self {
        Self {
            content: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            finish_reason: None,
            usage: None,
            timings: None,
            started_at,
            first_token_at: None,
            saw_server_live_timings: false,
            fallback_deltas: 0,
            fallback_chars: 0,
        }
    }

    fn add(&mut self, chunk: StreamChunk, on_piece: OnPiece<'_>) {
        if let Some(progress) = chunk.prompt_progress {
            on_piece(ReplyPiece::Prompt(PromptProgress {
                total: progress.total,
                cached: progress.cache,
                processed: progress.processed,
                elapsed_ms: progress.time_ms,
            }));
        }
        // llama.cpp sends `timings` on every chunk when `timings_per_token: true`; other OpenAI-compatible
        // servers (NoTensorStrata, Pyroclast, vLLM, SGLang) omit per-chunk timings or only send them at the end.
        let mut has_server_gen = false;
        if let Some(Timings { predicted_n: Some(tokens @ 1..), predicted_per_second: Some(tokens_per_second), .. }) = chunk.timings {
            if tokens_per_second.is_finite() {
                has_server_gen = true;
                if chunk.choices.iter().all(|c| c.finish_reason.is_none()) {
                    self.saw_server_live_timings = true;
                }
                on_piece(ReplyPiece::Generation(Generation { tokens, tokens_per_second }));
            }
        }
        let mut had_delta = false;
        let mut delta_chars = 0usize;
        for choice in chunk.choices {
            if let Some(text) = choice.delta.reasoning_content.filter(|t| !t.is_empty()) {
                had_delta = true;
                delta_chars += text.chars().count();
                self.reasoning.push_str(&text);
                on_piece(ReplyPiece::Thinking(text));
            }
            if let Some(text) = choice.delta.content.filter(|t| !t.is_empty()) {
                had_delta = true;
                delta_chars += text.chars().count();
                self.content.push_str(&text);
                on_piece(ReplyPiece::Text(text));
            }
            for call in choice.delta.tool_calls.into_iter().flatten() {
                while self.tool_calls.len() <= call.index {
                    self.tool_calls.push((None, String::new(), String::new()));
                }
                let entry = &mut self.tool_calls[call.index];
                if call.id.is_some() {
                    entry.0 = call.id;
                }
                if let Some(function) = call.function {
                    if let Some(name) = function.name {
                        if !name.is_empty() {
                            had_delta = true;
                            delta_chars += name.chars().count();
                        }
                        entry.1.push_str(&name);
                    }
                    if let Some(arguments) = function.arguments {
                        if !arguments.is_empty() {
                            had_delta = true;
                            delta_chars += arguments.chars().count();
                        }
                        entry.2.push_str(&arguments);
                    }
                }
            }
            if choice.finish_reason.is_some() {
                self.finish_reason = choice.finish_reason;
            }
        }
        if had_delta {
            let first_at = *self.first_token_at.get_or_insert_with(Instant::now);
            self.fallback_deltas += 1;
            self.fallback_chars += delta_chars;
            if !has_server_gen && !self.saw_server_live_timings {
                // One SSE delta is ~1 token on single-token servers (Pyroclast, vLLM), while speculative
                // or batched servers (NoTensorStrata DFlash2) can pack several tokens per delta (~4 chars/tok).
                let tokens = self.fallback_deltas.max((self.fallback_chars / 4) as u64).max(1);
                let elapsed = first_at.elapsed().as_secs_f64();
                let tokens_per_second = if tokens >= 2 && elapsed >= 0.05 { (tokens - 1) as f64 / elapsed } else { 0.0 };
                on_piece(ReplyPiece::Generation(Generation { tokens, tokens_per_second }));
            }
        }
        if chunk.usage.is_some() {
            self.usage = chunk.usage;
        }
        if chunk.timings.is_some() {
            self.timings = chunk.timings;
        }
    }

    /// The reply as the non-streamed answer would have carried it
    fn into_response(self) -> CompletionResponse {
        let finished_at = Instant::now();
        let fallback_tokens = (self.fallback_deltas > 0).then(|| self.fallback_deltas.max((self.fallback_chars / 4) as u64).max(1));

        let mut usage = self.usage;
        if usage.as_ref().and_then(|u| u.completion_tokens).is_none() {
            if let Some(tokens) = fallback_tokens {
                usage.get_or_insert_with(Usage::default).completion_tokens = Some(tokens);
            }
        }

        let mut timings = self.timings;
        if let Some(first_at) = self.first_token_at {
            let ttft_ms = first_at.saturating_duration_since(self.started_at).as_secs_f64() * 1000.0;
            let decode_ms = finished_at.saturating_duration_since(first_at).as_secs_f64() * 1000.0;
            if timings.as_ref().and_then(|t| t.prompt_ms).is_none() && ttft_ms > 0.0 {
                timings.get_or_insert_with(Timings::default).prompt_ms = Some(ttft_ms);
            }
            if timings.as_ref().and_then(|t| t.predicted_ms).is_none() && decode_ms > 0.0 {
                timings.get_or_insert_with(Timings::default).predicted_ms = Some(decode_ms);
            }
        }

        let tool_calls: Vec<WireToolCall> = self
            .tool_calls
            .into_iter()
            .map(|(id, name, arguments)| WireToolCall { id, function: WireFunction { name, arguments: Some(Value::String(arguments)) } })
            .collect();
        CompletionResponse {
            choices: vec![Choice {
                message: WireMessage {
                    content: Some(self.content),
                    reasoning_content: (!self.reasoning.is_empty()).then_some(self.reasoning),
                    tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
                },
                finish_reason: self.finish_reason,
            }],
            usage,
            timings,
        }
    }
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

#[derive(Deserialize, Default, Clone, Copy)]
struct Timings {
    #[serde(default)]
    prompt_ms: Option<f64>,
    #[serde(default)]
    predicted_ms: Option<f64>,
    /// How many prompt tokens the server actually evaluated: the rest came from its cache.
    #[serde(default)]
    prompt_n: Option<u64>,
    /// Tokens generated so far, and the speed they came at
    #[serde(default)]
    predicted_n: Option<u64>,
    #[serde(default)]
    predicted_per_second: Option<f64>,
}

/// A tool call's arguments arrive as a JSON string; a value that doesn't parse is passed through
/// as the raw string rather than guessed at, so the tool's own argument parsing fails loudly with a
/// real error instead of the call silently doing something else.
fn parse_tool_call_arguments(raw: Option<Value>) -> Value {
    match raw {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        Some(other) => other,
        None => json!({}),
    }
}

impl CompletionResponse {
    fn into_chat_response(self, model: &str) -> ChatResponse {
        let metrics = self.metrics();
        let choice = self.choices.into_iter().next().unwrap_or_default();
        let message = choice.message;

        let tool_calls = message.tool_calls.map(|calls| {
            calls
                .into_iter()
                .enumerate()
                .map(|(i, call)| ModelToolCall {
                    id: call.id.unwrap_or_else(|| format!("call_{i}")),
                    function: ModelToolCallFunction {
                        index: None,
                        name: call.function.name,
                        arguments: parse_tool_call_arguments(call.function.arguments),
                    },
                })
                .collect::<Vec<_>>()
        });

        // Some replies leave the whole `<think>...</think>` block in `content`: split it out, with
        // the server's own `reasoning_content` winning when it gave one.
        let (thinking, content) =
            ensure_thinking_split(message.reasoning_content.filter(|t| !t.is_empty()), message.content.unwrap_or_default());
        let message = ChatMessage {
            role: "assistant".to_string(),
            content,
            tool_calls: tool_calls.filter(|calls| !calls.is_empty()),
            tool_name: None,
            thinking,
            images: None,
        };
        ChatResponse::new(model.to_string(), now_rfc3339(), message, choice.finish_reason, metrics)
    }

    fn metrics(&self) -> ResponseMetrics {
        let usage = self.usage.as_ref();
        let timings = self.timings.as_ref();
        let nanos = |ms: Option<f64>| ms.map(|ms| (ms * 1e6) as u64);
        ResponseMetrics {
            // llama-server doesn't report a load time: the model is loaded before it answers at all.
            load_duration: Some(0),
            prompt_eval_count: usage.and_then(|u| u.prompt_tokens),
            prompt_eval_duration: Some(nanos(timings.and_then(|t| t.prompt_ms)).unwrap_or(0)),
            prompt_eval_processed: timings.and_then(|t| t.prompt_n),
            eval_count: usage.and_then(|u| u.completion_tokens),
            eval_duration: Some(nanos(timings.and_then(|t| t.predicted_ms)).unwrap_or(0)),
        }
    }
}

/// Logs the per-request numbers llama-server reports, plus the generation speed they imply.
fn log_metrics(response: &CompletionResponse) {
    let m = response.metrics();
    let tokens_per_second = match (m.eval_count, m.eval_duration) {
        (Some(count), Some(duration_ns)) if duration_ns > 0 => Some(count as f64 / (duration_ns as f64 / 1e9)),
        _ => None,
    };
    tracing::info!(
        prompt_eval_count = m.prompt_eval_count,
        prompt_eval_processed = m.prompt_eval_processed,
        prompt_eval_duration_s = m.prompt_eval_duration.map(|ns| ns as f64 / 1e9),
        eval_count = m.eval_count,
        eval_duration_s = m.eval_duration.map(|ns| ns as f64 / 1e9),
        tokens_per_second,
        "llama-server call finished"
    );
}

#[derive(Deserialize, Default)]
struct Props {
    #[serde(default)]
    chat_template: String,
    #[serde(default)]
    model_path: Option<String>,
    #[serde(default)]
    model_ftype: Option<String>,
    #[serde(default)]
    total_slots: Option<u64>,
    #[serde(default)]
    default_generation_settings: Option<GenerationSettings>,
    /// Absent in a server too old to report it
    #[serde(default)]
    modalities: Option<Modalities>,
}

#[derive(Deserialize, Default)]
struct Modalities {
    #[serde(default)]
    vision: Option<bool>,
}

#[derive(Deserialize, Default)]
struct GenerationSettings {
    #[serde(default)]
    n_ctx: Option<u64>,
}

impl Props {
    /// The loaded model's file name, without its folders.
    fn model_file(&self) -> Option<String> {
        let path = self.model_path.as_deref()?;
        path.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).map(String::from)
    }
}

/// The plain `name value` lines of llama-server's `/metrics` (comments and labelled series skipped)
/// as a map. The gauges that matter here have no labels.
fn prometheus_gauges(text: &str) -> std::collections::HashMap<String, f64> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.contains('{'))
        .filter_map(|line| {
            let (name, value) = line.split_once(' ')?;
            Some((name.to_string(), value.trim().parse::<f64>().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, content: &str) -> ChatMessage {
        ChatMessage { role: role.into(), content: content.into(), tool_calls: None, tool_name: None, thinking: None, images: None }
    }

    fn assistant_calling(names: &[&str]) -> ChatMessage {
        ChatMessage {
            tool_calls: Some(
                names
                    .iter()
                    .map(|name| ModelToolCall {
                        id: String::new(),
                        function: ModelToolCallFunction { index: None, name: name.to_string(), arguments: json!({"city": "Paris"}) },
                    })
                    .collect(),
            ),
            ..message("assistant", "")
        }
    }

    #[test]
    fn tool_results_are_matched_to_their_calls_by_order() {
        let history = vec![
            message("user", "weather?"),
            assistant_calling(&["get_temperature", "get_wind"]),
            ChatMessage { tool_name: Some("get_temperature".into()), ..message("tool", "21") },
            ChatMessage { tool_name: Some("get_wind".into()), ..message("tool", "5") },
            message("assistant", "21 degrees, light wind"),
        ];
        let out = openai_messages(&history);

        assert_eq!(out[1]["tool_calls"][0]["id"], "call_1_0");
        assert_eq!(out[1]["tool_calls"][1]["id"], "call_1_1");
        // Arguments go out as the JSON string OpenAI expects
        assert_eq!(out[1]["tool_calls"][0]["function"]["arguments"], "{\"city\":\"Paris\"}");
        assert_eq!(out[2]["tool_call_id"], "call_1_0");
        assert_eq!(out[3]["tool_call_id"], "call_1_1");
        // A tool message with no call left to answer still gets an id, so the request stays valid
        let orphan = openai_messages(&[message("tool", "stray")]);
        assert_eq!(orphan[0]["tool_call_id"], "call_unmatched_0");
    }

    #[test]
    fn images_become_data_url_parts_and_text_stays_first() {
        let with_image = ChatMessage { images: Some(vec!["AAAA".into()]), ..message("user", "what is this?") };
        let out = openai_messages(&[with_image]);
        assert_eq!(out[0]["content"][0], json!({"type": "text", "text": "what is this?"}));
        assert_eq!(out[0]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");

        let image_only = ChatMessage { images: Some(vec!["AAAA".into()]), ..message("user", "") };
        assert_eq!(openai_messages(&[image_only])[0]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn think_choices_map_to_template_kwargs() {
        let kwargs = |think| build_payload("m", vec![], think, 10, None, &Sampling::default())["chat_template_kwargs"].clone();
        assert_eq!(kwargs(None), json!({"enable_thinking": true}));
        assert_eq!(kwargs(Some(ThinkChoice::Enabled(true))), json!({"enable_thinking": true}));
        assert_eq!(kwargs(Some(ThinkChoice::Enabled(false))), json!({"enable_thinking": false}));
        assert_eq!(
            kwargs(Some(ThinkChoice::Level("low".into()))),
            json!({"enable_thinking": true, "reasoning_effort": "low"})
        );
    }

    #[test]
    fn sampling_is_sent_only_when_set() {
        let none = build_payload("m", vec![], None, 10, None, &Sampling::default());
        for key in ["temperature", "top_p", "top_k", "min_p", "repeat_penalty", "presence_penalty", "seed"] {
            assert!(none.get(key).is_none(), "{key} must be absent when unset");
        }
        assert_eq!(none["max_tokens"], 10);

        let sampling = Sampling { temperature: Some(0.6), top_k: Some(20), seed: Some(7), ..Default::default() };
        let set = build_payload("m", vec![], None, 10, None, &sampling);
        assert_eq!(set["top_k"], 20);
        assert_eq!(set["seed"], 7);
        assert!((set["temperature"].as_f64().unwrap() - 0.6).abs() < 1e-6);
        assert!(set.get("top_p").is_none());
    }

    #[test]
    fn a_reply_with_a_tool_call_and_reasoning_is_converted() {
        let body = r#"{
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "reasoning_content": "need the temperature",
                    "tool_calls": [{"id": "abc", "type": "function",
                                    "function": {"name": "get_temperature", "arguments": "{\"location\":\"Paris\"}"}}]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 120, "completion_tokens": 7},
            "timings": {"prompt_ms": 12.5, "predicted_ms": 70.0, "prompt_n": 20}
        }"#;
        let response = serde_json::from_str::<CompletionResponse>(body).unwrap().into_chat_response("m");

        assert_eq!(response.message.thinking.as_deref(), Some("need the temperature"));
        assert_eq!(response.done_reason.as_deref(), Some("tool_calls"));
        let calls = response.message.tool_calls.as_ref().unwrap();
        assert_eq!(calls[0].id, "abc");
        assert_eq!(calls[0].function.arguments, json!({"location": "Paris"}));
        assert_eq!(response.prompt_eval_count(), Some(120));
        assert_eq!(response.eval_count(), Some(7));
        assert_eq!(response.prompt_processed_tokens(), Some(20));
        assert_eq!(response.eval_duration_ms(), Some(70));
        assert_eq!(response.prompt_eval_duration_ms(), Some(12));
    }

    #[test]
    fn a_streamed_call_reports_the_prompt_being_read_and_then_the_speed() {
        use std::sync::Mutex;
        let chunks = [
            r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":null}}],"prompt_progress":{"total":3000,"cache":1000,"processed":1000,"time_ms":0}}"#,
            r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":null}}],"timings":{"prompt_n":2000,"prompt_ms":900.0,"predicted_n":0,"predicted_per_second":0.0},"prompt_progress":{"total":3000,"cache":1000,"processed":3000,"time_ms":900}}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"Hi"}}],"timings":{"prompt_n":2000,"prompt_ms":900.0,"predicted_n":3,"predicted_ms":150.0,"predicted_per_second":20.0}}"#,
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3000,"completion_tokens":4},"timings":{"prompt_n":2000,"prompt_ms":900.0,"predicted_n":4,"predicted_ms":200.0,"predicted_per_second":20.0}}"#,
        ];
        let seen = Mutex::new(Vec::new());
        let on_piece = |piece: ReplyPiece| seen.lock().unwrap().push(piece);
        let mut reply = StreamedReply::default();
        for chunk in chunks {
            reply.add(serde_json::from_str::<StreamChunk>(chunk).unwrap(), &on_piece);
        }

        let seen = seen.into_inner().unwrap();
        let prompts: Vec<_> = seen.iter().filter_map(|p| if let ReplyPiece::Prompt(p) = p { Some(*p) } else { None }).collect();
        // `processed` counts the cached part too, so the first report is already at `cached`
        assert_eq!((prompts[0].total, prompts[0].cached, prompts[0].processed), (3000, 1000, 1000));
        assert_eq!((prompts[1].processed, prompts[1].elapsed_ms), (3000, 900));
        // No speed before the first token, then one per chunk that has it
        let speeds: Vec<_> = seen.iter().filter_map(|p| if let ReplyPiece::Generation(g) = p { Some(g.tokens) } else { None }).collect();
        assert_eq!(speeds, vec![3, 4]);
        assert!(seen.iter().any(|p| matches!(p, ReplyPiece::Text(t) if t == "Hi")));
        // The reply is the same as without the progress: the last chunk's figures are the call's
        let response = reply.into_response();
        assert_eq!(response.metrics().eval_count, Some(4));
        assert_eq!(response.metrics().prompt_eval_processed, Some(2000));
    }

    #[test]
    fn the_streamed_request_asks_for_the_prompt_progress_and_the_speed() {
        let mut payload = build_payload("m", vec![], None, 10, None, &Sampling::default());
        assert!(payload.get("return_progress").is_none() && payload["stream"] == json!(false));
        stream_flags(&mut payload);
        assert_eq!(payload["stream"], json!(true));
        assert_eq!(payload["return_progress"], json!(true));
        assert_eq!(payload["timings_per_token"], json!(true));
        assert_eq!(payload["stream_options"]["include_usage"], json!(true));
    }

    #[test]
    fn malformed_tool_arguments_are_passed_through_not_guessed() {
        assert_eq!(parse_tool_call_arguments(Some(json!("{not json"))), json!("{not json"));
        assert_eq!(parse_tool_call_arguments(None), json!({}));
        assert_eq!(parse_tool_call_arguments(Some(json!("{\"a\":1}"))), json!({"a": 1}));
    }

    #[test]
    fn an_unclosed_think_block_in_content_is_split_out() {
        let body = r#"{"choices":[{"message":{"content":"musing</think>the answer"},"finish_reason":"stop"}]}"#;
        let response = serde_json::from_str::<CompletionResponse>(body).unwrap().into_chat_response("m");
        assert_eq!(response.message.thinking.as_deref(), Some("musing"));
        assert_eq!(response.message.content, "the answer");
    }

    #[test]
    fn prometheus_gauges_skip_comments_and_labelled_series() {
        let text = "# HELP x\nllamacpp:prompt_tokens_total 120\nllamacpp:thing{slot=\"0\"} 4\nllamacpp:tokens_predicted_total 7.5\n";
        let gauges = prometheus_gauges(text);
        assert_eq!(gauges.len(), 2);
        assert_eq!(gauges["llamacpp:prompt_tokens_total"], 120.0);
    }

    #[test]
    fn the_model_file_is_the_last_path_component() {
        let props = Props { model_path: Some("/models/sub/Qwen3.6-35B.gguf".into()), ..Default::default() };
        assert_eq!(props.model_file().as_deref(), Some("Qwen3.6-35B.gguf"));
        assert_eq!(Props::default().model_file(), None);
    }

    #[test]
    fn streamed_engine_without_per_chunk_timings_still_emits_live_generation() {
        use std::sync::Mutex;
        use std::time::Duration;
        // Mirrors NoTensorStrata: prompt_progress during prefill, no per-chunk timings on deltas,
        // final finish chunk carries timings, and split usage arrives last.
        let chunks = [
            r#"{"choices":[{"index":0,"delta":{}}],"prompt_progress":{"total":2000,"cache":500,"processed":1200,"time_ms":300}}"#,
            r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"reasoning_content":"Step one "}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"Final answer"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"timings":{"prompt_n":1500,"prompt_ms":420.0,"predicted_n":18,"predicted_ms":300.0,"predicted_per_second":60.0}}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":2000,"completion_tokens":18}}"#,
        ];
        let seen = Mutex::new(Vec::new());
        let on_piece = |piece: ReplyPiece| seen.lock().unwrap().push(piece);
        let mut reply = StreamedReply::new(Instant::now() - Duration::from_millis(500));
        for chunk in chunks {
            reply.add(serde_json::from_str::<StreamChunk>(chunk).unwrap(), &on_piece);
        }
        let seen = seen.into_inner().unwrap();
        let gens: Vec<_> = seen.iter().filter_map(|p| if let ReplyPiece::Generation(g) = p { Some(*g) } else { None }).collect();
        // Two live fallback updates (one for reasoning, one for content) + final authoritative server timings.
        assert_eq!(gens.len(), 3);
        assert!(gens[0].tokens >= 1);
        assert!(gens[1].tokens > gens[0].tokens);
        assert_eq!(gens[2].tokens, 18);
        assert_eq!(gens[2].tokens_per_second, 60.0);

        let response = reply.into_response();
        assert_eq!(response.metrics().eval_count, Some(18));
        assert_eq!(response.metrics().prompt_eval_processed, Some(1500));
        assert_eq!(response.metrics().eval_duration, Some(300_000_000));
    }

    #[test]
    fn streamed_engine_without_any_timings_measures_durations_and_reads_reasoning_alias() {
        use std::sync::Mutex;
        use std::time::Duration;
        // Mirrors vLLM/SGLang/external OpenAI servers: `delta.reasoning` alias, no `timings` object at all.
        let chunks = [
            r#"{"choices":[{"index":0,"delta":{"reasoning":"checking"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"done"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":50,"completion_tokens":9}}"#,
        ];
        let seen = Mutex::new(Vec::new());
        let on_piece = |piece: ReplyPiece| seen.lock().unwrap().push(piece);
        let mut reply = StreamedReply::new(Instant::now() - Duration::from_millis(200));
        for chunk in chunks {
            reply.add(serde_json::from_str::<StreamChunk>(chunk).unwrap(), &on_piece);
        }
        let seen = seen.into_inner().unwrap();
        assert!(seen.iter().any(|p| matches!(p, ReplyPiece::Thinking(t) if t == "checking")));
        assert!(seen.iter().any(|p| matches!(p, ReplyPiece::Generation(_))));

        let response = reply.into_response();
        let m = response.metrics();
        assert_eq!(m.prompt_eval_count, Some(50));
        assert_eq!(m.eval_count, Some(9));
        assert!(m.prompt_eval_duration.unwrap_or(0) > 0);
        assert!(m.eval_duration.unwrap_or(0) > 0);
    }
}
