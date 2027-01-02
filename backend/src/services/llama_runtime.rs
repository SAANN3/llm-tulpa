//! Runs llama.cpp's `llama-server` as a child process of the backend and decides which launch
//! profile it is running.
//!
//! One server, one loaded model. Callers ask for the profile they need through `acquire`; if the
//! server already runs it the call is free, if it runs another one it is restarted — unless somebody
//! is in the middle of a turn on that other one, in which case the caller gets a 423 naming who has it.
//! Reloading throws away the prompt cache, which is what a long agent turn lives on, so the holder
//! is never interrupted: the lease is the `CallGuard` a turn keeps for as long as it runs.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::sync::{watch, Mutex as AsyncMutex};
use utoipa::ToSchema;

use super::event_bus::{EventBus, ModelStateKind, ServerEvent};
use super::error::ErrorService;
use super::gguf::read_gguf_info;
use super::launch_store::{split_extra_args, LaunchProfile};
use super::llm::{EngineSpec, LaunchRequest};
use super::process;
use crate::config::LlamaCppConfig;

/// How many log lines of the server are kept for the Models page.
const LOG_CAPACITY: usize = 2000;
/// How long a stopping server gets to exit on SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long a request needing another profile waits for the turns on the loaded one before it is
/// refused with a 423.
const QUEUE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How long to wait after a stopped server is gone for its graphics memory to be given back.
const GPU_MEMORY_SETTLE: Duration = Duration::from_secs(2);
/// How often the idle watcher looks.
const IDLE_CHECK: Duration = Duration::from_secs(30);

pub struct LlamaRuntime {
    config: LlamaCppConfig,
    /// The settings the owner can change while the backend runs (see `set_tuning`)
    tuning: Mutex<Tuning>,
    events: Arc<EventBus>,
    http: reqwest::Client,
    inner: Arc<Mutex<Inner>>,
    /// Held for a whole load or switch, so two callers wanting different profiles queue instead of
    /// starting two servers on one port. Never held while only *using* the loaded model.
    switch: AsyncMutex<()>,
    logs: Arc<Mutex<LogBook>>,
    /// What a call that names no launch runs on when nothing is loaded: the owner's default.
    fallback: Mutex<Option<LaunchRequest>>,
    /// Whether a model file carries an MTP head, by path and the file's size and modification time:
    /// reading a GGUF header is file I/O, so it is done once per file, off the async runtime.
    mtp_heads: Mutex<HashMap<PathBuf, (std::time::SystemTime, u64, bool)>>,
    /// Run before a model server is started: frees what another provider holds on the GPU.
    before_start: Mutex<Option<BeforeStart>>,
    /// Told about every start that became ready, and how long it took (see `set_after_load`)
    after_load: Mutex<Option<AfterLoad>>,
    /// Woken whenever a claim is released, for the requests queued behind it
    released: tokio::sync::Notify,
}

type BeforeStart = Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;
/// `(model id, profile id, milliseconds from starting the process to ready)`
type AfterLoad = Arc<dyn Fn(i64, i64, i64) + Send + Sync>;

#[derive(Default)]
struct Inner {
    state: State,
    loaded: Option<Loaded>,
    /// Turns running right now, by launch profile id
    holds: HashMap<i64, Vec<String>>,
    /// Requests waiting in `ensure_loaded` for the loaded profile to be free of its turns
    waiting: usize,
    last_activity: Option<Instant>,
}

/// A cancelled switch must leave the queue, or new calls cannot claim even a ready server.
struct QueuedSwitch<'a> {
    runtime: &'a LlamaRuntime,
}

impl Drop for QueuedSwitch<'_> {
    fn drop(&mut self) {
        lock(&self.runtime.inner).waiting -= 1;
        self.runtime.released.notify_waiters();
    }
}

#[derive(Default, Clone)]
enum State {
    #[default]
    Stopped,
    Starting,
    Ready,
    Failed(String),
}

struct Loaded {
    request: LaunchRequest,
    args: Vec<String>,
    pid: Option<u32>,
    stop_grace: Duration,
    started: Instant,
    /// Tells the monitor task to stop the process (`None` for external endpoints)
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Flips to true when the process is gone (stays false for external endpoints)
    exited: watch::Receiver<bool>,
}

/// What the owner can change about the server without restarting the backend.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Tuning {
    /// Stop the server after this many idle minutes, freeing the GPU; 0 never stops it
    pub idle_unload_minutes: u64,
    /// Load the default model when the backend starts (read at startup; changing it applies from the next start)
    pub autostart: bool,
    /// How long to wait for a model to finish loading, in seconds
    pub load_timeout_secs: u64,
}

impl Tuning {
    pub fn of(config: &LlamaCppConfig) -> Self {
        Self { idle_unload_minutes: config.idle_unload_minutes, autostart: config.autostart, load_timeout_secs: config.load_timeout_secs }
    }

    /// Refuses what would make no sense: a load timeout too short for any model, an idle time of years.
    pub fn validate(&self) -> Result<(), ErrorService> {
        if self.idle_unload_minutes > 10_080 {
            return Err(ErrorService::new(StatusCode::BAD_REQUEST, "the idle time can be at most a week (10080 minutes); 0 never unloads"));
        }
        if !(10..=3600).contains(&self.load_timeout_secs) {
            return Err(ErrorService::new(StatusCode::BAD_REQUEST, "the load timeout must be between 10 and 3600 seconds"));
        }
        Ok(())
    }
}

/// A running turn's claim on the server. Dropping it ends the claim and counts as activity for the
/// idle timer.
pub struct CallGuard {
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
    /// How long this claim waited for the model to load, when it was the one that loaded it (the
    /// start of `llama-server` to ready; waiting in line for another chat isn't counted)
    pub loaded_ms: Option<i64>,
}

impl CallGuard {
    pub fn none() -> Self {
        Self { release: None, loaded_ms: None }
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[derive(Default)]
struct LogBook {
    lines: VecDeque<String>,
    /// How many lines have ever been pushed; the index of the next one
    total: usize,
    facts: LoadFacts,
}

/// What the server's own startup log says about where the model went.
#[derive(Clone, Default, Serialize, ToSchema)]
pub struct LoadFacts {
    pub layers_offloaded: Option<u32>,
    pub layers_total: Option<u32>,
    /// Memory buffers the server reported, like `ROCm0 model buffer size`
    pub buffers: Vec<MemoryBuffer>,
    /// The context each slot got, which with `--fit` is the server's own choice
    pub context_per_slot: Option<u64>,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct MemoryBuffer {
    pub name: String,
    pub mib: f64,
}

#[derive(Serialize, ToSchema)]
pub struct RuntimeStatus {
    /// `stopped`, `starting`, `ready`, `failed`, `not_installed` or `external`
    pub state: String,
    pub profile_id: Option<i64>,
    pub model: Option<String>,
    /// Custom engine id when a row from `engines` is active (`None` for built-in llama.cpp)
    pub engine_id: Option<i64>,
    /// Human-readable engine name (`Built-in llama.cpp` or the active engine preset's name)
    pub engine_name: Option<String>,
    /// `builtin_llama`, `managed_process`, or `external_url`
    pub engine_kind: Option<String>,
    /// Active OpenAI-compatible base URL when loaded
    pub base_url: Option<String>,
    /// Why it failed, or what is missing
    pub detail: Option<String>,
    pub pid: Option<u32>,
    pub uptime_secs: Option<u64>,
    /// Who has a turn running on the loaded profile right now
    pub holders: Vec<String>,
    /// How many requests are waiting for the model to be free of those turns
    pub queued: usize,
    pub facts: LoadFacts,
    /// Whether the loaded model is really on the GPU; filled in by the route that serves the status
    pub placement: Option<crate::facade::placement::Placement>,
    pub binary: Option<String>,
    pub version: Option<String>,
}

/// Result of probing an engine endpoint (`/health` or `/v1/models`, plus optional `/props`).
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct EngineProbe {
    pub reachable: bool,
    pub latency_ms: u64,
    pub health_url: String,
    pub models: Vec<String>,
    pub detected_context: Option<u64>,
    pub detected_vision: Option<bool>,
    pub detail: Option<String>,
}

#[derive(Debug)]
pub enum RuntimeErrors {
    NotInstalled(PathBuf),
    MissingModel(PathBuf),
    Busy { holders: String },
    NothingToRun,
    External,
    LoadFailed(String),
    Spawn(String),
}

impl std::fmt::Display for RuntimeErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotInstalled(path) => write!(f, "llama.cpp isn't installed (looked for {}); run the setup step to download it", path.display()),
            Self::MissingModel(path) => write!(f, "the model file {} doesn't exist", path.display()),
            Self::Busy { holders } => write!(f, "the model is in use by {holders}: wait for their turn to finish, then try again"),
            Self::NothingToRun => write!(f, "no model has been loaded yet: pick one on the Models page"),
            Self::External => write!(f, "the model server can't be restarted from here: it is an external one (`llama_cpp.external_url`)"),
            Self::LoadFailed(reason) => write!(f, "the model failed to load: {reason}"),
            Self::Spawn(reason) => write!(f, "could not start llama-server: {reason}"),
        }
    }
}

impl From<RuntimeErrors> for ErrorService {
    fn from(err: RuntimeErrors) -> Self {
        let status = match &err {
            RuntimeErrors::Busy { .. } => StatusCode::LOCKED,
            RuntimeErrors::NotInstalled(_) | RuntimeErrors::NothingToRun | RuntimeErrors::External => StatusCode::CONFLICT,
            RuntimeErrors::MissingModel(_) => StatusCode::NOT_FOUND,
            RuntimeErrors::LoadFailed(_) | RuntimeErrors::Spawn(_) => StatusCode::BAD_GATEWAY,
        };
        ErrorService::new(status, err.to_string())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock can't leave this state half-written in a way that matters more
    // than refusing to work at all would.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl LlamaRuntime {
    pub fn new(config: LlamaCppConfig, events: Arc<EventBus>) -> Arc<Self> {
        let runtime = Arc::new(Self {
            tuning: Mutex::new(Tuning::of(&config)),
            config,
            events,
            http: reqwest::Client::new(),
            inner: Arc::new(Mutex::new(Inner::default())),
            switch: AsyncMutex::new(()),
            logs: Arc::new(Mutex::new(LogBook::default())),
            fallback: Mutex::new(None),
            mtp_heads: Mutex::new(HashMap::new()),
            before_start: Mutex::new(None),
            after_load: Mutex::new(None),
            released: tokio::sync::Notify::new(),
        });
        runtime.clone().spawn_idle_watcher();
        runtime
    }

    pub fn tuning(&self) -> Tuning {
        lock(&self.tuning).clone()
    }

    /// Applies new settings at once: the idle watcher and the next load read them afresh.
    pub fn set_tuning(&self, tuning: Tuning) {
        *lock(&self.tuning) = tuning;
    }

    /// Registers what runs before every start of the server (see `before_start`).
    pub fn set_before_start(&self, hook: impl Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync + 'static) {
        *lock(&self.before_start) = Some(Arc::new(hook));
    }

    /// Registers what is told about every load that finished: the server was started for a profile and became
    /// ready, whoever asked (a chat, a one-shot prompt, the Models page). Set once a database exists to keep it.
    pub fn set_after_load(&self, hook: impl Fn(i64, i64, i64) + Send + Sync + 'static) {
        *lock(&self.after_load) = Some(Arc::new(hook));
    }

    /// Stops the server so another provider can have the GPU, unless somebody is in the middle of a
    /// turn on it (then it stays, and the other provider makes do). Best effort.
    pub async fn release_gpu(self: &Arc<Self>) {
        if self.is_external() {
            return;
        }
        let running = matches!(lock(&self.inner).state, State::Ready | State::Starting);
        if running && self.stop().await.is_ok() {
            tracing::info!("stopped llama-server to free the GPU for Ollama");
        }
    }

    pub fn is_external(&self) -> bool {
        self.config.external_url.is_some()
    }

    /// The HTTP base URL of whichever engine is currently loaded, falling back to the configured
    /// built-in `llama-server` address (or `llama_cpp.external_url` when set in `settings.json`).
    pub fn active_base_url(&self) -> String {
        if let Some(url) = &self.config.external_url {
            return url.trim_end_matches('/').to_string();
        }
        let inner = lock(&self.inner);
        if let Some(url) = inner.loaded.as_ref().and_then(|l| l.request.engine.custom_base_url()) {
            return url.trim_end_matches('/').to_string();
        }
        self.config.base_url()
    }

    /// The active engine specification when a runtime target is loaded (or starting).
    pub fn active_engine(&self) -> Option<EngineSpec> {
        lock(&self.inner).loaded.as_ref().map(|l| l.request.engine.clone())
    }

    /// Model name to send in OpenAI `/v1/chat/completions` payloads: uses the active custom
    /// engine's explicit `model_name` when configured, otherwise the caller's model name.
    pub fn active_wire_model(&self, fallback: &str) -> String {
        self.active_engine()
            .and_then(|e| e.wire_model_override().map(str::to_string))
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Whether the currently loaded target is the built-in `llama-server` process.
    pub fn is_builtin_running(&self) -> bool {
        let inner = lock(&self.inner);
        matches!(inner.state, State::Starting | State::Ready)
            && inner.loaded.as_ref().is_some_and(|l| matches!(l.request.engine, EngineSpec::BuiltinLlama))
    }

    /// Stops the built-in `llama-server` if it is running, leaving custom engines untouched.
    /// Used by `LlamaInstaller` before replacing the `llama-server` binary on disk.
    pub async fn stop_if_builtin(self: &Arc<Self>) -> Result<(), ErrorService> {
        if self.is_external() || !self.is_builtin_running() {
            return Ok(());
        }
        self.stop().await
    }

    /// Starts a custom engine preset directly (e.g. from the Models -> Engines tab), swapping out
    /// whatever else is running on the GPU unless a turn currently holds a lease.
    pub async fn load_engine(self: &Arc<Self>, engine: EngineSpec, holder: String) -> Result<(), ErrorService> {
        if self.is_external() {
            return Err(RuntimeErrors::External.into());
        }
        let mut profile = LaunchProfile {
            id: 0,
            model_id: 0,
            engine_id: engine.id(),
            name: engine.name().to_string(),
            mmproj_file: None,
            mmproj_gpu: true,
            context_length: engine.context_length().and_then(|n| i32::try_from(n).ok()),
            cache_type_k: "q8_0".into(),
            cache_type_v: "q8_0".into(),
            flash_attn: true,
            gpu_layers: 99,
            mtp: false,
            spec_draft_n_max: 3,
            ngram_match: 24,
            ngram_min: 8,
            ngram_max: 32,
            extra_args: String::new(),
        };
        if let Some(id) = engine.id() {
            // Negative synthetic key distinguishes direct engine starts from real launch_profiles rows
            // inside `holds` without colliding with positive BIGSERIAL profile ids.
            profile.id = -id;
        }
        let request = LaunchRequest {
            profile,
            model_name: engine.wire_model_override().unwrap_or_default().to_string(),
            model_file: PathBuf::new(),
            model_root: PathBuf::new(),
            engine,
            holder,
        };
        self.load(&request).await
    }

    /// Probes an OpenAI-compatible engine endpoint without changing runtime state.
    pub async fn probe_engine(&self, base_url: &str, health_path: &str) -> EngineProbe {
        let base = base_url.trim_end_matches('/');
        let health_path = if health_path.starts_with('/') { health_path } else { "/health" };
        let health_url = format!("{base}{health_path}");
        let start = Instant::now();

        let (reachable, detail) = match self.check_health(base, health_path).await {
            Ok(()) => (true, None),
            Err(err) => (false, Some(err)),
        };
        let latency_ms = start.elapsed().as_millis() as u64;

        let mut models = Vec::new();
        let mut detected_context = None;
        let mut detected_vision = None;

        if reachable {
            if let Ok(resp) = self.http.get(format!("{base}/v1/models")).timeout(Duration::from_secs(4)).send().await {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<serde_json::Value>().await {
                        if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                            for item in arr {
                                if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                    models.push(id.to_string());
                                }
                            }
                        }
                    }
                }
            }
            if let Ok(resp) = self.http.get(format!("{base}/props")).timeout(Duration::from_secs(4)).send().await {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<serde_json::Value>().await {
                        detected_context = val
                            .pointer("/default_generation_settings/n_ctx")
                            .and_then(|v| v.as_u64())
                            .filter(|&n| n > 0);
                        detected_vision = val.pointer("/modalities/vision").and_then(|v| v.as_bool());
                    }
                }
            }
        }

        EngineProbe { reachable, latency_ms, health_url, models, detected_context, detected_vision, detail }
    }

    pub fn binary_path(&self) -> PathBuf {
        let dir = self.config.resolved_dir();
        // The installer records where the binary is: inside the unpacked release, or wherever the
        // user's own build lives.
        let recorded = std::fs::read_to_string(dir.join("install.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|meta| meta["binary"].as_str().map(PathBuf::from));
        match recorded {
            Some(path) if path.is_absolute() => path,
            Some(path) => dir.join(path),
            None => dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" }),
        }
    }

    /// The owner's default launch: what a call that names none runs when nothing is loaded, and what
    /// is loaded right away when `autostart` is on.
    pub fn remember_default(self: &Arc<Self>, request: LaunchRequest) {
        lock(&self.fallback).get_or_insert_with(|| request.clone());
        if self.tuning().autostart && !self.is_external() {
            let runtime = self.clone();
            tokio::spawn(async move {
                if let Err(e) = runtime.load(&request).await {
                    tracing::warn!("autostart of the model server failed: {}", e.message.unwrap_or_default());
                }
            });
        }
    }

    /// A user changed their default model: calls that name no launch fall back to it from now on.
    pub fn set_default(&self, request: LaunchRequest) {
        *lock(&self.fallback) = Some(request);
    }

    /// The default model is gone (removed) and nothing replaces it yet: a call that names no launch
    /// runs on whatever is loaded, or fails until a model is chosen.
    pub fn clear_default(&self) {
        *lock(&self.fallback) = None;
    }

    /// Makes sure the server runs `request` (or whatever is loaded, for `None`) and claims it for the
    /// caller until the guard is dropped.
    pub async fn acquire(self: &Arc<Self>, request: Option<&LaunchRequest>) -> Result<CallGuard, ErrorService> {
        if self.is_external() {
            return Ok(CallGuard::none());
        }

        if let Some(request) = request {
            // The next call that names no launch of its own runs on what was last asked for.
            *lock(&self.fallback) = Some(request.clone());
        }
        let wanted = match request {
            Some(request) => request.clone(),
            None => self.running_request().or_else(|| lock(&self.fallback).clone()).ok_or(RuntimeErrors::NothingToRun)?,
        };
        // A call with no launch of its own is happy with whatever is loaded, even if the owner's
        // default is something else.
        let any_loaded = request.is_none() && self.running_request().is_some();
        let args = self.launch_args(&wanted).await;

        if let Some(guard) = self.try_claim(&wanted, &args, any_loaded) {
            return Ok(guard);
        }

        let _switching = self.switch.lock().await;
        // Whoever held the switch lock before us may have loaded exactly this.
        if let Some(guard) = self.try_claim(&wanted, &args, any_loaded) {
            return Ok(guard);
        }
        let load = self.ensure_loaded(&wanted, args.clone()).await?;
        let mut guard = self
            .try_claim(&wanted, &args, true)
            .ok_or_else(|| ErrorService::from(RuntimeErrors::LoadFailed("the server stopped right after loading".into())))?;
        guard.loaded_ms = Some(load.as_millis() as i64);
        Ok(guard)
    }

    /// The command line for a launch. Built-in llama.cpp inspects the GGUF header (cached per file)
    /// to decide whether MTP drafting applies; custom engines already carry their own argv.
    async fn launch_args(&self, request: &LaunchRequest) -> Vec<String> {
        match &request.engine {
            EngineSpec::BuiltinLlama => {
                let path = request.model_file.clone();
                let stamp = std::fs::metadata(&path).ok().map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len()));
                let cached = stamp.and_then(|(modified, len)| {
                    lock(&self.mtp_heads).get(&path).filter(|(m, l, _)| (*m, *l) == (modified, len)).map(|(_, _, has)| *has)
                });
                let has_mtp = match (cached, stamp) {
                    (Some(has), _) => has,
                    (None, stamp) => {
                        let read = path.clone();
                        let has = tokio::task::spawn_blocking(move || read_gguf_info(&read).map(|info| info.has_mtp()).unwrap_or(false))
                            .await
                            .unwrap_or(false);
                        if let Some((modified, len)) = stamp {
                            lock(&self.mtp_heads).insert(path, (modified, len, has));
                        }
                        has
                    }
                };
                build_args(&self.config, request, has_mtp)
            }
            EngineSpec::ManagedProcess { command, context_length, .. } => {
                expand_managed_args(command, request, *context_length)
            }
            EngineSpec::ExternalUrl { .. } => Vec::new(),
        }
    }

    /// The launch that is loaded and ready, with the server's process id (`None` for external URLs).
    pub fn loaded_launch(&self) -> Option<(LaunchRequest, Option<u32>)> {
        let inner = lock(&self.inner);
        let loaded = inner.loaded.as_ref()?;
        matches!(inner.state, State::Ready).then(|| (loaded.request.clone(), loaded.pid))
    }

    fn running_request(&self) -> Option<LaunchRequest> {
        let inner = lock(&self.inner);
        match inner.state {
            State::Ready | State::Starting => inner.loaded.as_ref().map(|l| l.request.clone()),
            _ => None,
        }
    }

    /// The claim, if the server is ready on what's wanted.
    fn try_claim(self: &Arc<Self>, wanted: &LaunchRequest, args: &[String], any_loaded: bool) -> Option<CallGuard> {
        let mut inner = lock(&self.inner);
        let loaded = inner.loaded.as_ref()?;
        if !matches!(inner.state, State::Ready) || *loaded.exited.borrow() {
            return None;
        }
        // A request is queued for a switch: newcomers line up behind it, so a steady stream of calls on
        // the loaded profile can't keep it waiting for ever. Whoever already holds a claim (the next
        // call of a turn in progress) goes on, or the turn would wait for the very switch waiting for it.
        let loaded_id = loaded.request.profile.id;
        if inner.waiting > 0 && !inner.holds.get(&loaded_id).is_some_and(|h| h.contains(&wanted.holder)) {
            return None;
        }
        let loaded = inner.loaded.as_ref()?;
        let same = if any_loaded {
            true
        } else {
            match (&loaded.request.engine, &wanted.engine) {
                (EngineSpec::BuiltinLlama, EngineSpec::BuiltinLlama) => {
                    loaded.request.profile.id == wanted.profile.id && loaded.args == args
                }
                (EngineSpec::ManagedProcess { .. }, EngineSpec::ManagedProcess { .. }) => {
                    loaded.request.engine == wanted.engine && loaded.args == args
                }
                (a, b) => a == b,
            }
        };
        if !same {
            return None;
        }
        let profile_id = loaded.request.profile.id;
        inner.holds.entry(profile_id).or_default().push(wanted.holder.clone());
        inner.last_activity = Some(Instant::now());
        drop(inner);

        let runtime = self.clone();
        let holder = wanted.holder.clone();
        Some(CallGuard {
            loaded_ms: None,
            release: Some(Box::new(move || {
                let mut inner = lock(&runtime.inner);
                if let Some(holders) = inner.holds.get_mut(&profile_id) {
                    if let Some(at) = holders.iter().position(|h| *h == holder) {
                        holders.remove(at);
                    }
                    if holders.is_empty() {
                        inner.holds.remove(&profile_id);
                    }
                }
                inner.last_activity = Some(Instant::now());
                drop(inner);
                runtime.released.notify_waiters();
            })),
        })
    }

    /// Who has a claim on the loaded server right now, by name.
    fn busy_holders(&self) -> Vec<String> {
        let inner = lock(&self.inner);
        let loaded_alive = inner.loaded.as_ref().is_some_and(|l| !*l.exited.borrow());
        let mut names: Vec<String> = if loaded_alive { inner.holds.values().flatten().cloned().collect() } else { Vec::new() };
        names.sort();
        names.dedup();
        names
    }

    /// Waits until nobody has a claim on the loaded server, then stops it and starts `wanted`. Called
    /// with the switch lock held, so requests wanting a different profile are served in the order
    /// they came, and what is running is never cut off: a turn, a greeting or a summary finishes
    /// first. Refused with a 423 only after `QUEUE_LIMIT`.
    async fn ensure_loaded(self: &Arc<Self>, wanted: &LaunchRequest, args: Vec<String>) -> Result<Duration, ErrorService> {
        let queued_at = Instant::now();
        let mut queued = None;
        let outcome = loop {
            // Created before looking, so a release between the look and the wait isn't missed
            let released = self.released.notified();
            let busy = self.busy_holders();
            if busy.is_empty() {
                break Ok(());
            }
            let Some(left) = QUEUE_LIMIT.checked_sub(queued_at.elapsed()) else {
                break Err(RuntimeErrors::Busy { holders: busy.join(", ") });
            };
            if queued.is_none() {
                lock(&self.inner).waiting += 1;
                queued = Some(QueuedSwitch { runtime: self });
                self.publish(ModelStateKind::Queued, Some(wanted), Some(format!("waiting for {}", busy.join(", "))));
            }
            let _ = tokio::time::timeout(left, released).await;
        };
        drop(queued);
        outcome?;

        let stopped_local = self.stop_inner().await;
        if stopped_local && !matches!(wanted.engine, EngineSpec::ExternalUrl { .. }) {
            // Give the GPU driver a brief window to finish reclaiming VRAM from the outgoing engine
            // before starting the next local GPU server.
            tokio::time::sleep(GPU_MEMORY_SETTLE).await;
        }
        self.start(wanted, args).await.map_err(Into::into)
    }

    /// Loads `request` on request of the Models page, like `acquire` but without claiming it.
    pub async fn load(self: &Arc<Self>, request: &LaunchRequest) -> Result<(), ErrorService> {
        if self.is_external() {
            return Err(RuntimeErrors::External.into());
        }
        self.acquire(Some(request)).await.map(drop)
    }

    /// Stops the server and starts the same launch again. Refused while a turn is running, and when
    /// nothing has been loaded yet.
    pub async fn restart(self: &Arc<Self>) -> Result<(), ErrorService> {
        if self.is_external() {
            return Err(RuntimeErrors::External.into());
        }
        let request = lock(&self.inner).loaded.as_ref().map(|l| l.request.clone()).or_else(|| lock(&self.fallback).clone());
        let Some(request) = request else {
            return Err(ErrorService::new(StatusCode::CONFLICT, "nothing is loaded to restart".to_string()));
        };
        self.stop().await?;
        self.load(&request).await
    }

    /// Stops the server. Refused while somebody's turn is running on it.
    pub async fn stop(self: &Arc<Self>) -> Result<(), ErrorService> {
        if self.is_external() {
            return Err(RuntimeErrors::External.into());
        }
        let _switching = self.switch.lock().await;
        let busy: Vec<String> = lock(&self.inner).holds.values().flatten().cloned().collect();
        if !busy.is_empty() {
            return Err(RuntimeErrors::Busy { holders: busy.join(", ") }.into());
        }
        self.stop_inner().await;
        Ok(())
    }

    /// Stops the process without asking anybody; for the backend's own shutdown.
    pub async fn shutdown(self: &Arc<Self>) {
        let _switching = self.switch.lock().await;
        self.stop_inner().await;
    }

    /// Stops whatever is currently loaded. Returns `true` when a local process was stopped.
    async fn stop_inner(&self) -> bool {
        let (stop, mut exited, stop_grace, had_process, request) = {
            let mut inner = lock(&self.inner);
            let Some(loaded) = inner.loaded.as_mut() else { return false };
            (
                loaded.stop.take(),
                loaded.exited.clone(),
                loaded.stop_grace,
                loaded.pid.is_some(),
                loaded.request.clone(),
            )
        };
        if let Some(stop) = stop {
            let _ = stop.send(());
        }
        if had_process {
            // The monitor sends the signal and escalates; here we only wait for it to report back.
            let _ = tokio::time::timeout(stop_grace + Duration::from_secs(5), exited.wait_for(|gone| *gone)).await;
        }
        {
            let mut inner = lock(&self.inner);
            inner.loaded = None;
            inner.state = State::Stopped;
        }
        self.publish(ModelStateKind::Stopped, Some(&request), None);
        had_process
    }

    /// Makes sure nothing is in the way of the server's port: a `llama-server` started for it (the one an
    /// earlier backend left behind, or one started by hand) is stopped, and what still holds the port after
    /// that is reported. `Err` is what to tell the owner.
    async fn clear_port(&self) -> Result<(), String> {
        let port = self.config.port;
        let pids = tokio::task::spawn_blocking(move || llama_servers_on(port)).await.unwrap_or_default();
        if !pids.is_empty() {
            tracing::warn!("llama-server (pid {pids:?}) for port {port} is running and this backend didn't start it: stopping it");
            for &pid in &pids {
                terminate(pid);
            }
            if !wait_until_gone(&pids, STOP_GRACE).await {
                for &pid in &pids {
                    kill_hard(pid);
                }
                if !wait_until_gone(&pids, Duration::from_secs(5)).await {
                    return Err(format!("a llama-server (pid {pids:?}) for port {port} would not stop. Stop it by hand and try again."));
                }
            }
            // The graphics memory is given back a moment after the process is gone; a load that starts now can find it still taken
            tokio::time::sleep(GPU_MEMORY_SETTLE).await;
        }
        if !wait_for_port(port, Duration::from_secs(3)).await {
            return Err(format!(
                "port {port} is already used by another program, so llama-server can't start. Stop that program, or change `llama_cpp.port` in settings.json."
            ));
        }
        Ok(())
    }

    /// Starts the server (or switches to the external endpoint) for `request` and waits until it is
    /// ready; returns how long that took, from starting the process (waiting in line for another
    /// chat's turn, and stopping what ran before, aren't counted).
    async fn start(self: &Arc<Self>, request: &LaunchRequest, args: Vec<String>) -> Result<Duration, RuntimeErrors> {
        match &request.engine {
            EngineSpec::BuiltinLlama => self.start_builtin(request, args).await,
            EngineSpec::ManagedProcess {
                engine_name,
                working_dir,
                env,
                base_url,
                health_path,
                startup_timeout_secs,
                stop_grace_secs,
                ..
            } => {
                self.start_managed_process(
                    request,
                    engine_name,
                    &args,
                    working_dir,
                    env,
                    base_url,
                    health_path,
                    *startup_timeout_secs,
                    *stop_grace_secs,
                )
                .await
            }
            EngineSpec::ExternalUrl { engine_name, base_url, health_path, .. } => {
                self.start_external_url(request, engine_name, base_url, health_path).await
            }
        }
    }

    async fn start_builtin(self: &Arc<Self>, request: &LaunchRequest, args: Vec<String>) -> Result<Duration, RuntimeErrors> {
        let binary = self.binary_path();
        if !binary.is_file() {
            return Err(RuntimeErrors::NotInstalled(binary));
        }
        if !request.model_file.is_file() {
            return Err(RuntimeErrors::MissingModel(request.model_file.clone()));
        }

        self.reset_logs();
        self.run_before_start().await;
        // A server left on the port by a backend that died without stopping it (a kill, an out-of-memory
        // kill, a power cut: `kill_on_drop` only works on a clean exit) holds the GPU memory and the port;
        // a second one would fail at once and the backend would go on talking to the old one
        if let Err(reason) = self.clear_port().await {
            lock(&self.inner).state = State::Failed(reason.clone());
            self.publish(ModelStateKind::Failed, Some(request), Some(reason.clone()));
            return Err(RuntimeErrors::LoadFailed(reason));
        }
        tracing::info!("starting llama-server: {} {}", binary.display(), args.join(" "));

        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(binary.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // If the backend dies without a chance to stop it, the model must not stay in VRAM.
            .kill_on_drop(true);
        if let Some(dir) = binary.parent() {
            // The release ships its libraries next to the binary.
            let key = if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" };
            let existing = std::env::var_os(key).unwrap_or_default();
            let mut paths = vec![dir.to_path_buf()];
            paths.extend(std::env::split_paths(&existing));
            if let Ok(joined) = std::env::join_paths(paths) {
                command.env(key, joined);
            }
        }
        let mut child = command.spawn().map_err(|e| RuntimeErrors::Spawn(e.to_string()))?;
        let pid = child.id().unwrap_or_default();
        if let Some(out) = child.stdout.take() {
            self.clone().pump_logs(out);
        }
        if let Some(err) = child.stderr.take() {
            self.clone().pump_logs(err);
        }

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let (exited_tx, exited_rx) = watch::channel(false);
        {
            let mut inner = lock(&self.inner);
            inner.loaded = Some(Loaded {
                request: request.clone(),
                args,
                pid: Some(pid),
                stop_grace: STOP_GRACE,
                started: Instant::now(),
                stop: Some(stop_tx),
                exited: exited_rx.clone(),
            });
            inner.state = State::Starting;
        }
        self.publish(ModelStateKind::Loading, Some(request), None);
        self.clone().monitor(child, pid, false, STOP_GRACE, "llama-server".into(), stop_rx, exited_tx);

        let base_url = self.config.base_url();
        let timeout_secs = self.tuning().load_timeout_secs;
        self.await_process_ready(request, &base_url, "/health", timeout_secs, STOP_GRACE, true, exited_rx).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_managed_process(
        self: &Arc<Self>,
        request: &LaunchRequest,
        engine_name: &str,
        argv: &[String],
        working_dir: &Path,
        env: &std::collections::BTreeMap<String, String>,
        base_url: &str,
        health_path: &str,
        startup_timeout_secs: u64,
        stop_grace_secs: u64,
    ) -> Result<Duration, RuntimeErrors> {
        let Some((program, rest)) = argv.split_first() else {
            return Err(RuntimeErrors::LoadFailed(format!("engine '{engine_name}' has an empty command")));
        };
        if !working_dir.as_os_str().is_empty() && !working_dir.is_dir() {
            return Err(RuntimeErrors::LoadFailed(format!(
                "engine '{engine_name}' working_dir '{}' does not exist",
                working_dir.display()
            )));
        }

        self.reset_logs();
        self.run_before_start().await;

        if let Some(port) = loopback_port(base_url) {
            if !wait_for_port(port, Duration::from_secs(3)).await {
                let reason = format!(
                    "port {port} is already in use by another program, so engine '{engine_name}' cannot start. Stop that program or change the engine's base_url."
                );
                lock(&self.inner).state = State::Failed(reason.clone());
                self.publish(ModelStateKind::Failed, Some(request), Some(reason.clone()));
                return Err(RuntimeErrors::LoadFailed(reason));
            }
        }

        tracing::info!("starting engine '{engine_name}': {} {}", program, rest.join(" "));
        self.push_log_line(format!("[engine] starting '{engine_name}': {} {}", program, rest.join(" ")));

        let mut command = Command::new(program);
        command
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !working_dir.as_os_str().is_empty() {
            command.current_dir(working_dir);
        }
        if !env.is_empty() {
            command.envs(env);
        }
        // Spawn in its own process group so multi-process wrappers (e.g. Python -> GPU worker)
        // receive SIGTERM/SIGKILL together and never leave orphaned processes in VRAM.
        process::detach(&mut command);

        let mut child = command.spawn().map_err(|e| RuntimeErrors::Spawn(format!("{program}: {e}")))?;
        let pid = child.id().unwrap_or_default();
        if let Some(out) = child.stdout.take() {
            self.clone().pump_logs(out);
        }
        if let Some(err) = child.stderr.take() {
            self.clone().pump_logs(err);
        }

        let stop_grace = Duration::from_secs(stop_grace_secs.max(1));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let (exited_tx, exited_rx) = watch::channel(false);
        {
            let mut inner = lock(&self.inner);
            inner.loaded = Some(Loaded {
                request: request.clone(),
                args: argv.to_vec(),
                pid: Some(pid),
                stop_grace,
                started: Instant::now(),
                stop: Some(stop_tx),
                exited: exited_rx.clone(),
            });
            inner.state = State::Starting;
        }
        self.publish(ModelStateKind::Loading, Some(request), None);
        self.clone().monitor(child, pid, true, stop_grace, engine_name.to_string(), stop_rx, exited_tx);

        self.await_process_ready(request, base_url, health_path, startup_timeout_secs, stop_grace, false, exited_rx).await
    }

    async fn start_external_url(
        self: &Arc<Self>,
        request: &LaunchRequest,
        engine_name: &str,
        base_url: &str,
        health_path: &str,
    ) -> Result<Duration, RuntimeErrors> {
        self.reset_logs();
        let started = Instant::now();
        self.push_log_line(format!("[engine] connecting to external engine '{engine_name}' at {base_url}"));
        self.publish(ModelStateKind::Loading, Some(request), None);

        if let Err(err) = self.check_health(base_url, health_path).await {
            let reason = format!("external engine '{engine_name}' at {base_url} is unreachable: {err}");
            self.push_log_line(format!("[engine] {reason}"));
            lock(&self.inner).state = State::Failed(reason.clone());
            self.publish(ModelStateKind::Failed, Some(request), Some(reason.clone()));
            return Err(RuntimeErrors::LoadFailed(reason));
        }

        let (_exited_tx, exited_rx) = watch::channel(false);
        let took = started.elapsed();
        {
            let mut inner = lock(&self.inner);
            inner.loaded = Some(Loaded {
                request: request.clone(),
                args: Vec::new(),
                pid: None,
                stop_grace: Duration::from_secs(1),
                started,
                stop: None,
                exited: exited_rx,
            });
            inner.state = State::Ready;
            inner.last_activity = Some(Instant::now());
        }
        self.push_log_line(format!("[engine] external engine '{engine_name}' ready ({} ms)", took.as_millis()));
        self.publish(ModelStateKind::Ready, Some(request), None);
        self.record_load_if_profile(request, took);
        Ok(took)
    }

    #[allow(clippy::too_many_arguments)]
    async fn await_process_ready(
        self: &Arc<Self>,
        request: &LaunchRequest,
        base_url: &str,
        health_path: &str,
        timeout_secs: u64,
        stop_grace: Duration,
        with_memory_hint: bool,
        exited_rx: watch::Receiver<bool>,
    ) -> Result<Duration, RuntimeErrors> {
        match self.wait_ready(base_url, health_path, timeout_secs, request.engine.name(), exited_rx).await {
            Ok(()) => {
                let took = {
                    let mut inner = lock(&self.inner);
                    inner.state = State::Ready;
                    inner.last_activity = Some(Instant::now());
                    inner.loaded.as_ref().map(|loaded| loaded.started.elapsed()).unwrap_or_default()
                };
                self.publish(ModelStateKind::Ready, Some(request), None);
                self.record_load_if_profile(request, took);
                Ok(took)
            }
            Err(reason) => {
                let (stopping, exited) = {
                    let mut inner = lock(&self.inner);
                    match inner.loaded.as_mut() {
                        Some(loaded) => (loaded.stop.take(), Some(loaded.exited.clone())),
                        None => (None, None),
                    }
                };
                if let Some(stop) = stopping {
                    let _ = stop.send(());
                }
                // The next load must not start while this process still holds the port
                if let Some(mut exited) = exited {
                    let _ = tokio::time::timeout(stop_grace + Duration::from_secs(5), exited.wait_for(|gone| *gone)).await;
                }
                let reason = if with_memory_hint {
                    match memory_hint(&reason, &request.model_file) {
                        Some(hint) => format!("{hint} The server said: {reason}"),
                        None => reason,
                    }
                } else {
                    reason
                };
                {
                    let mut inner = lock(&self.inner);
                    inner.loaded = None;
                    inner.state = State::Failed(reason.clone());
                }
                self.publish(ModelStateKind::Failed, Some(request), Some(reason.clone()));
                Err(RuntimeErrors::LoadFailed(reason))
            }
        }
    }

    fn reset_logs(&self) {
        let mut book = lock(&self.logs);
        book.lines.clear();
        book.total = 0;
        book.facts = LoadFacts::default();
    }

    fn push_log_line(&self, line: String) {
        let mut book = lock(&self.logs);
        if book.lines.len() == LOG_CAPACITY {
            book.lines.pop_front();
        }
        book.lines.push_back(line);
        book.total += 1;
    }

    async fn run_before_start(&self) {
        let hook = lock(&self.before_start).clone();
        if let Some(hook) = hook {
            hook().await;
        }
    }

    fn record_load_if_profile(&self, request: &LaunchRequest, took: Duration) {
        if request.profile.id <= 0 || request.profile.model_id <= 0 {
            return;
        }
        let hook = lock(&self.after_load).clone();
        if let Some(hook) = hook {
            hook(request.profile.model_id, request.profile.id, took.as_millis() as i64);
        }
    }

    /// Owns the child: waits for it to exit on its own, or stops it when told.
    #[allow(clippy::too_many_arguments)]
    fn monitor(
        self: Arc<Self>,
        mut child: tokio::process::Child,
        pid: u32,
        process_group: bool,
        stop_grace: Duration,
        label: String,
        stop: tokio::sync::oneshot::Receiver<()>,
        exited: watch::Sender<bool>,
    ) {
        tokio::spawn(async move {
            let mut asked = false;
            let status = tokio::select! {
                status = child.wait() => status,
                _ = stop => {
                    asked = true;
                    if process_group {
                        process::terminate_process_tree(pid).await;
                    } else {
                        terminate(pid);
                    }
                    match tokio::time::timeout(stop_grace, child.wait()).await {
                        Ok(status) => status,
                        Err(_) => {
                            if process_group {
                                process::kill_process_tree(pid).await;
                            }
                            let _ = child.kill().await;
                            child.wait().await
                        }
                    }
                }
            };
            let _ = exited.send(true);

            if asked {
                return;
            }
            // It went away on its own: a crash, or the user killed it.
            let (request, was_starting) = {
                let mut inner = lock(&self.inner);
                if inner.loaded.as_ref().and_then(|l| l.pid) != Some(pid) {
                    return;
                }
                let request = inner.loaded.take().map(|l| l.request);
                let was_starting = matches!(inner.state, State::Starting);
                inner.state = State::Stopped;
                (request, was_starting)
            };
            if was_starting {
                // `wait_ready` reports it with the log tail; nothing to add.
                return;
            }
            let reason = format!("{label} exited unexpectedly ({})", status.map(|s| s.to_string()).unwrap_or_default());
            tracing::warn!("{reason}");
            lock(&self.inner).state = State::Failed(reason.clone());
            self.publish(ModelStateKind::Failed, request.as_ref(), Some(reason));
        });
    }

    async fn check_health(&self, base_url: &str, health_path: &str) -> Result<(), String> {
        let base = base_url.trim_end_matches('/');
        let path = if health_path.starts_with('/') { health_path } else { "/health" };
        let primary = format!("{base}{path}");
        match self.http.get(&primary).timeout(Duration::from_secs(3)).send().await {
            Ok(resp) if resp.status().is_success() => Ok(()),
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND && path == "/health" => {
                // Some OpenAI-compatible servers (older vLLM, LM Studio) do not expose `/health`,
                // only `/v1/models`.
                let fallback = format!("{base}/v1/models");
                match self.http.get(&fallback).timeout(Duration::from_secs(3)).send().await {
                    Ok(r) if r.status().is_success() => Ok(()),
                    Ok(r) => Err(format!("GET /v1/models returned {}", r.status())),
                    Err(e) => Err(e.to_string()),
                }
            }
            Ok(resp) => Err(format!("GET {path} returned {}", resp.status())),
            Err(e) => Err(e.to_string()),
        }
    }

    async fn wait_ready(
        &self,
        base_url: &str,
        health_path: &str,
        timeout_secs: u64,
        label: &str,
        mut exited: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            if *exited.borrow_and_update() {
                return Err(self.failure_reason(&format!("{label} exited while loading the model")));
            }
            if Instant::now() > deadline {
                return Err(self.failure_reason(&format!("{label} didn't become ready in {timeout_secs} seconds")));
            }
            if self.check_health(base_url, health_path).await.is_ok() {
                return Ok(());
            }
            let _ = tokio::time::timeout(Duration::from_millis(300), exited.changed()).await;
        }
    }

    /// `headline` plus the server's own last words, which is where the real reason is (out of
    /// memory, a missing library, an unsupported architecture).
    fn failure_reason(&self, headline: &str) -> String {
        let book = lock(&self.logs);
        let tail: Vec<&str> = book.lines.iter().rev().map(|l| l.as_str()).filter(|l| !l.trim().is_empty()).take(6).collect();
        if tail.is_empty() {
            headline.to_string()
        } else {
            format!("{headline}: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" | "))
        }
    }

    fn pump_logs<R: AsyncRead + Unpin + Send + 'static>(self: Arc<Self>, source: R) {
        tokio::spawn(async move {
            let mut lines = BufReader::new(source).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut book = lock(&self.logs);
                parse_fact(&mut book.facts, &line);
                if book.lines.len() == LOG_CAPACITY {
                    book.lines.pop_front();
                }
                book.lines.push_back(line);
                book.total += 1;
            }
        });
    }

    fn publish(&self, state: ModelStateKind, request: Option<&LaunchRequest>, detail: Option<String>) {
        self.events.publish(ServerEvent::ModelState {
            state,
            profile_id: request.map(|r| r.profile.id).filter(|&id| id > 0),
            model: request.and_then(display_model_name),
            detail,
        });
    }

    fn spawn_idle_watcher(self: Arc<Self>) {
        if self.is_external() {
            return;
        }
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE_CHECK).await;
                // Read afresh every round: the owner can change it, or turn it on, while the backend runs
                let minutes = self.tuning().idle_unload_minutes;
                if minutes == 0 {
                    continue;
                }
                let limit = Duration::from_secs(minutes * 60);
                let idle = {
                    let inner = lock(&self.inner);
                    matches!(inner.state, State::Ready)
                        && inner.holds.is_empty()
                        && inner.last_activity.is_some_and(|at| at.elapsed() >= limit)
                };
                if idle {
                    tracing::info!("unloading the model after {minutes} idle minutes");
                    // Somebody claiming it between the check and the stop is turned away by `stop`.
                    let _ = self.stop().await;
                }
            }
        });
    }

    pub fn status(&self) -> RuntimeStatus {
        let binary = self.binary_path();
        let facts = lock(&self.logs).facts.clone();
        if self.is_external() {
            return RuntimeStatus {
                state: "external".into(),
                profile_id: None,
                model: None,
                engine_id: None,
                engine_name: Some("External llama.cpp".into()),
                engine_kind: Some("external_url".into()),
                base_url: self.config.external_url.clone(),
                detail: self.config.external_url.clone(),
                pid: None,
                uptime_secs: None,
                holders: Vec::new(),
                queued: 0,
                facts,
                placement: None,
                binary: None,
                version: None,
            };
        }
        let inner = lock(&self.inner);
        let (state, detail) = match &inner.state {
            State::Stopped if !binary.is_file() => ("not_installed", Some(format!("{} doesn't exist", binary.display()))),
            State::Stopped => ("stopped", None),
            State::Starting => ("starting", None),
            State::Ready => ("ready", None),
            State::Failed(reason) => ("failed", Some(reason.clone())),
        };
        let loaded = inner.loaded.as_ref();
        let mut holders: Vec<String> = loaded.map(|l| inner.holds.get(&l.request.profile.id).cloned().unwrap_or_default()).unwrap_or_default();
        holders.sort();
        holders.dedup();
        let active_url = loaded.map(|l| {
            l.request
                .engine
                .custom_base_url()
                .map(str::to_string)
                .unwrap_or_else(|| self.config.base_url())
        });
        RuntimeStatus {
            state: state.into(),
            profile_id: loaded.map(|l| l.request.profile.id).filter(|&id| id > 0),
            model: loaded.and_then(|l| display_model_name(&l.request)),
            engine_id: loaded.and_then(|l| l.request.engine.id()),
            engine_name: loaded.map(|l| l.request.engine.name().to_string()),
            engine_kind: loaded.map(|l| l.request.engine.kind_str().to_string()),
            base_url: active_url,
            detail,
            pid: loaded.and_then(|l| l.pid),
            uptime_secs: loaded.map(|l| l.started.elapsed().as_secs()),
            holders,
            queued: inner.waiting,
            facts,
            placement: None,
            binary: binary.is_file().then(|| binary.display().to_string()),
            version: None,
        }
    }

    /// The last `limit` log lines, with the index of the first one returned (`since` asks for lines
    /// from that index on, so a poller doesn't refetch what it has).
    pub fn logs(&self, since: Option<usize>, limit: usize) -> (usize, Vec<String>) {
        let book = lock(&self.logs);
        let first_kept = book.total - book.lines.len();
        // A position from before the log was cleared (a new load) starts over
        let since = since.filter(|s| *s <= book.total);
        let start = since.unwrap_or(0).max(first_kept).max(book.total.saturating_sub(limit));
        (start, book.lines.iter().skip(start - first_kept).cloned().collect())
    }

    /// How many lines the log has had so far, for `logs_since`.
    pub fn log_position(&self) -> usize {
        lock(&self.logs).total
    }

    /// The `llama-server --list-devices` output: the authority on what GPUs it can use.
    pub async fn list_devices(&self) -> Result<String, RuntimeErrors> {
        let binary = self.binary_path();
        if !binary.is_file() {
            return Err(RuntimeErrors::NotInstalled(binary));
        }
        let output = Command::new(&binary)
            .arg("--list-devices")
            .current_dir(binary.parent().unwrap_or(Path::new(".")))
            .env("LD_LIBRARY_PATH", binary.parent().unwrap_or(Path::new(".")))
            .output()
            .await
            .map_err(|e| RuntimeErrors::Spawn(e.to_string()))?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok(text)
    }
}

/// Asks the process to exit, the way a terminal's Ctrl-C does; Windows has no such signal, so there
/// it is killed outright.
fn terminate(pid: u32) {
    use sysinfo::{Pid, ProcessesToUpdate, Signal, System};
    let mut system = System::new();
    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    if let Some(process) = system.process(pid) {
        if process.kill_with(Signal::Term).is_none() {
            process.kill();
        }
    }
}

/// Kills the process outright, for one that ignored the request to exit.
fn kill_hard(pid: u32) {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new();
    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    if let Some(process) = system.process(pid) {
        process.kill();
    }
}

/// Waits until none of the processes exists any more (one that has exited and is waiting to be reaped counts as gone), or `limit` has passed.
async fn wait_until_gone(pids: &[u32], limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        let wanted = pids.to_vec();
        let alive = tokio::task::spawn_blocking(move || {
            use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
            let ids: Vec<Pid> = wanted.iter().map(|pid| Pid::from_u32(*pid)).collect();
            let mut system = System::new();
            system.refresh_processes(ProcessesToUpdate::Some(&ids), true);
            ids.iter().any(|id| system.process(*id).is_some_and(|process| process.status() != ProcessStatus::Zombie))
        })
        .await
        .unwrap_or(false);
        if !alive {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Expands `{model}`, `{model_file}`, and `{context}` placeholders per argv element (never via a
/// shell) and appends the launch profile's `extra_args`. Allows a single `managed_process` engine
/// preset to serve either one fixed model or any number of models and parameter profiles.
fn expand_managed_args(base: &[String], request: &LaunchRequest, engine_context: Option<u64>) -> Vec<String> {
    let model = &request.model_name;
    let model_file = request.model_file.to_string_lossy();
    let context = request
        .profile
        .context_length
        .map(|c| c.to_string())
        .or_else(|| engine_context.map(|c| c.to_string()))
        .unwrap_or_default();

    let mut out: Vec<String> = base
        .iter()
        .map(|arg| {
            let mut s = arg.clone();
            if !model.is_empty() {
                s = s.replace("{model}", model);
            }
            if !model_file.is_empty() {
                s = s.replace("{model_file}", &model_file);
            }
            if !context.is_empty() {
                s = s.replace("{context}", &context);
            }
            s
        })
        .collect();

    if let Some(extra) = split_extra_args(&request.profile.extra_args) {
        out.extend(extra);
    }
    out
}

/// Human-readable model label for status/events: prefers a custom engine's explicit model name,
/// then the GGUF file name, then the engine name.
fn display_model_name(request: &LaunchRequest) -> Option<String> {
    if let Some(name) = request.engine.wire_model_override() {
        return Some(name.to_string());
    }
    if let Some(file) = request.model_file.file_name() {
        let name = file.to_string_lossy();
        if !name.is_empty() {
            return Some(name.into_owned());
        }
    }
    match &request.engine {
        EngineSpec::BuiltinLlama => None,
        _ => Some(request.engine.name().to_string()),
    }
}

/// Extracts the TCP port when `base_url` points to loopback (`127.0.0.1`, `localhost`, or `::1`),
/// so managed local servers can fail fast when their port is already held by another program.
fn loopback_port(base_url: &str) -> Option<u16> {
    let url = reqwest::Url::parse(base_url).ok()?;
    let host = url.host_str()?;
    if matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        url.port_or_known_default()
    } else {
        None
    }
}

/// Whether the loopback port can be bound, which is what the server is about to do.
fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Waits until the port can be bound, or `limit` has passed.
async fn wait_for_port(port: u16, limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        if port_is_free(port) {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Whether a process with this name and command line is a `llama-server` started for `port`.
fn serves_port(name: &str, cmd: &[String], port: u16) -> bool {
    if !name.to_ascii_lowercase().contains("llama-server") {
        return false;
    }
    let wanted = port.to_string();
    cmd.iter().enumerate().any(|(i, arg)| {
        arg.strip_prefix("--port=").is_some_and(|p| p == wanted) || (arg == "--port" && cmd.get(i + 1).is_some_and(|p| *p == wanted))
    })
}

/// The ids of the `llama-server` processes started for `port`, wherever they came from.
fn llama_servers_on(port: u16) -> Vec<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    // The command line is only read when asked for
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    system
        .processes()
        .values()
        // Linux lists a process's threads as processes of their own
        .filter(|process| process.thread_kind().is_none())
        .filter(|process| {
            let cmd: Vec<String> = process.cmd().iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
            serves_port(&process.name().to_string_lossy(), &cmd, port)
        })
        .map(|process| process.pid().as_u32())
        .collect()
}

/// The `llama-server` command line for a launch. Pure, so what a profile turns into can be tested
/// and shown to the user.
/// Whether a failed load's log says the memory ran out, rather than something else going wrong.
fn is_memory_failure(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    ["out of memory", "unable to allocate", "failed to allocate", "cannot allocate"].iter().any(|s| reason.contains(s))
}

/// What to tell the owner when the model didn't fit: its size against what the card has, and what to change.
fn memory_hint(reason: &str, model_file: &Path) -> Option<String> {
    if !is_memory_failure(reason) {
        return None;
    }
    let model_mib = std::fs::metadata(model_file).ok().map(|m| m.len() / (1024 * 1024));
    Some(describe_memory_failure(model_mib, crate::services::gpu_memory::biggest_card()))
}

fn describe_memory_failure(model_mib: Option<u64>, card: Option<(u64, u64)>) -> String {
    // Decimal gigabytes, like every other size the app shows
    let gb = |mib: u64| format!("{:.1} GB", (mib * 1024 * 1024) as f64 / 1e9);
    let sizes = match (model_mib, card) {
        (Some(model), Some((total, free))) => format!("The model file is {} and the card has {} free of {}.", gb(model), gb(free), gb(total)),
        (Some(model), None) => format!("The model file is {}.", gb(model)),
        _ => String::new(),
    };
    format!(
        "The model doesn't fit in the GPU's memory. {sizes} Lower \"Layers on the GPU\" in its launch profile, use a smaller quantization, or shrink the context or the KV cache.",
    )
    .replace("  ", " ")
}

pub fn build_args(config: &LlamaCppConfig, request: &LaunchRequest, has_mtp: bool) -> Vec<String> {
    let profile: &LaunchProfile = &request.profile;
    let mut args: Vec<String> = Vec::new();
    // Flags that take no value
    let mut bare: Vec<String> = Vec::new();
    let mut push = |flag: &str, value: String| {
        args.push(flag.to_string());
        args.push(value);
    };

    push("-m", request.model_file.display().to_string());
    push("--host", "127.0.0.1".into());
    push("--port", config.port.to_string());
    push("-ngl", profile.gpu_layers.to_string());
    push("--flash-attn", if profile.flash_attn { "on" } else { "off" }.into());
    push("--cache-type-k", profile.cache_type_k.clone());
    push("--cache-type-v", profile.cache_type_v.clone());
    match profile.context_length {
        Some(context) => push("-c", context.to_string()),
        // Sized to free memory rather than a number somebody had to guess.
        None => push("--fit", "on".into()),
    }
    // The agent runs one conversation at a time, and a single slot keeps its whole prompt cached.
    push("-np", "1".into());
    if let Some(mmproj) = &profile.mmproj_file {
        push("--mmproj", request.model_root.join(mmproj).display().to_string());
        if !profile.mmproj_gpu {
            // The projector's weights and compute buffers stay in RAM: less VRAM, slower image reading
            bare.push("--no-mmproj-offload".to_string());
        }
    }
    // The draft head lives in the model file; a file without one can't use it, and asking anyway
    // makes the server refuse to start.
    if profile.mtp && has_mtp {
        push("--spec-type", "draft-mtp,ngram-mod".into());
        push("--spec-draft-n-max", profile.spec_draft_n_max.to_string());
        push("--spec-ngram-mod-n-match", profile.ngram_match.to_string());
        push("--spec-ngram-mod-n-min", profile.ngram_min.to_string());
        push("--spec-ngram-mod-n-max", profile.ngram_max.to_string());
    }
    args.extend(["--jinja".to_string(), "--metrics".to_string()]);
    args.extend(bare);
    // A profile saved before quotes were understood can still hold an unclosed one: it gets the plain
    // split it always had rather than failing to start.
    match split_extra_args(&profile.extra_args) {
        Some(words) => args.extend(words),
        None => args.extend(profile.extra_args.split_whitespace().map(str::to_string)),
    }
    args
}

/// Picks what the startup log says about the model's placement.
fn parse_fact(facts: &mut LoadFacts, line: &str) {
    if let Some(rest) = line.split("offloaded ").nth(1) {
        if let Some((counts, _)) = rest.split_once(" layers") {
            if let Some((done, total)) = counts.split_once('/') {
                facts.layers_offloaded = done.trim().parse().ok();
                facts.layers_total = total.trim().parse().ok();
            }
        }
    }
    if let Some((before, after)) = line.split_once(" model buffer size =") {
        let name = before.rsplit(' ').next().unwrap_or_default().trim_end_matches(':').to_string();
        let mib = after.trim().split_whitespace().next().and_then(|n| n.parse::<f64>().ok());
        if let (false, Some(mib)) = (name.is_empty(), mib) {
            facts.buffers.retain(|b| b.name != name);
            facts.buffers.push(MemoryBuffer { name, mib });
        }
    }
    if let Some(rest) = line.split("n_ctx_slot = ").nth(1) {
        facts.context_per_slot = rest.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_llama_server_is_recognised_by_its_name_and_port() {
        let cmd = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert!(serves_port("llama-server", &cmd(&["llama-server", "-m", "x.gguf", "--port", "18080", "-ngl", "99"]), 18080));
        assert!(serves_port("llama-server.exe", &cmd(&["llama-server.exe", "--port=18080"]), 18080));
        // another port, another program, or a program that only mentions the port
        assert!(!serves_port("llama-server", &cmd(&["llama-server", "--port", "18081"]), 18080));
        assert!(!serves_port("python3", &cmd(&["python3", "-m", "http.server", "--port", "18080"]), 18080));
        assert!(!serves_port("llama-server", &cmd(&["llama-server", "-m", "18080.gguf"]), 18080));
    }

    #[test]
    fn a_failed_load_is_told_apart_by_what_the_server_says() {
        assert!(is_memory_failure("E ggml_backend_cuda_buffer_type_alloc_buffer: cudaMalloc failed: out of memory"));
        assert!(is_memory_failure("E llama_model_load: error loading model: unable to allocate ROCm0 buffer"));
        assert!(!is_memory_failure("error while loading shared libraries: libhipblas.so.2: cannot open shared object file"));
    }

    #[test]
    fn the_hint_gives_the_sizes_when_they_are_known() {
        let hint = describe_memory_failure(Some(22_320), Some((16_368, 14_300)));
        assert!(hint.contains("23.4 GB") && hint.contains("15.0 GB free of 17.2 GB"), "{hint}");
        assert!(hint.contains("Layers on the GPU"));
        let without_card = describe_memory_failure(Some(22_320), None);
        assert!(without_card.contains("The model file is 23.4 GB.") && !without_card.contains("free of"), "{without_card}");
        assert!(!describe_memory_failure(None, None).contains("  "));
    }

    fn profile() -> LaunchProfile {
        LaunchProfile {
            id: 1,
            model_id: 1,
            engine_id: None,
            name: "default".into(),
            mmproj_file: None,
            mmproj_gpu: true,
            context_length: Some(32768),
            cache_type_k: "q8_0".into(),
            cache_type_v: "q8_0".into(),
            flash_attn: true,
            gpu_layers: 99,
            mtp: true,
            spec_draft_n_max: 3,
            ngram_match: 24,
            ngram_min: 48,
            ngram_max: 64,
            extra_args: "--no-mmap  --threads 4".into(),
        }
    }

    fn request(profile: LaunchProfile) -> LaunchRequest {
        LaunchRequest {
            profile,
            model_name: "sub/not-a-gguf.gguf".into(),
            model_file: "/models/sub/not-a-gguf.gguf".into(),
            model_root: "/models".into(),
            engine: EngineSpec::BuiltinLlama,
            holder: "a".into(),
        }
    }

    #[test]
    fn args_follow_the_profile() {
        let args = build_args(&LlamaCppConfig::default(), &request(profile()), false);
        let joined = args.join(" ");
        assert!(joined.starts_with("-m /models/sub/not-a-gguf.gguf --host 127.0.0.1 --port 18080 -ngl 99 --flash-attn on"));
        assert!(joined.contains("-c 32768"));
        assert!(joined.ends_with("--jinja --metrics --no-mmap --threads 4"));
        // No MTP head in the file, so no drafting flags even though the profile asks for it.
        assert!(!joined.contains("--spec-type"));
        let with_head = build_args(&LlamaCppConfig::default(), &request(profile()), true).join(" ");
        assert!(with_head.contains("--spec-type draft-mtp,ngram-mod --spec-draft-n-max 3"));
        // A quoted value stays one argument; a backslash stays as typed
        let mut quoted = profile();
        quoted.extra_args = r##"--reasoning-budget-message "I'll answer now." --lora 'C:\m\a b.gguf' --x="" -v"##.into();
        let args = build_args(&LlamaCppConfig::default(), &request(quoted), false);
        assert_eq!(&args[args.len() - 6..], &["--reasoning-budget-message", "I'll answer now.", "--lora", r"C:\m\a b.gguf", "--x=", "-v"]);
        // An unclosed quote saved before quotes were understood still starts, split on spaces as before
        let mut unclosed = profile();
        unclosed.extra_args = "--alias \"a b".into();
        assert!(build_args(&LlamaCppConfig::default(), &request(unclosed), false).ends_with(&["--alias".into(), "\"a".into(), "b".into()]));
    }

    #[test]
    fn automatic_context_and_projector() {
        let mut p = profile();
        p.context_length = None;
        p.flash_attn = false;
        p.mmproj_file = Some("mmproj-f16.gguf".into());
        let joined = build_args(&LlamaCppConfig::default(), &request(p), false).join(" ");
        assert!(joined.contains("--fit on") && !joined.contains(" -c "));
        assert!(joined.contains("--flash-attn off"));
        // The projector is relative to the model folder, not to the model file's own subfolder
        assert!(joined.contains("--mmproj /models/mmproj-f16.gguf") && !joined.contains("--no-mmproj-offload"));
        let mut cpu = profile();
        cpu.mmproj_file = Some("mmproj-f16.gguf".into());
        cpu.mmproj_gpu = false;
        assert!(build_args(&LlamaCppConfig::default(), &request(cpu), false).join(" ").contains("--no-mmproj-offload"));
        // Without a projector there is nothing to place
        let mut none = profile();
        none.mmproj_gpu = false;
        assert!(!build_args(&LlamaCppConfig::default(), &request(none), false).join(" ").contains("--no-mmproj-offload"));
    }

    #[test]
    fn server_settings_are_range_checked() {
        let ok = Tuning { idle_unload_minutes: 5, autostart: false, load_timeout_secs: 300 };
        assert!(ok.validate().is_ok());
        assert!(Tuning { idle_unload_minutes: 0, ..ok.clone() }.validate().is_ok(), "0 means never");
        assert!(Tuning { idle_unload_minutes: 10_081, ..ok.clone() }.validate().is_err());
        assert!(Tuning { load_timeout_secs: 5, ..ok.clone() }.validate().is_err());
        assert!(Tuning { load_timeout_secs: 3601, ..ok }.validate().is_err());
    }

    #[test]
    fn startup_log_facts() {
        let mut facts = LoadFacts::default();
        for line in [
            "load_tensors: offloaded 41/41 layers to GPU",
            "load_tensors:   ROCm0 model buffer size = 13000.50 MiB",
            "load_tensors:   CPU_Mapped model buffer size =   500.00 MiB",
            "srv    load_model: initializing, n_slots = 1, n_ctx_slot = 32768, kv_unified = false",
        ] {
            parse_fact(&mut facts, line);
        }
        assert_eq!((facts.layers_offloaded, facts.layers_total), (Some(41), Some(41)));
        assert_eq!(facts.buffers.len(), 2);
        assert_eq!(facts.buffers[0].name, "ROCm0");
        assert_eq!(facts.context_per_slot, Some(32768));
    }

    #[test]
    fn loopback_port_detects_local_urls_only() {
        assert_eq!(loopback_port("http://127.0.0.1:8085"), Some(8085));
        assert_eq!(loopback_port("http://localhost:8000/v1"), Some(8000));
        assert_eq!(loopback_port("http://[::1]:9090"), Some(9090));
        assert_eq!(loopback_port("https://llm.example.com:8085"), None);
    }

    #[test]
    fn managed_args_expand_placeholders_and_append_profile_extra_args() {
        let mut p = profile();
        p.context_length = Some(65_536);
        p.extra_args = "--no-vision --config \"fast mode.json\"".into();
        let req = request(p);
        let base = vec![
            "vllm".into(),
            "serve".into(),
            "{model}".into(),
            "--file".into(),
            "{model_file}".into(),
            "--max-model-len".into(),
            "{context}".into(),
        ];
        let expanded = expand_managed_args(&base, &req, Some(32_768));
        assert_eq!(
            expanded,
            vec![
                "vllm",
                "serve",
                "sub/not-a-gguf.gguf",
                "--file",
                "/models/sub/not-a-gguf.gguf",
                "--max-model-len",
                "65536",
                "--no-vision",
                "--config",
                "fast mode.json",
            ]
        );
    }

    #[test]
    fn display_model_name_prefers_wire_override_then_file_then_engine_name() {
        let mut req = request(profile());
        assert_eq!(display_model_name(&req).as_deref(), Some("not-a-gguf.gguf"));

        req.engine = EngineSpec::ManagedProcess {
            engine_id: 7,
            engine_name: "Qwen4 Strata".into(),
            command: vec!["python3".into()],
            working_dir: PathBuf::new(),
            env: Default::default(),
            base_url: "http://127.0.0.1:8085".into(),
            health_path: "/health".into(),
            startup_timeout_secs: 30,
            stop_grace_secs: 5,
            model_name: "qwen4-35b-a3b-iq2_xxs".into(),
            context_length: Some(131_072),
            supports_vision: true,
        };
        assert_eq!(display_model_name(&req).as_deref(), Some("qwen4-35b-a3b-iq2_xxs"));

        req.model_file = PathBuf::new();
        req.engine = EngineSpec::ExternalUrl {
            engine_id: 8,
            engine_name: "Remote vLLM".into(),
            base_url: "https://vllm.local:8000".into(),
            health_path: "/v1/models".into(),
            model_name: String::new(),
            context_length: None,
            supports_vision: false,
        };
        assert_eq!(display_model_name(&req).as_deref(), Some("Remote vLLM"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_process_auto_swaps_and_stop_if_builtin_leaves_custom_running() {
        // Pick two free ephemeral loopback ports
        let port_a = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let port_b = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();

        let py_server = r#"
import http.server, json, signal, sys
port = int(sys.argv[1])
tag = sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path in ('/health', '/v1/models'):
            body = json.dumps({'ok': True, 'data': [{'id': tag}]}).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, *args): pass
srv = http.server.ThreadingHTTPServer(('127.0.0.1', port), H)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
srv.serve_forever()
"#;

        let runtime = LlamaRuntime::new(LlamaCppConfig::default(), Arc::new(EventBus::new()));
        let spec_a = EngineSpec::ManagedProcess {
            engine_id: 10,
            engine_name: "Engine A".into(),
            command: vec!["python3".into(), "-c".into(), py_server.into(), port_a.to_string(), "model-a".into()],
            working_dir: PathBuf::new(),
            env: Default::default(),
            base_url: format!("http://127.0.0.1:{port_a}"),
            health_path: "/health".into(),
            startup_timeout_secs: 15,
            stop_grace_secs: 5,
            model_name: "model-a".into(),
            context_length: Some(32_768),
            supports_vision: true,
        };
        let spec_b = EngineSpec::ManagedProcess {
            engine_id: 11,
            engine_name: "Engine B".into(),
            command: vec!["python3".into(), "-c".into(), py_server.into(), port_b.to_string(), "model-b".into()],
            working_dir: PathBuf::new(),
            env: Default::default(),
            base_url: format!("http://127.0.0.1:{port_b}"),
            health_path: "/health".into(),
            startup_timeout_secs: 15,
            stop_grace_secs: 5,
            model_name: "model-b".into(),
            context_length: Some(65_536),
            supports_vision: false,
        };

        runtime
            .load_engine(spec_a.clone(), "owner".into())
            .await
            .unwrap_or_else(|e| panic!("load_engine A failed: {:?}", e.message));
        assert_eq!(runtime.active_base_url(), format!("http://127.0.0.1:{port_a}"));
        assert_eq!(runtime.active_wire_model("fallback"), "model-a");
        assert!(!runtime.is_builtin_running());

        // Built-in llama.cpp updater calls stop_if_builtin(): must NOT stop a custom engine!
        runtime
            .stop_if_builtin()
            .await
            .unwrap_or_else(|e| panic!("stop_if_builtin failed: {:?}", e.message));
        assert_eq!(runtime.status().state, "ready");
        assert_eq!(runtime.status().engine_id, Some(10));

        // Probe Engine A
        let probe = runtime.probe_engine(&format!("http://127.0.0.1:{port_a}"), "/health").await;
        assert!(probe.reachable);
        assert_eq!(probe.models, vec!["model-a".to_string()]);

        // Auto-swap to Engine B: stops Engine A cleanly and starts Engine B
        runtime
            .load_engine(spec_b.clone(), "owner".into())
            .await
            .unwrap_or_else(|e| panic!("load_engine B failed: {:?}", e.message));
        assert_eq!(runtime.active_base_url(), format!("http://127.0.0.1:{port_b}"));
        assert_eq!(runtime.active_wire_model("fallback"), "model-b");
        assert_eq!(runtime.status().engine_id, Some(11));
        assert!(port_is_free(port_a), "Engine A must be stopped and release its port after swap");

        // Clean shutdown releases Engine B's port too
        runtime.shutdown().await;
        assert!(wait_for_port(port_b, Duration::from_secs(3)).await, "Engine B must release its port on shutdown");
    }
}
