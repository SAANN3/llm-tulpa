use std::sync::Arc;

use axum::{extract::State, http::StatusCode, Json};

use super::dto::{EngineIn, EngineOut};
use crate::{
    routes::auth::OwnerUser,
    services::{engine_store::EngineInput, error::ErrorService},
    state::AppState,
};

/// Owner-only. Adds a custom inference engine preset (`managed_process` or `external_url`).
#[utoipa::path(
    post,
    path = "/api/engines",
    tag = "engines",
    request_body = EngineIn,
    responses(
        (status = 201, description = "Engine created", body = EngineOut),
        (status = 400, description = "Invalid engine configuration", body = crate::services::error::ErrorBody),
        (status = 403, description = "Only the owner can manage engines", body = crate::services::error::ErrorBody),
        (status = 409, description = "An engine with this name already exists", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn create_engine(
    State(state): State<Arc<AppState>>,
    _owner: OwnerUser,
    Json(body): Json<EngineIn>,
) -> Result<(StatusCode, Json<EngineOut>), ErrorService> {
    let services = state.services().await?;
    let engine = services.engine_store.create(body.over(EngineInput::default())).await?;
    Ok((StatusCode::CREATED, Json(EngineOut::from_engine(engine, 0, true))))
}
