use std::sync::Arc;

use axum::{Json, extract::State};

use crate::{commands::CommandDefinition, routes::auth::AuthUser, services::error::ErrorService, state::AppState};

#[utoipa::path(
    get, path = "/api/commands", tag = "commands",
    responses((status = 200, description = "Commands available to this user", body = [CommandDefinition])),
)]
pub async fn list_commands(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
) -> Result<Json<Vec<CommandDefinition>>, ErrorService> {
    Ok(Json(state.services().await?.commands.catalog(auth.id).await))
}
