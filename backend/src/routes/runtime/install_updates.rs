use std::sync::Arc;

use axum::{extract::State, Json};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    routes::auth::OwnerUser,
    services::llama_install::LlamaInstaller,
    state::AppState,
};

/// What is installed compared with the release this app was tested with and the newest one on GitHub.
#[derive(Serialize, ToSchema)]
pub(crate) struct InstallUpdatesOut {
    /// The release this version of the app was tested with.
    pinned: String,
    /// The newest release tag, absent when GitHub could not be asked.
    latest: Option<String>,
    /// Why `latest` is absent.
    error: Option<String>,
}

/// Owner-only. Asks GitHub which llama.cpp release is current. Nothing is downloaded.
#[utoipa::path(
    get,
    path = "/api/runtime/install/updates",
    tag = "runtime",
    responses((status = 200, description = "Release tags", body = InstallUpdatesOut)),
)]
pub async fn install_updates(State(state): State<Arc<AppState>>, _owner: OwnerUser) -> Json<InstallUpdatesOut> {
    let pinned = LlamaInstaller::pinned_tag().to_string();
    match state.installer.newest_tag().await {
        Ok(latest) => Json(InstallUpdatesOut { pinned, latest: Some(latest), error: None }),
        Err(error) => Json(InstallUpdatesOut { pinned, latest: None, error: Some(error) }),
    }
}
