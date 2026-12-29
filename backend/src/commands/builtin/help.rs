use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::services::error::ErrorService;

pub(super) struct HelpCommand {
    definition: CommandDefinition,
}

impl HelpCommand {
    pub(super) fn new() -> Self {
        Self {
            definition: CommandDefinition::new("help", "List available commands and their arguments.", vec![]),
        }
    }
}

#[async_trait]
impl Command for HelpCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        let commands = ctx.catalog().await;
        Ok(CommandResult::table(["Command", "Description"], commands.into_iter().map(|command| {
            let mut usage = format!("/{}", command.name);
            for param in command.parameters {
                let name = param.name;
                usage.push_str(&if param.required { format!(" <{name}>") } else { format!(" [{name}]") });
            }
            [usage, command.description]
        })))
    }
}
