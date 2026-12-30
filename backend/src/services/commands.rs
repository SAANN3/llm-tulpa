use axum::http::StatusCode;

use super::{
    chat_store::{ChatStore, ChatStoreErrors},
    error::ErrorService,
    registry::{Registrable, Registry, RegistryControl},
};
use crate::commands::{Command, CommandContext, CommandDefinition, CommandInput, CommandResult};

pub type CommandControl = RegistryControl<dyn Command>;
pub type CommandService = Registry<dyn Command>;

impl Registrable for dyn Command {
    fn registration_name(&self) -> &str { &self.definition().name }

    fn validate_registration(&self) -> Result<(), String> {
        self.definition().validate()
    }
}

impl CommandService {
    pub async fn catalog(&self, user_id: i64) -> Vec<CommandDefinition> {
        self.snapshot(user_id).await.into_iter().map(|command| command.definition().clone()).collect()
    }

    /// Only explicit requests enter here. Chat messages never pass through the command parser.
    pub async fn execute(&self, chats: &ChatStore, user_id: i64, chat_id: i64, input: CommandInput) -> Result<CommandResult, ErrorService> {
        let chat = chats.owned_chat(user_id, chat_id).await?;
        if chat.is_service || chat.parent_chat_id.is_some() || chats.is_plugin_chat(chat_id).await? {
            return Err(ChatStoreErrors::NotFound.into());
        }
        let bad = |message: String| ErrorService::new(StatusCode::BAD_REQUEST, message);
        let (name, rest) = match &input {
            CommandInput::Line { line } => {
                let text = line.trim().strip_prefix('/').ok_or_else(|| bad("expected /command".into()))?;
                text.split_once(char::is_whitespace).unwrap_or((text, ""))
            }
            CommandInput::Named { name, .. } => (name.as_str(), ""),
        };
        let command = self.get(user_id, name).await
            .ok_or_else(|| ErrorService::new(StatusCode::NOT_FOUND, "command not found"))?;
        let definition = command.definition();
        let mut arguments = match input {
            CommandInput::Line { .. } => definition.parse(rest).map_err(bad)?,
            CommandInput::Named { arguments, .. } => arguments,
        };
        definition.validate_arguments(&mut arguments).map_err(bad)?;
        command.execute(&CommandContext::new(&chat, self), arguments).await
    }
}
