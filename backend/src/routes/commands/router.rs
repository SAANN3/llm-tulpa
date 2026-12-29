use std::sync::Arc;

use axum::{Router, routing::{get, post}};
use utoipa::OpenApi;

use super::{execute::*, list::*};
use crate::{commands::{CommandDefinition, CommandInput, CommandResult}, state::AppState};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(list_commands))
        .route("/execute", post(execute_command))
}

#[derive(OpenApi)]
#[openapi(
    paths(list_commands, execute_command),
    components(schemas(CommandDefinition, CommandInput, CommandResult, ExecuteCommand)),
)]
pub struct ApiDoc;
