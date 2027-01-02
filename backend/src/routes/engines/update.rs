use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Deserialize;
use utoipa::ToSchema;

use super::dto::{EngineIn, EngineOut};
use crate::{routes::auth::OwnerUser, services::error::ErrorService, state::AppState};

#[derive(Deserialize, ToSchema)]
pub(crate) struct UpdateEngineRequest {
    id: i64,
    #[serde(flatten)]
    settings: EngineIn,
}

/// Owner-only. Updates an engine preset. Running engines pick up changes on their next start or
/// switch.
#[utoipa::path(
    post,
    path = "/api/engines/update",
    tag = "engines",
    request_body = UpdateEngineRequest,
    responses(
        (status = 200, description = "Engine updated", body = EngineOut),
        (status = 400, description = "Invalid engine configuration", body = crate::services::error::ErrorBody),
        (status = 403, description = "Only the owner can manage engines", body = crate::services::error::ErrorBody),
        (status = 404, description = "No such engine", body = crate::services::error::ErrorBody),
        (status = 409, description = "An engine with this name already exists", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn update_engine(
    State(state): State<Arc<AppState>>,
    _owner: OwnerUser,
    Json(body): Json<UpdateEngineRequest>,
) -> Result<Json<EngineOut>, ErrorService> {
    let services = state.services().await?;
    let current = services.engine_store.get(body.id).await?;
    let updated = services.engine_store.update(body.id, body.settings.over(current.into())).await?;
    let count = services
        .launch_store
        .list(None)
        .await?
        .into_iter()
        .filter(|p| p.engine_id == Some(updated.id))
        .count();
    Ok(Json(EngineOut::from_engine(updated, count, true)))
}
