use std::sync::Arc;

use axum::{extract::State, http::StatusCode, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    facade::launch::MANAGED_PROVIDER,
    routes::auth::OwnerUser,
    services::{error::ErrorService, launch_store::LaunchInput},
    state::AppState,
};

#[derive(Deserialize, ToSchema)]
pub(crate) struct BindEngineModelRequest {
    engine_id: i64,
    /// Model identifier stored in `llm_models` (defaults to the engine's `model_name` or slug).
    model_name: Option<String>,
    /// Friendly name shown in the model picker (defaults to the engine's name).
    display_name: Option<String>,
    /// Launch profile name created under the model (defaults to the engine's name).
    profile_name: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct BindEngineModelOut {
    model_id: i64,
    model: String,
    display_name: Option<String>,
    profile_id: i64,
    profile_name: String,
}

/// Owner-only. Registers a model backed by a custom engine preset (no `.gguf` inside `model_dir`
/// required) and attaches a launch profile pointing at that engine, so chats can immediately select
/// and auto-swap to it.
#[utoipa::path(
    post,
    path = "/api/engines/bind_model",
    tag = "engines",
    request_body = BindEngineModelRequest,
    responses(
        (status = 201, description = "Model and launch profile bound to the engine", body = BindEngineModelOut),
        (status = 400, description = "Invalid model or profile name", body = crate::services::error::ErrorBody),
        (status = 403, description = "Only the owner can register engine models", body = crate::services::error::ErrorBody),
        (status = 404, description = "No such engine", body = crate::services::error::ErrorBody),
        (status = 409, description = "That model already has a profile with that name", body = crate::services::error::ErrorBody),
    ),
)]
pub async fn bind_engine_model(
    State(state): State<Arc<AppState>>,
    _owner: OwnerUser,
    Json(body): Json<BindEngineModelRequest>,
) -> Result<(StatusCode, Json<BindEngineModelOut>), ErrorService> {
    let services = state.services().await?;
    let engine = services.engine_store.get(body.engine_id).await?;

    let model_name = body
        .model_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| (!engine.model_name.is_empty()).then(|| engine.model_name.clone()))
        .unwrap_or_else(|| format!("engine:{}", slug(&engine.name)));

    let display_name = body
        .display_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(engine.name.clone()));

    let profile_name = body
        .profile_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| engine.name.clone());

    let model = services.model_store.ensure(MANAGED_PROVIDER, &model_name).await?;
    services.model_store.set_display_name(model.id, display_name.clone()).await?;

    // If this exact (model, engine) binding already exists, return it cleanly; otherwise create one.
    let existing = services.launch_store.list(Some(model.id)).await?;
    if let Some(found) = existing.iter().find(|p| p.engine_id == Some(engine.id)) {
        return Ok((
            StatusCode::CREATED,
            Json(BindEngineModelOut {
                model_id: model.id,
                model: model.name,
                display_name,
                profile_id: found.id,
                profile_name: found.name.clone(),
            }),
        ));
    }

    let profile = services
        .launch_store
        .create(
            model.id,
            LaunchInput {
                engine_id: Some(engine.id),
                name: profile_name,
                context_length: engine.context_length,
                mtp: false,
                ..LaunchInput::default()
            },
        )
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(BindEngineModelOut {
            model_id: model.id,
            model: model.name,
            display_name,
            profile_id: profile.id,
            profile_name: profile.name,
        }),
    ))
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() { "custom".into() } else { trimmed.to_string() }
}
