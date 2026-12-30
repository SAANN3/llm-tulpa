use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    routes::auth::AuthUser,
    services::error::ErrorService,
    state::AppState,
};

use super::get::ChatOut;

#[derive(Deserialize, ToSchema)]
pub(crate) struct ForkChatRequest {
    chat_id: i64,
    /// Fork through this message, inclusive; left out, through the newest one.
    #[serde(default)]
    message_id: Option<i64>,
}

/// Forks a chat: an independent copy of its history up to a message, carrying the chat's own
/// settings and tool selection. The copy is made by the agent, the same place the `/fork`
/// command goes through; a failed copy leaves neither a partial fork nor copied files.
#[utoipa::path(
    post,
    path = "/api/chats/fork",
    tag = "chats",
    request_body = ForkChatRequest,
    responses(
        (status = 200, description = "Fork created", body = ChatOut),
        (status = 404, description = "No such chat or message", body = crate::services::error::ErrorBody),
        (status = 409, description = "The chat has no messages to fork", body = crate::services::error::ErrorBody),
        (status = 500, description = "Database query failed", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn fork_chat(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
    Json(body): Json<ForkChatRequest>,
) -> Result<Json<ChatOut>, ErrorService> {
    let services = state.services().await?;
    let fork = services.agent.fork_chat(auth.id, body.chat_id, body.message_id).await?;
    let contexts = services.launches.contexts(services.context_length).await?;

    Ok(Json(ChatOut::new(fork, &contexts, None)))
}
