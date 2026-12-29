use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::facade::agent::{Agent, StopTarget};
use crate::services::error::ErrorService;

pub(super) struct StopCommand {
    definition: CommandDefinition,
    agent: Arc<Agent>,
}

impl StopCommand {
    pub(super) fn new(agent: Arc<Agent>) -> Self {
        Self {
            definition: CommandDefinition::new("stop", "Stop the current turn and continue queued messages.", vec![]),
            agent,
        }
    }
}

#[async_trait]
impl Command for StopCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        self.agent.stop(ctx.chat.id, StopTarget::Current, None).await?;
        Ok(CommandResult::Text { text: "Stop requested.".into() })
    }
}
