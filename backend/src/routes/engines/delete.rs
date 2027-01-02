use std::sync::Arc;

use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{routes::auth::OwnerUser, services::error::ErrorService, state::AppState};

#[derive(Deserialize, ToSchema)]
pub(crate) struct DeleteEngineRequest {
    id: i64,
}

/// Owner-only. Deletes a custom engine preset. If that engine is currently loaded, it is stopped
/// first (returning 423 if an active turn holds it). Any launch profiles referencing the deleted
/// engine automatically revert to built-in `llama.cpp`.
#[utoipa::path(
    post,
    path = "/api/engines/delete",
    tag = "engines",
    request_body = DeleteEngineRequest,
    responses(
        (status = 204, description = "Engine deleted"),
        (status = 403, description = "Only the owner can manage engines", body = crate::services::error::ErrorBody),
        (status = 404, description = "No such engine", body = crate::services::error::ErrorBody),
        (status = 423, description = "A turn is currently running on this engine", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn delete_engine(
    State(state): State<Arc<AppState>>,
    _owner: OwnerUser,
    Json(body): Json<DeleteEngineRequest>,
) -> Result<StatusCode, ErrorService> {
    let services = state.services().await?;
    // Ensure it exists before touching runtime state
    let engine = services.engine_store.get(body.id).await?;
    if state.runtime.active_engine().and_then(|e| e.id()) == Some(engine.id) {
        state.runtime.stop().await?;
    }
    services.engine_store.delete(engine.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
