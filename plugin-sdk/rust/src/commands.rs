use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Error, Host, Param, Value, json};

pub type CommandArguments = BTreeMap<String, Value>;

#[derive(Clone, Debug, Serialize)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub parameters: Vec<Param>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ListedCommand {
    pub name: String,
    pub description: String,
    /// HTTP catalog format, with a property_type discriminator.
    pub parameters: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct CommandContext {
    pub user_id: i64,
    pub chat_id: i64,
    pub host: Host,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandOption {
    pub label: String,
    #[serde(default)]
    pub selected: bool,
    pub arguments: CommandArguments,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandResult {
    Text { text: String },
    Table { columns: Vec<String>, rows: Vec<Vec<String>> },
    Select { title: String, options: Vec<CommandOption> },
    /// Move to another chat — the client navigates to it, whatever command produced it.
    OpenChat { chat_id: i64 },
}

impl Host {
    pub async fn replace_global_commands(&self, commands: &[CommandSpec]) -> Result<(), Error> {
        self.conn.call("commands.replace_global", json!({"commands": commands})).await.map(|_| ())
    }

    pub async fn replace_user_commands(&self, user_id: i64, commands: &[CommandSpec]) -> Result<(), Error> {
        self.conn.call("commands.replace_user", json!({"user_id": user_id, "commands": commands})).await.map(|_| ())
    }

    pub async fn list_commands(&self) -> Result<Vec<ListedCommand>, Error> {
        let reply = self.conn.call("commands.list", json!({})).await?;
        serde_json::from_value(reply).map_err(|e| Error(format!("invalid command list: {e}")))
    }

    pub async fn execute_command(&self, chat_id: i64, name: &str, arguments: CommandArguments) -> Result<CommandResult, Error> {
        let input = json!({"type": "named", "name": name, "arguments": arguments});
        let reply = self.conn.call("commands.execute", json!({"chat_id": chat_id, "input": input})).await?;
        serde_json::from_value(reply).map_err(|e| Error(format!("invalid command result: {e}")))
    }
}
