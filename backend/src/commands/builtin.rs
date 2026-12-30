mod compact;
mod fork;

use std::sync::Arc;

use super::Command;
use crate::facade::agent::Agent;

pub fn collect(agent: &Arc<Agent>) -> Vec<Box<dyn Command>> {
    vec![
        Box::new(compact::CompactCommand::new(agent.clone())),
        Box::new(fork::ForkCommand::new(agent.clone())),
    ]
}
