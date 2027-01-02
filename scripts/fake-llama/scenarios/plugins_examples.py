"""Python SDK example plugins (hello-world, python-deps, telegram) and model plugin management tools."""

import json
import os
import sys
import time
import urllib.request

from .harness import (
    BACKEND, PROFILE, REPO_ROOT, Skip, api, calls, eq, has, messages, new_chat, ok,
    request, scenario, script, settings, state, system_of_last_main_call, token_for, tool_results, turn,
    wait_for, wait_idle,
)
from .plugin_helpers import (
    example_file, hello_plugin, install_staged, plain_zip_of, plugin_file, python_example_file,
    stage_plugin_file, staged_id, write_plugin_folder,
)


@scenario
def the_python_example_installs_from_a_file_without_a_build_and_works_like_a_built_in():
    """The Python hello plugin is packed with its SDK, staged, installed (there is nothing to build), given its settings and
    switched on: the model calls its tool, its tab and route answer, and a switch in the tab changes the tool's answer."""
    hello_plugin()
    key = {"plugin_name": "example", "plugin_subname": "hello_python"}
    if any(p["name"] == "example" and p["subname"] == "hello_python" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})
    settings()
    staged = stage_plugin_file(python_example_file())
    eq((staged["name"], staged["subname"], staged["action"], staged["problems"]), ("example", "hello_python", "install", []), "staged as new")
    assert any(f["path"] == "tulpa_plugin/__init__.py" for f in staged["files"]), "it carries its SDK"
    eq(staged["build"], None, "nothing to build")
    task = install_staged(staged)
    eq((task["state"], task["error"]), ("done", None), "installed")
    eq(api("/api/plugins/settings", {**key, "settings": {"greeting": "Moi"}})[0], 204, "settings")
    eq(api("/api/plugins/enable", {**key, "enabled": True})[0], 204, "switch on")

    chat = new_chat("python-plugin")
    script({"tool_calls": [{"name": "hello_python.greet", "arguments": {"name": "Ada"}}]}, {"text": "Greeted."})
    turn(chat, "Greet Ada with the python plugin")
    has(str(tool_results(chat)[0]["content"]), "Moi, Ada!", "the tool answers with the greeting from the settings")
    has(system_of_last_main_call(), "hello_python plugin is on", "the plugin's prompt section is in the prompt")
    tab = ok("/api/plugins/tab?plugin_name=example&plugin_subname=hello_python")
    has(tab["sections"][0]["blocks"][0]["text"], "Moi", "the tab shows the greeting")
    eq(ok("/api/plugins/example/hello_python/greeting"), {"greeting": "Moi", "asked_by": 1}, "its route")
    tab = ok("/api/plugins/tab/action", {**key, "action": "loud", "args": {"on": True}})
    has(tab["message"], "capitals", "a tab action")
    chat = new_chat("python-plugin-loud")
    script({"tool_calls": [{"name": "hello_python.greet", "arguments": {"name": "Ada"}}]}, {"text": "ok"})
    turn(chat, "Greet Ada again")
    has(str(tool_results(chat)[0]["content"]), "MOI, ADA!", "the switch changed the answer")
    status = api("/api/plugins/external/uninstall", {**key, "remove_data": True})[0]
    eq(status, 204, "uninstalled")


@scenario
def a_python_plugin_of_several_files_gets_the_bundled_sdk_and_its_package_in_a_virtual_environment():
    """The python-deps example is zipped as it stands (no SDK in it): staging adds the backend's SDK, the install builds a virtual
    environment and installs humanize into it (this needs PyPI), and the tool, which imports a sibling module that imports
    humanize, answers from that environment."""
    import pathlib, urllib.request
    folder = REPO_ROOT / "plugin-sdk" / "examples" / "python-deps"
    if not folder.is_dir():
        raise Skip("plugin-sdk/examples/python-deps is not in this checkout")
    try:
        urllib.request.urlopen("https://pypi.org/simple/humanize/", timeout=10).close()
    except OSError:
        raise Skip("PyPI cannot be reached from here")
    key = {"plugin_name": "example", "plugin_subname": "python_deps"}
    if any(p["name"] == "example" and p["subname"] == "python_deps" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})
    settings()
    staged = stage_plugin_file(plain_zip_of(folder, "python-deps"))
    eq((staged["subname"], staged["action"], staged["problems"]), ("python_deps", "install", []), "staged as new")
    paths = [f["path"] for f in staged["files"]]
    assert "tulpa_plugin/__init__.py" in paths and "tulpa_plugin/host.py" in paths, f"the backend added its SDK: {paths}"
    assert "sizes.py" in paths and "main.py" in paths, f"and the plugin's own modules are there: {paths}"
    has(staged["build"], "build.py", "the build is the plugin's script")
    assert "build.py" in paths, f"which is in the plugin: {paths}"
    task = install_staged(staged)
    eq((task["state"], task["error"]), ("done", None), "installed: " + str(task.get("log", ""))[-600:])
    has(str(task.get("log", "")), "humanize", "the package was installed")
    eq(api("/api/plugins/enable", {**key, "enabled": True})[0], 204, "switch on")
    chat = new_chat("python-deps")
    script({"tool_calls": [{"name": "python_deps.size", "arguments": {"count": 1500000}}]}, {"text": "Done."})
    turn(chat, "How big is 1500000 bytes?")
    has(str(tool_results(chat)[0]["content"]), "1.5 MB", "the tool answers through humanize")
    eq(api("/api/plugins/external/uninstall", {**key, "remove_data": True})[0], 204, "uninstalled")


class FakeTelegram:
    """Telegram's Bot API as far as the example plugin uses it, on a port of its own: updates are queued with `push`, and what the
    bot did (`sent`, `reactions`, `calls`) is read back. A token that starts with `bad` is refused, as Telegram refuses a wrong one."""

    PNG = bytes.fromhex("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c6360f8cfc0f01f0005000101a5f645400000000049454e44ae426082")

    def __init__(self, port):
        import threading
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        outer = self
        self.lock = threading.Lock()
        self.updates, self.sent, self.reactions, self.calls, self.downloads = [], [], [], [], []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, status, body, kind="application/json"):
                data = body if isinstance(body, bytes) else json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                outer.downloads.append(self.path)
                self.reply(200, FakeTelegram.PNG, "image/png")

            def do_POST(self):
                _, token_part, method = self.path.split("/", 2)
                params = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
                if token_part.startswith("botbad"):
                    return self.reply(401, {"ok": False, "error_code": 401, "description": "Unauthorized"})
                with outer.lock:
                    outer.calls.append((method, params))
                if method == "getUpdates":
                    deadline = time.time() + 1
                    while time.time() < deadline:
                        with outer.lock:
                            found = [u for u in outer.updates if u["update_id"] >= params.get("offset", 0)] if params.get("offset", 0) >= 0 else outer.updates[-1:]
                        if found or params.get("timeout", 1) == 0:
                            return self.reply(200, {"ok": True, "result": found})
                        time.sleep(0.1)
                    return self.reply(200, {"ok": True, "result": []})
                if method == "sendMessage":
                    with outer.lock:
                        outer.sent.append(params)
                    return self.reply(200, {"ok": True, "result": {"message_id": 1000 + len(outer.sent)}})
                if method == "setMessageReaction":
                    with outer.lock:
                        outer.reactions.append(params)
                    return self.reply(200, {"ok": True, "result": True})
                if method == "getFile":
                    return self.reply(200, {"ok": True, "result": {"file_path": "photos/p.png"}})
                if method == "getMe":
                    return self.reply(200, {"ok": True, "result": {"id": 1, "username": "scenario_bot"}})
                return self.reply(200, {"ok": True, "result": True})

        self.server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{port}"

    def push(self, chat_id, text=None, message_id=1, photo=False, name="Ada", user_id=7):
        message = {"message_id": message_id, "date": int(time.time()), "chat": {"id": chat_id, "type": "private"}, "from": {"id": user_id, "first_name": name}}
        if photo:
            message.update({"photo": [{"file_id": "small", "width": 10, "height": 10, "file_size": 10}, {"file_id": "big", "width": 100, "height": 100, "file_size": 1000}]})
            if text:
                message["caption"] = text
        else:
            message["text"] = text
        with self.lock:
            self.updates.append({"update_id": len(self.updates) + 1, "message": message})

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


@scenario
def the_telegram_example_answers_a_chat_through_the_agent_and_ignores_the_others():
    """The Telegram plugin of plugin-sdk/examples, installed from a file and pointed at a fake Bot API: a wrong token is refused when
    it is switched on; a message from an allowed chat is acknowledged, tagged with who sent it, answered by the model and sent back
    threaded to it, in pieces when it is long; a photo reaches the model; another chat gets no answer."""
    key = {"plugin_name": "example", "plugin_subname": "telegram"}
    if any(p["name"] == "example" and p["subname"] == "telegram" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})
    # A plugin's chats start on the owner's default model, which has to be the fake one for the model to answer
    settings(llm_provider="llama-cpp", active_model="fake.gguf", launch_profile_id=PROFILE)
    fake_telegram = FakeTelegram(18301)
    # A conversation keeps its chat, and with it the model it began on: a number of its own keeps one run from meeting the last one's
    chat_id = 40000 + os.getpid() % 10000
    other_id = chat_id + 1
    try:
        staged = stage_plugin_file(example_file("telegram"))
        eq((staged["name"], staged["subname"], staged["problems"]), ("example", "telegram", []), "staged")
        eq(install_staged(staged)["state"], "done", "installed")

        base = {"allowed_chat_ids": [str(chat_id)], "think": False, "name_hint": True, "timezone": "Europe/Moscow", "api_url": fake_telegram.url}
        eq(api("/api/plugins/settings", {**key, "settings": {**base, "token": "bad:token"}})[0], 204, "settings are kept")
        status, refused = api("/api/plugins/enable", {**key, "enabled": True})
        eq(status, 400, "a token Telegram refuses cannot be switched on")
        has(str(refused), "bot token", "and the owner is told why")
        eq(api("/api/plugins/settings", {**key, "settings": {**base, "token": "123:good"}})[0], 204, "the right token")
        eq(api("/api/plugins/enable", {**key, "enabled": True})[0], 204, "switched on")
        wait_for(lambda: any(m == "getUpdates" for m, _ in fake_telegram.calls), what="the plugin to start polling")

        # An allowed chat: acknowledged, tagged, answered, threaded
        script({"text": "Four."})
        fake_telegram.push(chat_id, "/chat What is two plus two?", message_id=11)
        wait_for(lambda: any(m["chat_id"] == str(chat_id) and m["text"] == "Four." for m in fake_telegram.sent), what="the answer to be sent")
        answer = [m for m in fake_telegram.sent if m["text"] == "Four."][0]
        eq(answer["reply_parameters"]["message_id"], 11, "the answer is threaded to the message")
        eq([r["message_id"] for r in fake_telegram.reactions], [11], "the message was acknowledged")
        user = [m for m in calls("main")[-1]["messages"] if m["role"] == "user"][-1]["content"]
        has(str(user), "[Message from user named Ada with userid 7, sent at", "the message is tagged with who sent it")
        has(str(user), "What is two plus two?", "and carries what was said")
        assert "/chat" not in str(user), "without the command"

        # A chat that is not allowed gets nothing
        before = len(calls("main"))
        fake_telegram.push(other_id, "hello?", message_id=5)
        time.sleep(2.5)
        eq([m for m in fake_telegram.sent if m["chat_id"] == str(other_id)], [], "nothing was sent to a chat that is not allowed")
        eq(len(calls("main")), before, "and the model was not asked")

        # A bare command is a prompt that asks for the message
        fake_telegram.push(chat_id, "/chat", message_id=12)
        wait_for(lambda: any(m["text"].startswith("What would you like to ask") for m in fake_telegram.sent), what="the prompt")
        prompt = [m for m in fake_telegram.sent if m["text"].startswith("What would you like")][0]
        eq(prompt["reply_markup"]["force_reply"], True, "the prompt opens the reply box")

        # A long answer goes in pieces
        script({"text": ("A paragraph of the long answer. " * 20 + "\n\n") * 9})
        fake_telegram.push(chat_id, "Tell me everything", message_id=13)
        wait_for(lambda: sum(1 for m in fake_telegram.sent if m["text"].startswith("A paragraph")) >= 2, what="the long answer in pieces")
        pieces = [m for m in fake_telegram.sent if m["text"].startswith("A paragraph")]
        assert all(len(m["text"]) <= 4000 for m in pieces), "every piece fits what Telegram takes"
        assert "reply_parameters" in pieces[0] and "reply_parameters" not in pieces[1], "only the first piece is threaded"

        # A photo is downloaded and reaches the model
        script({"text": "A small picture."})
        fake_telegram.push(chat_id, "What is this?", message_id=14, photo=True)
        wait_for(lambda: any(m["text"] == "A small picture." for m in fake_telegram.sent), what="the answer about the photo")
        assert fake_telegram.downloads, "the photo was downloaded"
        has(json.dumps(calls("main")[-1]["messages"]), "image", "and the model was sent an image")

        # The owner chooses a model for the plugin: its chat, which exists already, moves to it with the next message; with no
        # choice a chat is left on the model it has
        # Plugin chats are not in the chat list; this one is the newest chat of the sender's name
        found = {}
        def plugin_chat():
            if "id" not in found:
                for n in range(300, 0, -1):
                    status, chat = api(f"/api/chats?id={n}")
                    if status == 200 and chat["name"] == "Ada":
                        found["id"] = n
                        break
            return ok(f"/api/chats?id={found['id']}")
        def plugin_model():
            return [p for p in ok("/api/plugins") if p["plugin_subname"] == "telegram"][0]["model"]
        eq((plugin_chat()["model"], plugin_model()), ("fake.gguf", None), "the chat began on the default model and the plugin has no choice")
        eq(api("/api/plugins/model", {"plugin_name": "example", "plugin_subname": "nope", "model": "other.gguf"})[0], 404, "no such plugin")
        eq(api("/api/plugins/model", {**key, "profile_id": 999999})[0], 404, "no such launch profile")
        listed = ok("/api/plugins")
        assert [p for p in listed if p["plugin_subname"] == "telegram" and p["plugin_name"] == "example"][0]["uses_agent"], "a plugin that says agent = true has a model to choose"
        tool_only = [p for p in listed if not p["uses_agent"]]
        assert tool_only, "and a plugin that does not say so has none"
        eq(api("/api/plugins/model", {"plugin_name": tool_only[0]["plugin_name"], "plugin_subname": tool_only[0]["plugin_subname"], "model": "fake.gguf"})[0], 400, "no model for a plugin with no chats of its own")
        eq(api("/api/plugins/model", {**key, "model": "other.gguf"})[0], 400, "a model nobody has registered is refused")
        # The seeded Ollama model stands for "another model": nothing answers there, but the chat's model shows where it went
        eq(api("/api/plugins/model", {**key, "model": "verify-model:latest", "provider": "ollama"})[0], 204, "a model is chosen for the plugin")
        eq(plugin_model(), {"provider": "ollama", "model": "verify-model:latest", "launch_profile_id": None}, "the list shows it")
        eq(plugin_chat()["model"], "fake.gguf", "the chat moves with its next message, not before")
        fake_telegram.push(chat_id, "Which model is this?", message_id=15)
        wait_for(lambda: plugin_chat()["model"] == "verify-model:latest", what="the chat to move to the chosen model")
        eq(api("/api/plugins/model", {**key, "profile_id": PROFILE})[0], 204, "a launch profile is chosen instead")
        script({"text": "Back on the profile."})
        fake_telegram.push(chat_id, "And now?", message_id=16)
        wait_for(lambda: any(m["text"] == "Back on the profile." for m in fake_telegram.sent), what="the answer on the profile")
        eq((plugin_chat()["model"], plugin_chat()["launch_profile_id"]), ("fake.gguf", PROFILE), "the chat is on the profile and its model")
        eq(plugin_model()["launch_profile_id"], PROFILE, "the list shows the profile")
        eq(api("/api/plugins/model", {**key})[0], 204, "the choice is taken away")
        eq(plugin_model(), None, "and the list shows none")
    finally:
        fake_telegram.stop()
        api("/api/plugins/enable", {**key, "enabled": False})
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})


@scenario
def the_model_stages_installs_and_uninstalls_a_plugin_only_with_the_owners_approval():
    """With approvals on, the model fetches a plugin from a folder (a read approval, like any read), reads its files, and the install
    waits for the owner with the plugin's name and what it will run; the approval covers that plugin only, and so does the removal's."""
    import shutil
    key = {"plugin_name": "scenario", "plugin_subname": "tooled"}
    if any(p["name"] == "scenario" and p["subname"] == "tooled" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})
    folder = write_plugin_folder("tooled")
    try:
        settings(auto_confirm=False)
        chat = new_chat("plugin-tools")
        script({"tool_calls": [{"name": "plugins.stage", "arguments": {"source": folder}}]}, {"text": "Staged."})
        s = turn(chat, "stage the plugin in " + folder)
        eq(s["status"], "waiting_for_permission", "reading a folder asks first, like every read")
        eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "permanent"}]})[0], 202, "approve the read")
        wait_idle(chat)
        review = json.loads(tool_results(chat)[0]["content"])
        eq((review["plugin"], review["action"], review["problems"]), ("scenario/tooled", "install", []), "the review says what it is")
        eq(review["from"]["type"], "folder", "and where it is from")
        has(json.dumps(review["commands"]), "python3", "and what it would run")
        eq(ok("/api/plugins/external"), [p for p in ok("/api/plugins/external") if p["name"] != "scenario" or p["subname"] != "tooled"], "nothing is installed by staging")

        script({"tool_calls": [{"name": "plugins.read_file", "arguments": {"id": review["id"], "path": "plugin.toml"}},
                               {"name": "plugins.install", "arguments": {"id": review["id"]}}]}, {"text": "Installed."})
        s = turn(chat, "install it")
        eq(s["status"], "waiting_for_permission", "installing waits for the owner")
        asked = s["pending"][0]["permission"]["escalation"]["ui_message"]
        has(asked, "scenario/tooled", "it names the plugin")
        has(asked, "python3", "and what will run")
        eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "only_now"}]})[0], 202, "approve the install")
        wait_idle(chat)
        results = [str(m["content"]) for m in tool_results(chat)]
        has(results[1], "kind = ", "the model read the manifest")
        has(results[2], "scenario/tooled", "and the install says what it installed")
        row = [p for p in ok("/api/plugins/external") if p["name"] == "scenario" and p["subname"] == "tooled"][0]
        eq((row["state"], row["source_type"]), ("ok", "folder"), "recorded as installed from a folder")

        script({"tool_calls": [{"name": "plugins.list", "arguments": {}}, {"name": "plugins.uninstall", "arguments": {"plugin": "scenario/tooled"}}]}, {"text": "Gone."})
        s = turn(chat, "remove it")
        eq(s["status"], "waiting_for_permission", "removing waits for the owner too")
        has(s["pending"][0]["permission"]["escalation"]["ui_message"], "scenario/tooled", "it names the plugin")
        eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "only_now"}]})[0], 202, "approve the removal")
        wait_idle(chat)
        has(str(tool_results(chat)[-2]["content"]), "scenario/tooled", "the list showed it before")
        eq([p for p in ok("/api/plugins/external") if p["name"] == "scenario" and p["subname"] == "tooled"], [], "it is gone")
    finally:
        shutil.rmtree(folder, ignore_errors=True)
        settings()


@scenario
def with_auto_confirm_the_plugin_tools_run_without_a_prompt_and_a_tulpa_file_is_taken_by_its_path():
    """Auto-confirm is the owner's standing yes, as for every other tool: a plugin file on this machine is staged, installed, listed and
    removed (with its data) with no wait."""
    key = {"plugin_name": "scenario", "plugin_subname": "filed"}
    if any(p["name"] == "scenario" and p["subname"] == "filed" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})
    path = "/tmp/scenario-filed-%d.tulpa" % os.getpid()
    with open(path, "wb") as f:
        f.write(plugin_file("0.3.0", "from a file", "filed"))
    try:
        settings(auto_confirm=True)
        chat = new_chat("plugin-tools-auto")
        script({"tool_calls": [{"name": "plugins.stage", "arguments": {"source": path}}]}, {"text": "Staged."})
        eq(turn(chat, "stage " + path)["last_end"]["reason"], "answered", "no wait")
        review = json.loads(tool_results(chat)[0]["content"])
        eq((review["plugin"], review["version"], review["from"]["type"]), ("scenario/filed", "0.3.0", "file"), "a file is taken by its path")
        script({"tool_calls": [{"name": "plugins.install", "arguments": {"id": review["id"]}}, {"name": "plugins.list", "arguments": {}}]},
               {"tool_calls": [{"name": "plugins.uninstall", "arguments": {"plugin": "scenario/filed", "remove_data": True}}]}, {"text": "Done."})
        eq(turn(chat, "install it, look, and remove it with its data")["last_end"]["reason"], "answered", "no wait")
        results = [str(m["content"]) for m in tool_results(chat)]
        has(results[1], "scenario/filed", "installed")
        has(results[2], "0.3.0", "and listed")
        has(results[3], '"data_removed":true', "then removed with its data")
        eq([p for p in ok("/api/plugins/external") if p["subname"] == "filed"], [], "it is gone")
    finally:
        os.path.exists(path) and os.remove(path)
        settings()


@scenario
def another_user_cannot_use_the_plugin_tools():
    """A plugin runs as the owner, so only the owner's chats may use the plugin tools: for anyone else every one of them is refused."""
    before = ok("/api/plugins/external")
    made = ok("/api/users", {"username": "plugin-bob-%d" % os.getpid(), "password": "bob-pass-123"})
    BOB = token_for(made["id"], made["username"], "user")
    try:
        settings(auto_confirm=True)
        full = {"auto_confirm": True, "max_turn_steps": 0, "use_tools": True, "trim_old_thinking": False,
                "memory_enabled": True, "memory_max_entries": 300, "memory_slice_chars": 3000}
        eq(request(BACKEND, "/api/settings", full, token=BOB)[0] // 100, 2, "bob's settings")
        status, chat = request(BACKEND, "/api/chats", {"name": "plugins-bob", "launch_profile_id": PROFILE, "tools_enabled": True}, token=BOB)
        eq(status, 200, "bob's chat")
        script({"tool_calls": [{"name": "plugins.list", "arguments": {}},
                               {"name": "plugins.stage", "arguments": {"source": "https://github.com/octocat/Hello-World"}},
                               {"name": "plugins.install", "arguments": {"id": "0123456789abcdef"}},
                               {"name": "plugins.uninstall", "arguments": {"plugin": "example/hello"}}]}, {"text": "No."})
        eq(request(BACKEND, "/api/agent/turn", {"chat_id": chat["id"], "prompt": "list the plugins"}, token=BOB)[0], 202, "bob's turn")
        wait_for(lambda: request(BACKEND, f"/api/agent/turn?chat_id={chat['id']}", token=BOB)[1]["status"] != "running", what="bob's run")
        msgs = request(BACKEND, f"/api/chats/messages?chat_id={chat['id']}&limit=200", token=BOB)[1]["messages"]
        results = [str(m["content"]) for m in sorted(msgs, key=lambda m: m["id"]) if m["role"] == "tool"]
        eq(len(results), 4, "every call was answered")
        assert all("only the owner" in r for r in results), f"every plugin tool refuses a user who is not the owner: {results}"
        eq(ok("/api/plugins/external"), before, "and nothing was touched")
    finally:
        api(f"/api/users?id={made['id']}", None, "DELETE")
        settings()
