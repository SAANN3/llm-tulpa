mod arguments;

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    literal::Literal,
    services::{chat_store::Chat, error::ErrorService},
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

#[derive(Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandInput {
    Line { line: String },
    Named { name: String, arguments: BTreeMap<String, Literal> },
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandResult {
    Text { text: String },
}

#[async_trait]
pub trait Command: Send + Sync {
    fn definition(&self) -> &CommandDefinition;
    async fn execute(&self, chat: &Chat, arguments: Arguments) -> Result<CommandResult, ErrorService>;
}
