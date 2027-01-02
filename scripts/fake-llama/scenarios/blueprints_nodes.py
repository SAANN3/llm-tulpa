"""Blueprint tool, generate, agent, schedule, and plugin nodes."""

import json
import os
import time

from .harness import (
    BACKEND, BIG, PROFILE, Skip, api, calls, collect_events, eq, fake, has, messages, new_chat, ok,
    request, roles, scenario, script, settings, state, token_for, turn, wait_for, wait_idle,
)
from .plugin_helpers import install_staged, python_example_file, stage_plugin_file


@scenario
def blueprint_tools_use_shared_permissions_without_model_calls():
    import tempfile
    settings(auto_confirm=False)
    with tempfile.TemporaryDirectory(prefix="tulpa-blueprint-tools-") as directory:
        def blueprint(path, confirmation=False):
            nodes = [
                {"id": "start", "name": "Start", "kind": {"type": "entry"}},
                {"id": "write", "name": "Write", "kind": {"type": "tool", "name": "storage.write_file",
                    "require_confirmation": confirmation,
                    "arguments": {"path": {"source": "literal", "value": path}, "content": {"source": "literal", "value": "blueprint fixture"}}}},
                {"id": "result", "name": "Result", "kind": {"type": "return", "values": {
                    "bytes": {"source": "output", "node_id": "write", "port": "result", "path": ["bytes_written"]}}}},
            ]
            return ok("/api/blueprints", {"name": "Tool fixture", "workflow": {"schema_version": 1, "nodes": nodes,
                "edges": [{"id": "e1", "from": "start", "port": "out", "to": "write"},
                          {"id": "e2", "from": "write", "port": "out", "to": "result"}]}})["id"]
        def start(blueprint_id):
            return ok(f"/api/blueprints/{blueprint_id}/runs", {"expected_revision": 1})["id"]
        def detail(blueprint_id, run):
            return ok(f"/api/blueprints/{blueprint_id}/runs/{run}")
        def wait(blueprint_id, run, status):
            wait_for(lambda: detail(blueprint_id, run)["run"]["status"] == status, what=f"blueprint {status}")
            return detail(blueprint_id, run)
        path = os.path.join(directory, "default.txt")
        b = blueprint(path)
        r = start(b)
        d = wait(b, r, "completed")
        eq(open(path).read(), "blueprint fixture", "explicit node is approved by default")
        eq(d["state"]["nodes"]["result"]["outputs"]["bytes"], 17, "typed tool output binding")
        assert d["chat_id"] not in [c["id"] for c in ok("/api/chats?limit=100")["chats"]], "service chat is hidden"
        eq(roles(d["chat_id"]), ["assistant", "tool"], "ordinary audit messages")
        for allowance, expected in [("only_now", "completed"), ("permanent", "completed"), ("deny", "failed")]:
            path = os.path.join(directory, allowance + ".txt")
            b = blueprint(path, True)
            r = start(b)
            d = wait(b, r, "waiting_for_permission")
            assert not os.path.exists(path), "waiting has no side effect"
            pending = d["state"]["pending_tool"]
            eq(ok("/api/blueprints/queue")["running"]["id"], r, "permission wait holds the active slot")
            url = f"/api/blueprints/{b}/runs/{r}/answer"
            eq(api(url, {"request_id": "stale", "allowance": allowance})[0], 409, "stale confirmation")
            eq(api(url, {"request_id": pending["request_id"], "allowance": allowance})[0], 202, "answer")
            d = wait(b, r, expected)
            eq(os.path.exists(path), allowance != "deny", "side effect follows decision")
            eq(api(url, {"request_id": pending["request_id"], "allowance": allowance})[0], 409, "no duplicate answer")
        path = os.path.join(directory, "stopped.txt")
        b = blueprint(path, True)
        r = start(b)
        wait(b, r, "waiting_for_permission")
        ok("/api/blueprints/queue/stop", {})
        wait(b, r, "cancelled")
        assert not os.path.exists(path), "stop never executes a pending tool"
        eq(calls(), [], "Tool nodes do not call the model")
    settings()


@scenario
def blueprint_generate_binds_text_and_cancels_without_a_chat():
    settings()
    before = ok("/api/chats?limit=100")["total"]
    def create(prompt="Generate fixture", choice=None, think=False):
        nodes = [
            {"id": "start", "name": "Start", "kind": {"type": "entry"}},
            {"id": "generate", "name": "Generate", "kind": {"type": "generate",
                "model": choice or {"type": "user_default"},
                "prompt": {"source": "literal", "value": prompt}, "think": think}},
            {"id": "result", "name": "Result", "kind": {"type": "return", "values": {
                "answer": {"source": "output", "node_id": "generate", "port": "text", "path": []}}}},
        ]
        return ok("/api/blueprints", {"name": "Generate fixture", "workflow": {"schema_version": 1,
            "nodes": nodes, "edges": [{"id": "e1", "from": "start", "port": "out", "to": "generate"},
                                      {"id": "e2", "from": "generate", "port": "out", "to": "result"}]}})["id"]
    def start(b):
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 1})["id"]
        return f"/api/blueprints/{b}/runs/{r}"
    def wait(url, status):
        wait_for(lambda: ok(url)["run"]["status"] == status, what=f"Generate {status}")
        return ok(url)
    script({"text": "generated text", "thinking": "private reasoning"})
    d = wait(start(create()), "completed")
    eq(d["state"]["nodes"]["result"]["outputs"]["answer"], "generated text", "only content is bound")
    eq(d["chat_id"], None, "Generate needs no chat")
    eq(len(calls()), 1, "one completion")
    call = calls()[0]
    eq(call["has_tools"], False, "no tools")
    eq(call["messages"], [{"role": "user", "content": "Generate fixture"}], "no history or implicit system prompt")
    eq(call["chat_template_kwargs"]["enable_thinking"], False, "thinking option")
    eq(ok("/api/chats?limit=100")["total"], before, "no visible chat created")

    profile = next(p for p in ok("/api/profiles")["profiles"] if p["id"] == PROFILE)
    choice = {"type": "model", "id": profile["model_id"], "launch_profile_id": PROFILE}
    preset = ok("/api/presets", {"name": "Blueprint Generate fixture " + str(time.time_ns()),
        "model_id": profile["model_id"], "temperature": 0.23})
    ok("/api/presets/choose", {"model_id": profile["model_id"], "preset_id": preset["id"]})
    script({"text": "explicit model"})
    wait(start(create("Explicit selection", choice, "low")), "completed")
    eq(calls()[-1]["model"], profile["model"], "selected registered model")
    eq(calls()[-1]["chat_template_kwargs"]["reasoning_effort"], "low", "named effort survives")
    assert abs(calls()[-1]["temperature"] - 0.23) < 0.001, "existing sampling preset applies"
    script({"text": "ordinary agent sampling"})
    chat = new_chat("Blueprint sampling regression")
    turn(chat, "Reply briefly")
    assert abs(calls("main")[-1]["temperature"] - 0.23) < 0.001, "the ordinary agent uses the same sampling policy"
    ok("/api/presets/choose", {"model_id": profile["model_id"], "preset_id": None})

    script({"status": 500, "body": {"error": {"message": "scripted failure"}}}, {"text": "queue continues"})
    failed = start(create("Failure"))
    following = start(create("After failure"))
    d = wait(failed, "failed")
    assert d["run"]["error"], "provider error is recorded"
    wait(following, "completed")

    for reply, error in [({"text": "x" * (1024 * 1024 + 1)}, "exceeds 1 MiB"),
                         ({"tool_calls": [{"name": "storage.write_file", "arguments": {}}]}, "tool call")]:
        script(reply)
        d = wait(start(create("Invalid completion")), "failed")
        assert error in d["run"]["error"], d["run"]["error"]

    script({"text": "too late", "delay": 10}, {"text": "after stop"})
    stopped = start(create("Slow completion"))
    wait_for(lambda: any(c["messages"][-1].get("content") == "Slow completion" for c in calls()), what="in-flight Generate")
    following = start(create("After stop"))
    t0 = time.time()
    ok("/api/blueprints/queue/stop", {})
    d = wait(stopped, "cancelled")
    wait(following, "completed")
    assert time.time() - t0 < 5, "Stop drops the model call instead of waiting for its answer"
    eq(d["state"]["nodes"]["result"]["status"], "cancelled", "stop does not run the next node")


@scenario
def blueprint_agent_uses_the_turn_runner_reuses_chat_and_obeys_permissions():
    import tempfile
    settings()
    def create(reuse=False, names=None, prompt="Agent fixture", notes=False, memory=False):
        kind = {"type": "agent", "model": {"type": "user_default"}, "prompt": {"source": "literal", "value": prompt},
            "system_prompt": {"source": "literal", "value": "Blueprint agent fixture instructions"},
            "tools": {"mode": "whitelist", "names": names or ["storage.read_file"]}, "reuse_chat": reuse,
            "write_notes": notes, "write_memory": memory, "think": False}
        return ok("/api/blueprints", {"name": "Agent fixture", "workflow": {"schema_version": 1,
            "nodes": [{"id": "start", "name": "Start", "kind": {"type": "entry"}},
                {"id": "agent", "name": "Agent", "kind": kind},
                {"id": "result", "name": "Result", "kind": {"type": "return", "values": {
                    "answer": {"source": "output", "node_id": "agent", "port": "text", "path": []}}}}],
            "edges": [{"id": "e1", "from": "start", "port": "out", "to": "agent"},
                      {"id": "e2", "from": "agent", "port": "out", "to": "result"}]}})["id"]
    def start(b):
        revision = ok(f"/api/blueprints/{b}")["blueprint"]["revision"]
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": revision})["id"]
        return f"/api/blueprints/{b}/runs/{r}"
    def wait(url, status="completed"):
        wait_for(lambda: ok(url)["run"]["status"] == status, what=f"Agent {status}")
        return ok(url)
    def chat(d):
        return d["state"]["nodes"]["agent"]["chat_id"]
    with tempfile.TemporaryDirectory(prefix="tulpa-blueprint-agent-") as directory:
        path = os.path.join(directory, "read.txt")
        with open(path, "w") as f: f.write("fixture content")
        script({"tool_calls": [{"name": "storage.read_file", "arguments": {"path": path}}]}, {"text": "read complete"})
        b = create()
        d = wait(start(b))
        eq(d["state"]["nodes"]["result"]["outputs"]["answer"], "read complete", "final agent output binding")
        eq(roles(chat(d)), ["user", "assistant", "tool", "assistant"], "uses the ordinary tool round")
        has(calls("main")[-1]["messages"][0]["content"], "Blueprint agent fixture instructions", "scoped system prompt")
        eq(calls("main")[-1]["tool_names"], ["storage.read_file"], "node tool selection")
        assert chat(d) not in [c["id"] for c in ok("/api/chats?limit=100")["chats"]], "hidden chat"
        eq(api("/api/agent/turn", {"chat_id": chat(d), "prompt": "outside"})[0], 409, "ordinary turn cannot drive a service chat")
        script({"text": "fresh run"})
        eq(chat(wait(start(b))) != chat(d), True, "fresh by default")

        b = create(reuse=True)
        script({"text": "reuse first"}, {"text": "reuse second"})
        first = wait(start(b))
        data = ok(f"/api/blueprints/{b}")
        second_profile = next(p for p in ok("/api/profiles")["profiles"] if p["id"] != PROFILE)
        data["workflow"]["nodes"][1]["kind"]["model"] = {"type": "model", "id": second_profile["model_id"], "launch_profile_id": second_profile["id"]}
        ok(f"/api/blueprints/{b}", {"expected_revision": data["blueprint"]["revision"], "name": "Agent fixture", "schedule": {"type": "manual"}, "workflow": data["workflow"]}, "PUT")
        second = wait(start(b))
        eq(chat(first), chat(second), "model switch retains the reuse chat")
        eq(calls("main")[-1]["model"], second_profile["model"], "model switch applies")
        assert any(m.get("content") == "reuse first" for m in calls("main")[-1]["messages"]), "reuse preserves history"

        settings(auto_confirm=False)
        for allowance in ("only_now", "deny"):
            target = os.path.join(directory, allowance + ".txt")
            script({"tool_calls": [{"name": "storage.write_file", "arguments": {"path": target, "content": "approved"}}]}, {"text": "permission handled"})
            b = create(names=["storage.write_file"])
            url = start(b)
            d = wait(url, "waiting_for_permission")
            pending = d["state"]["pending_tool"]
            eq(api(url + "/answer", {"request_id": "stale", "allowance": allowance})[0], 409, "stale answer")
            ok(url + "/answer", {"request_id": pending["request_id"], "allowance": allowance})
            wait(url)
            eq(os.path.exists(target), allowance == "only_now", "agent follows the ordinary permission decision")

        target = os.path.join(directory, "stopped.txt")
        script({"tool_calls": [{"name": "storage.write_file", "arguments": {"path": target, "content": "no"}}]})
        url = start(create(names=["storage.write_file"]))
        d = wait(url, "waiting_for_permission")
        ok("/api/blueprints/queue/stop", {})
        wait(url, "cancelled")
        assert not os.path.exists(target), "stopping permission wait never executes the call"
        eq(state(chat(d))["pending"], [], "stopped pending calls are settled")

        settings()
        script({"tool_calls": [{"name": "chat.write_notes", "arguments": {"notes": "must not persist"}}]}, {"text": "notes disabled"})
        d = wait(start(create(names=["chat.write_notes", "storage.read_file"])))
        assert "chat.write_notes" not in calls("main")[-1]["tool_names"], "disabled notes tool is not published"
        eq(ok(f"/api/chats/context?chat_id={chat(d)}")["memory"]["notes"], None, "invented notes call is denied at execution")

        fake("/__reset", {})
        b = create(reuse=True, prompt="Long task " + BIG)
        script({"text": "part one", "prompt_tokens": 25000}, {"text": "part two", "prompt_tokens": 25000}, {"text": "part three", "prompt_tokens": 25000})
        for _ in range(3): d = wait(start(b))
        kinds = [c["kind"] for c in calls()]
        assert "summary" in kinds and "facts" in kinds, kinds
        assert "notes" not in kinds and "memory" not in kinds, kinds
        eq(ok(f"/api/chats/context?chat_id={chat(d)}")["memory"]["folded"], True, "fold remains mandatory with notes and memory writes disabled")

        script({"text": "slow", "delay": 10}, {"text": "queue continued"})
        url = start(create(prompt="Slow agent"))
        wait_for(lambda: any("Slow agent" in json.dumps(c["messages"]) for c in calls("main")), what="agent in flight")
        following = start(create(prompt="Following agent"))
        t0 = time.time()
        ok("/api/blueprints/queue/stop", {})
        wait(url, "cancelled")
        wait(following)
        assert time.time() - t0 < 5, "stop cancels the call and continues the queue"
    settings()


@scenario
def blueprint_schedules_use_the_queue_and_record_readiness_failures():
    workflow = {"schema_version": 1,
        "nodes": [{"id": "start", "name": "Start", "kind": {"type": "entry"}},
                  {"id": "end", "name": "End", "kind": {"type": "return", "values": {}}}],
        "edges": [{"id": "e", "from": "start", "port": "out", "to": "end"}]}
    def history(b):
        return ok(f"/api/blueprints/{b}/runs")["items"]
    def disable(b):
        doc = ok(f"/api/blueprints/{b}")
        return ok(f"/api/blueprints/{b}", {"expected_revision": doc["blueprint"]["revision"],
            "name": doc["blueprint"]["name"], "schedule": {"type": "manual"}}, "PUT")
    script()
    b = ok("/api/blueprints", {"name": "Scheduled control", "schedule": {"type": "interval", "seconds": 2}, "workflow": workflow})["id"]
    saved_workflow = ok(f"/api/blueprints/{b}")["workflow"]
    try:
        assert ok(f"/api/blueprints/{b}")["blueprint"]["next_due_at"], "first due time is exposed"
        eq(history(b), [], "enabling does not immediately run")
        wait_for(lambda: any(r["status"] == "completed" for r in history(b)), what="scheduled completion")
    finally:
        eq(disable(b)["next_due_at"], None, "manual disables future ticks")
    count = len(history(b))
    time.sleep(2.2)
    eq(len(history(b)), count, "disabled schedule does not tick")
    eq(ok(f"/api/blueprints/{b}")["workflow"], saved_workflow, "ticks leave the workflow intact")
    assert all(r["scheduled_for"] for r in history(b)), "scheduled occurrences are visible"
    manual = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 2})
    eq(manual["scheduled_for"], None, "manual starts retain their meaning")

    invalid = json.loads(json.dumps(workflow))
    invalid["nodes"][1]["kind"] = {"type": "tool", "name": "missing.scheduler_fixture", "arguments": {}}
    b = ok("/api/blueprints", {"name": "Scheduled missing tool", "schedule": {"type": "interval", "seconds": 2}, "workflow": invalid})["id"]
    try:
        eq(api(f"/api/blueprints/{b}/runs", {"expected_revision": 1})[0], 400, "manual invalid graph is rejected")
        wait_for(lambda: bool(history(b)), what="failed scheduled occurrence")
        run = history(b)[0]
        eq(run["status"], "failed", "readiness aborts execution")
        assert run["error"] and run["finished_at"] and run["scheduled_for"]
        eq(run["queue_position"], None, "failed preparation holds no queue slot")
        assert ok(f"/api/blueprints/{b}")["blueprint"]["next_due_at"], "next tick remains scheduled"
    finally:
        disable(b)
    eq(calls("main"), [], "control nodes and readiness failures make no model requests")


@scenario
def blueprint_plugin_nodes_use_both_sdks_and_existing_graph_bindings():
    registered = {(p["plugin_name"], p["plugin_subname"]) for p in ok("/api/plugins")}
    if ("example", "hello") not in registered:
        raise Skip("needs the Rust hello-world example plugin")
    installed_python = False
    if ("example", "hello_python") not in registered:
        task = install_staged(stage_plugin_file(python_example_file()))
        eq((task["state"], task["error"]), ("done", None), "install hello_python for blueprint plugin nodes")
        installed_python = True
    try:
        script()
        for sub in ("hello", "hello_python"):
            identity = {"plugin_name": "example", "plugin_subname": sub}
            ok("/api/plugins/settings", {**identity, "settings": {"greeting": "Hi"}})
            ok("/api/plugins/enable", {**identity, "enabled": True})
            assert any(n["plugin_name"] == "example" and n["plugin_subname"] == sub and n["node_type"] == "greet" for n in ok("/api/blueprints/catalog")["plugin_nodes"])
            workflow = {"schema_version": 1, "nodes": [
                {"id": "start", "name": "Start", "kind": {"type": "entry"}},
                {"id": "greet", "name": "Greet", "kind": {"type": "plugin", **identity, "node_type": "greet", "version": 1,
                    "arguments": {"name": {"source": "literal", "value": "Alice"}}}},
                {"id": "result", "name": "Result", "kind": {"type": "return", "values": {"text": {"source": "output", "node_id": "greet", "port": "text", "path": []}}}}],
                "edges": [{"id": "a", "from": "start", "port": "out", "to": "greet"}, {"id": "b", "from": "greet", "port": "out", "to": "result"}]}
            assert ok("/api/blueprints/validate", {"workflow": workflow})["valid"]
            b = ok("/api/blueprints", {"name": "Plugin " + sub, "workflow": workflow})["id"]
            r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 1})["id"]
            url = f"/api/blueprints/{b}/runs/{r}"
            wait_for(lambda: ok(url)["run"]["status"] == "completed", what="plugin node result")
            eq(ok(url)["state"]["nodes"]["result"]["outputs"]["text"], "Hi, Alice!", "both SDKs return bound outputs")
            for change in ("version", "input", "output"):
                broken = json.loads(json.dumps(workflow))
                if change == "version": broken["nodes"][1]["kind"]["version"] = 99
                if change == "input": broken["nodes"][1]["kind"]["arguments"]["name"]["value"] = 123
                if change == "output": broken["nodes"][2]["kind"]["values"]["text"]["port"] = "missing"
                eq(ok("/api/blueprints/validate", {"workflow": broken})["valid"], False, change + " is checked")
            ok("/api/plugins/enable", {**identity, "enabled": False})
            assert not any(n["plugin_subname"] == sub for n in ok("/api/blueprints/catalog")["plugin_nodes"])
            eq(api(f"/api/blueprints/{b}/runs", {"expected_revision": 1})[0], 400, "disabled plugin is not executable")
        eq(calls("main"), [], "plugin graph nodes do not call the model")
    finally:
        if installed_python:
            api("/api/plugins/external/uninstall", {"plugin_name": "example", "plugin_subname": "hello_python", "remove_data": True})
