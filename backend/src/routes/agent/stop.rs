use std::sync::Arc;

use axum::{extract::State, http::StatusCode, Json};
use sea_orm::prelude::DateTimeUtc;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{facade::agent::StopTarget, routes::auth::AuthUser, services::error::ErrorService, state::AppState};

#[derive(Deserialize, ToSchema)]
pub(crate) struct StopRequest {
    chat_id: i64,
    #[serde(default)]
    target: StopTarget,
    /// Start timestamp from the displayed turn, for rejecting stale actions.
    #[schema(value_type = Option<String>, format = "date-time")]
    started_at: Option<DateTimeUtc>,
}

/// `current` stops the current turn and continues the queue. An active tool finishes, but pending
/// calls awaiting approval are cancelled. `queue` clears only waiting messages. `all` does both.
#[utoipa::path(
    post,
    path = "/api/agent/stop",
    tag = "agent",
    request_body = StopRequest,
    responses(
        (status = 204, description = "The requested action was applied"),
        (status = 404, description = "Chat not found", body = crate::services::error::ErrorBody),
        (status = 409, description = "The run ended or changed", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn stop(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
    Json(body): Json<StopRequest>,
) -> Result<StatusCode, ErrorService> {
    let services = state.services().await?;
    services.chat_store.owned_chat(auth.id, body.chat_id).await?;
    services.agent.stop(body.chat_id, body.target, body.started_at).await?;
    Ok(StatusCode::NO_CONTENT)
}
