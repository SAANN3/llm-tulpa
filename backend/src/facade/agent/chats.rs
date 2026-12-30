use super::Agent;
use crate::services::{
    chat_store::{Chat, ChatStoreErrors, QueueItem, QueuedPrompt},
    error::ErrorService,
    event_bus::ServerEvent,
    tool_selection_store::{ToolMode, ToolSelectionStore},
};

pub(crate) enum ChatStart {
    Default,
    Profile(i64),
    Model(i64),
}

impl Agent {
    pub(crate) async fn create_chat(
        &self, user_id: i64, name: String, start: ChatStart, mode: Option<ToolMode>, names: Option<Vec<String>>,
    ) -> Result<Chat, ErrorService> {
        let (tool_mode, tool_names) = match (mode, names) {
            (None, None) => {
                let mode = self.settings_store.tool_mode(user_id).await?;
                let names = self.tool_selection.names_for_user(user_id).await?;
                (mode, names)
            }
            (mode, names) => {
                let mode = match mode {
                    Some(mode) => mode,
                    None => self.settings_store.tool_mode(user_id).await?,
                };
                let names = names.unwrap_or_default();
                ToolSelectionStore::check_names(&names)?;
                (mode, names)
            }
        };
        let chat = self.chat_store.create_chat(user_id, name, tool_mode).await?;
        if let Err(e) = self.tool_selection.replace_chat(chat.id, &tool_names).await {
            let _ = self.chat_store.delete_chat(chat.id).await;
            return Err(e.into());
        }
        let applied = match start {
            ChatStart::Default => Ok(()),
            ChatStart::Profile(profile_id) => self.chat_store.set_launch_profile(chat.id, profile_id).await,
            ChatStart::Model(model_id) => self.chat_store.set_model(chat.id, model_id).await,
        };
        if let Err(e) = applied {
            // A chat that didn't get the model asked for would silently run on another one.
            let _ = self.chat_store.delete_chat(chat.id).await;
            return Err(e.into());
        }
        let chat = self.chat_store.chat(chat.id).await?;
        self.tool_context.events.publish(ServerEvent::ChatCreated { chat_id: chat.id });
        Ok(chat)
    }

    pub(crate) async fn post(&self, owner: i64, chat_id: i64, item: QueuedPrompt) -> Result<i64, ErrorService> {
        let chat = self.chat_store.owned_chat(owner, chat_id).await?;
        if chat.is_service || chat.parent_chat_id.is_some() {
            return Err(ChatStoreErrors::NotFound.into());
        }
        for &id in &item.file_ids {
            let file = self.tool_context.file_store.get(id).await?;
            if file.user_id != owner || file.chat_id.is_some_and(|other| other != chat_id) {
                return Err(ErrorService::new(axum::http::StatusCode::NOT_FOUND, "attachment not found"));
            }
        }
        self.runner.post(chat_id, QueueItem::Prompt(item)).await
    }
}
