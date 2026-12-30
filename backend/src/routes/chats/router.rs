use std::sync::Arc;

use axum::{
    routing::{get, post},
    Router,
};
use utoipa::OpenApi;

use crate::services::tool_selection_store::ToolMode;
use crate::services::tools::ToolCatalogEntry;
use crate::state::AppState;

use super::context::*;
use super::create::*;
use super::delete::*;
use super::edit_facts::*;
use super::edit_notes::*;
use super::edit_summary::*;
use super::export::*;
use super::find::*;
use super::fork::*;
use super::get::*;
use super::messages::*;
use super::recent_models::*;
use super::rename::*;
use super::rewind::*;
use super::search::*;
use super::set_folder::*;
use super::set_model::*;
use super::set_profile::*;
use super::set_seen::*;
use super::available_tools::*;
use super::get_tools::*;
use super::set_tools::*;
use super::unseen::*;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(get_chats).post(create_chat).delete(delete_chat))
        .route("/fork", post(fork_chat))
        .route("/rename", post(rename_chat))
        .route("/rewind", post(rewind_chat))
        .route("/model", post(set_model))
        .route("/profile", post(set_profile))
        .route("/seen", post(set_seen))
        .route("/tools", get(get_tools).post(set_tools))
        .route("/available_tools", get(available_tools))
        .route("/folder", post(set_folder))
        .route("/messages", get(get_messages))
        .route("/search", get(search_messages))
        .route("/find", get(find_chats))
        .route("/export", get(export_chat))
        .route("/recent_models", get(recent_models))
        .route("/context", get(chat_context))
        .route("/facts", post(edit_facts))
        .route("/summary", post(edit_summary))
        .route("/notes", post(edit_notes))
        .route("/unseen", get(unseen_chats))
}

#[derive(OpenApi)]
#[openapi(
    paths(get_chats, create_chat, delete_chat, fork_chat, rename_chat, rewind_chat, set_model, set_profile, set_seen, get_tools, set_tools, available_tools, set_folder, get_messages, search_messages, find_chats, export_chat, recent_models, chat_context, edit_facts, edit_summary, edit_notes, unseen_chats),
    components(schemas(
        ToolMode,
        ChatOut,
        ChatListOut,
        GetChatsResponse,
        CreateChatRequest,
        ForkChatRequest,
        RenameChatRequest,
        RewindChatRequest,
        RewindChatResponse,
        SetModelRequest,
        SetProfileRequest,
        SetToolsRequest,
        ToolChoiceOut,
        ToolCatalogEntry,
        AvailableToolsOut,
        SetSeenRequest,
        SetFolderRequest,
        MessageToolCallOut,
        MessageOut,
        MessagesResponse,
        MessageSearchOut,
        MessageSearchResponse,
        ChatFindMessageOut,
        ChatFindOut,
        FindChatsResponse,
        ExportFormatParam,
        AttachmentModeParam,
        RecentModelOut,
        RecentModelsResponse,
        ContextPartKindOut,
        ContextPartOut,
        ChatMemoryOut,
        ChatContextResponse,
        EditFactsRequest,
        EditSummaryRequest,
        EditNotesRequest,
        UnseenChatsResponse,
    )),
)]
pub struct ApiDoc;
