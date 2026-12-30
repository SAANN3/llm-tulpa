//! What a plugin may ask of the backend, besides logging: its database and the agent. One of these goes to the plugin's process
//! (`process.rs` answers the plugin's requests with it).

use std::sync::{Arc, Mutex};

use crate::commands::{CommandDefinition, CommandInput};
use crate::plugins::chat::PluginChats;
use crate::plugins::commands::PluginCommands;
use super::spec::ParamSpec;
use crate::plugins::events::{EventControl, PluginEventKind};
use crate::services::tools::ToolControl;
use crate::services::error::ErrorService;

use serde::Deserialize;
use serde_json::{Value, json};

use super::agent::PluginAgent;
use super::db::{PluginDb, Sql};
use super::rpc::{BAD_ARGS, INTERNAL, METHOD_NOT_FOUND, RpcError};

/// `None` for what the plugin did not ask for: a database needs `[database]` in the manifest. Everything is `None` for the one
/// start an install makes to see that the program runs.
#[derive(Default)]
pub struct HostServices {
    pub db: Option<Arc<PluginDb>>,
    pub agent: Option<Arc<PluginAgent>>,
    pub commands: Mutex<Option<PluginCommands>>,
    pub chats: Mutex<Option<PluginChats>>,
    /// Set when the plugin is built. The process does not exist yet, so this stays empty until then.
    pub tools: Mutex<Option<ToolControl>>,
    pub events: Mutex<Option<EventControl>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandSpec {
    name: String,
    description: String,
    #[serde(default)]
    parameters: Vec<ParamSpec>,
}

impl From<CommandSpec> for CommandDefinition {
    fn from(spec: CommandSpec) -> Self {
        Self::new(&spec.name, &spec.description, spec.parameters.iter().map(ParamSpec::property_info).collect())
    }
}

impl HostServices {
    pub(super) async fn end_process(&self) {
        let tools = self.tools.lock().unwrap().clone();
        let events = self.events.lock().unwrap().clone();
        let commands = self.commands.lock().unwrap().clone();
        if let Some(tools) = tools { tools.end_process().await; }
        if let Some(events) = events { events.end_process().await; }
        if let Some(commands) = commands { commands.end_process().await; }
    }

    fn commands(&self) -> Result<PluginCommands, RpcError> {
        self.commands.lock().unwrap().clone().ok_or_else(|| RpcError::new(BAD_ARGS, "command access is unavailable"))
    }

    fn chats(&self) -> Result<PluginChats, RpcError> {
        self.chats.lock().unwrap().clone().ok_or_else(|| RpcError::new(BAD_ARGS, "chat access is unavailable"))
    }

    /// Answers `db.*` and `agent.*`; anything else is not the host's
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let bad = |e: serde_json::Error| RpcError::new(BAD_ARGS, format!("{method}: {e}"));
        let failed = |why: String| RpcError::new(INTERNAL, why);
        let chat_error = |e: ErrorService| {
            let code = if e.http_code.is_client_error() { BAD_ARGS } else { INTERNAL };
            RpcError::new(code, e.message.unwrap_or_else(|| "chat operation failed".into()))
        };
        match method {
            "commands.replace_global" | "commands.replace_user" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Batch { commands: Vec<CommandSpec>, user_id: Option<i64> }
                let batch: Batch = serde_json::from_value(params).map_err(bad)?;
                let commands = self.commands()?;
                let definitions = batch.commands.into_iter().map(CommandDefinition::from).collect();
                match (method, batch.user_id) {
                    ("commands.replace_global", None) => commands.replace_global(definitions).await,
                    ("commands.replace_user", Some(id)) => commands.replace_user(id, definitions).await,
                    _ => return Err(RpcError::new(BAD_ARGS, "user_id is required only for commands.replace_user")),
                }.map_err(|e| RpcError::new(BAD_ARGS, e.to_string()))?;
                Ok(Value::Null)
            }
            "commands.list" => Ok(json!(self.commands()?.catalog().await.map_err(chat_error)?)),
            "commands.execute" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Execute { chat_id: i64, input: CommandInput }
                let body: Execute = serde_json::from_value(params).map_err(bad)?;
                Ok(json!(self.commands()?.execute(body.chat_id, body.input).await.map_err(chat_error)?))
            }
            "agent.create_chat" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Create { name: String }
                let body: Create = serde_json::from_value(params).map_err(bad)?;
                let id = self.chats()?.create(body.name).await.map_err(chat_error)?;
                Ok(json!({"chat_id": id}))
            }
            "agent.list_chats" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct List { query: Option<String>, limit: Option<u64>, skip: Option<u64> }
                let body: List = serde_json::from_value(params).map_err(bad)?;
                let page = self.chats()?.list(body.query.as_deref(), body.limit.unwrap_or(50), body.skip.unwrap_or(0)).await.map_err(chat_error)?;
                Ok(json!(page))
            }
            "agent.post" => {
                let id = self.chats()?.post(serde_json::from_value(params).map_err(bad)?).await.map_err(chat_error)?;
                Ok(json!({"queue_id": id}))
            }
            "agent.reply" => self.agent.as_ref().ok_or_else(|| RpcError::new(BAD_ARGS, "the agent is not available to this plugin"))?.reply(params).await,
            "db.query" | "db.execute" | "db.batch" => {
                let db = self.db.as_ref().ok_or_else(|| RpcError::new(BAD_ARGS, "this plugin has no database: add [database] to plugin.toml"))?;
                match method {
                    "db.query" => db.query(serde_json::from_value::<Sql>(params).map_err(bad)?).await.map_err(failed),
                    "db.execute" => Ok(json!(db.execute(serde_json::from_value::<Sql>(params).map_err(bad)?).await.map_err(failed)?)),
                    _ => {
                        #[derive(Deserialize)]
                        struct Batch {
                            statements: Vec<Sql>,
                        }
                        let batch: Batch = serde_json::from_value(params).map_err(bad)?;
                        Ok(json!(db.batch(batch.statements).await.map_err(failed)?))
                    }
                }
            }
            "events.subscribe" | "events.unsubscribe" => {
                let events = self.events.lock().unwrap().clone().ok_or_else(|| RpcError::new(BAD_ARGS, "event subscription is not available to this plugin"))?;
                #[derive(Deserialize)]
                struct Kind { kind: PluginEventKind }
                let kind = serde_json::from_value::<Kind>(params).map_err(bad)?.kind;
                let result = if method == "events.subscribe" { events.subscribe(kind).await } else { events.unsubscribe(kind).await };
                result.map(|()| Value::Null).map_err(|e| RpcError::new(BAD_ARGS, e.to_string()))
            }
            _ => Err(RpcError::new(METHOD_NOT_FOUND, format!("the host has no method {method}"))),
        }
    }
}
