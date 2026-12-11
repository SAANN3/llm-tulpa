use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tool_derive::ToolParams;

use crate::plugins::knowledge::skills::store::SkillStore;
use crate::tools::base::{PropertyInfo, PropertyType, Tool, ToolContext, ToolError, ToolParams};

pub struct UnpinTool {
    pub store: Arc<SkillStore>,
}

#[derive(Deserialize, ToolParams)]
struct UnpinArgs {
    #[tool(description = "The skill's name, as pinned into this chat's instructions.")]
    name: String,
}

#[async_trait]
impl Tool for UnpinTool {
    fn function_name(&self) -> &str {
        "skills.unpin"
    }

    fn description(&self) -> &str {
        "Removes a skill from this chat's instructions. Only does something when this account pins skills into the \
         system prompt; a skill that was read into the chat is already just a message."
    }

    fn required_properties(&self) -> Vec<PropertyInfo> {
        UnpinArgs::tool_properties()
    }

    async fn call_untyped(&self, data: Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        let args: UnpinArgs = serde_json::from_value(data)?;
        if !self.store.pins_skills(ctx.user_id).await.map_err(|e| ToolError::FailedUnknown(e.to_string()))? {
            return Ok(serde_json::json!({"removed": false, "reason": "this account reads skills into the chat instead of pinning them"}));
        }
        let removed = self.store.unpin(ctx.chat_id, &args.name).await.map_err(|e| ToolError::FailedUnknown(e.to_string()))?;
        Ok(serde_json::json!({"name": args.name, "removed": removed}))
    }
}
