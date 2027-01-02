use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use crate::services::launch_store::{LaunchInput, LaunchProfile};

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// A launch profile as the API shows it.
#[derive(Serialize, ToSchema)]
pub(crate) struct LaunchProfileOut {
    pub(crate) id: i64,
    pub(crate) model_id: i64,
    /// Custom engine id (`null` means the built-in managed llama.cpp runtime)
    pub(crate) engine_id: Option<i64>,
    /// Display name of the selected custom engine (`null` for built-in llama.cpp)
    pub(crate) engine_name: Option<String>,
    /// The model's identity (a file name for llama.cpp) and its provider, so a list needs no join.
    pub(crate) model: String,
    pub(crate) provider: String,
    pub(crate) name: String,
    pub(crate) mmproj_file: Option<String>,
    /// Whether the projector runs on the GPU or, when `false`, the CPU
    pub(crate) mmproj_gpu: bool,
    /// `null` sizes the context to free memory
    pub(crate) context_length: Option<i32>,
    pub(crate) cache_type_k: String,
    pub(crate) cache_type_v: String,
    pub(crate) flash_attn: bool,
    pub(crate) gpu_layers: i32,
    pub(crate) mtp: bool,
    pub(crate) spec_draft_n_max: i32,
    pub(crate) ngram_match: i32,
    pub(crate) ngram_min: i32,
    pub(crate) ngram_max: i32,
    pub(crate) extra_args: String,
}

impl LaunchProfileOut {
    pub(crate) fn new(profile: LaunchProfile, model: String, provider: String, engine_name: Option<String>) -> Self {
        Self {
            id: profile.id,
            model_id: profile.model_id,
            engine_id: profile.engine_id,
            engine_name,
            model,
            provider,
            name: profile.name,
            mmproj_file: profile.mmproj_file,
            mmproj_gpu: profile.mmproj_gpu,
            context_length: profile.context_length,
            cache_type_k: profile.cache_type_k,
            cache_type_v: profile.cache_type_v,
            flash_attn: profile.flash_attn,
            gpu_layers: profile.gpu_layers,
            mtp: profile.mtp,
            spec_draft_n_max: profile.spec_draft_n_max,
            ngram_match: profile.ngram_match,
            ngram_min: profile.ngram_min,
            ngram_max: profile.ngram_max,
            extra_args: profile.extra_args,
        }
    }
}

/// What a request sets on a profile. On create, a field left out takes the default; on update it
/// keeps its current value, except `mmproj_file` and `context_length`, which are replaced as sent
/// (`null` clears them: no projector, and a context sized to free memory). `engine_id` preserves
/// its current value when omitted and clears to built-in llama.cpp when sent as `null`.
#[derive(Deserialize, ToSchema)]
pub(crate) struct LaunchProfileIn {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<i64>)]
    pub(crate) engine_id: Option<Option<i64>>,
    pub(crate) name: Option<String>,
    pub(crate) mmproj_file: Option<String>,
    pub(crate) mmproj_gpu: Option<bool>,
    pub(crate) context_length: Option<i32>,
    pub(crate) cache_type_k: Option<String>,
    pub(crate) cache_type_v: Option<String>,
    pub(crate) flash_attn: Option<bool>,
    pub(crate) gpu_layers: Option<i32>,
    pub(crate) mtp: Option<bool>,
    pub(crate) spec_draft_n_max: Option<i32>,
    pub(crate) ngram_match: Option<i32>,
    pub(crate) ngram_min: Option<i32>,
    pub(crate) ngram_max: Option<i32>,
    pub(crate) extra_args: Option<String>,
}

impl LaunchProfileIn {
    /// The settings this request describes, with whatever it left out taken from `base`.
    pub(crate) fn over(self, base: LaunchInput) -> LaunchInput {
        LaunchInput {
            engine_id: self.engine_id.unwrap_or(base.engine_id),
            name: self.name.unwrap_or(base.name),
            mmproj_file: self.mmproj_file,
            mmproj_gpu: self.mmproj_gpu.unwrap_or(base.mmproj_gpu),
            context_length: self.context_length,
            cache_type_k: self.cache_type_k.unwrap_or(base.cache_type_k),
            cache_type_v: self.cache_type_v.unwrap_or(base.cache_type_v),
            flash_attn: self.flash_attn.unwrap_or(base.flash_attn),
            gpu_layers: self.gpu_layers.unwrap_or(base.gpu_layers),
            mtp: self.mtp.unwrap_or(base.mtp),
            spec_draft_n_max: self.spec_draft_n_max.unwrap_or(base.spec_draft_n_max),
            ngram_match: self.ngram_match.unwrap_or(base.ngram_match),
            ngram_min: self.ngram_min.unwrap_or(base.ngram_min),
            ngram_max: self.ngram_max.unwrap_or(base.ngram_max),
            extra_args: self.extra_args.unwrap_or(base.extra_args),
        }
    }
}

impl From<LaunchProfile> for LaunchInput {
    fn from(p: LaunchProfile) -> Self {
        Self {
            engine_id: p.engine_id,
            name: p.name,
            mmproj_file: p.mmproj_file,
            mmproj_gpu: p.mmproj_gpu,
            context_length: p.context_length,
            cache_type_k: p.cache_type_k,
            cache_type_v: p.cache_type_v,
            flash_attn: p.flash_attn,
            gpu_layers: p.gpu_layers,
            mtp: p.mtp,
            spec_draft_n_max: p.spec_draft_n_max,
            ngram_match: p.ngram_match,
            ngram_min: p.ngram_min,
            ngram_max: p.ngram_max,
            extra_args: p.extra_args,
        }
    }
}
