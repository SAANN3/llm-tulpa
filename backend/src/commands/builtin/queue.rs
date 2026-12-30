use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::services::chat_store::ChatStore;
use crate::services::error::ErrorService;

pub(super) struct QueueCommand {
    definition: CommandDefinition,
    chats: Arc<ChatStore>,
}

impl QueueCommand {
    pub(super) fn new(chats: Arc<ChatStore>) -> Self {
        Self {
            definition: CommandDefinition::new("queue", "List waiting messages in delivery order.", vec![]),
            chats,
        }
    }
}

#[async_trait]
impl Command for QueueCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        let queued = self.chats.queued_messages(ctx.chat.id).await?;
        Ok(CommandResult::table(["Source", "Message", "Images", "Files"], queued.into_iter().map(|msg| [
            msg.plugin_source.unwrap_or_else(|| "User".into()),
            if msg.compact { "/compact".into() } else { msg.prompt },
            msg.images.to_string(),
            msg.file_ids.len().to_string(),
        ])))
    }
}
