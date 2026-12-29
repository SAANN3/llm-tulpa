use std::sync::Arc;

use serde_json::Value;

use crate::{
    services::error::ErrorService,
    tools::base::{PropertyInfo, Tool, ToolContext, ToolError},
};

use super::registry::{Registrable, Registry, RegistryControl};
pub use super::registry::RegistryError as ToolServiceError;

pub type ToolService = Registry<dyn Tool>;
pub type ToolControl = RegistryControl<dyn Tool>;

impl Registrable for dyn Tool {
    fn registration_name(&self) -> &str { self.function_name() }

    fn validate_registration(&self) -> Result<(), String> {
        for property in self.required_properties() {
            property.property_type.check_options()?;
        }
        Ok(())
    }
}

impl ToolService {
    pub async fn get_tool(&self, user_id: i64, function_name: &str) -> Option<Arc<dyn Tool>> {
        self.get(user_id, function_name).await
    }

    pub async fn snapshot_tools(&self, user_id: i64) -> Vec<Arc<dyn Tool>> {
        self.snapshot(user_id).await
    }

    pub async fn call_tool(&self, function_name: &str, data: Value, ctx: &ToolContext) -> Result<Value, ToolError> {
        let tool = self.get_tool(ctx.user_id, function_name).await.ok_or_else(|| {
            ToolError::FailedUnknown(format!("no tool named '{function_name}'"))
        })?;
        PropertyInfo::check_choices(&tool.required_properties(), &data).map_err(ToolError::FailedUnknown)?;
        tool.call_untyped(data, ctx).await
    }

    /// Every tool this user can be sent, with the same argument schema the model sees. Already in name order.
    pub async fn catalog(&self, user_id: i64) -> Vec<ToolCatalogEntry> {
        self.snapshot_tools(user_id)
            .await
            .into_iter()
            .map(|tool| ToolCatalogEntry { name: tool.function_name().to_string(), description: tool.description().to_string(), properties: tool.required_properties() })
            .collect()
    }
}

impl From<ToolError> for ErrorService {
    fn from(err: ToolError) -> Self {
        ErrorService::internal(err.to_string())
    }
}

/// The same user-scoped definitions used by chat selection and workflow validation.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct ToolCatalogEntry {
    pub name: String,
    pub description: String,
    pub properties: Vec<PropertyInfo>,
}
