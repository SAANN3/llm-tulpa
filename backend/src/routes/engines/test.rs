use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    routes::auth::OwnerUser,
    services::{error::ErrorService, llama_runtime::EngineProbe},
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
pub(crate) struct TestEngineRequest {
    id: i64,
    /// When `true`, starts a `managed_process` engine before probing if it isn't already running.
    #[serde(default)]
    start_if_stopped: bool,
}

/// Owner-only. Probes an engine's health endpoint, `/v1/models`, and optional `/props` to verify
/// the OpenAI-compatible contract and report latency and detected capabilities.
#[utoipa::path(
    post,
    path = "/api/engines/test",
    tag = "engines",
    request_body = TestEngineRequest,
    responses(
        (status = 200, description = "Probe result", body = EngineProbe),
        (status = 403, description = "Only the owner can test engines", body = crate::services::error::ErrorBody),
        (status = 404, description = "No such engine", body = crate::services::error::ErrorBody),
        (status = 423, description = "Another user has a turn running on the loaded model", body = crate::services::error::ErrorBody),
        (status = 502, description = "Starting the engine failed", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn test_engine(
    State(state): State<Arc<AppState>>,
    OwnerUser(auth): OwnerUser,
    Json(body): Json<TestEngineRequest>,
) -> Result<Json<EngineProbe>, ErrorService> {
    let services = state.services().await?;
    let engine = services.engine_store.get(body.id).await?;
    if body.start_if_stopped {
        let holder = services
            .user_store
            .get(auth.id)
            .await
            .ok()
            .flatten()
            .map(|u| u.username)
            .unwrap_or_else(|| format!("user {}", auth.id));
        state.runtime.load_engine(engine.to_spec(), holder).await?;
    }
    let probe = state.runtime.probe_engine(&engine.base_url, &engine.health_path).await;
    Ok(Json(probe))
}
