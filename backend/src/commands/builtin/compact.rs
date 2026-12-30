use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::facade::agent::Agent;
use crate::services::error::ErrorService;

pub(super) struct CompactCommand {
    definition: CommandDefinition,
    agent: Arc<Agent>,
}

impl CompactCommand {
    pub(super) fn new(agent: Arc<Agent>) -> Self {
        Self {
            definition: CommandDefinition::new("compact", "Summarize earlier turns and keep the latest turn intact.", vec![]),
            agent,
        }
    }
}

#[async_trait]
impl Command for CompactCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        self.agent.queue_compaction(ctx.chat.id).await?;
        Ok(CommandResult::Text { text: "Compaction queued.".into() })
    }
}
