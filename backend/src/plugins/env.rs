//! What the host hands a plugin to work with. A plugin does not reach for the database or the agent itself, and it is not
//! given anything by name in `bootstrap`: the registry builds its `PluginEnv` from the `PluginHost` when it registers it,
//! and passes that to `PluginBuilder::build`. A plugin takes what it uses and ignores the rest; a new thing the host can
//! offer is a new field here, and no plugin changes for it.

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use super::chat::PluginChats;
use super::commands::PluginCommands;
use crate::services::commands::CommandService;

use sea_orm::DatabaseConnection;

use super::base::PluginError;
use super::schema;
use crate::facade::agent::Agent;
use crate::services::chat_store::ChatStore;
use super::events::{EventControl, PluginEvents};
use crate::services::tools::{ToolControl, ToolService};

/// Everything the host can give a plugin, before it is narrowed to one plugin.
#[derive(Clone)]
pub struct PluginHost {
    pub commands: Weak<CommandService>,
    pub attended: Weak<Agent>,
    pub db: DatabaseConnection,
    /// The agent the plugins run their own turns with (it takes no plugin prompt sections)
    pub agent: Arc<Agent>,
    pub chat_store: Arc<ChatStore>,
    /// The folder every plugin's own folder is inside, from `plugins_dir` in settings.json
    pub plugins_dir: PathBuf,
    pub tools: Arc<ToolService>,
    pub events: Arc<PluginEvents>,
}

impl PluginHost {
    /// The environment of the plugin `(plugin_name, plugin_subname)`. Both names are held to the rule table prefixes
    /// follow (lowercase letters, digits, underscores), so neither can make the folder leave `plugins_dir`.
    pub fn env_for(&self, plugin_name: &str, plugin_subname: &str) -> Result<PluginEnv, PluginError> {
        schema::prefix(plugin_name, plugin_subname).map_err(|e| PluginError::Schema(e.to_string()))?;
        let events = self.events.control();
        let commands = self.commands.upgrade().ok_or_else(|| PluginError::InvalidState("command service unavailable".into()))?;
        Ok(PluginEnv {
            commands: PluginCommands::new(plugin_subname, &commands, events.clone(), self.chat_store.clone()),
            chats: PluginChats::new(self.attended.clone(), self.chat_store.clone(), format!("{plugin_name}/{plugin_subname}"), events.clone()),
            db: self.db.clone(),
            agent: self.agent.clone(),
            chat_store: self.chat_store.clone(),
            data_dir: self.plugins_dir.join(plugin_name).join(plugin_subname),
            tools: self.tools.control(),
            events,
        })
    }
}

impl PluginEnv {
    pub(super) async fn end_instance(&self) {
        self.events.end_instance().await;
        self.commands.end_instance().await;
        self.tools.end_instance().await;
    }
}

/// What one plugin is given.
#[derive(Clone)]
pub struct PluginEnv {
    pub commands: PluginCommands,
    pub chats: PluginChats,
    pub db: DatabaseConnection,
    pub agent: Arc<Agent>,
    pub chat_store: Arc<ChatStore>,
    /// `<plugins_dir>/<plugin_name>/<plugin_subname>`: the plugin's own place for files, and everything inside is its own
    /// business (how it lays it out, what it keeps per user). The folder is not created for the plugin; it makes what it
    /// needs when it first writes.
    pub data_dir: PathBuf,
    /// This plugin's global and per-user tools. The registry publishes `Plugin::tools()` through it on enable.
    pub tools: ToolControl,
    /// Subscribe here from `on_enabled`. The registry attaches the instance before that hook.
    pub events: EventControl,
}
