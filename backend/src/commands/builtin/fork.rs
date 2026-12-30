use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::facade::agent::Agent;
use crate::services::error::ErrorService;

pub(super) struct ForkCommand {
    definition: CommandDefinition,
    agent: Arc<Agent>,
}

impl ForkCommand {
    pub(super) fn new(agent: Arc<Agent>) -> Self {
        Self {
            definition: CommandDefinition::new("fork", "Fork this chat from its latest message.", vec![]),
            agent,
        }
    }
}

#[async_trait]
impl Command for ForkCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        let fork = self.agent.fork_chat(ctx.chat.user_id, ctx.chat.id, None).await?;
        Ok(CommandResult::OpenChat { chat_id: fork.id })
    }
}
