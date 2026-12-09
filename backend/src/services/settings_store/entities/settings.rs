use sea_orm::entity::prelude::*;

/// Per-user settings, 1:1 with `users` (replaces the old single global row). The primary
/// key is the owning `user_id`.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "user_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: i64,
    pub name: Option<String>,
    /// UTC offset in whole hours (e.g. `-5`, `9`), not an IANA timezone name.
    pub timezone: Option<i16>,
    pub notifications_enabled: bool,
    pub theme: Option<String>,
    pub language: String,
    /// The model this user's new chats default to (`llm_models.id`). The provider is
    /// reached through the model, not stored here.
    pub active_model_id: Option<i64>,
    /// The launch profile (`launch_profiles.id`) of that model new chats start on; `NULL` means the
    /// model's first profile.
    pub active_profile_id: Option<i64>,
    /// The user's own system prompt, replacing the built-in default for their chats —
    /// `NULL` means the hardcoded default applies.
    pub system_prompt: Option<String>,
    /// Whether that prompt is added after the built-in one instead of replacing it.
    pub system_prompt_append: bool,
    /// Whether the model learns things about the user from their chats and has them in new chats' prompts.
    pub memory_enabled: bool,
    /// At most this many entries the model has written are kept in the user's memory.
    pub memory_max_entries: i32,
    /// How many characters of the memory a chat's system prompt takes.
    pub memory_slice_chars: i32,
    /// Whether tool-permission prompts are approved automatically instead of waiting for the user.
    pub auto_confirm: bool,
    /// Whether old thinking traces in a long chat are shortened to their tail at the compaction trigger.
    pub trim_old_thinking: bool,
    /// `blacklist` or `whitelist`: the tool selection a new chat copies when the request does not name one.
    pub tool_mode: String,
    /// Whether the model suggests, after a reply, what the user might write next.
    pub suggest_next: bool,
    /// The home page asks the model for a greeting. Off, it picks from `static_greeting` (a JSON array of lines).
    pub generate_greeting: bool,
    pub static_greeting: String,
    /// The home page asks the model for a placeholder line. Off, it picks from `static_placeholder` (a JSON array of lines).
    pub generate_placeholder: bool,
    pub static_placeholder: String,
    /// `fraction`: fold at `fold_fraction` of the window. `tokens`: fold at `fold_tokens`.
    pub fold_mode: String,
    pub fold_fraction: f64,
    pub fold_tokens: i32,
    /// How many model calls one turn may make before it is stopped; `NULL` for no limit.
    pub max_turn_steps: Option<i32>,
    /// The user's Hugging Face access token, for downloading gated models.
    pub hf_token: Option<String>,
    /// The speech-to-text model (`stt::catalog` id) their voice input uses; `NULL` means the first installed one.
    pub stt_model: Option<String>,
    /// The language their voice input is spoken in (a code such as `ru`); `NULL` means the model finds it out.
    pub stt_language: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
