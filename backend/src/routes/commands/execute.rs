use std::sync::Arc;

use axum::{Json, extract::State};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{commands::{CommandInput, CommandResult}, routes::auth::AuthUser, services::error::ErrorService, state::AppState};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecuteCommand {
    chat_id: i64,
    input: CommandInput,
}

#[utoipa::path(
    post, path = "/api/commands/execute", tag = "commands",
    request_body = ExecuteCommand,
    responses(
        (status = 200, description = "Transient command result", body = CommandResult),
        (status = 400, description = "Invalid command arguments", body = crate::services::error::ErrorBody),
        (status = 404, description = "Chat or command unavailable", body = crate::services::error::ErrorBody),
        (status = 409, description = "No current turn to stop or profile belongs to another model", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn execute_command(
    State(state): State<Arc<AppState>>,
    auth: AuthUser,
    Json(request): Json<ExecuteCommand>,
) -> Result<Json<CommandResult>, ErrorService> {
    let services = state.services().await?;
    let result = services.commands.execute(&services.chat_store, auth.id, request.chat_id, request.input).await?;
    Ok(Json(result))
}
