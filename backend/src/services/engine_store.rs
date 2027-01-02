//! Owner-configured inference engine presets stored in Postgres.
//!
//! Built-in `llama.cpp` is represented by `launch_profiles.engine_id IS NULL` so existing profiles
//! and the built-in `llama-server` updater keep working without a synthetic DB row. Rows in
//! `engines` represent custom local processes (`managed_process`) or already-running
//! OpenAI-compatible HTTP servers (`external_url`) that `LlamaRuntime` can swap in and out
//! automatically when a chat or the Models page activates a bound profile.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use axum::http::StatusCode;
use chrono::Utc;
use sea_orm::entity::prelude::*;
use sea_orm::{ActiveValue::Set, Condition, QueryOrder};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::services::error::ErrorService;
use crate::services::llm::{EngineSpec, ThinkingCapability};

mod entity {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "engines")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub name: String,
        pub kind: String,
        pub command: Json,
        pub working_dir: String,
        pub env: Json,
        pub base_url: String,
        pub health_path: String,
        pub startup_timeout_secs: i32,
        pub stop_grace_secs: i32,
        pub model_name: String,
        pub context_length: Option<i32>,
        pub supports_vision: bool,
        pub supports_thinking: String,
        pub notes: String,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    /// A local server process spawned and stopped by Tulpa in its own process group.
    ManagedProcess,
    /// An already-running OpenAI-compatible HTTP server; Tulpa never spawns or kills it.
    ExternalUrl,
}

impl EngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ManagedProcess => "managed_process",
            Self::ExternalUrl => "external_url",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ErrorService> {
        match raw.trim() {
            "managed_process" => Ok(Self::ManagedProcess),
            "external_url" => Ok(Self::ExternalUrl),
            other => Err(ErrorService::new(
                StatusCode::BAD_REQUEST,
                format!("unknown engine kind '{other}' (expected managed_process or external_url)"),
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EngineThinking {
    #[default]
    Auto,
    None,
    Toggle,
    Levels,
}

impl EngineThinking {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Toggle => "toggle",
            Self::Levels => "levels",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ErrorService> {
        match raw.trim() {
            "" | "auto" => Ok(Self::Auto),
            "none" => Ok(Self::None),
            "toggle" => Ok(Self::Toggle),
            "levels" => Ok(Self::Levels),
            other => Err(ErrorService::new(
                StatusCode::BAD_REQUEST,
                format!("unknown supports_thinking '{other}' (expected auto, none, toggle, or levels)"),
            )),
        }
    }

    pub fn capability(self) -> Option<ThinkingCapability> {
        match self {
            Self::Auto => None,
            Self::None => Some(ThinkingCapability::Unsupported),
            Self::Toggle => Some(ThinkingCapability::OnOff),
            Self::Levels => Some(ThinkingCapability::Graduated {
                modes: vec!["low".into(), "medium".into(), "high".into()],
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Engine {
    pub id: i64,
    pub name: String,
    pub kind: EngineKind,
    pub command: Vec<String>,
    pub working_dir: String,
    pub env: BTreeMap<String, String>,
    pub base_url: String,
    pub health_path: String,
    pub startup_timeout_secs: i32,
    pub stop_grace_secs: i32,
    pub model_name: String,
    pub context_length: Option<i32>,
    pub supports_vision: bool,
    pub supports_thinking: EngineThinking,
    pub notes: String,
}

impl Engine {
    pub fn to_spec(&self) -> EngineSpec {
        let context_length = self.context_length.and_then(|n| u64::try_from(n).ok());
        match self.kind {
            EngineKind::ManagedProcess => EngineSpec::ManagedProcess {
                engine_id: self.id,
                engine_name: self.name.clone(),
                command: self.command.clone(),
                working_dir: PathBuf::from(&self.working_dir),
                env: self.env.clone(),
                base_url: self.base_url.clone(),
                health_path: self.health_path.clone(),
                startup_timeout_secs: self.startup_timeout_secs.max(5) as u64,
                stop_grace_secs: self.stop_grace_secs.max(1) as u64,
                model_name: self.model_name.clone(),
                context_length,
                supports_vision: self.supports_vision,
            },
            EngineKind::ExternalUrl => EngineSpec::ExternalUrl {
                engine_id: self.id,
                engine_name: self.name.clone(),
                base_url: self.base_url.clone(),
                health_path: self.health_path.clone(),
                model_name: self.model_name.clone(),
                context_length,
                supports_vision: self.supports_vision,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct EngineInput {
    pub name: String,
    pub kind: EngineKind,
    pub command: Vec<String>,
    pub working_dir: String,
    pub env: BTreeMap<String, String>,
    pub base_url: String,
    pub health_path: String,
    pub startup_timeout_secs: i32,
    pub stop_grace_secs: i32,
    pub model_name: String,
    pub context_length: Option<i32>,
    pub supports_vision: bool,
    pub supports_thinking: EngineThinking,
    pub notes: String,
}

impl Default for EngineInput {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: EngineKind::ManagedProcess,
            command: Vec::new(),
            working_dir: String::new(),
            env: BTreeMap::new(),
            base_url: "http://127.0.0.1:8085".into(),
            health_path: "/health".into(),
            startup_timeout_secs: 180,
            stop_grace_secs: 15,
            model_name: String::new(),
            context_length: None,
            supports_vision: false,
            supports_thinking: EngineThinking::Auto,
            notes: String::new(),
        }
    }
}

impl From<Engine> for EngineInput {
    fn from(e: Engine) -> Self {
        Self {
            name: e.name,
            kind: e.kind,
            command: e.command,
            working_dir: e.working_dir,
            env: e.env,
            base_url: e.base_url,
            health_path: e.health_path,
            startup_timeout_secs: e.startup_timeout_secs,
            stop_grace_secs: e.stop_grace_secs,
            model_name: e.model_name,
            context_length: e.context_length,
            supports_vision: e.supports_vision,
            supports_thinking: e.supports_thinking,
            notes: e.notes,
        }
    }
}

fn from_row(row: entity::Model) -> Engine {
    let command: Vec<String> = serde_json::from_value(row.command).unwrap_or_default();
    let env: BTreeMap<String, String> = serde_json::from_value(row.env).unwrap_or_default();
    Engine {
        id: row.id,
        name: row.name,
        kind: EngineKind::parse(&row.kind).unwrap_or(EngineKind::ExternalUrl),
        command,
        working_dir: row.working_dir,
        env,
        base_url: row.base_url,
        health_path: row.health_path,
        startup_timeout_secs: row.startup_timeout_secs,
        stop_grace_secs: row.stop_grace_secs,
        model_name: row.model_name,
        context_length: row.context_length,
        supports_vision: row.supports_vision,
        supports_thinking: EngineThinking::parse(&row.supports_thinking).unwrap_or(EngineThinking::Auto),
        notes: row.notes,
    }
}

fn validate(mut input: EngineInput) -> Result<EngineInput, ErrorService> {
    let bad = |msg: String| ErrorService::new(StatusCode::BAD_REQUEST, msg);

    input.name = input.name.trim().to_string();
    if input.name.is_empty() || input.name.len() > 100 {
        return Err(bad("engine name must be between 1 and 100 characters".into()));
    }
    if input.name.eq_ignore_ascii_case("built-in llama.cpp") || input.name.eq_ignore_ascii_case("builtin llama.cpp") {
        return Err(bad("this name is reserved for the built-in llama.cpp runtime".into()));
    }

    input.base_url = input.base_url.trim().trim_end_matches('/').to_string();
    if !(input.base_url.starts_with("http://") || input.base_url.starts_with("https://")) {
        return Err(bad("base_url must start with http:// or https://".into()));
    }
    let parsed = reqwest::Url::parse(&input.base_url).map_err(|_| bad("base_url is not a valid URL".into()))?;
    if parsed.host_str().is_none() {
        return Err(bad("base_url must include a host".into()));
    }

    input.health_path = input.health_path.trim().to_string();
    if input.health_path.is_empty() {
        input.health_path = "/health".into();
    }
    if !input.health_path.starts_with('/') || input.health_path.len() > 256 {
        return Err(bad("health_path must start with '/' and be at most 256 characters".into()));
    }

    if !(5..=1800).contains(&input.startup_timeout_secs) {
        return Err(bad("startup_timeout_secs must be between 5 and 1800".into()));
    }
    if !(1..=120).contains(&input.stop_grace_secs) {
        return Err(bad("stop_grace_secs must be between 1 and 120".into()));
    }

    if let Some(ctx) = input.context_length {
        if !(512..=4_194_304).contains(&ctx) {
            return Err(bad("context_length must be between 512 and 4194304".into()));
        }
    }

    input.model_name = input.model_name.trim().to_string();
    input.working_dir = input.working_dir.trim().to_string();
    input.notes = input.notes.trim().to_string();

    match input.kind {
        EngineKind::ManagedProcess => {
            if input.command.is_empty() || input.command[0].trim().is_empty() {
                return Err(bad("managed_process engines require a non-empty command (argv array)".into()));
            }
            if input.command.iter().any(|arg| arg.contains('\0')) {
                return Err(bad("command arguments cannot contain NUL bytes".into()));
            }
            for (k, v) in &input.env {
                if k.trim().is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                    return Err(bad(format!("invalid environment variable name or value for '{k}'")));
                }
            }
        }
        EngineKind::ExternalUrl => {
            input.command.clear();
            input.working_dir.clear();
            input.env.clear();
        }
    }

    Ok(input)
}

pub struct EngineStore {
    db: DatabaseConnection,
}

impl EngineStore {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    pub async fn list(&self) -> Result<Vec<Engine>, ErrorService> {
        let rows = entity::Entity::find()
            .order_by_asc(entity::Column::Id)
            .all(&self.db)
            .await
            .map_err(|e| db_err("list engines", e))?;
        Ok(rows.into_iter().map(from_row).collect())
    }

    pub async fn get(&self, id: i64) -> Result<Engine, ErrorService> {
        entity::Entity::find_by_id(id)
            .one(&self.db)
            .await
            .map_err(|e| db_err("get engine", e))?
            .map(from_row)
            .ok_or_else(|| ErrorService::new(StatusCode::NOT_FOUND, "no such engine"))
    }

    pub async fn get_many(&self, ids: &[i64]) -> Result<HashMap<i64, Engine>, ErrorService> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = entity::Entity::find()
            .filter(Condition::all().add(entity::Column::Id.is_in(ids.iter().copied())))
            .all(&self.db)
            .await
            .map_err(|e| db_err("get engines", e))?;
        Ok(rows.into_iter().map(|r| (r.id, from_row(r))).collect())
    }

    pub async fn create(&self, input: EngineInput) -> Result<Engine, ErrorService> {
        let input = validate(input)?;
        let now = Utc::now();
        let active = entity::ActiveModel {
            name: Set(input.name),
            kind: Set(input.kind.as_str().into()),
            command: Set(serde_json::to_value(&input.command).unwrap_or_default()),
            working_dir: Set(input.working_dir),
            env: Set(serde_json::to_value(&input.env).unwrap_or_default()),
            base_url: Set(input.base_url),
            health_path: Set(input.health_path),
            startup_timeout_secs: Set(input.startup_timeout_secs),
            stop_grace_secs: Set(input.stop_grace_secs),
            model_name: Set(input.model_name),
            context_length: Set(input.context_length),
            supports_vision: Set(input.supports_vision),
            supports_thinking: Set(input.supports_thinking.as_str().into()),
            notes: Set(input.notes),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        };
        let row = active.insert(&self.db).await.map_err(write_err)?;
        Ok(from_row(row))
    }

    pub async fn update(&self, id: i64, input: EngineInput) -> Result<Engine, ErrorService> {
        let input = validate(input)?;
        let existing = entity::Entity::find_by_id(id)
            .one(&self.db)
            .await
            .map_err(|e| db_err("get engine", e))?
            .ok_or_else(|| ErrorService::new(StatusCode::NOT_FOUND, "no such engine"))?;
        let mut active: entity::ActiveModel = existing.into();
        active.name = Set(input.name);
        active.kind = Set(input.kind.as_str().into());
        active.command = Set(serde_json::to_value(&input.command).unwrap_or_default());
        active.working_dir = Set(input.working_dir);
        active.env = Set(serde_json::to_value(&input.env).unwrap_or_default());
        active.base_url = Set(input.base_url);
        active.health_path = Set(input.health_path);
        active.startup_timeout_secs = Set(input.startup_timeout_secs);
        active.stop_grace_secs = Set(input.stop_grace_secs);
        active.model_name = Set(input.model_name);
        active.context_length = Set(input.context_length);
        active.supports_vision = Set(input.supports_vision);
        active.supports_thinking = Set(input.supports_thinking.as_str().into());
        active.notes = Set(input.notes);
        active.updated_at = Set(Utc::now());
        let row = active.update(&self.db).await.map_err(write_err)?;
        Ok(from_row(row))
    }

    pub async fn delete(&self, id: i64) -> Result<(), ErrorService> {
        let res = entity::Entity::delete_by_id(id)
            .exec(&self.db)
            .await
            .map_err(|e| db_err("delete engine", e))?;
        if res.rows_affected == 0 {
            return Err(ErrorService::new(StatusCode::NOT_FOUND, "no such engine"));
        }
        Ok(())
    }
}

fn write_err(err: DbErr) -> ErrorService {
    if is_unique_violation(&err) {
        return ErrorService::new(StatusCode::CONFLICT, "an engine with this name already exists");
    }
    db_err("write engine", err)
}

fn is_unique_violation(err: &DbErr) -> bool {
    matches!(err.sql_err(), Some(sea_orm::SqlErr::UniqueConstraintViolation(_)))
}

fn db_err(op: &str, err: DbErr) -> ErrorService {
    tracing::error!("engine_store {op} failed: {err}");
    ErrorService::internal("database query failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_managed_process_and_normalizes_urls() {
        let ok = validate(EngineInput {
            name: "  Qwen4 Strata  ".into(),
            kind: EngineKind::ManagedProcess,
            command: vec!["python3".into(), "-m".into(), "serve.server".into()],
            base_url: "http://127.0.0.1:8085/".into(),
            health_path: "".into(),
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("unexpected err: {:?}", e.message));
        assert_eq!(ok.name, "Qwen4 Strata");
        assert_eq!(ok.base_url, "http://127.0.0.1:8085");
        assert_eq!(ok.health_path, "/health");
    }

    #[test]
    fn rejects_empty_command_for_managed_process() {
        let err = validate(EngineInput {
            name: "Broken".into(),
            kind: EngineKind::ManagedProcess,
            command: vec![],
            base_url: "http://127.0.0.1:8085".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err.http_code, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn external_url_clears_process_fields_and_accepts_no_command() {
        let ok = validate(EngineInput {
            name: "Remote vLLM".into(),
            kind: EngineKind::ExternalUrl,
            command: vec!["should-be-cleared".into()],
            working_dir: "/tmp".into(),
            base_url: "https://llm.internal:8000/".into(),
            health_path: "/v1/models".into(),
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("unexpected err: {:?}", e.message));
        assert!(ok.command.is_empty());
        assert!(ok.working_dir.is_empty());
        assert_eq!(ok.base_url, "https://llm.internal:8000");
    }

    #[test]
    fn rejects_invalid_env_keys_and_reserved_names() {
        let mut env = BTreeMap::new();
        env.insert("BAD=KEY".into(), "1".into());
        assert!(validate(EngineInput {
            name: "Test".into(),
            kind: EngineKind::ManagedProcess,
            command: vec!["echo".into()],
            env,
            ..Default::default()
        })
        .is_err());

        assert!(validate(EngineInput {
            name: "Built-in llama.cpp".into(),
            kind: EngineKind::ExternalUrl,
            ..Default::default()
        })
        .is_err());
    }
}
