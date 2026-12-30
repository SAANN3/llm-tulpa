//! The registry's view of an external plugin. `ExternalPluginBuilder` answers the static questions (summary, settings, tab)
//! from the plugin's manifest and lives as long as the backend; `ExternalPlugin` is one configured instance, whose hooks are
//! calls to the process, and hands the registry proxy tools whose calls go there too. The process runs only while the plugin is
//! switched on: `on_enabled` starts it and `on_disabled` ends it.

use std::collections::{BTreeMap, HashMap};
use crate::facade::blueprint::definition::Literal;
use crate::plugins::blueprint::{NodeContext, NodeDefinition, NodeResult, check_definitions};
use super::blueprint::NodeSpec;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use serde_json::{Value, json};

use super::http;
use super::loader::run_check;
use super::manifest::Manifest;
use super::supervisor::{State, Supervisor};
use super::rpc::{BAD_ARGS, CallError, DEFAULT_CALL_TIMEOUT, METHOD_NOT_FOUND, NOT_FOUND};
use super::spec::{Access, Bucket, ToolSpec, check_settings, check_tools};
use crate::plugins::base::{Plugin, PluginBuilder, PluginError};
use crate::plugins::events::PluginEvent;
use crate::plugins::env::PluginEnv;
use crate::plugins::tab::{TabFile, TabInfo, TabLayout};
use crate::tools::base::{PropertyInfo, ResolvedScope, ScopeGrant, SharedBucket, Tool, ToolContext, ToolError, ToolPermission, ToolSerializationError};
use crate::tools::storage::{check_directory_scope, check_file_scope, normalize};

fn event_params(event: &PluginEvent<'_>) -> Result<serde_json::Value, serde_json::Error> {
    let mut params = serde_json::to_value(event)?;
    // Images and token counts are not part of the observer payload: the plugin reads the message if it needs them.
    for field in ["message", "result"] {
        if let Some(message) = params.get_mut(field).and_then(serde_json::Value::as_object_mut) {
            let images = message.remove("images").unwrap_or(serde_json::Value::Null);
            message.insert("image_count".to_string(), json!(images.as_array().map_or(0, Vec::len)));
            for field in ["thought_duration_ms", "prompt_tokens", "eval_tokens"] {
                message.remove(field);
            }
        }
    }
    Ok(params)
}

/// How long each hook may take. Every call to a plugin has a limit, so one that hangs costs the caller this much and no more.
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(30);
const ENABLE_TIMEOUT: Duration = Duration::from_secs(30);
const DISABLE_TIMEOUT: Duration = Duration::from_secs(10);
/// A prompt section is asked for at the start of every turn, so a slow one would slow every chat
const PROMPT_TIMEOUT: Duration = Duration::from_secs(5);
const TAB_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const USER_DELETED_TIMEOUT: Duration = Duration::from_secs(10);
/// Where uploaded files wait for the plugin to take them, inside its data folder
const STAGING_DIR: &str = ".staging";

/// Lives as long as the backend, like every builder; it owns the plugin's supervisor, which a settings rebuild keeps.
pub struct ExternalPluginBuilder {
    manifest: Arc<Manifest>,
    /// The plugin's database steps, read from its migrations folder when it was loaded
    migrations: Vec<String>,
    supervisor: Arc<Supervisor>,
    plugin_dir: PathBuf,
    data_dir: PathBuf,
}

impl ExternalPluginBuilder {
    pub fn new(manifest: Manifest, migrations: Vec<String>, supervisor: Arc<Supervisor>, plugin_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self { manifest: Arc::new(manifest), migrations, supervisor, plugin_dir, data_dir }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn supervisor(&self) -> &Arc<Supervisor> {
        &self.supervisor
    }
}

#[async_trait]
impl PluginBuilder for ExternalPluginBuilder {
    fn plugin_name(&self) -> &str {
        &self.manifest.name
    }

    fn plugin_subname(&self) -> &str {
        &self.manifest.subname
    }

    fn settings_schema(&self) -> Vec<PropertyInfo> {
        self.manifest.settings.iter().map(|setting| setting.property_info()).collect()
    }

    fn summary(&self) -> &str {
        &self.manifest.summary
    }

    fn uses_agent(&self) -> bool {
        self.manifest.agent
    }

    fn help_message(&self) -> String {
        self.manifest.help_message.clone()
    }

    fn default_enabled(&self) -> bool {
        self.manifest.default_enabled
    }

    fn migrations(&self, _prefix: &str) -> Vec<String> {
        self.migrations.clone()
    }

    fn own_schema(&self) -> bool {
        self.manifest.database.is_some()
    }

    async fn shutdown(&self) {
        let held = self.supervisor.lifecycle().await;
        self.supervisor.stop(&held).await;
    }

    /// What the plugin needs is checked again when the owner switches it on (it may have been there at start-up and gone
    /// since).
    async fn before_enable(&self) -> Result<(), PluginError> {
        if let Some(check) = &self.manifest.check {
            run_check(check, &self.plugin_dir, &self.data_dir).await.map_err(PluginError::InvalidState)?;
        }
        Ok(())
    }

    /// Settings that do not fit the manifest never reach the plugin. The plugin gets the rest in `configure` when it is
    /// switched on, where it can refuse them for a reason only it knows (a token the service rejects). Nothing is started
    /// here: a plugin that is off has no process.
    async fn build(&self, settings: Value, env: &PluginEnv) -> Result<Arc<dyn Plugin>, PluginError> {
        check_settings(&self.manifest.settings, &settings).map_err(PluginError::InvalidState)?;
        self.supervisor.bind_commands(env.commands.clone());
        self.supervisor.bind_tools(env.tools.clone());
        self.supervisor.bind_events(env.events.clone());
        self.supervisor.bind_chats(env.chats.clone());
        let link = Link { label: format!("{}/{}", self.manifest.name, self.manifest.subname), supervisor: self.supervisor.clone() };
        Ok(Arc::new(ExternalPlugin { manifest: self.manifest.clone(), link, settings, tools: RwLock::new(Arc::new(vec![])), nodes: RwLock::new(vec![]), data_dir: env.data_dir.clone() }))
    }
}

/// The way to one plugin's process, with the answers turned into what the registry understands
#[derive(Clone)]
struct Link {
    label: String,
    supervisor: Arc<Supervisor>,
}

impl Link {
    /// A plugin may leave a method out; the SDKs answer all of them. `None` is "the plugin does not have it".
    async fn call_optional(&self, method: &str, params: Value, timeout: Duration) -> Result<Option<Value>, PluginError> {
        match self.supervisor.call(method, params, timeout).await {
            Ok(result) => Ok(Some(result)),
            Err(CallError::Rpc(e)) if e.code == METHOD_NOT_FOUND => Ok(None),
            Err(e) => Err(self.error(e, timeout)),
        }
    }

    /// What the plugin's own words become: a refusal of the request is the caller's mistake (400), a missing thing is a 404,
    /// the rest is the plugin failing
    fn error(&self, e: CallError, timeout: Duration) -> PluginError {
        match e {
            CallError::Rpc(e) if e.code == BAD_ARGS => PluginError::InvalidState(e.message),
            CallError::Rpc(e) if e.code == NOT_FOUND => PluginError::NotFound(e.message),
            CallError::Rpc(e) => PluginError::FailedUnknown(format!("the plugin {}: {}", self.label, e.message)),
            CallError::Timeout => PluginError::FailedUnknown(format!("the plugin {} did not answer within {} s", self.label, timeout.as_secs())),
            CallError::Closed => PluginError::FailedUnknown(format!("the plugin {} {}", self.label, not_running(self.supervisor.state()))),
        }
    }

    async fn layout(&self, method: &str, params: Value, timeout: Duration) -> Result<TabLayout, PluginError> {
        let answer = self
            .call_optional(method, params, timeout)
            .await?
            .ok_or_else(|| PluginError::NotFound(format!("the plugin {} has no tab", self.label)))?;
        serde_json::from_value(answer).map_err(|e| PluginError::FailedUnknown(format!("the plugin {} sent a tab layout that is unusable: {e}", self.label)))
    }
}

pub struct ExternalPlugin {
    manifest: Arc<Manifest>,
    link: Link,
    settings: Value,
    /// What the plugin listed when it was last switched on. They may depend on the settings, so they are asked for after
    /// `configure`; the registry reads them once the plugin is on, and again to take them out when it goes off, so they stay
    /// after it.
    tools: RwLock<Arc<Vec<ToolSpec>>>,
    nodes: RwLock<Vec<NodeDefinition>>,
    data_dir: PathBuf,
}

impl ExternalPlugin {
    /// Hands the plugin its settings, asks for its tools and switches it on; the process is running.
    async fn activate(&self) -> Result<(), PluginError> {
        let link = &self.link;
        link.call_optional("configure", json!({"settings": self.settings}), CONFIGURE_TIMEOUT).await?;
        let tools = match link.call_optional("tools", json!({}), DEFAULT_CALL_TIMEOUT).await? {
            Some(listed) => serde_json::from_value::<Vec<ToolSpec>>(listed).map_err(|e| PluginError::FailedUnknown(format!("the plugin {} sent a tool list that is unusable: {e}", link.label)))?,
            None => vec![],
        };
        check_tools(&tools).map_err(|why| PluginError::FailedUnknown(format!("the plugin {}: {why}", link.label)))?;
        let nodes = link.call_optional("blueprint_nodes", json!({}), DEFAULT_CALL_TIMEOUT).await?
            .map(serde_json::from_value::<Vec<NodeSpec>>).transpose()
            .map_err(|e| PluginError::InvalidState(format!("invalid blueprint node list: {e}")))?.unwrap_or_default();
        let nodes = nodes.into_iter().map(NodeSpec::checked).collect::<Result<Vec<_>, _>>()?;
        check_definitions(&nodes).map_err(PluginError::InvalidState)?;
        *self.nodes.write().unwrap() = nodes;
        *self.tools.write().unwrap() = Arc::new(tools);
        link.call_optional("enable", json!({}), ENABLE_TIMEOUT).await?;
        Ok(())
    }
}

#[async_trait]
impl Plugin for ExternalPlugin {
    async fn execute_command(&self, name: &str, arguments: crate::commands::Arguments, user_id: i64, chat_id: i64) -> Result<crate::commands::CommandResult, PluginError> {
        let params = json!({"name": name, "arguments": arguments, "user_id": user_id, "chat_id": chat_id});
        let result = self.link.supervisor.call("execute_command", params, DEFAULT_CALL_TIMEOUT).await
            .map_err(|e| self.link.error(e, DEFAULT_CALL_TIMEOUT))?;
        serde_json::from_value(result).map_err(|e| PluginError::FailedUnknown(format!("invalid command result: {e}")))
    }

    fn blueprint_nodes(&self) -> Vec<NodeDefinition> {
        if self.link.supervisor.state() != State::Running { return vec![]; }
        self.nodes.read().unwrap().clone()
    }

    async fn execute_blueprint_node(&self, node_type: &str, version: u32, arguments: BTreeMap<String, Literal>, ctx: NodeContext) -> Result<NodeResult, PluginError> {
        let timeout = self.nodes.read().unwrap().iter().find(|n| n.node_type == node_type && n.version == version)
            .map(|n| Duration::from_secs(n.timeout_s)).ok_or_else(|| PluginError::NotFound("node/version is unavailable".into()))?;
        let result = self.link.supervisor.call("execute_blueprint_node", json!({"node_type": node_type, "version": version, "arguments": arguments, "ctx": ctx}), timeout).await.map_err(|e| self.link.error(e, timeout))?;
        serde_json::from_value(result).map_err(|e| PluginError::FailedUnknown(format!("invalid blueprint node result: {e}")))
    }

    fn plugin_name(&self) -> &str {
        &self.manifest.name
    }

    fn plugin_subname(&self) -> &str {
        &self.manifest.subname
    }

    fn settings_value(&self) -> Value {
        self.settings.clone()
    }

    fn api_router(&self) -> Router {
        http::router(self.link.label.clone(), self.link.supervisor.clone())
    }

    /// Starts the plugin's process and brings it up. If any step fails the process is ended again, so a plugin that could not be
    /// switched on is not left running.
    async fn on_enabled(&self) -> Result<(), PluginError> {
        let supervisor = &self.link.supervisor;
        let held = supervisor.lifecycle().await;
        if let Err(why) = supervisor.run(&held).await {
            supervisor.record_error(&why);
            return Err(PluginError::FailedUnknown(format!("the plugin {} cannot be started: {why}", self.link.label)));
        }
        if let Err(e) = self.activate().await {
            supervisor.record_error(&e.to_string());
            supervisor.stop(&held).await;
            return Err(e);
        }
        Ok(())
    }

    /// A plugin that cannot be told to stop (it crashed, it hangs) is switched off all the same: the owner must be able to turn
    /// off what is misbehaving, and what is not running has nothing left to stop. Its process ends either way.
    async fn on_event(&self, event: &PluginEvent<'_>) -> Result<(), PluginError> {
        let params = event_params(event).map_err(|e| PluginError::FailedUnknown(e.to_string()))?;
        self.link.call_optional("on_event", params, DEFAULT_CALL_TIMEOUT).await?;
        Ok(())
    }

    async fn on_disabled(&self) -> Result<(), PluginError> {
        let supervisor = &self.link.supervisor;
        let held = supervisor.lifecycle().await;
        if let Err(e) = self.link.call_optional("disable", json!({}), DISABLE_TIMEOUT).await {
            tracing::warn!("{e}");
        }
        supervisor.stop(&held).await;
        Ok(())
    }

    fn tools(&self) -> Vec<Box<dyn Tool>> {
        let tools = self.tools.read().unwrap().clone();
        tools
            .iter()
            .map(|spec| {
                Box::new(ExternalTool { spec: spec.clone(), plugin: self.link.label.clone(), data_dir: self.data_dir.clone(), supervisor: self.link.supervisor.clone() }) as Box<dyn Tool>
            })
            .collect()
    }

    /// A plugin that fails to answer has no section this turn: the chat goes on without it rather than waiting on it
    async fn prompt_section(&self, user_id: i64, chat_id: i64, tools: bool) -> Option<String> {
        match self.link.call_optional("prompt_section", json!({"user_id": user_id, "chat_id": chat_id, "tools": tools}), PROMPT_TIMEOUT).await {
            Ok(Some(Value::String(text))) => Some(text),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("{e}");
                None
            }
        }
    }

    /// A plugin that is off has no process, and still has to hear of it: it is started for this one call, given its settings and
    /// ended again.
    async fn on_user_deleted(&self, user_id: i64) {
        let supervisor = &self.link.supervisor;
        let held = supervisor.lifecycle().await;
        let started_for_this = supervisor.state() == State::Stopped;
        if started_for_this {
            if let Err(why) = supervisor.run(&held).await {
                tracing::warn!("plugin {} could not be started to hear that user {user_id} was deleted: {why}", self.link.label);
                return;
            }
            if let Err(e) = self.link.call_optional("configure", json!({"settings": self.settings}), CONFIGURE_TIMEOUT).await {
                tracing::warn!("{e}");
            }
        }
        if let Err(e) = self.link.call_optional("user_deleted", json!({"user_id": user_id}), USER_DELETED_TIMEOUT).await {
            tracing::warn!("{e}");
        }
        if started_for_this {
            supervisor.stop(&held).await;
        }
    }

    fn settings_tab(&self) -> Option<TabInfo> {
        self.manifest.tab.as_ref().map(|tab| TabInfo { id: tab.id.clone(), title: tab.title.clone() })
    }

    async fn tab_layout(&self, user_id: i64) -> Result<TabLayout, PluginError> {
        self.link.layout("tab_layout", json!({"user_id": user_id}), TAB_TIMEOUT).await
    }

    async fn tab_action(&self, user_id: i64, action: &str, args: Value) -> Result<TabLayout, PluginError> {
        self.link.layout("tab_action", json!({"user_id": user_id, "action": action, "args": args}), TAB_TIMEOUT).await
    }

    /// The files are written under the plugin's data folder and handed over as paths (a file never travels inside a protocol
    /// line); the plugin moves what it keeps, and the staging folder is removed when the call ends.
    async fn tab_upload(&self, user_id: i64, action: &str, row: Option<String>, files: Vec<TabFile>) -> Result<TabLayout, PluginError> {
        let staging = self.data_dir.join(STAGING_DIR).join(format!("{:016x}", rand::random::<u64>()));
        let staged = stage(&staging, files).await;
        let result = match staged {
            Ok(staged) => self.link.layout("tab_upload", json!({"user_id": user_id, "action": action, "row": row, "files": staged}), UPLOAD_TIMEOUT).await,
            Err(e) => Err(e),
        };
        // Best effort: what is left behind is the plugin's own folder, and the next upload gets a folder of its own
        if let Err(e) = tokio::fs::remove_dir_all(&staging).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("plugin {}: could not remove {}: {e}", self.link.label, staging.display());
            }
        }
        result
    }
}

/// Writes the uploaded files into `staging`, each at the path the browser gave it (a dropped folder keeps its shape), and
/// lists them as `{path, file}`. A path that would leave `staging` is refused.
async fn stage(staging: &Path, files: Vec<TabFile>) -> Result<Vec<Value>, PluginError> {
    let io = |what: &str, e: std::io::Error| PluginError::FailedUnknown(format!("{what}: {e}"));
    let mut staged = Vec::new();
    for (index, file) in files.into_iter().enumerate() {
        let relative = staged_path(&file.path).ok_or_else(|| PluginError::InvalidState(format!("'{}' is not a usable file path", file.path)))?;
        let target = staging.join(&relative);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| io("could not stage an upload", e))?;
        }
        // The same path twice in one upload keeps both, rather than one silently replacing the other
        let target = if tokio::fs::try_exists(&target).await.unwrap_or(false) { target.with_file_name(format!("{index}-{}", relative.file_name().and_then(|n| n.to_str()).unwrap_or("file"))) } else { target };
        tokio::fs::write(&target, &file.bytes).await.map_err(|e| io("could not stage an upload", e))?;
        staged.push(json!({"path": file.path, "file": target}));
    }
    Ok(staged)
}

/// The relative path a browser's file name stands for: plain names only, so it cannot name anything outside the folder it
/// is written in (a leading slash is dropped). `None` for a path with a `..` or with no name at all.
fn staged_path(path: &str) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for part in path.replace('\\', "/").split('/') {
        match Path::new(part).components().next() {
            None | Some(Component::CurDir) => {}
            Some(Component::Normal(_)) if Path::new(part).components().count() == 1 => clean.push(part),
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

/// A tool of an external plugin: the model sees it like any other, and running it is a `call_tool` to the process
struct ExternalTool {
    spec: ToolSpec,
    plugin: String,
    data_dir: PathBuf,
    supervisor: Arc<Supervisor>,
}

/// What a caller is told when the plugin cannot be reached
pub fn not_running(state: State) -> &'static str {
    match state {
        State::Stopped => "is switched off",
        State::Restarting => "is being restarted after a crash; try again in a moment",
        State::Failed => "crashed too often and was switched off",
        State::Running => "is not running",
    }
}

fn shared_bucket(bucket: Bucket) -> SharedBucket {
    match bucket {
        Bucket::Read => SharedBucket::StorageRead,
        Bucket::Write => SharedBucket::StorageWrite,
        Bucket::Delete => SharedBucket::StorageDelete,
    }
}

impl ExternalTool {
    fn uses(&self, bucket: Bucket) -> bool {
        self.spec.access.iter().any(|access| access.bucket == bucket)
    }

    /// What the user is asked about for one access, or `None` when the call has nothing there to ask about
    fn check_access(&self, access: &Access, user_id: i64, data: &Value, scope: &ResolvedScope) -> Option<ToolPermission> {
        let bucket = shared_bucket(access.bucket);
        let granted = scope.shared.get(&bucket);
        if let Some(folder) = &access.folder {
            let folder = folder.replace("{data_dir}", &self.data_dir.to_string_lossy()).replace("{user_id}", &user_id.to_string());
            return Some(check_directory_scope(&folder, bucket, granted));
        }
        let arg = access.path_arg.as_deref()?;
        match data.get(arg) {
            None | Some(Value::Null) => None,
            Some(Value::String(path)) => {
                // A folder is what is asked about when the path is one; for a file it is the folder the file is in
                Some(if normalize(Path::new(path)).is_dir() { check_directory_scope(path, bucket, granted) } else { check_file_scope(path, bucket, granted) })
            }
            Some(_) => Some(ToolPermission::Denied { reason: format!("'{arg}' must be a path, as text"), escalation: None }),
        }
    }
}

#[async_trait]
impl Tool for ExternalTool {
    fn function_name(&self) -> &str {
        &self.spec.name
    }

    fn description(&self) -> &str {
        &self.spec.description
    }

    fn required_properties(&self) -> Vec<PropertyInfo> {
        self.spec.parameters.iter().map(|p| p.property_info()).collect()
    }

    fn shared_buckets(&self) -> &'static [SharedBucket] {
        use SharedBucket::{StorageDelete as D, StorageRead as R, StorageWrite as W};
        match (self.uses(Bucket::Read), self.uses(Bucket::Write), self.uses(Bucket::Delete)) {
            (false, false, false) => &[],
            (true, false, false) => &[R],
            (false, true, false) => &[W],
            (false, false, true) => &[D],
            (true, true, false) => &[R, W],
            (true, false, true) => &[R, D],
            (false, true, true) => &[W, D],
            (true, true, true) => &[R, W, D],
        }
    }

    /// The tool's own bucket holds the approval of `confirm`; it is kept next to the shared ones only when the tool asks
    fn uses_own_bucket(&self) -> bool {
        self.spec.confirm || self.spec.access.is_empty()
    }

    /// The folders in `access` are asked about one at a time, in the order the spec lists them, each the way a built-in tool's
    /// folder is (a grant for a folder covers every tool that uses it). Then, for a tool that asked for it (`confirm`), the
    /// user's approval before it first runs in a chat, which holds for that chat. Only the plugin knows what else a call does,
    /// so nothing finer is offered.
    fn is_dangerous_for(&self, user_id: i64, data: Value, scope: ResolvedScope) -> Result<ToolPermission, ToolSerializationError> {
        for access in &self.spec.access {
            if let Some(permission @ ToolPermission::Denied { .. }) = self.check_access(access, user_id, &data, &scope) {
                return Ok(permission);
            }
        }
        self.is_dangerous(data, scope)
    }

    fn is_dangerous(&self, _data: Value, scope: ResolvedScope) -> Result<ToolPermission, ToolSerializationError> {
        let approved = scope.own.as_ref().and_then(|own| own.get("approved")).and_then(Value::as_bool) == Some(true);
        if !self.spec.confirm || approved {
            return Ok(ToolPermission::Allowed);
        }
        Ok(ToolPermission::Denied {
            reason: format!("{} (a tool of the external plugin {}) requires approval", self.spec.name, self.plugin),
            escalation: Some(ScopeGrant {
                scope: ResolvedScope { own: Some(json!({"approved": true})), shared: HashMap::new() },
                ui_message: format!("Allow the external plugin {} to run its tool '{}' for the rest of this chat?", self.plugin, self.spec.name),
            }),
        })
    }

    async fn call_untyped(&self, data: Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        let params = json!({
            "tool": self.spec.name,
            "args": data,
            "ctx": {"user_id": ctx.user_id, "chat_id": ctx.chat_id, "model": ctx.model, "provider": ctx.provider},
        });
        let timeout = self.spec.timeout_s.map(Duration::from_secs).unwrap_or(DEFAULT_CALL_TIMEOUT);
        self.supervisor.call("call_tool", params, timeout).await.map_err(|e| {
            ToolError::FailedUnknown(match e {
                CallError::Rpc(e) => e.message,
                CallError::Timeout => format!("the plugin {} did not answer within {} s", self.plugin, timeout.as_secs()),
                CallError::Closed => format!("the plugin {} {}", self.plugin, not_running(self.supervisor.state())),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_path_stays_inside_its_folder() {
        assert_eq!(staged_path("a.md"), Some(PathBuf::from("a.md")));
        assert_eq!(staged_path("skill/docs/a.md"), Some(PathBuf::from("skill/docs/a.md")));
        assert_eq!(staged_path("./skill//a.md"), Some(PathBuf::from("skill/a.md")));
        assert_eq!(staged_path("skill\\a.md"), Some(PathBuf::from("skill/a.md")));
        assert_eq!(staged_path("/etc/passwd"), Some(PathBuf::from("etc/passwd")), "a leading slash is dropped, the path stays inside");
        for bad in ["", "../a", "a/../../b", "a/.."] {
            assert_eq!(staged_path(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn files_are_staged_under_their_paths_and_a_repeated_path_keeps_both() {
        let dir = std::env::temp_dir().join(format!("tulpa-stage-{}", std::process::id()));
        let files = vec![
            TabFile { path: "s/a.md".into(), bytes: b"one".to_vec() },
            TabFile { path: "s/a.md".into(), bytes: b"two".to_vec() },
        ];
        let staged = stage(&dir, files).await.unwrap();
        let first = staged[0]["file"].as_str().unwrap();
        let second = staged[1]["file"].as_str().unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first).unwrap(), b"one");
        assert_eq!(std::fs::read(second).unwrap(), b"two");
        assert!(stage(&dir, vec![TabFile { path: "../x".into(), bytes: vec![] }]).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
