//! What a plugin may ask of the backend, besides logging: its database and the agent. One of these goes to the plugin's process
//! (`process.rs` answers the plugin's requests with it).

use std::sync::{Arc, Mutex};

use crate::plugins::chat::PluginChats;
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
    pub chats: Mutex<Option<PluginChats>>,
    /// Set when the plugin is built. The process does not exist yet, so this stays empty until then.
    pub tools: Mutex<Option<ToolControl>>,
    pub events: Mutex<Option<EventControl>>,
}

impl HostServices {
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
