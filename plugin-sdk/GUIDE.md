# Write your first plugin

A plugin is a program the backend starts when the plugin is switched on. This guide makes one in Python, which needs nothing installed beyond Python 3.10; the Rust SDK works the same way (see `examples/hello-world-rust`). The whole contract is in [`PROTOCOL.md`](./PROTOCOL.md).

## 1. A folder with a manifest

The folder is `<name>/<subname>`. Make `notes/shout` with a `plugin.toml` in it:

```toml
name     = "notes"
subname  = "shout"
version  = "0.1.0"
protocol = 1
summary  = "Shouts what it is told"
kind     = "source"
run      = "python3 {plugin_dir}/main.py"
```

The manifest is the one place that says what the plugin is. Everything the owner sees before the program has ever run (its name, summary, settings form, tab) comes from it.

## 2. A program with a tool

`main.py`, next to it:

```python
from typing import Annotated
from tulpa_plugin import Plugin, run, tool

class Shout(Plugin):
    @tool("shout.say", "Says a text in capitals. Use it when the user asks to have something shouted.")
    async def say(self, text: Annotated[str, "what to shout"]) -> dict:
        return {"shouted": text.upper()}

if __name__ == "__main__":
    run(Shout())
```

The model is told the tool's name and description and each argument's type and description, all read from the method, so write the description for the model: it decides when to call the tool from it.

## 3. Its SDK

Add `sdk = "python"` to the manifest. When the plugin is installed the backend puts its own copy of the SDK next to `main.py`, so the folder is just `plugin.toml` and `main.py`. To try the folder by copying it to the plugins folder by hand (step 4) the SDK has to be there already: `python3 plugin-sdk/python/vendor.py notes/shout` copies it in, and a folder that carries its own `tulpa_plugin/` keeps that one when it is installed, which is also how a plugin pins a version.

## 4. Try it

Put the folder where the backend looks for plugins and load it, without restarting the backend:

```bash
mkdir -p ~/.llm-tulpa/external-plugins/notes
cp -r notes/shout ~/.llm-tulpa/external-plugins/notes/
```

It is already where plugins live, so restart the backend, or call `POST /api/plugins/external/load` with `{"plugin_name": "notes", "plugin_subname": "shout"}`. The plugin is on the Plugins page; switch it on and ask the model to shout something. If it does not start, the page shows why and the end of its log; a `print` in the program lands in that log.

## 5. Settings, a tab, a prompt section

Each is a few lines. A setting is a `[[settings]]` table in the manifest (the owner gets the form) and arrives in `configure(self, settings, host)`; a tab is a `[tab]` table and `tab_layout`/`tab_action` that answer with a `Tab`; a prompt section is `prompt_section(user_id, tools)`. `examples/hello-world-python/main.py` has all three, and `python/README.md` lists every hook.

For a fixed list of owner settings, declare the choices in the manifest.

```toml
[[settings]]
name = "mode"
type = "enum"
description = "When to synchronize"
required = true
default = "auto"
options = [{value = "auto", label = "Automatic"}, {value = "manual", label = "Manual"}]
```

For a per-user list, return a select from the tab. Build the options for that user and give each select a distinct action. Save `args["value"]` for the caller and return the updated layout. Keep the saved value in the layout even if it is no longer offered.

```python
from tulpa_plugin import Block, EnumOption
options = [EnumOption("auto", "Automatic"), EnumOption("manual", "Manual")]
control = Block.select("set_mode", "Mode", saved_mode, options)
```

```rust
let options = vec![EnumOption::new("auto", "Automatic"), EnumOption::new("manual", "Manual")];
let control = Block::select("set_mode", "Mode", saved_mode, options);
```

## 6. Share it

Pack the folder into a `.tulpa` file with `python3 plugin-sdk/python/pack.py notes/shout` (it names the file from the manifest, leaves out `target/`, `.venv/` and caches, and copies the Python SDK in if the plugin does not carry it), or put it in a git repository. On the Plugins page's Install tab the owner drops the file or gives the address, reads what is in it (the manifest, the commands that will run, the files) and installs it. A plugin of kind `source` that needs building names the command in `build`, and a plugin that needs something on the machine (a program, a library) says how to check for it in `check`, so the owner is told what is missing instead of a failed start.

## Posting into an existing chat

For an owner action, use a known chat id, search by name or create a chat. Save the id to reuse it. Subscribe to `run_finished` in `enable` first
if you need the answer. Match the event's `queue_id` to the receipt and read `reply` when
`state.reason` is `answered`.

```python
page = await host.agent_list_chats("reports", limit=20)
chat_id = await host.agent_create_chat("Reports")
request_id = await host.agent_post(chat_id, "Review the report", mode="send")
await host.agent_post(chat_id, "The export is ready", mode="append", role="assistant")
```

```rust
use tulpa_plugin::{ChatPost, PostRole};
let page = host.agent_list_chats(Some("reports"), 20, 0).await?;
let chat_id = host.agent_create_chat("Reports").await?;
let request_id = host.agent_post(chat_id, "Review the report", ChatPost::Send { think: None }, &[], &[]).await?;
host.agent_post(chat_id, "The export is ready", ChatPost::Append { role: PostRole::Assistant }, &[], &[]).await?;
```

See [existing chats](PROTOCOL.md#existing-chats) for permissions, attachments and event delivery.

## Where to look next

- `examples/hello-world-python`: a setting, a tool, a tab, a prompt section and a route.
- `examples/python-deps`: several files and a package from PyPI kept in a virtual environment of the plugin's own.
- [`AGENTS.md`](./AGENTS.md): the same ground as a brief for an agent that writes plugins.
- `examples/telegram`: a plugin with a loop that runs while it is on, which answers messages with the plugin's agent (`host.agent_reply`).
- `examples/skills`: a plugin with a database, uploads and folder approvals (in Rust).
- `scripts/verify-examples` runs them all against a disposable backend, and is how you test a plugin of your own the same way.

## Blueprint nodes

For an explicit graph action, implement `blueprint_nodes` and `execute_blueprint_node`.
Use `NodeSpec` with the existing `Param` schemas, `NodeContext` for the owning user/run and
`NodeResult { control_output, outputs }` for output values plus the selected control output. Both hello-world examples declare
`greet` version 1 and return its `text` through `out`; their model tools continue to work independently.
See [the node contract](PROTOCOL.md#blueprint-nodes) for versions, limits and Stop behavior.

The host waits for all bound data before invoking a node; a skipped required source skips its invocation.

Blueprint `NodeContext.execution_id` distinguishes invocations within a run; `iteration` contains
`NodeIteration(node_id, index)` entries from outermost to innermost repeat scope: loop iterations
or Merge deliveries. Merge indices count deliveries across this run. An empty path means the node
is outside a repeat scope. The same node can execute several times within one run.

## User commands

Publish commands from `enable` using the host saved during `configure`. Each call replaces
the complete list for its scope. Use `replace_user_commands(user_id, specs)` for a personal
list. The host validates arguments before dispatching to the plugin.

```python
from tulpa_plugin import CommandSpec, Param, Plugin, NotFound

class Echo(Plugin):
    async def configure(self, settings, host):
        self.host = host

    async def enable(self):
        await self.host.replace_global_commands([
            CommandSpec("say", "Display text", [Param("text", "string", "What to display")])
        ])

    async def execute_command(self, name, arguments, ctx):
        if name != "say":
            raise NotFound("unknown command")
        return {"type": "text", "text": arguments["text"]}
```

With subname `echo`, invoke `/echo.say hello world`. A final string consumes unquoted
remaining words. Quote an earlier multiword string. For an explicit integration action
use `await host.list_commands()` and `await host.execute_command(chat_id, "echo.say", {"text": "Hi"})`.
These host calls have owner privileges. Keep untrusted text in named arguments.
See [the wire contract](PROTOCOL.md#chat-commands) and the two hello-world examples.
