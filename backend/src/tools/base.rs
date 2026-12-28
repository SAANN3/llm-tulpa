use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use utoipa::ToSchema;

use crate::services::chat_store::ChatStore;
use crate::services::event_bus::EventBus;
use crate::services::file_store::FileStore;
use crate::services::job_store::JobStore;
use crate::services::llm::LlmProviders;
use crate::services::stt::SttService;
use super::subagent::SubagentHandle;


/// Anything that can be exposed to the model as a callable tool. One impl per tool.
/// The model never sees this trait directly — its methods feed into the JSON tool
/// schema Ollama expects (name/description/parameters), and `call_untyped` is what
/// actually runs once the model asks for this tool by name.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Ollama's tool schema has a `type` field alongside `function`. In practice every
    /// tool we've seen (and every one Ollama's docs show) is `"function"` — there's no
    /// other documented variant — so this defaults to `Function` and only exists to
    /// mirror the upstream schema rather than to be meaningfully overridden.
    fn tool_type(&self) -> ToolType {
        ToolType::Function
    }

    /// The identifier the model uses to call this tool and that we use to route an
    /// incoming tool call back to this impl. Not a human-facing label — think
    /// `"get_temperature"`, not `"Temperature Tool"`.
    fn function_name(&self) -> &str;

    /// Explains what the tool does and, implicitly, when the model should call it.
    /// This is documentation for the model, not for humans reading the source — the
    /// model decides whether/when to call the tool based on this text, so vague or
    /// missing detail here directly causes missed or wrong tool calls.
    fn description(&self) -> &str;

    /// The parameters this tool needs, in the shape Ollama's tool schema expects
    /// (name + type + description per parameter). Drives both what schema we advertise
    /// to the model and what `call_untyped` expects to find in `data`.
    fn required_properties(&self) -> Vec<PropertyInfo>;

    /// Just the names of the properties actually marked `required`, for call sites that
    /// only need to check presence/validate keys without caring about types or
    /// descriptions. `required_properties()` still returns every property (required or
    /// not) — the model needs to see optional ones too, just not listed as mandatory.
    fn required_param_names(&self) -> Vec<String> {
        self.required_properties()
            .iter()
            .filter(|p| p.required)
            .map(|p| p.name.clone())
            .collect()
    }

    /// Decides whether this specific call is allowed to run. `data` is the raw call
    /// arguments the model produced (same shape `call_untyped` gets), so a tool can
    /// judge danger from the actual values (e.g. which path, which command) rather than
    /// treating every call as uniformly dangerous. `scope` is whatever this tool
    /// previously got granted for the current chat (via `PermissionStore`), if
    /// anything — opaque to everything except this impl, which is the only thing that
    /// knows how to interpret its own `ScopeGrant::scope`. Defaults to always-`Allowed`
    /// since most tools (like a lookup) are safe to run unattended.
    ///
    /// The `Err` case exists purely for "I can't even read `data` well enough to judge
    /// it" (malformed/unexpected shape) — see `ToolSerializationError`'s doc comment
    /// for why that's a separate, single-purpose type rather than something an impl
    /// could be tempted to reach for to express a permission decision. A call this
    /// tool has actually understood and refuses is always `Ok(ToolPermission::Denied
    /// { .. })`, never an `Err`.
    fn is_dangerous(&self, data: Value, scope: ResolvedScope) -> Result<ToolPermission, ToolSerializationError> {
        let _ = (data, scope);
        Ok(ToolPermission::Allowed)
    }

    /// `is_dangerous` for a tool whose answer depends on whose chat the call is in (a plugin that keeps a folder per user
    /// asks about that user's folder). `user_id` is the chat's owner. What the agent calls; a tool that does not care about
    /// the user leaves it alone and its `is_dangerous` is used.
    fn is_dangerous_for(&self, user_id: i64, data: Value, scope: ResolvedScope) -> Result<ToolPermission, ToolSerializationError> {
        let _ = user_id;
        self.is_dangerous(data, scope)
    }

    /// Runs the tool. Takes the raw JSON arguments object the model produced (matched
    /// against `required_properties`) rather than a typed struct, since the trait can't
    /// know each impl's argument shape — each impl deserializes `data` into its own
    /// typed args internally. Returns raw JSON back for the same reason: results vary
    /// per tool (a string, a number, a nested object), and the caller re-serializes
    /// whatever comes back into the `tool` message sent back to the model. `ctx` gives
    /// a tool access to the same backing services route handlers use (see
    /// `ToolContext`) for anything beyond its own arguments — most tools ignore it.
    async fn call_untyped(&self, data: Value, ctx: &ToolContext) -> Result<Value, ToolError>;

    /// Shared, cross-tool permission buckets this tool's scope draws from, in addition
    /// to (or instead of) its own name-keyed bucket. Empty by default — most tools just
    /// use their own bucket, unshared, exactly as `is_dangerous` always has. A tool
    /// listing one or more here gets checked/granted against those buckets instead (see
    /// `uses_own_bucket`), so e.g. every `storage.*` read tool can share one folder
    /// grant instead of each needing its own separate approval for the same folder.
    fn shared_buckets(&self) -> &'static [SharedBucket] {
        &[]
    }

    /// Whether this tool also has its own private, name-keyed bucket for facts no
    /// shared bucket covers (e.g. `web.download_file`'s allowed hosts, alongside the
    /// folder it shares with `storage.write_file`). Defaults to `true` exactly when
    /// `shared_buckets()` is empty — a tool declaring no shared bucket obviously still
    /// needs somewhere to store its scope.
    fn uses_own_bucket(&self) -> bool {
        self.shared_buckets().is_empty()
    }
}

/// Services (and per-call facts) a tool's `call_untyped` may reach for beyond its own
/// call arguments — the same backing services route handlers reach through
/// `AppState`, but scoped down to just what a tool should plausibly touch.
/// Deliberately not `AppState` itself: `AppState` also holds `Agent` (a tool reaching
/// back into the agent's own turn loop would be reentrant) and things no tool has a
/// reason to touch (`PluginRegistry`, `UserCacheService`) — this grows a field only
/// when some tool actually needs it. `Agent` holds one long-lived instance of this
/// (its `chat_id` unused/meaningless there) and hands `copy_with_chat_id` a real one
/// for each call, rather than rebuilding the whole struct field-by-field at every call
/// site — see that method.
#[derive(Clone)]
pub struct ToolContext {
    /// NOT the default way for a tool to write a file — `storage.write_file` (plain
    /// `tokio::fs`, no DB row) stays the normal path for a tool creating/editing a file
    /// at a path the model chose, and should keep doing that. Reach for this instead
    /// only when a file specifically needs the identity `FileStore` provides — a DB
    /// row with its own id, distinct from its on-disk path, e.g. something meant to be
    /// fetched back later through `GET /files`/`GET /files/download`. Most tools will
    /// never touch this field.
    pub file_store: Arc<FileStore>,
    /// For a tool that itself needs to ask the model server something — e.g. `llm.read_image`
    /// asking whether the chat's model takes images. Not reentrant the way holding the full `Agent`/`ToolService` would be:
    /// a provider only ever talks to its own model server, it doesn't know about tools
    /// or turns at all, so a tool calling through this can't loop back into anything.
    pub providers: LlmProviders,
    /// Background jobs — what the `os.*_job` tools start, read and stop. Every job is
    /// tied to the chat that started it, so a tool reaching for this always pairs it
    /// with `chat_id` below rather than taking one as a model-facing argument.
    pub job_store: Arc<JobStore>,
    /// The chat's own history — what the `chat.*` tools read. Like `job_store` it's
    /// paired with `chat_id` below rather than taking a chat id as a model-facing
    /// argument: a tool only ever reads the chat it's happening in.
    pub chat_store: Arc<ChatStore>,
    /// For a tool that needs to tell connected frontends something outside the request
    /// it's answering — publish a `ServerEvent` here, see `services::event_bus`. No tool
    /// does yet; it's wired now so the first one that needs to is only a variant away.
    #[allow(dead_code)]
    pub events: Arc<EventBus>,
    /// The speech-to-text service — the `stt.*` tools transcribe audio through it.
    pub stt: Arc<SttService>,
    /// The chat this call is happening within — every `FileStore` row needs one, so
    /// anything that calls `file_store.*` reaches for this rather than taking a
    /// `chat_id` as one of its own model-facing arguments (the model has no reason to
    /// know or repeat back which chat it's already in).
    pub chat_id: i64,
    /// The user who owns this chat — files a tool creates belong to them.
    pub user_id: i64,
    /// The model this chat is bound to — what a tool that makes its own model call
    /// or asks about the model (`llm.read_image`) should use.
    pub model: String,
    /// The provider `model` belongs to — which of `providers` a tool's own model call goes to.
    pub provider: String,
    /// How a tool starts a sub-agent. Not `Agent` itself, which would make `ToolContext` reentrant
    /// in exactly the way the struct's own doc comment rules out — see `SubagentHandle`.
    pub subagents: Arc<SubagentHandle>,
    /// The user's memory across chats. `None` for an agent that has none (a messaging plugin's).
    pub memory: Option<Arc<crate::services::memory_store::MemoryStore>>,
    pub settings: Arc<crate::services::settings_store::SettingsStore>,
}

impl ToolContext {
    /// A copy of this context for one specific chat — every service field carried over
    /// as-is (cloning an `Arc` is just a refcount bump), only `chat_id` actually
    /// changes. Centralizes the "copy every field, override this one" logic here
    /// rather than in whatever calls it, so a new service field added to `ToolContext`
    /// later needs updating in exactly one place, not at every call site that builds a
    /// per-call context.
    pub fn copy_with_chat_id(&self, chat_id: i64, user_id: i64, provider: String, model: String) -> Self {
        Self { chat_id, user_id, provider, model, ..self.clone() }
    }
}

/// The key of a tool's JSON result under which it hands over pictures for the model to look at: an
/// array of base64-encoded images (no data-URL prefix). The agent takes them out of the result before
/// it is stored, so the text the model reads never carries the base64, and keeps them on the result's
/// message; the history sends them as a user message right after the tool results (a tool message
/// can't carry an image to the model server).
pub const ATTACHED_IMAGES_KEY: &str = "attached_images";

/// One of the shared, cross-tool permission buckets a tool can draw its scope from —
/// see `Tool::shared_buckets`. Variants are fully independent levels: granting
/// `StorageWrite` does NOT imply `StorageRead` (deliberate — least-privilege over
/// convenience). A tool needing more than one declares every bucket it needs; nothing
/// here infers one from another.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SharedBucket {
    StorageRead,
    StorageWrite,
    StorageDelete,
    /// Which shell commands (by leading word) have been approved to run — shared by
    /// every tool that runs a command line (`os.execute_command`, `os.start_job`), so
    /// approving `python` once covers `python ...` whichever of them runs it.
    ShellCommands,
}

impl SharedBucket {
    /// The literal `tool_permissions.tool_name` value this bucket is actually
    /// stored/looked-up under. `GLOBAL.`-prefixed and upper-cased so it can never
    /// collide with a real tool's `function_name()` — every real tool name is a
    /// lowercase `domain.snake_case` string, never this shape. Purely a backend/DB
    /// implementation detail: the frontend only ever sees and sends real tool names,
    /// never one of these.
    pub fn db_key(self) -> &'static str {
        match self {
            SharedBucket::StorageRead => "GLOBAL.STORAGE_READ",
            SharedBucket::StorageWrite => "GLOBAL.STORAGE_WRITE",
            SharedBucket::StorageDelete => "GLOBAL.STORAGE_DELETE",
            SharedBucket::ShellCommands => "GLOBAL.SHELL_COMMANDS",
        }
    }

    /// The JSON key this bucket's grant is stored under within its own row (a map of
    /// what's been granted — folders for the storage buckets, see
    /// `tools::storage::check_scope`; command words for `ShellCommands`). Named once here, on the
    /// enum itself, so every storage-domain bucket sharing this shape (they all do
    /// today) stays in sync automatically, and a future rename touches only this match.
    pub fn json_key(self) -> &'static str {
        match self {
            SharedBucket::StorageRead | SharedBucket::StorageWrite | SharedBucket::StorageDelete => "folders",
            SharedBucket::ShellCommands => "approved_commands",
        }
    }
}

/// A tool's resolved permission scope for one call — its own private bucket (if it has
/// one) plus each shared bucket it declared, kept separate so e.g. read-granted folders
/// are never confused with write-granted ones even though both use the same JSON key
/// (`SharedBucket::json_key`) internally. Passed into `Tool::is_dangerous` in place of a
/// single flat value; built by `Agent::stored_scope`/`Agent::split_scope`.
#[derive(Default, Clone)]
pub struct ResolvedScope {
    pub own: Option<Value>,
    pub shared: HashMap<SharedBucket, Value>,
}

/// Mirrors the `type` field of Ollama's tool schema. See `Tool::tool_type`.
pub enum ToolType {
    Function,
}

impl fmt::Display for ToolType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolType::Function => write!(f, "function"),
        }
    }
}

/// One parameter in a tool's schema — name, JSON type, and a description the model
/// reads to decide what value to fill in. Also doubles as a plugin settings field's
/// schema (see `plugins::base::PluginBuilder::settings_schema`) — same shape, same
/// derive, reused rather than duplicated for the frontend's settings-form renderer.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct PropertyInfo {
    pub name: String,
    #[serde(flatten)]
    pub property_type: PropertyType,
    pub description: String,
    /// Whether the model must supply this argument. `#[derive(ToolParams)]` sets this
    /// from the field's own type — `false` for `Option<T>`, `true` otherwise — so a
    /// tool's args struct is the one place this is decided.
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
pub struct EnumOption {
    pub value: String,
    pub label: String,
}

impl EnumOption {
    pub fn check(options: &[Self], default: Option<&str>) -> Result<(), String> {
        let mut values = std::collections::HashSet::new();
        if options.is_empty() || options.iter().any(|o| {
            o.label.trim().is_empty() || o.value.trim().is_empty() || !values.insert(o.value.as_str())
        }) {
            return Err("enum needs nonempty labels and unique, nonempty values".into());
        }
        if default.is_some_and(|value| !values.contains(value)) {
            return Err("enum default is not an available value".into());
        }
        Ok(())
    }

    pub fn accepts(options: &[Self], value: &str) -> bool {
        options.iter().any(|option| option.value == value)
    }
}

/// Parameter types; containers own their contents so unrelated types cannot carry array or object fields.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(tag = "property_type", rename_all = "lowercase")]
pub enum PropertyType {
    Enum {
        options: Vec<EnumOption>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    String,
    Number,
    Integer,
    Boolean,
    Array {
        #[serde(serialize_with = "serialize_item_type", deserialize_with = "deserialize_item_type")]
        #[schema(schema_with = item_type_schema)]
        items: Box<PropertyType>,
    },
    Object {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[schema(no_recursion)]
        properties: Vec<PropertyInfo>,
    },
}

impl PropertyType {
    pub fn check_options(&self) -> Result<(), String> {
        match self {
            Self::Enum { options, default } => EnumOption::check(options, default.as_deref()),
            Self::Array { items } => items.check_options(),
            Self::Object { properties } => properties.iter().try_for_each(|p| p.property_type.check_options()),
            _ => Ok(()),
        }
    }

    // Only constrain choices here. Existing tools deserialize their other arguments themselves.
    pub fn check_choice(&self, value: &Value) -> Result<(), String> {
        match self {
            Self::Enum { options, .. } if !value.as_str().is_some_and(|s| EnumOption::accepts(options, s)) =>
                Err("choose an available value".into()),
            Self::Array { items } => {
                for (i, item) in value.as_array().into_iter().flatten().enumerate() {
                    items.check_choice(item).map_err(|e| format!("[{i}]: {e}"))?;
                }
                Ok(())
            }
            Self::Object { properties } => PropertyInfo::check_choices(properties, value),
            _ => Ok(()),
        }
    }
}

impl PropertyInfo {
    pub fn check_choices(properties: &[Self], data: &Value) -> Result<(), String> {
        for property in properties {
            if let Some(value) = data.get(&property.name) {
                property.property_type.check_choice(value).map_err(|e| format!("{}: {e}", property.name))?;
            }
        }
        Ok(())
    }
}

fn deserialize_item_type<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<PropertyType>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Item {
        Name(String),
        Schema(PropertyType),
    }
    let kind = match Item::deserialize(deserializer)? {
        Item::Schema(kind) => kind,
        Item::Name(name) => match name.as_str() {
            "string" => PropertyType::String,
            "number" => PropertyType::Number,
            "integer" => PropertyType::Integer,
            "boolean" => PropertyType::Boolean,
            _ => return Err(serde::de::Error::custom("array item type must be a primitive name or a type object")),
        },
    };
    Ok(Box::new(kind))
}

fn item_type_schema() -> utoipa::openapi::Schema {
    use utoipa::openapi::{Ref, schema::{ObjectBuilder, OneOfBuilder, Type}};
    OneOfBuilder::new()
        .item(ObjectBuilder::new().schema_type(Type::String).enum_values(Some(["string", "number", "integer", "boolean"])))
        .item(Ref::from_schema_name("PropertyType"))
        .build().into()
}

// Existing settings clients read primitive array items as strings.
fn serialize_item_type<S: Serializer>(kind: &PropertyType, serializer: S) -> Result<S::Ok, S::Error> {
    match kind {
        PropertyType::Enum { .. } | PropertyType::Array { .. } | PropertyType::Object { .. } => kind.serialize(serializer),
        _ => serializer.serialize_str(&kind.to_string()),
    }
}

impl fmt::Display for PropertyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            PropertyType::String | PropertyType::Enum { .. } => "string",
            PropertyType::Number => "number",
            PropertyType::Integer => "integer",
            PropertyType::Boolean => "boolean",
            PropertyType::Array { .. } => "array",
            PropertyType::Object { .. } => "object",
        };
        write!(f, "{s}")
    }
}

/// Why a tool call failed. `Deserialization` covers the model producing arguments that
/// don't match what `call_untyped` expected (wrong type, missing field); `FailedUnknown`
/// is a catch-all for tool-specific failures until impls need more specific variants.
/// The `Display` output here is what ends up in the `tool` message sent back to the
/// model, so the model can see *that* its call failed, not just get silence.
pub enum ToolError {
    Deserialization(serde_json::Error),
    FailedUnknown(String),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::Deserialization(e) => write!(f, "Failed to run tool, err = {e}"),
            ToolError::FailedUnknown(reason) => write!(f, "Failed to run tool, err = {reason}"),
        }
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(e: serde_json::Error) -> Self {
        ToolError::Deserialization(e)
    }
}

/// The result of `Tool::is_dangerous` — whether a specific call is allowed to run
/// given whatever scope has already been granted.
pub enum ToolPermission {
    /// Args fall inside an existing grant. Run it.
    Allowed,
    /// Needs approval. `escalation` is present when there's a broader grant worth
    /// offering ("allow all reads under ~/folder"), absent when the action should only
    /// ever be approved one call at a time.
    Denied {
        reason: String,
        escalation: Option<ScopeGrant>,
    },
}

/// A scope a tool is offering to have granted, plus what to tell the user about it.
/// `scope` is the same `ResolvedScope` shape `is_dangerous` reads its current scope
/// from — own facts kept apart from each shared bucket's, by construction, rather than
/// flattened into one JSON object a reader would have to guess back apart. That's what
/// makes a tool needing two buckets that happen to store their grant under the same
/// `SharedBucket::json_key()` (none do today) structurally collision-proof: each bucket
/// gets its own map entry, never a shared top-level key two buckets could stomp on.
pub struct ScopeGrant {
    pub scope: ResolvedScope,
    /// What granting this actually permits. English for now.
    pub ui_message: String,
}

/// The only way `Tool::is_dangerous` can fail: it couldn't understand `data`/`scope`
/// well enough to make a call at all (malformed shape, wrong types). Deliberately a
/// single-variant wrapper around a deserialization error and nothing else — if an
/// impl is ever tempted to construct one of these to express "this call isn't
/// permitted," that's the wrong tool for the job; `Ok(ToolPermission::Denied { .. })`
/// is how a call that was understood but refused gets expressed. Keeping this type
/// incapable of carrying anything but a real `serde_json::Error` is what makes that
/// misuse awkward to write by accident.
pub struct ToolSerializationError(pub serde_json::Error);

impl fmt::Display for ToolSerializationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "couldn't read tool call data: {}", self.0)
    }
}

impl From<serde_json::Error> for ToolSerializationError {
    fn from(e: serde_json::Error) -> Self {
        ToolSerializationError(e)
    }
}

/// Implemented by `#[derive(ToolParams)]` (see the `tool_derive` crate) on a tool's args
/// struct — generates `tool_properties()` from each field's type and `#[tool(description
/// = "...")]` attribute, so `Tool::required_properties` can delegate to
/// `<Args>::tool_properties()` instead of a hand-written `Vec<PropertyInfo>` literal.
pub trait ToolParams {
    fn tool_properties() -> Vec<PropertyInfo>;
}
