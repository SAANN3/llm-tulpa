use std::sync::Arc;

use async_trait::async_trait;

use crate::commands::{Arguments, Command, CommandContext, CommandDefinition, CommandResult};
use crate::services::job_store::JobStore;
use crate::services::error::ErrorService;

pub(super) struct JobsCommand {
    definition: CommandDefinition,
    jobs: Arc<JobStore>,
}

impl JobsCommand {
    pub(super) fn new(jobs: Arc<JobStore>) -> Self {
        Self {
            definition: CommandDefinition::new("jobs", "List background jobs for this chat.", vec![]),
            jobs,
        }
    }
}

#[async_trait]
impl Command for JobsCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, _args: Arguments) -> Result<CommandResult, ErrorService> {
        let jobs = self.jobs.list_by_chat(ctx.chat.id).await?;
        Ok(CommandResult::table(["ID", "Kind", "Command", "Status", "Exit"], jobs.into_iter().map(|job| [
            job.id.to_string(),
            job.kind.as_str().into(),
            job.command,
            job.status.as_str().into(),
            job.exit_code.map(|code| code.to_string()).unwrap_or_default(),
        ])))
    }
}
