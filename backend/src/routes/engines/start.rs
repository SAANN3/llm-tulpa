use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    routes::auth::OwnerUser,
    services::{error::ErrorService, llama_runtime::RuntimeStatus},
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
pub(crate) struct StartEngineRequest {
    id: i64,
}

/// Owner-only. Starts (or switches to) a custom engine preset immediately, stopping whatever else
/// is running on the GPU unless a turn currently holds a lease (423).
#[utoipa::path(
    post,
    path = "/api/engines/start",
    tag = "engines",
    request_body = StartEngineRequest,
    responses(
        (status = 200, description = "Engine started", body = RuntimeStatus),
        (status = 403, description = "Only the owner can start engines", body = crate::services::error::ErrorBody),
        (status = 404, description = "No such engine", body = crate::services::error::ErrorBody),
        (status = 423, description = "Another user has a turn running on the loaded model", body = crate::services::error::ErrorBody),
        (status = 502, description = "The engine failed to start or become healthy", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn start_engine(
    State(state): State<Arc<AppState>>,
    OwnerUser(auth): OwnerUser,
    Json(body): Json<StartEngineRequest>,
) -> Result<Json<RuntimeStatus>, ErrorService> {
    let services = state.services().await?;
    let engine = services.engine_store.get(body.id).await?;
    let holder = services
        .user_store
        .get(auth.id)
        .await
        .ok()
        .flatten()
        .map(|u| u.username)
        .unwrap_or_else(|| format!("user {}", auth.id));
    state.runtime.load_engine(engine.to_spec(), holder).await?;
    Ok(Json(state.runtime.status()))
}
