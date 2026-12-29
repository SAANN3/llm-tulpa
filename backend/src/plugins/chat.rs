//! Posting into an existing user chat uses the attended runner. The plugin's own
//! tool-free conversation (agent.reply) is a separate capability.
use std::sync::{Arc, Weak};

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::events::EventControl;
use super::messaging::plugin::normalize_images;
use crate::facade::agent::{Agent, ChatStart};
use crate::services::chat_store::{ChatStore, QueuedPrompt};
use crate::services::error::ErrorService;
use crate::services::llm::ThinkChoice;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPost {
    pub chat_id: i64,
    pub mode: PostMode,
    #[serde(default)]
    pub role: PostRole,
    pub text: String,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub file_ids: Vec<i64>,
    pub think: Option<ThinkChoice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostMode { Send, Append }

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostRole {
    #[default]
    User,
    Assistant,
}

#[derive(Serialize)]
pub struct ChatEntry {
    pub id: i64,
    pub name: String,
}

#[derive(Serialize)]
pub struct ChatPage {
    pub chats: Vec<ChatEntry>,
    pub total: u64,
}

#[derive(Clone)]
pub struct PluginChats {
    // The attended agent already owns the registry through its tools and prompt sections.
    agent: Weak<Agent>,
    store: Arc<ChatStore>,
    source: String,
    events: EventControl,
}

impl PluginChats {
    pub(super) fn new(agent: Weak<Agent>, store: Arc<ChatStore>, source: String, events: EventControl) -> Self {
        Self { agent, store, source, events }
    }

    fn agent(&self) -> Result<Arc<Agent>, ErrorService> {
        self.events.check_post()?;
        self.agent.upgrade().ok_or_else(|| ErrorService::internal("chat agent is unavailable"))
    }

    pub async fn create(&self, name: String) -> Result<i64, ErrorService> {
        if name.trim().is_empty() || name.chars().count() > 200 {
            return Err(ErrorService::new(StatusCode::BAD_REQUEST, "expected a chat name of 1–200 characters"));
        }
        let chat = self.agent()?.create_chat(self.store.owner_id().await?, name, ChatStart::Default, None, None).await?;
        Ok(chat.id)
    }

    pub async fn list(&self, query: Option<&str>, limit: u64, skip: u64) -> Result<ChatPage, ErrorService> {
        self.events.check_active()?;
        if !(1..=100).contains(&limit) || skip > i64::MAX as u64 {
            return Err(ErrorService::new(StatusCode::BAD_REQUEST, "expected limit 1–100 and a valid offset"));
        }
        let owner = self.store.owner_id().await?;
        let (chats, total) = self.store.chats(owner, None, query, limit, skip).await?;
        let chats = chats.into_iter().map(|chat| ChatEntry { id: chat.id, name: chat.name }).collect();
        Ok(ChatPage { chats, total })
    }

    pub async fn post(&self, post: ChatPost) -> Result<i64, ErrorService> {
        let agent = self.agent()?;
        let bad = |message| ErrorService::new(StatusCode::BAD_REQUEST, message);
        let role = match (post.mode, post.role) {
            (PostMode::Send, PostRole::User) => None,
            (PostMode::Send, PostRole::Assistant) => return Err(bad("only a user message can start a turn")),
            (PostMode::Append, PostRole::User) => Some("user".to_string()),
            (PostMode::Append, PostRole::Assistant) => Some("assistant".to_string()),
        };
        if role.is_some() && post.think.is_some() {
            return Err(bad("append does not run the model"));
        }
        if post.text.chars().count() > 200_000 || post.images.len() > 10 {
            return Err(bad("a message accepts up to 200000 characters and 10 images"));
        }
        if post.text.trim().is_empty() && post.images.is_empty() && post.file_ids.is_empty() {
            return Err(bad("a message needs text or an attachment"));
        }
        let count = post.images.len();
        let images = if count == 0 { post.images } else { normalize_images(post.images).await };
        if images.len() != count {
            return Err(bad("invalid image attachment"));
        }
        agent.post(self.store.owner_id().await?, post.chat_id, QueuedPrompt {
            prompt: post.text, images, file_ids: post.file_ids, think: post.think,
            plugin_source: Some(self.source.clone()), append_role: role,
        }).await
    }
}
