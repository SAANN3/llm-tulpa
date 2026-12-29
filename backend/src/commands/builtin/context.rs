use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::facade::agent::Agent;
use crate::services::error::ErrorService;

pub(super) struct ContextCommand {
    definition: CommandDefinition,
    agent: Arc<Agent>,
}

impl ContextCommand {
    pub(super) fn new(agent: Arc<Agent>) -> Self {
        Self {
            definition: CommandDefinition::new("context", "Show token usage, context size and the compaction threshold.", vec![]),
            agent,
        }
    }
}

#[async_trait]
impl Command for ContextCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        let context = self.agent.context(ctx.chat.id).await?;
        Ok(CommandResult::table(["Used", "Window", "Compact at", "Count"], [[
            context.used.to_string(),
            context.context_length.to_string(),
            context.fold_at.to_string(),
            if context.measured { "Measured" } else { "Estimated" }.into(),
        ]]))
    }
}
