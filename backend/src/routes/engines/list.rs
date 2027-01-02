use std::collections::HashMap;
use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Serialize;
use utoipa::ToSchema;

use super::dto::EngineOut;
use crate::{
    routes::auth::AuthUser,
    services::{error::ErrorService, user_store::ROLE_OWNER},
    state::AppState,
};

#[derive(Serialize, ToSchema)]
pub(crate) struct EnginesOut {
    engines: Vec<EngineOut>,
}

/// Lists all custom inference engine presets. Everyone signed in can read names and endpoints so
/// profile cards show which engine runs a model; process launch details (`command`, `working_dir`,
/// `env`) are included only for the owner.
#[utoipa::path(
    get,
    path = "/api/engines",
    tag = "engines",
    responses(
        (status = 200, description = "Custom inference engines", body = EnginesOut),
        (status = 500, description = "Database query failed", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn list_engines(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<EnginesOut>, ErrorService> {
    let services = state.services().await?;
    let engines = services.engine_store.list().await?;
    let profiles = services.launch_store.list(None).await?;

    let mut counts: HashMap<i64, usize> = HashMap::new();
    for p in profiles {
        if let Some(eid) = p.engine_id {
            *counts.entry(eid).or_insert(0) += 1;
        }
    }

    let is_owner = auth.role == ROLE_OWNER;
    let engines = engines
        .into_iter()
        .map(|e| {
            let count = counts.get(&e.id).copied().unwrap_or(0);
            EngineOut::from_engine(e, count, is_owner)
        })
        .collect();
    Ok(Json(EnginesOut { engines }))
}
