mod arguments;
pub mod builtin;

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    literal::Literal,
    services::{chat_store::Chat, commands::CommandService, error::ErrorService},
    tools::base::PropertyInfo,
};

pub type Arguments = BTreeMap<String, Literal>;

#[derive(Clone, Serialize, ToSchema)]
pub struct CommandDefinition {
    /// Canonical name without the slash. Plugin names include their namespace.
    pub name: String,
    pub description: String,
    pub parameters: Vec<PropertyInfo>,
}

impl CommandDefinition {
    pub fn new(name: &str, description: &str, parameters: Vec<PropertyInfo>) -> Self {
        Self { name: name.into(), description: description.into(), parameters }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandInput {
    Line { line: String },
    Named { name: String, arguments: BTreeMap<String, Literal> },
}

/// Selecting an item explicitly invokes the same command with these arguments.
/// The service resolves the active registration and validates the arguments again.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CommandOption {
    pub label: String,
    #[serde(default)]
    pub selected: bool,
    pub arguments: BTreeMap<String, Literal>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandResult {
    Text { text: String },
    Table { columns: Vec<String>, rows: Vec<Vec<String>> },
    Select { title: String, options: Vec<CommandOption> },
}

impl CommandResult {
    pub fn table<const N: usize>(columns: [&str; N], rows: impl IntoIterator<Item = [String; N]>) -> Self {
        Self::Table {
            columns: columns.into_iter().map(String::from).collect(),
            rows: rows.into_iter().map(Vec::from).collect(),
        }
    }
}

pub struct CommandContext<'a> {
    pub chat: &'a Chat,
    commands: &'a CommandService,
}

impl<'a> CommandContext<'a> {
    pub(crate) fn new(chat: &'a Chat, commands: &'a CommandService) -> Self {
        Self { chat, commands }
    }

    pub async fn catalog(&self) -> Vec<CommandDefinition> {
        self.commands.catalog(self.chat.user_id).await
    }
}

#[async_trait]
pub trait Command: Send + Sync {
    fn definition(&self) -> &CommandDefinition;
    async fn execute(&self, ctx: &CommandContext<'_>, arguments: Arguments) -> Result<CommandResult, ErrorService>;
}
