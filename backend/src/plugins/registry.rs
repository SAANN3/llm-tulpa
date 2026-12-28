use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::RwLock;
use tower::ServiceExt;
use utoipa::ToSchema;

use super::blueprint::{NodeRegistration, check_definitions};
use super::base::{Plugin, PluginBuilder, PluginError};
use super::env::{PluginEnv, PluginHost};
use super::schema::{self, PluginSchema};
use super::tab::{valid_tab_id, PluginTab, TabFile, TabLayout, RESERVED_TAB_IDS};
use crate::tools::base::{PropertyInfo, PropertyType};
use crate::services::error::ErrorService;
use crate::services::plugin_settings_store::{PluginSettingsStore, PluginSettingsStoreErrors};
use crate::services::tools::ToolService;
use crate::facade::blueprint::definition::NodeKind;

/// Identifies one plugin instance: (plugin_name, plugin_subname) — e.g.
/// ("messaging", "vk"). `plugin_name` groups instances that share an API shape and
/// settings contract; `plugin_subname` picks the concrete implementation.
pub type PluginKey = (String, String);

/// One entry in `PluginRegistry::list`'s output — everything the frontend's plugin
/// list needs to render a row (name/subname, enabled state, current settings) without
/// exposing the registry's own internal `PluginEntry`.
#[derive(Serialize, ToSchema)]
pub struct PluginInfo {
    pub plugin_name: String,
    pub plugin_subname: String,
    pub enabled: bool,
    #[schema(value_type = Object)]
    pub settings: Option<Value>,
    /// Owner-only recovery data. Rejected settings do not make a plugin ready to enable.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Object)]
    pub rejected_settings: Option<Value>,
    /// What the plugin does, in one short line
    pub summary: String,
    /// Whether the plugin has chats of its own, so a model can be chosen for them
    pub uses_agent: bool,
    /// The model the owner chose for the plugin's chats; `None` leaves them on the model they have. Filled in by the list
    /// route, which has the model store; the registry knows nothing of models.
    pub model: Option<PluginModelInfo>,
}

/// A model chosen for a plugin's chats
#[derive(Serialize, ToSchema)]
pub struct PluginModelInfo {
    pub provider: String,
    pub model: String,
    /// The launch profile chosen with it (llama.cpp models only)
    pub launch_profile_id: Option<i64>,
}

struct PluginEntry {
    rejected_settings: Option<Value>,
    /// Kept alongside the live instance so a settings change can rebuild it later
    /// (see `PluginBuilder::build`) without the registry needing to know anything
    /// plugin-type-specific.
    builder: Arc<dyn PluginBuilder>,
    /// What the builder is given on every build of this plugin, made once at registration.
    env: PluginEnv,
    /// `None` until settings exist for this plugin — e.g. right after first startup,
    /// before the user has ever filled in VK's token. A plugin is known to the
    /// registry (listed, has a builder/schema to render a settings form from) well
    /// before it necessarily has an instance to run.
    plugin: Option<Arc<dyn Plugin>>,
    /// `plugin.api_router()`, built once at the same time as `plugin` and kept until
    /// the next rebuild — not rebuilt per request. `Router` is cheap to `Clone`
    /// (internally `Arc`-based), so handing one out to a proxy on every request is just
    /// a pointer bump, but building one from scratch involves constructing the whole
    /// route-matching tree, which there's no reason to redo when nothing changed since
    /// the last request. Always `Some` exactly when `plugin` is.
    router: Option<Router>,
    /// Invariant enforced by `register`/`set_enabled`: this can only be `true` when
    /// `plugin` is `Some` — nothing without settings is ever "enabled".
    enabled: bool,
}

/// Holds every registered plugin instance, keyed by `PluginKey`. Route mounting and
/// persisting settings to the database are done (see `store` below and
/// `PluginSettingsStore`); `register`/`update_settings`/`set_enabled` below all call
/// `Plugin::on_enabled`/`on_disabled` themselves wherever a plugin's running state
/// actually changes, so nothing outside this module ever needs to call them directly.
/// When a plugin is enabled/disabled, its `tools()` are registered/unregistered in
/// `ToolService` so the agent's tool set updates on the next turn without a restart.
pub struct PluginRegistry {
    entries: RwLock<HashMap<PluginKey, PluginEntry>>,
    /// The only thing outside this module that ever talks to `PluginSettingsStore` —
    /// every read/write goes through `register`/`update_settings`/`set_enabled` below,
    /// so nothing else in the app needs to know the store exists.
    store: Arc<PluginSettingsStore>,
    /// The shared tool service — updated whenever a plugin is enabled or disabled.
    tools: Arc<ToolService>,
    /// Brings the tables a plugin declares up to date before it is registered.
    schema: Arc<PluginSchema>,
    /// What a plugin registered after start-up is given, kept from `register_many`
    host: OnceLock<PluginHost>,
}

/// The sections as one text: each trimmed and an empty one left out, in the order of the plugins' keys. A section is never
/// cut: whoever enabled the plugin chose what it adds to the prompt. The registry's map has no order of its own and two runs of the backend list it differently,
/// so the order has to come from here: a different one would make the model server read the whole chat again.
fn join_sections(mut sections: Vec<(PluginKey, String)>) -> Option<String> {
    sections.sort_by(|(a, _), (b, _)| a.cmp(b));
    let texts: Vec<String> = sections
        .into_iter()
        .map(|(_, text)| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n\n"))
}

impl PluginRegistry {
    async fn rollback_activation(plugin: &Arc<dyn Plugin>, env: &PluginEnv) {
        // Preserve the activation error; teardown is best effort, but published state must be revoked.
        let _ = plugin.on_disabled().await;
        env.tools.end_instance().await;
        env.events.end_instance().await;
    }

    fn prepare_settings(schema: &[PropertyInfo], settings: &mut Value) -> Result<(), PluginError> {
        for field in schema {
            if let PropertyType::Enum { default, .. } = &field.property_type {
                if settings.get(&field.name).is_none() {
                    if let Some(value) = default {
                        let object = settings.as_object_mut().ok_or_else(|| PluginError::InvalidState("expected settings object".into()))?;
                        object.insert(field.name.clone(), Value::String(value.clone()));
                    } else if field.required {
                        return Err(PluginError::InvalidState(format!("setting '{}' is required", field.name)));
                    }
                }
            }
        }
        PropertyInfo::check_choices(schema, settings).map_err(PluginError::InvalidState)
    }

    async fn activate(plugin: &Arc<dyn Plugin>, env: &PluginEnv) -> Result<(), PluginError> {
        env.events.attach(plugin);
        if let Err(error) = plugin.on_enabled().await {
            Self::rollback_activation(plugin, env).await;
            return Err(error);
        }
        Ok(())
    }

    async fn publish(env: &PluginEnv, plugin: &Arc<dyn Plugin>) -> Result<(), PluginError> {
        let result = async {
            check_definitions(&plugin.blueprint_nodes()).map_err(PluginError::InvalidState)?;
            env.tools.replace_global(plugin.tools()).await.map_err(PluginError::from)
        }.await;
        if result.is_err() { Self::rollback_activation(plugin, env).await; }
        result
    }

    pub async fn blueprint_nodes(&self) -> Vec<NodeRegistration> {
        let entries = self.entries.read().await;
        let mut nodes: Vec<_> = entries.iter().filter(|(_, e)| e.enabled).flat_map(|((name, subname), entry)| {
            entry.plugin.iter().flat_map(|plugin| plugin.blueprint_nodes()).map(|definition| NodeRegistration {
                plugin_name: name.clone(), plugin_subname: subname.clone(), definition,
            })
        }).collect();
        nodes.sort_by(|a,b| (&a.plugin_name,&a.plugin_subname,&a.definition.node_type,a.definition.version).cmp(&(&b.plugin_name,&b.plugin_subname,&b.definition.node_type,b.definition.version)));
        nodes
    }

    pub async fn blueprint_handler(&self, node: &NodeKind) -> Option<(Arc<dyn Plugin>, NodeRegistration)> {
        let NodeKind::Plugin { plugin_name, plugin_subname, .. } = node else { return None };
        let entries = self.entries.read().await;
        let plugin = entries.get(&Self::key(plugin_name, plugin_subname)).filter(|e| e.enabled)?.plugin.clone()?;
        let registration = plugin.blueprint_nodes().into_iter().map(|definition| NodeRegistration {
            plugin_name: plugin_name.clone(), plugin_subname: plugin_subname.clone(), definition,
        }).find(|r| r.matches(node))?;
        Some((plugin, registration))
    }

    pub fn new(store: Arc<PluginSettingsStore>, tools: Arc<ToolService>, schema: Arc<PluginSchema>) -> Self {
        Self { entries: RwLock::new(HashMap::new()), store, tools, schema, host: OnceLock::new() }
    }

    /// Registers a plugin under the builder's own `(plugin_name, plugin_subname)`.
    /// `initial_settings`/`enabled` are only what to fall back to when nothing's been
    /// persisted for this key before — whatever `PluginSettingsStore` actually has
    /// takes precedence, so a restart restores what was really configured last instead
    /// of silently resetting to the caller's own default every time. `initial_settings`
    /// ending up `None` (no persisted settings, and the caller passed none either) is
    /// normal for a plugin that's known to exist but hasn't been configured yet — it's
    /// stored with no live instance and `enabled` forced to `false`, since there's
    /// nothing to run. Passing `enabled: true` with no settings anywhere is a caller
    /// bug, not a state that gets silently corrected — it's rejected instead. If this
    /// restores a plugin that was persisted as enabled (e.g. a Telegram bot that was
    /// running before the last restart), `on_enabled` is called on the freshly built
    /// instance before it's inserted — otherwise a restart would silently leave a
    /// plugin marked enabled with no actual background work running.
    pub async fn register(
        &self,
        builder: Arc<dyn PluginBuilder>,
        env: PluginEnv,
        initial_settings: Option<Value>,
        enabled: bool,
    ) -> Result<(), PluginError> {
        let plugin_name = builder.plugin_name().to_string();
        let plugin_subname = builder.plugin_subname().to_string();

        // The plugin's own tables come first: what it stored has to be there whether or not it is enabled
        let prefix = schema::prefix(&plugin_name, &plugin_subname).map_err(|e| PluginError::Schema(e.to_string()))?;
        let steps = builder.migrations(&prefix);
        if builder.own_schema() {
            self.schema.prepare_own_schema(&plugin_name, &plugin_subname).await.map_err(|e| PluginError::Schema(e.to_string()))?;
        }
        if !steps.is_empty() {
            let applied = if builder.own_schema() {
                self.schema.apply_in_own_schema(&plugin_name, &plugin_subname, &steps).await
            } else {
                self.schema.apply(&plugin_name, &plugin_subname, &steps).await
            }
            .map_err(|e| PluginError::Schema(e.to_string()))?;
            if applied > 0 {
                tracing::info!("plugin {plugin_name}/{plugin_subname}: {applied} database step(s) applied");
            }
        }

        let (initial_settings, enabled) = match self.store.get(&plugin_name, &plugin_subname).await? {
            Some(persisted) => (Some(persisted.settings), persisted.enabled),
            None => (initial_settings, enabled),
        };

        // A plugin with an empty settings schema takes no configuration at all — it
        // would otherwise be stuck permanently unconfigured (`plugin: None`), since
        // nothing would ever call `update_settings` for it to produce the `Some` this
        // needs to build an instance and become enableable.
        let schema = builder.settings_schema();
        for field in &schema {
            field.property_type.check_options().map_err(PluginError::InvalidState)?;
        }
        let mut initial_settings = initial_settings.or_else(|| {
            schema.is_empty().then(|| Value::Object(Default::default()))
        });

        if enabled && initial_settings.is_none() {
            return Err(PluginError::FailedUnknown(
                "cannot register a plugin as enabled with no settings".to_string(),
            ));
        }

        // Stored settings the builder now rejects (a schema that changed since they were
        // saved, say) must not take the whole backend down with them: the plugin stays listed,
        // unconfigured and disabled, and its settings form can be filled in again. What's
        // stored is left as it was, not overwritten with nothing.
        let mut restore_failed = false;
        let (plugin, router) = match initial_settings.as_mut() {
            Some(settings) => match async {
                Self::prepare_settings(&schema, settings)?;
                builder.build(settings.clone(), &env).await
            }.await {
                Ok(plugin) => {
                    let router = plugin.api_router();
                    (Some(plugin), Some(router))
                }
                Err(e) => {
                    tracing::warn!("stored settings for {plugin_name}/{plugin_subname} were rejected ({e:?}); leaving it unconfigured");
                    restore_failed = true;
                    (None, None)
                }
            },
            None => (None, None),
        };
        let mut enabled = enabled && !restore_failed;
        // A plugin that was on and cannot be switched on again (an external one whose program is gone, say) must not stop the
        // backend from starting: it is left off, and what is stored for it is left as it was so that the next start tries again
        let mut left_off = false;

        if enabled {
            if let Some(plugin) = &plugin {
                if let Err(e) = Self::activate(plugin, &env).await {
                    tracing::error!("plugin {plugin_name}/{plugin_subname} could not be switched on again: {e}; leaving it off");
                    enabled = false;
                    left_off = true;
                }
            }
        }
        if enabled {
            if let Some(plugin) = &plugin {
                // Register this plugin's tools in the shared ToolService.
                // If there's a collision (another plugin or built-in already owns that name),
                // undo on_enabled and leave this plugin disabled rather than crashing.
                if let Err(e) = Self::publish(&env, plugin).await {
                    tracing::warn!(
                        "could not register tools for {plugin_name}/{plugin_subname}: {e}; disabling plugin"
                    );
                    let enabled = false;
                    if let Some(settings) = initial_settings.filter(|_| !restore_failed) {
                        let _ = self.store.set(&plugin_name, &plugin_subname, settings, enabled).await;
                    }
                    let key = Self::key(&plugin_name, &plugin_subname);
                    self.entries.write().await.insert(key, PluginEntry { rejected_settings: None, builder, env, plugin: Some(plugin.clone()), router, enabled });
                    return Err(PluginError::from(e));
                }
            }
        }

        let rejected_settings = if restore_failed { initial_settings.take() } else { None };
        // Only persisted when there's actually something to persist — a plugin
        // registered with no settings at all (from either source) has nothing to write.
        if let Some(settings) = initial_settings.filter(|_| !restore_failed && !left_off) {
            match self.store.set(&plugin_name, &plugin_subname, settings, enabled).await {
                // First run: the owner account doesn't exist until the setup wizard's last step, and
                // a settings-less plugin registers before it. Nothing is lost — enabling or
                // reconfiguring the plugin later persists it, once there's an owner to attach it to.
                Err(PluginSettingsStoreErrors::NoOwner) => {}
                other => other?,
            }
        }

        let key = Self::key(&plugin_name, &plugin_subname);
        self.entries.write().await.insert(key, PluginEntry { rejected_settings, builder, env, plugin, router, enabled });
        Ok(())
    }

    /// Registers every builder in `builders` under its own key, in order — the way
    /// `main.rs` is meant to register the whole known plugin list at startup instead of
    /// calling `register` once per builder by hand. No `initial_settings`/`enabled` to
    /// pass per builder: `register` already prefers whatever `PluginSettingsStore` has
    /// persisted for that key over anything the caller supplies, so a plugin that was
    /// configured and enabled before a restart comes back that way regardless — this
    /// just needs to name every builder that exists, not know any of their defaults. The one default a builder has is
    /// `default_enabled`, used for a plugin with no settings and nothing stored yet.
    /// Stops at the first failure (an `Err` here means a real bug — e.g. two builders
    /// reporting the same key — not a per-plugin runtime condition to shrug off), except
    /// a plugin whose own database steps fail: that one is logged and left out.
    pub async fn register_many(&self, builders: Vec<Arc<dyn PluginBuilder>>, host: &PluginHost) -> Result<(), PluginError> {
        // Two builders under one key would replace each other and leave the first one's tasks running with nothing
        // watching them; like a tool name that two tools share, it is a mistake in the code, found at startup.
        let mut keys = std::collections::HashSet::new();
        for builder in &builders {
            if !keys.insert(Self::key(builder.plugin_name(), builder.plugin_subname())) {
                return Err(PluginError::FailedUnknown(format!(
                    "two plugins are registered as {}/{}",
                    builder.plugin_name(),
                    builder.plugin_subname()
                )));
            }
        }
        let _ = self.host.set(host.clone());
        for builder in builders {
            let label = format!("{}/{}", builder.plugin_name(), builder.plugin_subname());
            match self.register_with(builder, host).await {
                Ok(()) => {}
                // A plugin whose tables cannot be brought up to date is left out, not the whole backend: the rest still run
                Err(PluginError::Schema(why)) => tracing::error!("plugin {label} is not available: {why}"),
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }

    /// Registers one builder the way `register_many` does each of its own.
    async fn register_with(&self, builder: Arc<dyn PluginBuilder>, host: &PluginHost) -> Result<(), PluginError> {
        // A name that cannot be a folder or a table prefix is the plugin's own mistake: it is left out, not the backend
        let env = host.env_for(builder.plugin_name(), builder.plugin_subname())?;
        let on_by_default = builder.default_enabled() && builder.settings_schema().is_empty();
        self.register(builder, env, None, on_by_default).await
    }

    /// Registers a plugin while the backend runs (one added after start-up), with the same host `register_many` was given. A
    /// key that is taken is refused, not replaced: it would leave the first plugin's tasks running with nothing watching them.
    pub async fn register_late(&self, builder: Arc<dyn PluginBuilder>) -> Result<(), PluginError> {
        let host = self.host.get().ok_or_else(|| PluginError::InvalidState("the plugins have not been registered yet".to_string()))?;
        if self.contains(builder.plugin_name(), builder.plugin_subname()).await {
            return Err(PluginError::InvalidState(format!("{}/{} is already registered", builder.plugin_name(), builder.plugin_subname())));
        }
        self.register_with(builder, host).await
    }

    /// Forgets the stored settings and on/off state of a plugin that is not registered any more
    pub async fn forget_settings(&self, plugin_name: &str, plugin_subname: &str) -> Result<(), PluginError> {
        Ok(self.store.delete(plugin_name, plugin_subname).await?)
    }

    /// Removes a plugin's schema, role and ledger entry from the database
    pub async fn drop_database(&self, plugin_name: &str, plugin_subname: &str) -> Result<(), PluginError> {
        self.schema.drop_own_schema(plugin_name, plugin_subname).await.map_err(|e| PluginError::Schema(e.to_string()))
    }

    /// Whether a plugin is registered under this key
    pub async fn contains(&self, plugin_name: &str, plugin_subname: &str) -> bool {
        self.entries.read().await.contains_key(&Self::key(plugin_name, plugin_subname))
    }

    /// Takes a plugin out: switched off first if it is on (its tools and routes go), then forgotten and its builder told to end
    /// what it owns. What the plugin stored (its settings, its tables, its files) is left as it is.
    pub async fn unregister(&self, plugin_name: &str, plugin_subname: &str) -> Result<(), PluginError> {
        let entry = self
            .entries
            .write()
            .await
            .remove(&Self::key(plugin_name, plugin_subname))
            .ok_or_else(|| PluginError::NotFound(format!("no such plugin {plugin_name}/{plugin_subname}")))?;
        if let (true, Some(plugin)) = (entry.enabled, &entry.plugin) {
            // The plugin is going whether or not it takes the news well
            if let Err(e) = plugin.on_disabled().await {
                tracing::warn!("plugin {plugin_name}/{plugin_subname}: {e}");
            }
            entry.env.tools.end_instance().await;
            entry.env.events.end_instance().await;
        }
        entry.builder.shutdown().await;
        Ok(())
    }

    /// Re-runs registration for every plugin that has no live instance yet, so settings that
    /// appeared in the store after startup are picked up — the owner account (which plugin
    /// settings belong to) doesn't exist until first-run setup, and a previous install's plugin
    /// settings only get attached to it then. Plugins that already have an instance are left
    /// alone: re-registering one would orphan its running background tasks. One plugin failing
    /// to restore (say, imported settings its builder rejects) is logged and doesn't stop the
    /// others.
    pub async fn reload_unconfigured(&self) {
        let builders: Vec<(Arc<dyn PluginBuilder>, PluginEnv)> = self
            .entries
            .read()
            .await
            .values()
            .filter(|entry| entry.plugin.is_none())
            .map(|entry| (entry.builder.clone(), entry.env.clone()))
            .collect();

        for (builder, env) in builders {
            let label = format!("{}/{}", builder.plugin_name(), builder.plugin_subname());
            if let Err(e) = self.register(builder, env, None, false).await {
                tracing::warn!("could not restore plugin {label} from stored settings: {e:?}");
            }
        }
    }

    /// Builds (or rebuilds) a registered plugin's instance from settings, via the same
    /// builder it was registered with, and swaps it in — used both the first time
    /// settings are supplied for a plugin registered with `None` and for every
    /// settings change after that. See `PluginBuilder`'s doc comment for why this is a
    /// rebuild rather than an in-place update. Doesn't change `enabled` — a plugin
    /// getting its first settings still needs a separate `set_enabled(true)` call.
    /// Persists the new settings (alongside the *existing* `enabled` value, unchanged)
    /// so they survive a restart. If the plugin is currently enabled, the *old*
    /// instance's `on_disabled` runs before the rebuild and the *new* instance's
    /// `on_enabled` runs right after — a plain swap would otherwise orphan the old
    /// instance's background work (its `Arc` gets dropped, but a spawned `tokio` task
    /// doesn't stop just because nothing holds its `JoinHandle` anymore) while the new
    /// instance never actually started.
    pub async fn update_settings(
        &self,
        plugin_name: &str,
        plugin_subname: &str,
        settings: Value,
    ) -> Result<(), PluginError> {
        let mut entries = self.entries.write().await;
        let entry = entries.get_mut(&Self::key(plugin_name, plugin_subname)).ok_or_else(|| {
            PluginError::NotFound(format!("no such plugin {plugin_name}/{plugin_subname}"))
        })?;

        let mut settings = settings;
        Self::prepare_settings(&entry.builder.settings_schema(), &mut settings)?;
        let was_enabled = entry.enabled;
        let old_settings = entry.plugin.as_ref().map(|p| p.settings_value());

        if was_enabled {
            if let Some(old_plugin) = &entry.plugin {
                old_plugin.on_disabled().await?;
                entry.env.tools.end_instance().await;
            entry.env.events.end_instance().await;
            }
            // Reflect reality immediately, before attempting the rebuild below: the old
            // instance is genuinely stopped and toolless right now, so a failure further
            // down (bad settings, a tool collision) must not leave this plugin reporting
            // `enabled: true` while actually being neither — persisting the old settings
            // here means a failed rebuild leaves the plugin cleanly off, not stuck between.
            entry.enabled = false;
            if let Some(old_settings) = old_settings {
                self.store.set(plugin_name, plugin_subname, old_settings, false).await?;
            }
        }

        let plugin = entry.builder.build(settings.clone(), &entry.env).await?;
        entry.rejected_settings = None;
        entry.router = Some(plugin.api_router());
        entry.plugin = Some(plugin.clone());

        if was_enabled {
            Self::activate(&plugin, &entry.env).await?;
            // Register the freshly-built plugin's tools and node definitions.
            Self::publish(&entry.env, &plugin).await?;
            entry.enabled = true;
        }

        self.store.set(plugin_name, plugin_subname, settings, entry.enabled).await?;
        Ok(())
    }

    /// What the enabled plugins add to the system prompt, one section after the other in the order of their keys, `None` when
    /// there is nothing. The order and each text are fixed for as long as the set of enabled plugins is, so the prompt the
    /// model server has cached stays valid between turns.
    pub async fn prompt_sections(&self, user_id: i64, chat_id: i64, tools: bool) -> Option<String> {
        // The plugins are taken out of the map first: asking one may take a database read, and the lock is not held for that
        let enabled: Vec<(PluginKey, Arc<dyn Plugin>)> = {
            let entries = self.entries.read().await;
            entries
                .iter()
                .filter(|(_, entry)| entry.enabled)
                .filter_map(|(key, entry)| Some((key.clone(), entry.plugin.clone()?)))
                .collect()
        };
        let mut sections = Vec::new();
        for (key, plugin) in enabled {
            if let Some(text) = plugin.prompt_section(user_id, chat_id, tools).await {
                sections.push((key, text));
            }
        }
        join_sections(sections)
    }

    /// Tells every built plugin that `user_id` was deleted (`Plugin::on_user_deleted`), so each can remove what it kept
    /// for them outside the database.
    pub async fn user_deleted(&self, user_id: i64) {
        // Taken out of the map first, like `prompt_sections`: a plugin may do file work that the lock should not wait for
        let plugins: Vec<Arc<dyn Plugin>> = self.entries.read().await.values().filter_map(|entry| entry.plugin.clone()).collect();
        self.tools.user_deleted(user_id).await;
        for plugin in plugins {
            plugin.on_user_deleted(user_id).await;
        }
    }

    /// Lets every builder end what it owns, for when the backend stops
    pub async fn shutdown(&self) {
        let builders: Vec<Arc<dyn PluginBuilder>> = self.entries.read().await.values().map(|entry| entry.builder.clone()).collect();
        for builder in builders {
            builder.shutdown().await;
        }
    }

    pub async fn get(&self, plugin_name: &str, plugin_subname: &str) -> Option<Arc<dyn Plugin>> {
        self.entries
            .read()
            .await
            .get(&Self::key(plugin_name, plugin_subname))
            .and_then(|entry| entry.plugin.clone())
    }

    /// The current instance's already-built router — see `PluginEntry::router` for why
    /// this is a cached clone rather than a fresh `plugin.api_router()` call. `None` if
    /// the plugin is unregistered, has no settings yet, or is currently disabled — a
    /// disabled plugin's routes are meant to be unreachable, so this is also the
    /// enabled-gate `proxy_for` relies on, not just a cache lookup.
    async fn get_router(&self, plugin_name: &str, plugin_subname: &str) -> Option<Router> {
        self.entries
            .read()
            .await
            .get(&Self::key(plugin_name, plugin_subname))
            .filter(|entry| entry.enabled)
            .and_then(|entry| entry.router.clone())
    }

    pub async fn builder(&self, plugin_name: &str, plugin_subname: &str) -> Option<Arc<dyn PluginBuilder>> {
        self.entries
            .read()
            .await
            .get(&Self::key(plugin_name, plugin_subname))
            .map(|entry| entry.builder.clone())
    }

    pub async fn is_enabled(&self, plugin_name: &str, plugin_subname: &str) -> bool {
        self.entries
            .read()
            .await
            .get(&Self::key(plugin_name, plugin_subname))
            .is_some_and(|entry| entry.enabled)
    }

    /// Errors if the plugin isn't registered, or if `enabled: true` is requested for
    /// one with no settings yet (`plugin` still `None` — see `PluginEntry`). A no-op
    /// (no hook call, no write) if `enabled` already matches the current state — this
    /// is what keeps a repeated `set_enabled(true)` from calling `on_enabled` again on
    /// top of an already-running instance (`MessagingPlugin::on_enabled` in particular
    /// would silently replace its `RunningLoops` without aborting the old one first).
    /// Otherwise runs the matching hook (`on_enabled`/`on_disabled`) on the live
    /// instance *before* flipping the flag or persisting — a hook failure means the
    /// requested state never actually took effect, so nothing here should claim it did.
    pub async fn set_enabled(&self, plugin_name: &str, plugin_subname: &str, enabled: bool) -> Result<(), PluginError> {
        if enabled {
            // Before the lock is taken: starting a program can take seconds, and the lock is what every chat's prompt waits on
            let builder = self.entries.read().await.get(&Self::key(plugin_name, plugin_subname)).map(|entry| entry.builder.clone());
            if let Some(builder) = builder {
                builder.before_enable().await?;
            }
        }
        let mut entries = self.entries.write().await;
        let entry = entries.get_mut(&Self::key(plugin_name, plugin_subname)).ok_or_else(|| {
            PluginError::NotFound(format!("no such plugin {plugin_name}/{plugin_subname}"))
        })?;
        if enabled && entry.plugin.is_none() {
            return Err(PluginError::InvalidState(format!(
                "{plugin_name}/{plugin_subname} has no settings configured yet"
            )));
        }

        if enabled == entry.enabled {
            return Ok(());
        }

        if let Some(plugin) = &entry.plugin {
            if enabled {
                Self::activate(plugin, &entry.env).await?;
                // Validate + register tools atomically. On collision: undo on_enabled
                // and surface the error — the plugin stays disabled.
                Self::publish(&entry.env, plugin).await?;
            } else {
                plugin.on_disabled().await?;
                entry.env.tools.end_instance().await;
            entry.env.events.end_instance().await;
            }
        }

        entry.enabled = enabled;

        if let Some(plugin) = &entry.plugin {
            self.store.set(plugin_name, plugin_subname, plugin.settings_value(), enabled).await?;
        }

        Ok(())
    }

    /// Every registered plugin, enabled and disabled alike — the `GET /api/plugins`
    /// listing. `settings` is `None` for a plugin that's known (has a builder, could be
    /// configured) but hasn't been given settings yet, same meaning as `PluginEntry`'s
    /// own `plugin: Option<_>`.
    /// By kind, then by name: the registry's map has no order of its own, and the list should read the same each time
    pub async fn list(&self) -> Vec<PluginInfo> {
        let mut list: Vec<PluginInfo> = self
            .entries
            .read()
            .await
            .iter()
            .map(|(key, entry)| PluginInfo {
                plugin_name: key.0.clone(),
                plugin_subname: key.1.clone(),
                enabled: entry.enabled,
                rejected_settings: entry.rejected_settings.clone(),
                settings: entry.plugin.as_ref().map(|plugin| plugin.settings_value()),
                summary: entry.builder.summary().to_string(),
                uses_agent: entry.builder.uses_agent(),
                model: None,
            })
            .collect();
        list.sort_by(|a, b| (&a.plugin_name, &a.plugin_subname).cmp(&(&b.plugin_name, &b.plugin_subname)));
        list
    }

    /// The tabs of the enabled plugins, in the order of the plugins' keys. A tab whose id is not a plain slug, is one of the
    /// Settings page's own or is already taken by an earlier plugin is left out (and said in the log), so two plugins can
    /// never share an address.
    pub async fn tabs(&self) -> Vec<PluginTab> {
        let entries = self.entries.read().await;
        let mut keys: Vec<&PluginKey> = entries.iter().filter(|(_, entry)| entry.enabled).map(|(key, _)| key).collect();
        keys.sort();
        let mut tabs: Vec<PluginTab> = Vec::new();
        for key in keys {
            let Some(info) = entries[key].plugin.as_ref().and_then(|plugin| plugin.settings_tab()) else {
                continue;
            };
            if !valid_tab_id(&info.id) || RESERVED_TAB_IDS.contains(&info.id.as_str()) || tabs.iter().any(|tab| tab.id == info.id) {
                tracing::warn!("plugin {}/{}: its tab '{}' cannot be used (not a plain id, or taken)", key.0, key.1, info.id);
                continue;
            }
            tabs.push(PluginTab { plugin_name: key.0.clone(), plugin_subname: key.1.clone(), id: info.id, title: info.title });
        }
        tabs
    }

    /// The enabled instance of a plugin that has a tab; what the tab routes call.
    async fn with_tab(&self, plugin_name: &str, plugin_subname: &str) -> Result<Arc<dyn Plugin>, PluginError> {
        let entries = self.entries.read().await;
        let plugin = entries
            .get(&Self::key(plugin_name, plugin_subname))
            .filter(|entry| entry.enabled)
            .and_then(|entry| entry.plugin.clone())
            .filter(|plugin| plugin.settings_tab().is_some());
        plugin.ok_or_else(|| PluginError::NotFound(format!("no such tab: {plugin_name}/{plugin_subname}")))
    }

    pub async fn tab_layout(&self, plugin_name: &str, plugin_subname: &str, user_id: i64) -> Result<TabLayout, PluginError> {
        self.with_tab(plugin_name, plugin_subname).await?.tab_layout(user_id).await?.checked()
    }

    pub async fn tab_action(&self, plugin_name: &str, plugin_subname: &str, user_id: i64, action: &str, args: Value) -> Result<TabLayout, PluginError> {
        let plugin = self.with_tab(plugin_name, plugin_subname).await?;
        // Options may depend on the user and may have changed since the tab was opened.
        plugin.tab_layout(user_id).await?.check_selection(action, &args)?;
        plugin.tab_action(user_id, action, args).await?.checked()
    }

    pub async fn tab_upload(&self, plugin_name: &str, plugin_subname: &str, user_id: i64, action: &str, row: Option<String>, files: Vec<TabFile>) -> Result<TabLayout, PluginError> {
        self.with_tab(plugin_name, plugin_subname).await?.tab_upload(user_id, action, row, files).await?.checked()
    }

    /// Runs `req` through a plugin's own `api_router()`, with `req`'s path already relative to
    /// that plugin's mount point. Looks the plugin up fresh on every call — a settings change
    /// rebuilds it into a brand new `Arc<dyn Plugin>` (see `PluginBuilder`), so nothing may
    /// hold on to an instance's router across requests — and uses the *cached* router
    /// (`PluginEntry::router`), which only needs rebuilding when the plugin does, not per
    /// request.
    ///
    /// A disabled-but-configured plugin's routes 404 here too: `get_router` is itself the
    /// enabled gate (see its doc comment), so no separate check is needed.
    pub async fn dispatch(
        &self,
        plugin_name: &str,
        plugin_subname: &str,
        req: Request,
    ) -> Result<Response, ErrorService> {
        let router = self
            .get_router(plugin_name, plugin_subname)
            .await
            .ok_or_else(|| ErrorService::new(StatusCode::NOT_FOUND, "no such plugin route"))?;
        Ok(router.oneshot(req).await.unwrap().into_response())
    }

    fn key(plugin_name: &str, plugin_subname: &str) -> PluginKey {
        (plugin_name.to_string(), plugin_subname.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(name: &str, sub: &str, text: &str) -> (PluginKey, String) {
        ((name.to_string(), sub.to_string()), text.to_string())
    }

    fn permutations(items: Vec<(PluginKey, String)>) -> Vec<Vec<(PluginKey, String)>> {
        if items.len() <= 1 {
            return vec![items];
        }
        let mut all = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.clone();
            let first = rest.remove(i);
            for mut tail in permutations(rest) {
                tail.insert(0, first.clone());
                all.push(tail);
            }
        }
        all
    }

    #[test]
    fn sections_come_out_in_the_order_of_the_keys_whatever_order_they_come_in() {
        let items = vec![
            section("messaging", "vk", "M-vk"),
            section("coding", "signatures", "C-sig"),
            section("coding", "alpha", "C-alpha"),
            section("zeta", "a", "Z"),
        ];
        let expected = "C-alpha\n\nC-sig\n\nM-vk\n\nZ";
        for order in permutations(items) {
            assert_eq!(join_sections(order).as_deref(), Some(expected));
        }
    }

    #[test]
    fn a_section_is_trimmed_left_out_when_empty_and_never_cut() {
        let long = "ж".repeat(5000);
        let joined = join_sections(vec![section("a", "1", "  kept \n"), section("b", "1", "  \n"), section("c", "1", &long)]).unwrap();
        let parts: Vec<&str> = joined.split("\n\n").collect();
        assert_eq!(parts[0], "kept");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1], long);
        assert_eq!(join_sections(vec![section("a", "1", " ")]), None);
        assert_eq!(join_sections(vec![]), None);
    }
}
