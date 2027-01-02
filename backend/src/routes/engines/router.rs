use std::sync::Arc;

use axum::{
    routing::{get, post},
    Router,
};
use utoipa::OpenApi;

use crate::services::engine_store::{EngineKind, EngineThinking};
use crate::services::llama_runtime::EngineProbe;
use crate::state::AppState;

use super::bind_model::*;
use super::create::*;
use super::delete::*;
use super::dto::*;
use super::list::*;
use super::start::*;
use super::test::*;
use super::update::*;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(list_engines).post(create_engine))
        .route("/update", post(update_engine))
        .route("/delete", post(delete_engine))
        .route("/start", post(start_engine))
        .route("/test", post(test_engine))
        .route("/bind_model", post(bind_engine_model))
}

#[derive(OpenApi)]
#[openapi(
    paths(list_engines, create_engine, update_engine, delete_engine, start_engine, test_engine, bind_engine_model),
    components(schemas(
        EngineKind,
        EngineThinking,
        EngineOut,
        EngineIn,
        EnginesOut,
        UpdateEngineRequest,
        DeleteEngineRequest,
        StartEngineRequest,
        TestEngineRequest,
        BindEngineModelRequest,
        BindEngineModelOut,
        EngineProbe,
    )),
)]
pub struct ApiDoc;
