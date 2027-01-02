"""External plugin lifecycle, tabs/routes, crash recovery, scoped commands, posts, and updates."""

import json
import os
import time
import urllib.request

from .harness import (
    BACKEND, PROFILE, api, calls, collect_events, eq, has, messages, new_chat, ok,
    request, roles, scenario, script, settings, state, system_of_last_main_call, token_for, tool_results, turn,
    wait_for, wait_idle,
)
from .plugin_helpers import (
    HELLO, greet, hello_on, hello_plugin, hello_process, install_staged, plugin_file,
    posting_plugin, stage_plugin_file,
)


@scenario
def external_plugin_tool_runs_through_the_model_loop():
    """A tool of an external plugin (the hello-world-rust example, installed in the backend's external_plugins_dir) is called by
    the model like any built-in one: the backend sends the call to the plugin's process, which answers, and the answer goes back
    to the model."""
    hello_plugin()
    hello_on("Howdy")
    settings()
    chat = new_chat("external-tool")
    script({"tool_calls": [{"name": "hello.greet", "arguments": {"name": "Ada"}}]}, {"text": "Greeted."})
    s = turn(chat, "Greet Ada with the hello plugin")
    eq(s["last_end"]["reason"], "answered", "run end")
    results = tool_results(chat)
    eq(len(results), 1, "one tool result")
    has(str(results[0]["content"]), "Howdy, Ada!", "the plugin's greeting, with the greeting from its settings, reached the model")
    has(str(results[0]["content"]), "for user 1", "the call carried the chat's user")
    second = calls("main")[1]["messages"]
    has(str(second[-1]["content"]), "Howdy, Ada!", "the second request carries the result")


@scenario
def an_external_plugins_settings_tab_prompt_section_and_routes_behave_like_a_built_ins():
    """The hello plugin declares settings and a tab in its manifest and implements the other hooks: the backend checks the
    settings before the plugin sees them, draws its tab, adds its prompt section to a chat that has tools, forwards its routes
    and stops serving all of it when it is switched off."""
    hello_plugin()
    status, body = api("/api/plugins/settings", {**HELLO, "settings": {"greeting": 5}})
    eq(status, 400, "a setting of the wrong type is refused")
    has(str(body), "greeting", "the refusal names the setting")
    hello_on("Hey")
    tabs = [t for t in ok("/api/plugins/tabs") if t["plugin_subname"] == "hello"]
    eq([t["id"] for t in tabs], ["hello"], "the plugin's tab is listed")

    tab = ok("/api/plugins/tab?plugin_name=example&plugin_subname=hello")
    blocks = tab["sections"][0]["blocks"]
    has(blocks[0]["text"], "\"Hey\"", "the tab shows the greeting from the settings")
    eq(blocks[1]["on"], False, "the switch starts off")
    tab = ok("/api/plugins/tab/action", {**HELLO, "action": "loud", "args": {"on": True}})
    eq(tab["sections"][0]["blocks"][1]["on"], True, "the action's answer is the tab as it is after")
    has(tab["message"], "capitals", "the action's message")

    reply = ok("/api/plugins/example/hello/greeting")
    eq(reply, {"greeting": "Hey", "asked_by": 1}, "the plugin's own route, with the caller")

    settings()
    chat = new_chat("external-hooks")
    script({"tool_calls": [{"name": "hello.greet", "arguments": {"name": "Ada"}}]}, {"text": "Greeted."})
    turn(chat, "Greet Ada")
    has(system_of_last_main_call(), "The hello plugin is on", "the plugin's prompt section is in the prompt of a chat with tools")
    has(str(tool_results(chat)[0]["content"]), "HEY, ADA!", "the switch in the tab changed the greeting")
    bare = new_chat("external-hooks-bare", tools=False)
    script({"text": "Hi."})
    turn(bare, "Say hi")
    assert "hello plugin" not in system_of_last_main_call(), "a chat without tools gets no section about tools"

    ok("/api/plugins/tab/action", {**HELLO, "action": "loud", "args": {"on": False}})
    ok("/api/plugins/enable", {**HELLO, "enabled": False})
    eq([t for t in ok("/api/plugins/tabs") if t["plugin_subname"] == "hello"], [], "a switched-off plugin has no tab")
    eq(api("/api/plugins/example/hello/greeting")[0], 404, "nor routes")
    hello_on("Hello")


@scenario
def an_external_plugin_that_is_killed_comes_back_with_its_settings_and_its_tool_works_again():
    """The process of an external plugin ends without being asked to: the backend starts a new one, tells it the settings and that
    it is switched on, and the plugin's tool works again, with nothing done by the owner."""
    hello_plugin()
    hello_on("Back")
    settings()
    first = hello_process()
    eq(first["process"]["state"], "running", "it runs")
    os.kill(first["process"]["pid"], 9)
    wait_for(lambda: hello_process()["process"]["state"] == "running" and hello_process()["process"]["restarts"] == first["process"]["restarts"] + 1, limit=20, what="the plugin to be started again")
    again = hello_process()
    assert again["process"]["pid"] != first["process"]["pid"], "a new process"
    eq(again["state"], "ok", "it is not marked failing")
    body = {"chat_id": new_chat("command after restart"), "input": {"type": "line", "line": "/hello.greet Ada"}}
    eq(ok("/api/commands/execute", body)["text"], "Back, Ada!", "command after restart")
    has(greet("external-after-kill", "Ada"), "Back, Ada!", "the greeting from the settings, which the new process was told")
    eq([p["enabled"] for p in ok("/api/plugins") if p["plugin_subname"] == "hello"], [True], "still switched on")
    hello_on("Hello")


@scenario
def an_external_plugin_has_a_process_only_while_it_is_switched_on():
    """A plugin that is off is loaded and listed but nothing of it runs: switching it off ends its process, switching it on starts
    a new one, and its tool works at once."""
    hello_plugin()
    hello_on("Lazy")
    settings()
    first = hello_process()["process"]
    eq(first["state"], "running", "on: it runs")
    eq(api("/api/plugins/enable", {**HELLO, "enabled": False})[0], 204, "switch off")
    off = hello_process()
    eq((off["state"], off["process"]["state"], off["process"]["pid"]), ("ok", "stopped", None), "off: no process")
    wait_for(lambda: not os.path.exists(f"/proc/{first['pid']}"), limit=10, what="the process to end")
    eq([p["enabled"] for p in ok("/api/plugins") if p["plugin_subname"] == "hello"], [False], "it is listed, off")
    eq(api("/api/plugins/enable", {**HELLO, "enabled": True})[0], 204, "switch on")
    on = hello_process()["process"]
    eq(on["state"], "running", "on again: it runs")
    assert on["pid"] != first["pid"], "a new process"
    has(greet("external-lazy", "Ada"), "Lazy, Ada!", "its settings reached the new process")
    hello_on("Hello")


@scenario
def an_external_plugin_can_be_unloaded_and_loaded_again_without_restarting_the_backend():
    """The owner unloads an external plugin: its process ends and its tool and route are gone, while its files and settings stay;
    loading it again brings it back switched on with the settings it had."""
    hello_plugin()
    hello_on("Again")
    settings()
    pid = hello_process()["process"]["pid"]
    eq(api("/api/plugins/external/unload", HELLO)[0], 204, "unload")
    eq([p for p in ok("/api/plugins") if p["plugin_subname"] == "hello"], [], "it is not in the plugin list")
    eq(hello_process()["state"], "unloaded", "it is recorded as unloaded")
    eq(api("/api/plugins/example/hello/greeting")[0], 404, "its route is gone")
    wait_for(lambda: not os.path.exists(f"/proc/{pid}"), limit=10, what="its process to end")
    chat = new_chat("external-unloaded")
    script({"tool_calls": [{"name": "hello.greet", "arguments": {"name": "Ada"}}]}, {"text": "ok"})
    turn(chat, "Greet Ada")
    has(str(tool_results(chat)[0]["content"]), "no tool named", "the tool is gone")
    eq(api("/api/plugins/external/unload", HELLO)[0], 404, "it cannot be unloaded twice")

    status, loaded = api("/api/plugins/external/load", HELLO)
    eq(status, 200, "load")
    eq((loaded["state"], loaded["process"]["state"]), ("ok", "running"), "it runs again")
    eq([p["enabled"] for p in ok("/api/plugins") if p["plugin_subname"] == "hello"], [True], "switched on as it was")
    has(greet("external-reloaded", "Ada"), "Again, Ada!", "with the settings it had")
    eq(api("/api/plugins/external/load", HELLO)[0], 400, "it cannot be loaded twice")
    eq(api("/api/plugins/external/load", {"plugin_name": "example", "plugin_subname": "missing"})[0], 404, "a folder with no plugin in it")
    hello_on("Hello")


@scenario
def plugin_commands_are_scoped_and_can_call_another_plugin():
    hello_plugin()
    hello_on("Welcome")
    settings()
    key = {"plugin_name": "scenario", "plugin_subname": "post"}
    path = "/api/plugins/scenario/post/messages"
    task = install_staged(stage_plugin_file(posting_plugin()))
    eq(task["state"], "done", str(task.get("error")))
    bob = None
    try:
        ok("/api/plugins/enable", {**key, "enabled": True})
        chat = new_chat("commands from plugins")
        bob = ok("/api/users", {"username": "cmd-%d" % time.time_ns(), "password": "cmd-test-123"})
        token = token_for(bob["id"], bob["username"], "user")
        other = request(BACKEND, "/api/chats", {"name": "other", "launch_profile_id": PROFILE}, token=token)[1]["id"]
        publish = {"action": "publish", "names": ["forward", "cycle"]}
        private = {"action": "publish", "user_id": bob["id"], "names": ["private"]}
        ok(path, publish)
        ok(path, private)
        for names in (["first", "private"], ["first", "first"], ["first", "other.name"]):
            eq(api(path, {**publish, "names": names})[0], 400, "collision or invalid local name")
        catalog = ok(path, {"action": "commands"})
        eq(catalog, ok("/api/commands"), "owner catalog through host")
        eq(sorted(c["name"] for c in catalog if c["name"].startswith("post.")), ["post.cycle", "post.forward"], "atomic batch")

        def command(chat_id, line, auth=True):
            body = {"chat_id": chat_id, "input": {"type": "line", "line": line}}
            return request(BACKEND, "/api/commands/execute", body, token=auth)

        eq(command(chat, "/post.private")[0], 404, "private command hidden from owner")
        eq(command(other, "/post.private", token)[1]["text"], str(bob["id"]), "user bound by chat")
        eq(command(chat, '/post.forward "Ada Lovelace"')[1], {"type": "text", "text": "Welcome, Ada Lovelace!"}, "Python calls Rust")
        eq(command(chat, "/post.forward")[0], 400, "required argument")
        assert command(chat, "/post.cycle")[0] >= 400, "recursive call rejected"
        call = {"action": "execute", "chat_id": chat, "name": "compact", "arguments": {}}
        eq(ok(path, call)["type"], "text", "host calls builtin")
        wait_idle(chat)
        eq(api(path, {**call, "chat_id": other})[0], 400, "host cannot target another user's chat")
        eq(messages(chat), [], "commands never enter history")
        eq(calls("main"), [], "commands never start a model turn")
        script({"text": "literal"})
        turn(chat, "/post.forward ignored")
        assert "post.forward" not in calls("main")[-1]["tool_names"], "commands are absent from model tools"
        eq(messages(chat)[0]["content"], "/post.forward ignored", "plain chat text stays literal")
        ok(path, {**publish, "names": ["pick", "bad"]})
        eq(command(chat, "/post.forward Ada")[0], 404, "global replacement removes old names")
        eq(command(chat, "/post.pick")[1]["options"][0]["arguments"], {}, "select arguments")
        eq(command(chat, "/post.bad")[0], 500, "malformed table rejected")
        eq(command(other, "/post.private", token)[0], 200, "global replacement preserves personal commands")
        ok(path, {**private, "names": []})
        eq(command(other, "/post.private", token)[0], 404, "cleared personal list")
        ok("/api/plugins/enable", {**key, "enabled": False})
        eq(command(chat, "/post.pick")[0], 404, "disable removes registrations")
    finally:
        if bob:
            api(f"/api/users?id={bob['id']}", None, "DELETE")
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})


@scenario
def plugin_posts_share_the_chat_queue():
    # Plugin-created chats use the owner's default binding.
    settings(llm_provider="llama-cpp", active_model="fake.gguf", launch_profile_id=PROFILE)
    key = {"plugin_name": "scenario", "plugin_subname": "post"}
    path = "/api/plugins/scenario/post/messages"
    task = install_staged(stage_plugin_file(posting_plugin()))
    eq(task["state"], "done", str(task.get("error")))
    try:
        ok("/api/plugins/enable", {**key, "enabled": True})
        title = "Plugin-post-%d" % time.time_ns()
        create = {"action": "create", "name": title}
        search = {"action": "list", "query": title.lower(), "limit": 1}
        eq(api(path, {**create, "name": "  "})[0], 400, "blank name")
        eq(api(path, {**search, "limit": 101})[0], 400, "page limit")
        browser = new_chat(title + "-browser")
        chat = ok(path, create)
        eq(ok(path, search), {"chats": [{"id": chat, "name": title}], "total": 2}, "latest ordinary owner chat")
        eq(ok(path, {**search, "skip": 1})["chats"][0]["id"], browser, "next page")
        eq(ok(f"/api/chats?id={chat}")["name"], title, "visible to owner")
        ok(path, {"chat_id": browser, "text": "from plugin", "mode": "append"})
        wait_for(lambda: len(messages(browser)) == 1)
        eq(messages(browser)[0]["plugin_source"], "scenario/post", "browser chat accepts plugin posts")
        send = {"chat_id": chat, "text": "ask", "mode": "send"}
        note = {"chat_id": chat, "text": "note", "mode": "append", "role": "assistant"}
        eq(api(path, {**send, "role": "assistant"})[0], 400, "assistant cannot start a turn")
        eq(api(path, {**send, "images": ["invalid"]})[0], 400, "invalid image")
        other = ok("/api/users", {"username": "post-bob-%d" % os.getpid(), "password": "bob-pass-123"})
        try:
            bob = token_for(other["id"], other["username"], "user")
            status, foreign = request(BACKEND, "/api/chats", {"name": title, "launch_profile_id": PROFILE}, token=bob)
            eq(status, 200, "other chat")
            eq(ok(path, search)["total"], 2, "foreign chat not listed")
            eq(api(path, {**send, "chat_id": foreign["id"]})[0], 400, "other user's chat refused")
            eq(request(BACKEND, path, send, token=bob)[0], 403, "plugin route is owner-only")
        finally:
            api(f"/api/users?id={other['id']}", None, "DELETE")

        script({"text": "cancelled", "delay": 30}, {"text": "plugin answer"}, {"text": "browser answer"})
        ok("/api/agent/turn", {"chat_id": chat, "prompt": "first"})
        wait_for(lambda: len(calls("main")) == 1)
        first = ok(path, note)
        second = ok(path, send)
        assert ok("/api/agent/turn", {"chat_id": chat, "prompt": "last"})["queued"]
        waiting = state(chat)["queued"]
        eq([m["id"] for m in waiting[:2]], [first, second], "stable queue ids")
        eq([m["plugin_source"] for m in waiting], ["scenario/post", "scenario/post", None], "queue labels")
        eq(roles(chat), ["user"], "no writes during generation")
        ok("/api/agent/stop", {"chat_id": chat})
        wait_for(lambda: len(calls("main")) == 3)
        wait_idle(chat)
        eq([m["content"] for m in messages(chat)], ["first", "note", "ask", "plugin answer", "last", "browser answer"], "one FIFO")
        eq(roles(chat), ["user", "assistant", "user", "assistant", "user", "assistant"], "stored roles")
        eq([m["plugin_source"] for m in messages(chat)], [None, "scenario/post", "scenario/post", None, None, None], "stored sources")
        events = [e for e in ok(path) if e.get("chat_id", e.get("message", {}).get("chat_id")) == chat]
        eq([e["queue_id"] for e in events], [first, second, second, waiting[2]["id"]], "store and completion receipts")
        has(events[0]["blocked"], "handling an event", "recursive posting rejected")
        eq(events[2]["reply"], "plugin answer", "exact answer for this request")
        ok(path, {**note, "role": "user", "text": "image", "images": ["iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAC0lEQVR4nGNgQAYAAA4AAamRc7EAAAAASUVORK5CYII="]})
        wait_for(lambda: len(messages(chat)) == 7)
        eq(len(messages(chat)[-1]["images"]), 1, "image stored")
        eq(len(calls("main")), 3, "append does not run the model")
        ok(path, {**note, "text": "recorded"})
        wait_for(lambda: len(messages(chat)) == 8)
        latest = messages(chat)[-1]["id"]
        eq(api("/api/agent/regenerate", {"chat_id": chat, "message_id": latest})[0], 409, "an append is not a model reply")

        settings(auto_confirm=False)
        write = {"name": "storage.write_file", "arguments": {"path": "/tmp/fake_post_%d.txt" % os.getpid(), "content": "x"}}
        script({"tool_calls": [write]}, {"text": "after permission"})
        request_id = ok(path, send)
        wait_for(lambda: state(chat)["status"] == "waiting_for_permission")
        ok("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "deny"}]})
        wait_idle(chat)
        wait_for(lambda: ok(path)[-1].get("reply") == "after permission")
        eq([e["queue_id"] for e in ok(path)[-3:]], [request_id] * 3, "same id on storage, wait and answer")
    finally:
        settings()
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})


@scenario
def a_plugin_is_installed_from_a_file_updated_and_uninstalled_without_restarting_the_backend():
    """The owner uploads a plugin file, looks at what is in it, installs it, switches it on, and the model uses its tool; a higher
    version replaces it with its settings and switch kept, and uninstalling removes it and its tool. The backend is not restarted."""
    hello_plugin()
    settings()
    key = {"plugin_name": "scenario", "plugin_subname": "pkg"}
    if any(p["name"] == "scenario" for p in ok("/api/plugins/external")):
        api("/api/plugins/external/uninstall", {**key, "remove_data": True})

    staged = stage_plugin_file(plugin_file("0.1.0", "first"))
    eq((staged["name"], staged["action"], staged["problems"]), ("scenario", "install", []), "staged as a new plugin, with nothing against it")
    has(staged["plugin_toml"], 'kind = "source"', "the owner can read the manifest")
    eq([f["path"] for f in staged["files"]], ["p.py", "plugin.toml"], "and the file list")
    eq([p for p in ok("/api/plugins") if p["plugin_name"] == "scenario"], [], "nothing is installed until the owner says so")
    task = install_staged(staged)
    eq((task["state"], task["error"]), ("done", None), "installed")
    row = [p for p in ok("/api/plugins/external") if p["name"] == "scenario"][0]
    eq((row["version"], row["source_type"], row["state"]), ("0.1.0", "file", "ok"), "recorded as installed from a file")
    eq(api("/api/plugins/enable", {**key, "enabled": True})[0], 204, "switch on")

    chat = new_chat("installed-plugin")
    script({"tool_calls": [{"name": "scenario_pkg.say", "arguments": {}}]}, {"text": "ok"})
    turn(chat, "say it")
    has(str(tool_results(chat)[0]["content"]), "first", "the installed plugin's tool works")

    newer = stage_plugin_file(plugin_file("0.2.0", "second"))
    eq((newer["action"], newer["installed_version"]), ("update", "0.1.0"), "a higher version is an update")
    same = stage_plugin_file(plugin_file("0.1.0", "again"))
    assert same["problems"], "the same version is refused"
    eq(api("/api/plugins/external/install", {"id": same["id"]})[0], 400, "and cannot be installed")
    eq(api("/api/plugins/external/stage/discard", {"id": same["id"]})[0], 204, "it can be thrown away")
    eq((install_staged(newer)["state"]), "done", "updated")
    eq([p["enabled"] for p in ok("/api/plugins") if p["plugin_name"] == "scenario"], [True], "still switched on")
    chat = new_chat("updated-plugin")
    script({"tool_calls": [{"name": "scenario_pkg.say", "arguments": {}}]}, {"text": "ok"})
    turn(chat, "say it")
    has(str(tool_results(chat)[0]["content"]), "second", "the new version answers")

    eq(api("/api/plugins/external/uninstall", {**key, "remove_data": True})[0], 204, "uninstalled")
    eq([p for p in ok("/api/plugins/external") if p["name"] == "scenario"], [], "it is gone from the list")
    chat = new_chat("uninstalled-plugin")
    script({"tool_calls": [{"name": "scenario_pkg.say", "arguments": {}}]}, {"text": "ok"})
    turn(chat, "say it")
    has(str(tool_results(chat)[0]["content"]), "no tool named", "and its tool is gone")
