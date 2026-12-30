# Plugin SDK

Plugins that run as separate programs next to the backend, written against the contract in [`PROTOCOL.md`](./PROTOCOL.md). New here: [`GUIDE.md`](./GUIDE.md) makes a first plugin in a few minutes, and [`AGENTS.md`](./AGENTS.md) is the brief to give an agent whose job is to write one.

```
plugin-sdk/
  PROTOCOL.md          the contract
  rust/                crate `tulpa-plugin`: the contract behind a trait
  python/              package `tulpa_plugin`: the same in Python 3.10+, standard library only
  examples/
    hello-world-rust/  a manifest, a setting, a tool, a tab, a prompt section and a route
    hello-world-python/ the same in Python, with no build step
    python-deps/       a Python plugin of several files with a package from PyPI in a virtual environment of its own
    telegram/          the built-in Telegram plugin as an external one (Python): a loop, settings with a secret, the plugin's agent
    skills/            the built-in skills plugin as an external one: database, uploads, folder approvals
```

See [settings and tabs](GUIDE.md#5-settings-a-tab-a-prompt-section) for string enums, labelled options and per-user selects. The same choices work in tool and blueprint parameters via Rust `ParamType::Enum` or Python `Enum`.

Both SDKs expose `agent_create_chat`, `agent_list_chats` and [agent_post](GUIDE.md#posting-into-an-existing-chat) for queuing messages in an existing owner chat.

## Try the example

```bash
cd plugin-sdk/examples/hello-world-rust
cargo build --release
mkdir -p ~/.llm-tulpa/external-plugins/example
cp -r . ~/.llm-tulpa/external-plugins/example/hello     # the folder is <name>/<subname>
```

Restart the backend; `example/hello` appears in Plugins. Save its settings there (the greeting may stay empty) and switch it on: the model gets a `hello.greet` tool, and Settings gets a Hello tab. The backend's log says when a plugin was left out and why. `external_plugins_dir` in `settings.json` moves the folder.

The `skills` example is installed the same way (`example/skills`). It has tools of its own (`example_skills.*`) and its own tab and tables, so it can be on next to the built-in skills plugin, and the same scenarios in `scripts/fake-llama/run_scenarios.py` run against both. The first start applies its `migrations/`, which needs a database user that can create roles (the bundled one can).

The examples' `Cargo.toml` points at the SDK next to it (`path = "../../rust"`); a plugin of your own points at wherever the SDK is.

## Sharing a plugin

A plugin is shared as a `.tulpa` file (a zip of its folder, `plugin.toml` at the top, without `target/` or other build output) or as a git repository. The owner installs either through the backend (`POST /api/plugins/external/stage/upload` or `.../stage/git`, look at what is in it, then `POST /api/plugins/external/install`; see "Installing a plugin" in [`PROTOCOL.md`](./PROTOCOL.md)), and `GET /api/plugins/external/export` makes the file from an installed plugin. A plugin that is built on install has to find its SDK from inside its own folder: the examples point at the SDK next to them (`path = "../../rust"`), which only works in a checkout, so a plugin you share carries the SDK in a folder of its own or depends on it by a git address.

## Writing a plugin in Python

A plugin is a class and a `run` call, with no build and no dependencies: see [`python/README.md`](./python/README.md) and `examples/hello-world-python/main.py`. The example is installed like the Rust one: copy it to `~/.llm-tulpa/external-plugins/example/hello_python` and run `python3 python/vendor.py ~/.llm-tulpa/external-plugins/example/hello_python`, since the copy is no longer next to the SDK. A plugin you share needs no copy of the SDK when its manifest says `sdk = "python"`: the backend adds its own at install time, unless the folder has a `tulpa_plugin/` of its own.

## Writing a plugin in Rust

Implement `tulpa_plugin::Plugin` (`call_tool` and the hooks you use: `configure`, `tools`, the tab, `prompt_section`, `on_event`, `http_request`...; what the plugin is, its settings and its tab go in `plugin.toml`) and call `tulpa_plugin::serve` from `main`. `Host::subscribe` from `enable` is what makes `on_event` run. The crate documentation has the smallest complete plugin, and `examples/hello-world-rust/src/main.rs` uses most of the hooks: a setting, a tool that takes an argument and logs, a tab with a switch and a button, a prompt section and a route. A plugin that keeps data in the database lists `[database]` in its manifest and keeps its `.sql` migrations in a folder; `examples/skills` shows that, with files in the data folder and uploads.

### Nested tool parameters

In Rust, the existing `ParamType` enum carries container data:

```rust
Param::array("rows", ParamType::Object { properties: vec![
    Param::string("name", "Name"),
    Param::integer("count", "Optional count").optional(),
] }, "Rows")
```

Use `ParamType::Array { items: Box::new(element_type) }` for a nested array. Primitive `Param::array` calls retain their wire format. Code constructing the former unit variants `ParamType::Array` or `ParamType::Object` must provide their contents; use an empty property list for an opaque object.

### Blueprint nodes

`NodeResult` contains `control_output` (the selected branch) and `outputs` (data values).
Both SDKs expose `NodeSpec`, `NodeContext`, `NodeResult` and the hooks `blueprint_nodes` /
`execute_blueprint_node`. Declarations reuse `Param` schemas, and executions carry the owning
user and graph run. Both hello-world examples declare the same `greet` node. See
[the versioned node contract](PROTOCOL.md#blueprint-nodes).

Blueprint `NodeContext.execution_id` distinguishes invocations within a run; `iteration` contains
`NodeIteration(node_id, index)` entries from outermost to innermost repeat scope: loop iterations
or Merge deliveries. Merge indices count deliveries across this run. An empty path means the node
is outside a repeat scope. The same node can execute several times within one run.

## Chat commands

Register `CommandSpec` values through `Host.replace_global_commands` or
`Host.replace_user_commands` in the enable hook. Implement `Plugin.execute_command` to
return a `CommandResult`. Use `Host.list_commands` and `Host.execute_command` for explicit
owner actions. See [the protocol](PROTOCOL.md#chat-commands) for scope and result formats.
