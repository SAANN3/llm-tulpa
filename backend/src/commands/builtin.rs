mod compact;
mod context;
mod help;
mod jobs;
mod model;
mod queue;
mod stop;

use std::sync::Arc;

use super::Command;
use crate::{
    facade::{agent::Agent, launch::LaunchFacade},
    services::{chat_store::ChatStore, job_store::JobStore},
};

pub fn collect(agent: &Arc<Agent>, chats: &Arc<ChatStore>, jobs: &Arc<JobStore>, launches: &Arc<LaunchFacade>) -> Vec<Box<dyn Command>> {
    vec![
        Box::new(help::HelpCommand::new()),
        Box::new(compact::CompactCommand::new(agent.clone())),
        Box::new(context::ContextCommand::new(agent.clone())),
        Box::new(model::ModelCommand::new(launches.clone(), chats.clone())),
        Box::new(queue::QueueCommand::new(chats.clone())),
        Box::new(jobs::JobsCommand::new(jobs.clone())),
        Box::new(stop::StopCommand::new(agent.clone())),
    ]
}
