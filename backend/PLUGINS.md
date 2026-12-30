# Plugins
Optional integrations that live outside the core chat app — chat platforms (Telegram, Discord, VK) each configured and switched on/off through its own settings, and standalone tool-contributing plugins like `coding` that need no settings at all.

## How it works
Every plugin type implements two traits ([`src/plugins/base.rs`](./src/plugins/base.rs)):

```rust
trait Plugin: Send + Sync {
    fn plugin_name(&self) -> &str;
    fn plugin_subname(&self) -> &str;
    fn settings_value(&self) -> Value;
    fn api_router(&self) -> Router;
    async fn on_enabled(&self) -> Result<(), PluginError>;
    async fn on_disabled(&self) -> Result<(), PluginError>;
    fn tools(&self) -> Vec<Box<dyn Tool>> { vec![] } // defaults to none
    async fn prompt_section(&self, user_id: i64, chat_id: i64, tools: bool) -> Option<String> { None } // defaults to nothing
}

trait PluginBuilder: Send + Sync {
    fn plugin_name(&self) -> &str;
    fn plugin_subname(&self) -> &str;
    fn settings_schema(&self) -> Vec<PropertyInfo>;
    fn summary(&self) -> &str;
    fn help_message(&self) -> String;
    async fn build(&self, settings: Value, env: &PluginEnv) -> Result<Arc<dyn Plugin>, PluginError>;
}
```

`plugin_name` groups instances that share an API shape and settings contract (e.g. `"messaging"`); `plugin_subname` picks the concrete implementation (e.g. `"telegram"`). `PluginBuilder` is the stateless factory — a settings change is handled by discarding the old `Plugin` instance and building a fresh one via `build`, not an in-place update, so a plugin never has to reason about a partially-applied settings change.

`summary` is one short line on what the plugin does, shown under its name in the plugin list (which comes sorted by `plugin_name`, then `plugin_subname`). `settings_schema`/`help_message` reuse the same `PropertyInfo` schema tool-calling args use (see [TOOLS.md](./TOOLS.md)) — one generic frontend form renderer for both, instead of hand-built UI per plugin.

`PluginRegistry` ([`src/plugins/registry.rs`](./src/plugins/registry.rs)) holds every registered plugin keyed by `(plugin_name, plugin_subname)`, persists settings/enabled state to Postgres, and serves each plugin's own `api_router()` through one catch-all proxy route (`routes/plugins/proxy.rs`) that looks up the live instance in the registry on every request — so a settings change or enable/disable never requires touching axum's route tree, and the routes exist even when the backend started before a database was configured. Plugins run under the **owner's** account (their settings are the owner's, their chats belong to the owner), so every `/api/plugins/*` route — management and proxied alike — is owner-only. A plugin whose stored settings its builder now rejects is logged and left unconfigured instead of failing startup. A plugin whose `settings_schema()` is empty needs no settings input at all — `register` gives it a built `{}` instance right away instead of leaving it stuck unconfigured forever.

A plugin's `tools()` (default: none) are registered in the shared `ToolService` — the same set the main agent calls from — the moment it's enabled, and unregistered the moment it's disabled, live, with no restart. `ToolService` validates a plugin's whole tool batch against every already-registered name (built-in and other plugins' alike) before adding any of them, so an enable either adds all of a plugin's tools or none of them; a collision surfaces as `409` from `POST /api/plugins/enable` or `POST /api/plugins/settings` (the latter when a settings change would swap in a new instance whose tools collide) and leaves the plugin disabled.

A plugin's `prompt_section(user_id, chat_id, tools)` (default: nothing; async, and per chat, since what a plugin has for one user, their own skills say, is not what it has for the next, and a chat can keep its own text) is a text it adds to the system prompt while it is enabled, for what the model should check before using the plugin's tools. `tools` says whether the chat sends the model its tools, so a section about tools can leave itself out of a chat that has none. `PluginRegistry::prompt_sections` joins the sections of the enabled plugins in the order of their keys, each as long as the plugin wrote it (enabling a plugin is the user's own choice, so nothing is cut), and the main agent puts them after the built-in or custom prompt and before the sub-agent note and the summary; Chat info → Context shows them as their own part, "Plugin prompts". The text has to be the same every time it is asked: the prompt is matched against the model server's cache, so a section that changes (a date, a counter) makes it read the whole chat again every turn. Enabling or disabling a plugin changes the prompt once. Two plugins registered under one `(plugin_name, plugin_subname)` are refused at startup, since they would replace each other. The messaging plugins' agent has no tools and takes no sections.

A plugin does not reach for what it works with; the host hands it over. When `PluginRegistry::register_many` registers a builder it makes the plugin's `PluginEnv` from the `PluginHost` ([`plugins/env.rs`](./src/plugins/env.rs)) and passes it to every `build`: the database connection, the agent and the chat store, and `data_dir`, `<plugins_dir>/<plugin_name>/<plugin_subname>`, a folder that is the plugin's own (`plugins_dir` in `settings.json`, default `~/.llm-tulpa/plugins`). Everything inside `data_dir` is the plugin's business: how it lays the files out, what it keeps per user. The folder is not created in advance; the plugin makes what it needs when it first writes. When an owner deletes a user, the registry tells every built plugin (`Plugin::on_user_deleted(user_id)`, enabled or not): a plugin's rows in its own tables go with the user through the foreign key, and this is its chance to remove what it kept outside the database, such as the skills plugin's folder of that user. A failure there is logged by the plugin; the user is gone either way.

A plugin is off until the owner switches it on in Plugins, unless its builder says `default_enabled()` (false by default; the skills plugin says true, since everyone is meant to have it): then it comes up enabled the first time it is registered, whether on a new install or in an update that brings it, so nobody has to find it. Only that first time and only for a plugin with no settings: what the owner chose afterwards is stored and wins, so a plugin they switched off stays off.

A plugin takes what it uses and ignores the rest, so adding one is its own folder plus one `Arc::new(YourBuilder::new())` in `bootstrap`'s list, and a new thing the host can offer is one new field in `PluginEnv`. A builder lives as long as the process while `build` runs again on every settings change, so anything that has to survive a rebuild (a lock, a store) is kept in the builder and made from `env` on the first call.

A plugin that needs tables of its own declares them with `PluginBuilder::migrations(prefix)`: ordered SQL steps, written with the prefix the registry hands over (`plugin_<name>_<subname>`, so `format!("CREATE TABLE {prefix}_items (...)")`). `PluginRegistry::register` applies the steps the database has not seen yet before the plugin is registered, enabled or not, in order, each in a transaction of its own with the plugin's entry in the `plugin_migrations` ledger ([`plugins/schema.rs`](./src/plugins/schema.rs)). Steps only add: `CREATE TABLE`, `CREATE INDEX`, `ALTER TABLE`, `INSERT` and `UPDATE`, every table and index named with the prefix, no drops, truncates or deletes and no quoted names; a step that reaches outside the prefix (a core table such as `users`) is refused before anything runs, and a foreign key to a core table (`REFERENCES users (id) ON DELETE CASCADE`) is fine. To change a table, add a step; never edit or reorder one that has been released, since the database only counts how many it has applied. A plugin whose steps are refused or fail is logged and left out, and the backend and the other plugins carry on; it is retried at the next start. A database that has more of a plugin's steps applied than the build knows is refused, like a newer schema. A plugin's own queries use the same prefix.

Use `PropertyType::Enum { options, default }` for a fixed choice in the owner form. Each `EnumOption` has a stable string value and a display label. Missing top-level settings take their declared defaults. A rejected configuration remains available to the owner in `rejected_settings` while the plugin stays disabled. A per-user `Block::Select` sends the chosen string in `args.value`. See [the SDK guide](../plugin-sdk/GUIDE.md#5-settings-a-tab-a-prompt-section).

A plugin can have a tab of its own in Settings, declared as data ([`plugins/tab.rs`](./src/plugins/tab.rs)): `Plugin::settings_tab()` gives its id (its place in the address, `/settings/<id>`) and title, `tab_layout(user_id)` what it shows that user, `tab_action(user_id, action, args)` what a control sends back and `tab_upload(user_id, action, row, files)` what was dropped on a drop zone or chosen with a row's upload button (`row` is that row); each answers with the layout as it is after. A layout is sections of blocks: text, a switch (`{"on": bool}`), a list of rows each with a title, subtitle, badge, switch (`{"row", "on"}`) and buttons (`{"row"}`, optionally asked to confirm first; an upload button opens a file picker and sends the files with the row), and a drop zone for files, folders and zips (a folder's files keep their path); a layout can also carry a message and a text to show in a popup. One component in the frontend draws every plugin's tab in the style of the other Settings pages, so a plugin needs no frontend code, and a block it cannot say yet is added to that vocabulary. The tab exists while the plugin is enabled, for every user: `GET /api/plugins/tabs`, `GET /api/plugins/tab`, `POST /api/plugins/tab/action` and `POST /api/plugins/tab/upload` (a multipart form, up to 64 MB) take any signed-in user, unlike the owner-only routes above, since a tab is the user's own use of the plugin. A tab id that is not a plain slug, is one of the five Settings tabs (`behaviour`, `appearance`, `profile`, `models`, `voice`) or is already taken by another enabled plugin is left out, with a warning in the log.

## Messaging plugin type
`messaging` is a shared-provider plugin type — chat platforms as interchangeable subplugins under one generic `Plugin`/`PluginBuilder` impl. A concrete provider only ever implements `MessagingProvider` ([`src/plugins/messaging/provider.rs`](./src/plugins/messaging/provider.rs)):

```rust
trait MessagingProvider: Send + Sync + 'static {
    type Settings: Send + Sync + Clone + Serialize + DeserializeOwned + 'static;

    fn subname() -> &'static str;
    fn help_message() -> String;
    fn summary() -> &'static str;
    fn settings_schema() -> Vec<PropertyInfo>;
    async fn connect(settings: Self::Settings) -> Result<Self, PluginError>;
    async fn run(&self, tx: Sender<IncomingMessage>) -> Result<(), PluginError>;
    async fn send_message(&self, chat_id: &str, text: &str) -> Result<(), PluginError>;
    async fn reply_message(&self, chat_id: &str, message_id: &str, text: &str) -> Result<(), PluginError> { .. } // defaults to send_message
    async fn react_on_message(&self, chat_id: &str, message_id: &str, reaction: &str) -> Result<(), PluginError> { .. } // defaults to a no-op
}
```

A provider never implements `Plugin`/`PluginBuilder` directly — a generic `MessagingPlugin<P>`/`MessagingProviderBuilder<P>` ([`plugin.rs`](./src/plugins/messaging/plugin.rs), [`builder.rs`](./src/plugins/messaging/builder.rs)) implements those once for every provider.

On enable, `MessagingPlugin` spawns the provider's own `run()` loop (long-poll, gateway connection, whatever that platform needs) alongside a read loop that, for every incoming message: checks the active whitelist (anything else is logged and ignored, not answered), reacts to acknowledge receipt (best-effort), resolves or creates the internal chat that platform conversation maps to, gets a reply from its own `Agent` (no tool-calling — a plugin conversation gets real persistence and a real reply with zero tool-calling risk), and sends it back threaded via `reply_message`.

`whitelist_by_user` defaults to `false`: only conversations listed in `allowed_chat_ids` are allowed. Turn it on to check the sender's numeric platform ID against `allowed_user_ids` instead, ignoring the chat list entirely. A listed user can then trigger replies in any conversation the bot receives. An empty active list allows nobody. Both lists are editable in settings; only the selected list is checked. Incoming-message logs include both chat and sender IDs. Provider delivery and addressing rules still apply (Discord requires a command, mention or reply and ignores bot senders; VK group chats require a command or reply). Histories remain separate per platform conversation, including in user mode.

Every provider shares `whitelist_by_user`, `allowed_chat_ids`, `allowed_user_ids`, `think` (whether a reply thinks before answering), `name_hint`, and `timezone` on top of its own settings. `name_hint`, off by default, tags every message handed to the agent with who actually sent it — `[Message from user named X with userid X, sent at ...]` — so a bot that's talking to several people (a group chat, most obviously) doesn't see them as one ongoing conversation; `timezone` (an IANA name, defaulting to UTC) is what the send time in that tag is shown in. Any images attached to an incoming message (a photo, or several sent as one album/attachment group) are forwarded to the agent the same way the frontend's own image attachments are — every image is decoded and re-encoded before it reaches the model, so a format the model server's own decoder can't handle gets caught here instead of failing the whole reply. Splitting a long reply into several platform messages ([`plugins/messaging/chunking.rs`](./src/plugins/messaging/chunking.rs)) is shared too — it only tracks blank lines and fenced code blocks, nothing platform-specific, so every provider reuses it and only implements its own last-resort hard-cut on top.

## Adding a provider
1. Add a `Settings` struct (`#[derive(ToolParams)]`, same pattern as a tool's args struct — see [TOOLS.md](./TOOLS.md)) and implement `MessagingProvider` for it.
2. Register it in [`services/bootstrap.rs`](./src/services/bootstrap.rs): add `Arc::new(MessagingProviderBuilder::<YourProvider>::new())` to the `plugin_builders` list.

That's it — HTTP routes, settings persistence, and the frontend settings form are all generic over `MessagingProvider`.

## Current plugins

### `messaging` — chat platforms
| Subname | Settings | Notes |
|---|---|---|
| `telegram` | `token` | Long-polls the Bot API. |
| `discord` | `token` | Persistent gateway connection; only responds to a `/chat` command, an @mention, or a reply to one of its own messages. |
| `vk` | `token`, `group_id` | Long-polls VK's Bots Long Poll API. The community token needs both the "Messages" and "Manage community" access rights, and the community itself needs the Bots Long Poll API — and its "Message received" event type specifically — turned on. |

Each provider's own step-by-step setup instructions are available from its settings panel in the app (or `GET /api/plugins/help`), not duplicated here.

### `coding` — structured insight into code, instead of raw file contents
A different shape of plugin from `messaging`: no shared provider trait, no background
loop, no settings — each submodule under [`plugins/coding/`](./src/plugins/coding.rs)
implements `Plugin`/`PluginBuilder` directly and contributes its own tools. A future
addition to this family (something other than dependency signatures) becomes its own
sibling submodule the same way, still under `plugin_name: "coding"`.

| Subname | Contributes | Notes |
|---|---|---|
| `signatures` | `coding.get_signatures` | Gives the model a trimmed, typed view of a dependency's public API — signatures with real types, not the full source — for rust, javascript/typescript, python, go, c/c++, java, kotlin, and csharp. No settings; enabling it needs nothing beyond the target language's own toolchain being available wherever `os.execute_command` runs. See the tool's own description (`GET /api/plugins/help?plugin_name=coding&plugin_subname=signatures`, or just ask the model) for exactly how each language resolves a dependency and what's best-effort about it — that's kept in one place (the tool description itself) rather than duplicated here and risking drift. |

### `knowledge` — what the model can be taught
| Subname | Contributes | Notes |
|---|---|---|
| `skills` | `skills.list`, `skills.read`, `skills.unpin`, `skills.read_file`, `skills.write`, `skills.add_file`, `skills.delete`, `skills.disable`, `skills.install` | A skill is a folder with a `SKILL.md` (a header with `name` and `description`, then the instructions) and any files it refers to. Each user has their own set; the list of names and descriptions is the plugin's prompt section. Each user has a switch on the Skills tab for what `skills.read` does. Off, the default, it returns the instructions in the chat. On, it stores them on that chat and adds them to its system prompt, so a summary does not drop them; `skills.unpin` takes one back out. |

A skill's row (name, description, who made it) is in the plugin's own table `plugin_knowledge_skills_items`, its files in `<data_dir>/<user id>/<skill>/`. Everything is checked as it arrives ([`skills/pack.rs`](./src/plugins/knowledge/skills/pack.rs), [`paths.rs`](./src/plugins/knowledge/skills/paths.rs)): paths are cleaned, a zip with a path that leaves its folder or with a link is refused whole, hidden files are left out, and the number of files and their sizes are bounded.

Who made a skill decides who may change it. A skill the user uploaded (`origin = user`) can be replaced or deleted only by the user; one made through the model's tools (`origin = model`, `skills.install` included) can be rewritten or deleted by either. The model's changes ask for the usual folder approval, for the calling user's own skills folder: `skills.write`, `skills.add_file` and `skills.install` need write access to it, `skills.disable` write access too (it turns off a skill the model made, as a gentler `skills.delete`; only the user turns it back on), `skills.delete` delete access, and `skills.install` also read access to the source it names. A grant for one user's folder never covers another's, since the folder in the question is worked out from the user the chat belongs to (`Tool::is_dangerous_for`). The reading tools need no approval.

The plugin's Settings tab (see `plugins/tab.rs`) is the user's side: a drop zone that takes a skill folder or a `.zip` (a skill with a name already there is replaced, and what is wrong with a file is told in the tab's message line), and a list of the user's skills, each with a switch (off hides the skill from the model: it leaves the prompt list, `skills.list`, `skills.read` and `skills.read_file`, the model cannot overwrite it, and its files stay; the user's own list still shows it, and uploading it again keeps the switch as it was), a button to read its `SKILL.md`, one to add files to it (chosen in a file picker and stored under their own names next to `SKILL.md`; `SKILL.md` itself is changed by uploading the skill again) and one to delete it. The user may add files to and delete any skill, including one the model made.

### `integrations` — services outside this process
| Subname | Contributes | Notes |
|---|---|---|
| `mcp` | `mcp.list_servers`, `mcp.add_server`, `mcp.remove_server`, `mcp.set_enabled`, plus one tool per tool of each connected server | Each user adds their own MCP servers, from the MCP settings tab or by asking the model (it installs what it needs, then calls `mcp.add_server`). A server is a URL (`http`) or a local program (`stdio`). Its tools are published only for that user, named `<server>.<tool>` (for example `firefox.list_tabs`), and dropped when the server is disabled, removed, or the plugin is switched off. Rows live in `plugin_integrations_mcp_servers`. |

## External plugins
A plugin does not have to be compiled in. An external plugin is a separate program, written in any language, that the backend starts and talks to over its stdin and stdout (JSON-RPC, one message per line, no ports). To the registry it is a plugin like any other (the same two traits, answered by `plugins/external/`): it is listed on the Plugins page, switched on and off by the owner, its tools go through the same permissions, its settings are saved the same way and its prompt section, tab and routes behave like a built-in's. The contract, with every method and its shape, is [`plugin-sdk/PROTOCOL.md`](../plugin-sdk/PROTOCOL.md); the SDKs that hide it (Rust and Python) and a guide to a first plugin are in [`plugin-sdk/`](../plugin-sdk/README.md), and `plugin-sdk/examples/` has working plugins: hello world in both languages, a Python plugin of several files with a package from PyPI, the built-in skills plugin and the built-in Telegram plugin, each rewritten as an external one.

- **Where they live.** `<external_plugins_dir>/<name>/<subname>/` (`external_plugins_dir` in `settings.json`, default `~/.llm-tulpa/external-plugins`), a folder with a `plugin.toml` and what the plugin runs from. The manifest is the one place that says what the plugin is: its name, version, summary, help text, settings (drawn as the same form as a built-in's), tab, whether it keeps a database, how to check what it needs, how to build it and how to start it. The data a plugin keeps goes in its data folder, `<plugins_dir>/<name>/<subname>`, as for a built-in.
- **What runs when.** At start-up each folder is loaded: the manifest is read, its `check` run, its tables brought up to date and the plugin registered, but nothing of it runs. Its program is started when it is switched on and ended when it is switched off, so a plugin that is off costs nothing. A program that ends without being asked to is started again, after 1, 5 and then 30 seconds, and told its settings and that it is on; one that stops answering is restarted; one that crashes five times in ten minutes is switched off with the reason on the Plugins page. What happens to each plugin, and why one could not start, is recorded in the `external_plugins` table and shown by `GET /api/plugins/external`.
- **What it may ask of the backend.** To log; to use its own database (a schema and a role of its own, `plugin_<name>_<subname>`, with its migrations as `.sql` files in a folder of its own, applied the same append-only way); and to have the plugin's agent answer a message (`agent.reply`), which is what a plugin that brings messages in from a chat app needs. It does all of it as the owner.
- **Trust.** An installed plugin runs as the owner, without a sandbox, with the backend's environment, and can read anything the owner's account can read. Only the owner installs plugins, and the install shows what is in one (its manifest, its files, the commands that will run) before anything of it runs. A database role limits a plugin's mistakes, not its intent.
- **Installing.** From the Plugins page's Install tab, or the routes below: a `.tulpa` file (a zip of the folder) or a git address is unpacked into a staging area and described, the owner confirms, and the install, as a background task, runs the plugin's `check`, builds it (a plugin of kind `source` names its `build` command) or checks its binary's sha256 (kind `prebuilt`), starts the program once to see that it runs, moves it into place and loads it, with the build's output streamed to the page. A plugin of a name that is installed is replaced by a higher version only if the new one loads, and the old one is put back otherwise, with its settings and switch. Uninstalling deletes the folder, and what the plugin kept (its settings, tables and files) only when asked.
- **Adding to the backend.** Nothing in `bootstrap`: an external plugin is found in its folder. `scripts/verify-examples` builds the examples, installs them in a disposable backend and runs the scenarios against them, which is how they are kept working as the protocol changes.

## HTTP API
Registry-level management routes, under `/api/plugins`:

| Route | What it does |
|---|---|
| `GET /` | Every registered plugin, enabled and disabled alike, with its current settings and its one-line summary, by `plugin_name` then `plugin_subname`. |
| `GET /settings_schema?plugin_name=&plugin_subname=` | A plugin's settings schema, same shape as a tool's args. |
| `GET /help?plugin_name=&plugin_subname=` | A plugin's own step-by-step "how to use" message. |
| `POST /model` | Chooses the model (a launch profile, or an installed model by name) that a plugin's chats run on, or with neither takes the choice away. It is kept in `plugin_models` and shown as `model` in `GET /`. A plugin's chat is put on it whenever the chat is looked up for a message (`ChatStore::find_or_create_plugin_chat`, which every messaging plugin and every external plugin's `agent.reply` goes through), so chats that exist already follow a choice made later; with no choice a chat keeps the model it began on, or the one the owner switched it to. |
| `POST /settings` | Sets (or replaces) a plugin's settings, rebuilding its live instance. |
| `POST /enable` | Enables or disables a plugin — fails if it has no settings configured yet. |
| `GET /external`, `POST /external/load`, `POST /external/unload` | The external plugins with how each is doing (its state, its last error, its process, the end of its log); loading a plugin from its folder and unloading one while the backend runs. |
| `POST /external/stage/upload`, `POST /external/stage/git`, `GET /external/stage`, `GET /external/stage/file`, `POST /external/stage/discard` | The first step of an install: a `.tulpa` file or a git repository is unpacked and described, nothing of it runs, and the owner can read its files. |
| `POST /external/install`, `GET /external/tasks`, `POST /external/uninstall`, `GET /external/export` | The second step, as a background task with its log; removing a plugin (with its data when asked); a plugin as a `.tulpa` file. |
| `POST /reset_chat` | Wipes a plugin-linked chat's message history, keeping the chat and its external mapping intact — useful for retesting behavior without a stale reply from earlier still in the history the model gets replayed on every turn. |

A plugin's own instance-level routes (`Plugin::api_router()`) mount under `/api/plugins/{plugin_name}/{plugin_subname}/...` — none of the built-in providers expose any; an external plugin's are answered by its program (`http_request`).

An enabled plugin can create and search ordinary owner chats. The built-in methods
`env.chats.create(name)` and `env.chats.list(query, limit, skip)` correspond to
`agent.create_chat` and `agent.list_chats`. These chats appear in the sidebar and use the owner's
defaults. Keep these operations behind trusted owner actions.

For an existing ordinary owner chat, a built-in calls `env.chats.post(ChatPost { ... })`
with `PostMode::Send` or `PostMode::Append` and `PostRole::User` or `PostRole::Assistant`
(assistant is append-only). External plugins use [agent.post](../plugin-sdk/PROTOCOL.md#existing-chats).
Both paths use the attended agent and the chat's FIFO. The host binds the source and owner.
Match `MessageStored` and `RunFinished` by `queue_id` and read `reply` on an answered send.
Posts are rejected during this plugin's event callbacks. A plugin's own messaging conversations
continue to use the tool-free agent.

An external plugin subscribes to chat and run events the same way a built-in does: `events.subscribe` from `enable`, then `on_event` for each one. The subscription ends with the process. The kinds and the payload are in [`plugin-sdk/PROTOCOL.md`](../plugin-sdk/PROTOCOL.md).

Tool parameter types support nested objects and arrays through the existing parameter list. Object children carry their own names, descriptions and required flags; arrays carry one element type. See [`plugin-sdk/PROTOCOL.md`](../plugin-sdk/PROTOCOL.md) for the wire format and SDK examples.

## Blueprint nodes

`Plugin::blueprint_nodes` declares versioned graph actions; `execute_blueprint_node` executes one
with its owning user/blueprint/run/node context. Native plugins use `NodeDefinition` with the
existing `PropertyInfo`/`PropertyType` schemas. The result's `control_output` selects the next
branch; `outputs` contains data values. NodeContext also carries execution_id and the enclosing
repeat-scope path (loop iterations or Merge deliveries), distinguishing repeated calls of the same node within a run. `PluginRegistry` validates the complete list before
publishing the instance and supplies the same definitions to the graph catalog, validation and
executor. No independent plugin registry or environment handle is needed. Enable/disable/settings
rebuilds use the existing plugin lifecycle. Node definitions remain fixed for a configured instance.

External plugins expose the same hooks through the existing JSON-RPC transport and supervisor;
see [the protocol](../plugin-sdk/PROTOCOL.md#blueprint-nodes). A process in restart is unavailable;
its configured versioned catalog is visible again when it runs. Calls never fall back to another
plugin/version. Input/output checking and graph traversal reuse the blueprint implementation.
Invocation waits for all bound inputs; a skipped required source skips the node without calling its handler.
Stop waits for the bounded call, like an explicit Tool node. Timeouts and disconnects fail the node
without retries; a timeout does not roll back effects in an external process.

## Chat commands

A bundled plugin publishes local `CommandDefinition` values via
`env.commands.replace_global(definitions)` or `replace_user(user_id, definitions)` in
`on_enabled` and whenever its catalog changes. Implement `Plugin::execute_command` to
handle the local name, validated arguments, user and chat IDs. The shared command registry
adds the subname prefix and owns scope collisions. Use `env.commands.catalog()` and
`env.commands.execute(chat_id, input)` for explicit owner actions. Keep these out of model
tools and event handlers. See [the command contract](../plugin-sdk/PROTOCOL.md#chat-commands).
