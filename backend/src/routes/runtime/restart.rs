use std::sync::Arc;

use axum::{extract::State, Json};

use crate::{
    routes::auth::OwnerUser,
    services::{error::ErrorService, llama_runtime::RuntimeStatus},
    state::AppState,
};

/// Owner-only. Stops the model server and starts the same launch again. Refused while a turn is
/// running, and when no launch has been loaded yet.
#[utoipa::path(
    post,
    path = "/api/runtime/restart",
    tag = "runtime",
    responses(
        (status = 200, description = "Restarted", body = RuntimeStatus),
        (status = 403, description = "Only the owner can restart the model server", body = crate::services::error::ErrorBody),
        (status = 409, description = "Nothing is loaded, or the server is an external one", body = crate::services::error::ErrorBody),
        (status = 423, description = "Another user has a turn running on the loaded model", body = crate::services::error::ErrorBody),
        (status = 502, description = "The model failed to load again; the message says why", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn restart(State(state): State<Arc<AppState>>, _owner: OwnerUser) -> Result<Json<RuntimeStatus>, ErrorService> {
    state.runtime.restart().await?;
    Ok(Json(state.runtime.status()))
}
