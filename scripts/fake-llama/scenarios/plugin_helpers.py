"""Helpers for staging, installing, and driving external plugins in scenarios."""

import json
import os
import sys
import urllib.request

from .harness import (
    BACKEND, REPO_ROOT, TOKEN, Skip, api, eq, new_chat, ok, script, tool_results, turn, wait_for,
)


HELLO = {"plugin_name": "example", "plugin_subname": "hello"}


def hello_plugin():
    """The example/hello plugin as the plugin list shows it, or a skip when this backend has not got it installed."""
    listed = {(p["plugin_name"], p["plugin_subname"]): p for p in ok("/api/plugins")}
    if ("example", "hello") not in listed:
        raise Skip("the example/hello plugin is not installed in this backend's external_plugins_dir")
    return listed[("example", "hello")]


def hello_on(greeting):
    ok("/api/plugins/settings", {**HELLO, "settings": {"greeting": greeting}})
    ok("/api/plugins/enable", {**HELLO, "enabled": True})


def hello_process():
    """The example/hello plugin as the external-plugin list shows it, with its process."""
    return [p for p in ok("/api/plugins/external") if p["name"] == "example" and p["subname"] == "hello"][0]


def greet(chat_name, name):
    chat = new_chat(chat_name)
    script({"tool_calls": [{"name": "hello.greet", "arguments": {"name": name}}]}, {"text": "Greeted."})
    turn(chat, "Greet " + name)
    return str(tool_results(chat)[0]["content"])


def plugin_file(version, answer, subname="pkg"):
    """A `.tulpa` file for a tiny plugin written straight against the protocol, with one tool that answers `answer`: a zip with a
    plugin.toml and a Python program, which needs no build."""
    import io, zipfile
    toml = ('name = "scenario"\nsubname = "%s"\nversion = "%s"\nprotocol = 1\nsummary = "A plugin made by a scenario"\n'
            'kind = "source"\nrun = "python3 {plugin_dir}/p.py"\n' % (subname, version))
    program = f"""import json, sys
def send(o): sys.stdout.write(json.dumps(o) + "\\n"); sys.stdout.flush()
send({{"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {{"protocol": 1, "sdk": "scenario"}}}})
for line in sys.stdin:
    m = json.loads(line)
    if "method" not in m: continue
    i, method = m["id"], m["method"]
    if method == "tools":
        send({{"jsonrpc": "2.0", "id": i, "result": [{{"name": "scenario_{subname}.say", "description": "Says something. Use it when asked.", "parameters": []}}]}})
    elif method == "blueprint_nodes":
        send({{"jsonrpc": "2.0", "id": i, "result": []}})
    elif method == "call_tool":
        send({{"jsonrpc": "2.0", "id": i, "result": {{"said": "{answer}"}}}})
    else:
        send({{"jsonrpc": "2.0", "id": i, "result": None}})
    if method == "shutdown": sys.exit(0)
"""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("scenario-pkg/plugin.toml", toml)
        z.writestr("scenario-pkg/p.py", program)
    return buf.getvalue()


def stage_plugin_file(data):
    boundary = "scenarioplugin"
    body = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"p.tulpa\"\r\n\r\n").encode() + data + f"\r\n--{boundary}--\r\n".encode()
    req = urllib.request.Request(BACKEND + "/api/plugins/external/stage/upload", data=body, method="POST",
                                 headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "multipart/form-data; boundary=" + boundary})
    return json.load(urllib.request.urlopen(req, timeout=30))


def install_staged(staged):
    status, task = api("/api/plugins/external/install", {"id": staged["id"]})
    eq(status, 202, "the install starts")
    wait_for(lambda: ok("/api/plugins/external/tasks?id=" + staged["id"])["state"] != "running", limit=60, what="the install to end")
    return ok("/api/plugins/external/tasks?id=" + staged["id"])


def posting_plugin():
    """A plugin using the Python SDK bundled by the backend, driven through its owner-only routes."""
    import io, zipfile
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as archive:
        archive.writestr("plugin.toml", '''name = "scenario"
subname = "post"
version = "0.1.0"
protocol = 1
summary = "Test chat delivery"
kind = "source"
sdk = "python"
run = "python3 {plugin_dir}/main.py"
''')
        archive.writestr("main.py", '''from tulpa_plugin import CommandSpec, Param, Plugin, HttpResponse, run
from tulpa_plugin.connection import ProtocolError

class Posting(Plugin):
    async def configure(self, settings, host):
        self.host = host
        self.events = []

    async def enable(self):
        for kind in ("message_stored", "run_finished"):
            await self.host.subscribe(kind)

    async def execute_command(self, name, arguments, ctx):
        if name == "forward":
            return await ctx.host.execute_command(ctx.chat_id, "hello.greet", arguments)
        if name == "pick":
            return {"type": "select", "title": "Choose", "options": [{"label": "Again", "arguments": {}}]}
        if name == "bad":
            return {"type": "table", "columns": ["one"], "rows": [["a", "b"]]}
        if name == "cycle":
            return await ctx.host.execute_command(ctx.chat_id, "post.cycle", {})
        return {"type": "text", "text": str(ctx.user_id)}

    async def on_event(self, event):
        if event.get("queue_id") is None:
            return
        if event["type"] == "message_stored" and event["message"]["content"] == "note":
            try:
                await self.host.agent_post(event["message"]["chat_id"], "echo", mode="append")
            except ProtocolError as e:
                event["blocked"] = str(e)
        self.events.append(event)

    async def http_request(self, request):
        if request.method == "GET":
            return HttpResponse.json_body(200, self.events)
        try:
            body = request.json()
            action = body.pop("action", "post")
            if action == "commands":
                return HttpResponse.json_body(200, await self.host.list_commands())
            if action == "publish":
                specs = [CommandSpec(name, "A test command", [Param("name", "string", "Who")] if name == "forward" else [])
                         for name in body["names"]]
                if "user_id" in body:
                    await self.host.replace_user_commands(body["user_id"], specs)
                else:
                    await self.host.replace_global_commands(specs)
                return HttpResponse.json_body(200, True)
            if action == "execute":
                return HttpResponse.json_body(200, await self.host.execute_command(**body))
            if action == "create":
                return HttpResponse.json_body(200, await self.host.agent_create_chat(**body))
            if action == "list":
                return HttpResponse.json_body(200, await self.host.agent_list_chats(**body))
            return HttpResponse.json_body(200, await self.host.agent_post(**body))
        except ProtocolError as e:
            return HttpResponse.json_body(400, str(e))

run(Posting())
''')
    return buf.getvalue()


def python_example_file():
    """The hello-world-python example as a `.tulpa` file, packed the way an author would: the SDK copied next to `main.py` with
    `vendor.py`, since a plugin runs where the SDK is not."""
    import io, pathlib, shutil, subprocess, tempfile, zipfile
    sdk = REPO_ROOT / "plugin-sdk"
    if not (sdk / "examples" / "hello-world-python").is_dir():
        raise Skip("plugin-sdk/examples/hello-world-python is not in this checkout")
    work = pathlib.Path(tempfile.mkdtemp(prefix="scenario-pyplugin-"))
    try:
        shutil.copytree(sdk / "examples" / "hello-world-python", work / "plugin", ignore=shutil.ignore_patterns("__pycache__"))
        subprocess.run([sys.executable, str(sdk / "python" / "vendor.py"), str(work / "plugin")], check=True, capture_output=True)
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            for path in sorted((work / "plugin").rglob("*")):
                if path.is_file() and "__pycache__" not in path.parts:
                    z.write(path, "hello-world-python/" + str(path.relative_to(work / "plugin")))
        return buf.getvalue()
    finally:
        shutil.rmtree(work, ignore_errors=True)


def plain_zip_of(folder, wrapper):
    """A folder as an author who does nothing but zip it would send it: no SDK copied in, no virtual environment or cache"""
    import io, pathlib, zipfile
    folder = pathlib.Path(folder)
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for path in sorted(folder.rglob("*")):
            if path.is_file() and not {"__pycache__", ".venv"} & set(path.parts):
                z.write(path, wrapper + "/" + str(path.relative_to(folder)))
    return buf.getvalue()


def example_file(folder):
    """An example of plugin-sdk/examples as a `.tulpa` file, with the Python SDK copied next to its `main.py`."""
    import io, pathlib, shutil, subprocess, tempfile, zipfile
    sdk = REPO_ROOT / "plugin-sdk"
    if not (sdk / "examples" / folder).is_dir():
        raise Skip(f"plugin-sdk/examples/{folder} is not in this checkout")
    work = pathlib.Path(tempfile.mkdtemp(prefix="scenario-example-"))
    try:
        shutil.copytree(sdk / "examples" / folder, work / "plugin", ignore=shutil.ignore_patterns("__pycache__"))
        subprocess.run([sys.executable, str(sdk / "python" / "vendor.py"), str(work / "plugin")], check=True, capture_output=True)
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            for path in sorted((work / "plugin").rglob("*")):
                if path.is_file() and "__pycache__" not in path.parts:
                    z.write(path, folder + "/" + str(path.relative_to(work / "plugin")))
        return buf.getvalue()
    finally:
        shutil.rmtree(work, ignore_errors=True)


def staged_id(chat):
    """The id the last plugins.stage in a chat gave"""
    for message in reversed(tool_results(chat)):
        try:
            found = json.loads(message["content"])
        except (TypeError, ValueError):
            continue
        if isinstance(found, dict) and "id" in found:
            return found["id"]
    raise AssertionError("no plugins.stage result in the chat")


def write_plugin_folder(subname, version="0.1.0", answer="from a folder"):
    """A plugin written to a folder on this machine, the way the model would write one with the file tools"""
    import io, tempfile, zipfile
    folder = tempfile.mkdtemp(prefix="scenario-plugin-folder-")
    with zipfile.ZipFile(io.BytesIO(plugin_file(version, answer, subname))) as z:
        for name in z.namelist():
            target = os.path.join(folder, name.split("/", 1)[1])
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with open(target, "wb") as f:
                f.write(z.read(name))
    return folder
