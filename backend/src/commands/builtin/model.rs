use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;

use crate::{
    commands::{Arguments, Command, CommandContext, CommandDefinition, CommandOption, CommandResult},
    facade::launch::LaunchFacade,
    literal::Literal,
    services::{chat_store::{Chat, ChatStore}, error::ErrorService},
    tools::base::{PropertyInfo, PropertyType},
};

pub(super) struct ModelCommand {
    definition: CommandDefinition,
    launches: Arc<LaunchFacade>,
    chats: Arc<ChatStore>,
}

impl ModelCommand {
    pub(super) fn new(launches: Arc<LaunchFacade>, chats: Arc<ChatStore>) -> Self {
        Self {
            definition: CommandDefinition::new("model", "Choose a model or switch this chat by name.", parameters()),
            launches,
            chats,
        }
    }
}

#[async_trait]
impl Command for ModelCommand {
    fn definition(&self) -> &CommandDefinition { &self.definition }

    async fn execute(&self, ctx: &CommandContext<'_>, args: Arguments) -> Result<CommandResult, ErrorService> {
        let chat = ctx.chat;
        if args.is_empty() {
            return choices(&self.launches, chat).await;
        }
        let Some(Literal::String(name)) = args.get("name") else {
            return Err(ErrorService::new(StatusCode::BAD_REQUEST, "expected a model name"));
        };
        let provider = match args.get("provider") {
            Some(Literal::String(provider)) => provider,
            _ => &chat.provider,
        };
        let model = self.launches.installed_model(provider, name).await?;
        if let Some(Literal::Integer(id)) = args.get("profile_id") {
            self.launches.model_for_call(chat.user_id, Some(model.id), Some(*id)).await?;
            self.chats.set_launch_profile(chat.id, *id).await?;
        } else {
            self.chats.set_model(chat.id, model.id).await?;
        }
        Ok(CommandResult::Text { text: format!("Chat model: {name} ({provider})") })
    }
}

fn parameters() -> Vec<PropertyInfo> {
    let optional = |name: &str, description: &str, property_type| PropertyInfo {
        name: name.into(),
        description: description.into(),
        property_type,
        required: false,
    };
    vec![
        optional("name", "Exact installed model name. Quote names containing spaces.", PropertyType::String),
        optional("provider", "Defaults to the chat's current provider.", PropertyType::String),
        optional("profile_id", "Launch profile ID belonging to the selected model.", PropertyType::Integer),
    ]
}

async fn choices(launches: &LaunchFacade, chat: &Chat) -> Result<CommandResult, ErrorService> {
    let (models, profiles) = launches.registered_models().await?;
    let mut options = Vec::new();
    for model in models {
        let label = model.display_name.as_ref().unwrap_or(&model.name);
        let arguments = Arguments::from([
            ("name".into(), Literal::String(model.name.clone())),
            ("provider".into(), Literal::String(model.provider.clone())),
        ]);
        let start = options.len();
        for profile in profiles.iter().filter(|profile| profile.model_id == model.id) {
            let mut args = arguments.clone();
            args.insert("profile_id".into(), Literal::Integer(profile.id));
            options.push(CommandOption {
                label: format!("{label} · {}", profile.name),
                selected: chat.launch_profile_id == Some(profile.id),
                arguments: args,
            });
        }
        if options.len() == start {
            options.push(CommandOption {
                label: format!("{label} ({})", model.provider),
                selected: chat.model_id == model.id,
                arguments,
            });
        }
    }
    Ok(CommandResult::Select { title: "Choose a model".into(), options })
}
