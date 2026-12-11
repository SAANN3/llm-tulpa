use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tool_derive::ToolParams;

use crate::services::memory_store::merge::{normalize, Candidate, MAX_ENTRY_CHARS};
use crate::services::memory_store::Category;
use crate::tools::base::{PropertyInfo, PropertyType, Tool, ToolContext, ToolError, ToolParams};

/// A quote shorter than this proves nothing, the same bar a fold uses.
const MIN_QUOTE_CHARS: usize = 6;

pub struct RememberTool;

impl RememberTool {
    pub const NAME: &'static str = "chat.remember";
}

#[derive(Deserialize, ToolParams)]
struct RememberArgs {
    #[tool(description = "about_you (who the user is), preferences (how they want things done), or misc.")]
    category: String,
    #[tool(description = "One short sentence to keep, at most 200 characters, and nothing beyond what the quote says.")]
    text: String,
    #[tool(description = "The user's own words from this chat that the sentence rests on, copied from one of their messages.")]
    quote: String,
}

#[async_trait]
impl Tool for RememberTool {
    fn function_name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Saves one fact about the user for other conversations, in the same memory a summary writes (about them, how they \
         like things done, or something else lasting). Call it only when the user asks you to remember that fact. Do not \
         call it for this task, a guess, a secret, or anything they did not ask to keep. The quote must be their own words \
         from this chat, and the sentence must not add anything the quote does not say. It is not added to this chat's \
         prompt until the next summary, or until a new chat; the messages here already have it."
    }

    fn required_properties(&self) -> Vec<PropertyInfo> {
        RememberArgs::tool_properties()
    }

    async fn call_untyped(&self, data: Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        let args: RememberArgs = serde_json::from_value(data)?;
        let Some(store) = &ctx.memory else {
            return Err(ToolError::FailedUnknown("this chat does not keep a memory".to_string()));
        };
        let chat = ctx.chat_store.chat(ctx.chat_id).await.map_err(|e| ToolError::FailedUnknown(format!("{e:?}")))?;
        if chat.parent_chat_id.is_some() {
            return Err(ToolError::FailedUnknown("a sub-agent's chat does not write memory".to_string()));
        }
        if chat.agent_policy.as_ref().is_some_and(|policy| !policy.write_memory) {
            return Err(ToolError::FailedUnknown("memory writing is off for this chat".to_string()));
        }
        let prefs = ctx.settings.memory_prefs(ctx.user_id).await.map_err(|e| ToolError::FailedUnknown(format!("{e:?}")))?;
        if !prefs.enabled {
            return Err(ToolError::FailedUnknown("memory is off; the user turns it on in Settings, Profile".to_string()));
        }
        let Some(category) = Category::parse(&args.category) else {
            return Err(ToolError::FailedUnknown("category is about_you, preferences or misc".to_string()));
        };
        let text = args.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || text.chars().count() > MAX_ENTRY_CHARS {
            return Err(ToolError::FailedUnknown(format!("the sentence must be 1 to {MAX_ENTRY_CHARS} characters")));
        }
        let quote = args.quote.split_whitespace().collect::<Vec<_>>().join(" ");
        if normalize(&quote).chars().count() < MIN_QUOTE_CHARS {
            return Err(ToolError::FailedUnknown("the quote is too short to show the user said it".to_string()));
        }
        let messages = ctx.chat_store.messages_after(ctx.chat_id, 0).await.map_err(|e| ToolError::FailedUnknown(format!("{e:?}")))?;
        let user_text = normalize(&messages.iter().filter(|message| message.role == "user").map(|message| message.content.as_str()).collect::<Vec<_>>().join("\n"));
        if !user_text.contains(&normalize(&quote)) {
            return Err(ToolError::FailedUnknown("that quote is not in the user's messages in this chat".to_string()));
        }
        let learned = store
            .learn(ctx.user_id, ctx.chat_id, vec![Candidate { category, text, quote, replaces: None }], prefs.max_entries)
            .await
            .map_err(|e| ToolError::FailedUnknown(format!("{e:?}")))?;
        let kept = match (learned.added, learned.replaced, learned.skipped) {
            (0, 0, _) => "not kept: it repeats something already remembered, or it was empty",
            (_, 1, _) => "corrected an entry the memory already had",
            _ => "saved",
        };
        Ok(serde_json::json!({"result": kept, "added": learned.added, "replaced": learned.replaced, "skipped": learned.skipped}))
    }
}
