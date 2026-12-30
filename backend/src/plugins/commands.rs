use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use axum::http::StatusCode;

use super::{base::{Plugin, PluginError}, events::EventControl};
use crate::{
    commands::{Arguments, Command, CommandContext, CommandDefinition, CommandInput, CommandResult},
    services::{chat_store::ChatStore, commands::{CommandControl, CommandService}, error::ErrorService},
};

#[derive(Clone)]
pub struct PluginCommands {
    namespace: String,
    service: Weak<CommandService>,
    registrations: CommandControl,
    events: EventControl,
    chats: Arc<ChatStore>,
    active: Arc<Mutex<HashSet<i64>>>,
}

impl PluginCommands {
    pub(super) fn new(namespace: &str, service: &Arc<CommandService>, events: EventControl, chats: Arc<ChatStore>) -> Self {
        Self {
            namespace: namespace.into(), service: Arc::downgrade(service), registrations: service.control(),
            events, chats, active: Default::default(),
        }
    }

    fn service(&self) -> Result<Arc<CommandService>, ErrorService> {
        self.events.check_active()?;
        self.service.upgrade().ok_or_else(|| ErrorService::internal("command service unavailable"))
    }

    pub async fn catalog(&self) -> Result<Vec<CommandDefinition>, ErrorService> {
        Ok(self.service()?.catalog(self.chats.owner_id().await?).await)
    }

    pub async fn execute(&self, chat_id: i64, input: CommandInput) -> Result<CommandResult, ErrorService> {
        self.events.check_post()?;
        self.service()?.execute(&self.chats, self.chats.owner_id().await?, chat_id, input).await
    }

    pub async fn replace_global(&self, definitions: Vec<CommandDefinition>) -> Result<(), PluginError> {
        self.registrations.replace_global(self.handlers(definitions)?).await.map_err(|e| PluginError::InvalidState(e.to_string()))
    }

    pub async fn replace_user(&self, user_id: i64, definitions: Vec<CommandDefinition>) -> Result<(), PluginError> {
        if user_id <= 0 { return Err(PluginError::InvalidState("invalid user id".into())); }
        self.registrations.replace_user(user_id, self.handlers(definitions)?).await.map_err(|e| PluginError::InvalidState(e.to_string()))
    }

    fn handlers(&self, definitions: Vec<CommandDefinition>) -> Result<Vec<Box<dyn Command>>, PluginError> {
        let plugin = Arc::downgrade(&self.events.active_plugin()?);
        definitions.into_iter().map(|mut definition| {
            if definition.name.contains('.') {
                return Err(PluginError::InvalidState("expected a local command name without a namespace".into()));
            }
            definition.name = format!("{}.{}", self.namespace, definition.name);
            Ok(Box::new(PluginCommand { definition, plugin: plugin.clone(), active: self.active.clone() }) as Box<dyn Command>)
        }).collect()
    }

    pub(super) async fn end_instance(&self) { self.registrations.end_instance().await; }
    pub(super) async fn end_process(&self) { self.registrations.end_process().await; }
}

struct PluginCommand {
    definition: CommandDefinition,
    plugin: Weak<dyn Plugin>,
    active: Arc<Mutex<HashSet<i64>>>,
}

// RPC callbacks start separate tasks. Detect A -> B -> A even across that boundary,
// and release the guard if the HTTP caller disconnects during execution.
struct Invocation<'a>(&'a Mutex<HashSet<i64>>, i64);

impl Drop for Invocation<'_> {
    fn drop(&mut self) { self.0.lock().unwrap().remove(&self.1); }
}

#[async_trait]
impl Command for PluginCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, arguments: Arguments) -> Result<CommandResult, ErrorService> {
        let plugin = self.plugin.upgrade().ok_or_else(|| ErrorService::new(StatusCode::NOT_FOUND, "plugin unavailable"))?;
        if !self.active.lock().unwrap().insert(ctx.chat.id) {
            return Err(ErrorService::new(StatusCode::CONFLICT, "this plugin is already executing a command in this chat"));
        }
        let _invocation = Invocation(&self.active, ctx.chat.id);
        let (_, name) = self.definition.name.split_once('.').expect("plugin command names include their namespace");
        let mut result = plugin.execute_command(name, arguments, ctx.chat.user_id, ctx.chat.id).await?;
        match &mut result {
            CommandResult::Table { columns, rows } if columns.is_empty() || rows.iter().any(|r| r.len() != columns.len()) => {
                return Err(ErrorService::internal("invalid command table dimensions"));
            }
            CommandResult::Select { options, .. } => {
                for option in options {
                    self.definition.validate_arguments(&mut option.arguments).map_err(ErrorService::internal)?;
                }
            }
            _ => {}
        }
        Ok(result)
    }
}
