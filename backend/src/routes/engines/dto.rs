use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::services::engine_store::{Engine, EngineInput, EngineKind, EngineThinking};

/// A custom inference engine preset as the API returns it. Non-owner callers receive redacted
/// process fields (`command`, `working_dir`, `env`) so local command lines and secrets stay
/// owner-only while everyone can still see which engine backs a profile.
#[derive(Serialize, ToSchema)]
pub(crate) struct EngineOut {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) kind: EngineKind,
    pub(crate) command: Vec<String>,
    pub(crate) working_dir: String,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) base_url: String,
    pub(crate) health_path: String,
    pub(crate) startup_timeout_secs: i32,
    pub(crate) stop_grace_secs: i32,
    pub(crate) model_name: String,
    pub(crate) context_length: Option<i32>,
    pub(crate) supports_vision: bool,
    pub(crate) supports_thinking: EngineThinking,
    pub(crate) notes: String,
    /// Number of launch profiles currently bound to this engine
    pub(crate) profile_count: usize,
}

impl EngineOut {
    pub(crate) fn from_engine(engine: Engine, profile_count: usize, include_secrets: bool) -> Self {
        Self {
            id: engine.id,
            name: engine.name,
            kind: engine.kind,
            command: if include_secrets { engine.command } else { Vec::new() },
            working_dir: if include_secrets { engine.working_dir } else { String::new() },
            env: if include_secrets { engine.env } else { BTreeMap::new() },
            base_url: engine.base_url,
            health_path: engine.health_path,
            startup_timeout_secs: engine.startup_timeout_secs,
            stop_grace_secs: engine.stop_grace_secs,
            model_name: engine.model_name,
            context_length: engine.context_length,
            supports_vision: engine.supports_vision,
            supports_thinking: engine.supports_thinking,
            notes: engine.notes,
            profile_count,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct EngineIn {
    pub(crate) name: Option<String>,
    pub(crate) kind: Option<EngineKind>,
    pub(crate) command: Option<Vec<String>>,
    pub(crate) working_dir: Option<String>,
    pub(crate) env: Option<BTreeMap<String, String>>,
    pub(crate) base_url: Option<String>,
    pub(crate) health_path: Option<String>,
    pub(crate) startup_timeout_secs: Option<i32>,
    pub(crate) stop_grace_secs: Option<i32>,
    pub(crate) model_name: Option<String>,
    pub(crate) context_length: Option<i32>,
    pub(crate) supports_vision: Option<bool>,
    pub(crate) supports_thinking: Option<EngineThinking>,
    pub(crate) notes: Option<String>,
}

impl EngineIn {
    pub(crate) fn over(self, base: EngineInput) -> EngineInput {
        EngineInput {
            name: self.name.unwrap_or(base.name),
            kind: self.kind.unwrap_or(base.kind),
            command: self.command.unwrap_or(base.command),
            working_dir: self.working_dir.unwrap_or(base.working_dir),
            env: self.env.unwrap_or(base.env),
            base_url: self.base_url.unwrap_or(base.base_url),
            health_path: self.health_path.unwrap_or(base.health_path),
            startup_timeout_secs: self.startup_timeout_secs.unwrap_or(base.startup_timeout_secs),
            stop_grace_secs: self.stop_grace_secs.unwrap_or(base.stop_grace_secs),
            model_name: self.model_name.unwrap_or(base.model_name),
            context_length: self.context_length,
            supports_vision: self.supports_vision.unwrap_or(base.supports_vision),
            supports_thinking: self.supports_thinking.unwrap_or(base.supports_thinking),
            notes: self.notes.unwrap_or(base.notes),
        }
    }
}
