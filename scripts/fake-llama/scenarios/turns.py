"""Core agent turn loop, retries, stop/queue, built-in commands, fork, and permissions."""

import os
import time

from .harness import (
    BACKEND, BIG, FAKE, api, calls, collect_events, eq, has, messages, new_chat, ok,
    request, roles, scenario, script, settings, state, turn, wait_for, wait_idle,
)


@scenario
def plain_answer():
    """A prompt is stored, the model is asked once, its reply is stored, the run ends answered."""
    settings()
    chat = new_chat("plain")
    script({"text": "Hello there."})
    s = turn(chat, "Hi")
    eq(s["last_end"]["reason"], "answered", "run end")
    eq(roles(chat), ["user", "assistant"], "stored roles")
    eq(messages(chat)[-1]["content"], "Hello there.", "reply")
    main = calls("main")
    eq(len(main), 1, "model calls")
    assert main[0]["has_tools"], "a chat with tools sends them"
    eq(main[0]["messages"][0]["role"], "system", "system message first")
    has(main[0]["messages"][-1]["content"], "Hi", "the prompt reaches the model")
    has(main[0]["messages"][-1]["content"], "Current real date and time", "the date note is on the newest message")


@scenario
def tool_call_then_answer():
    """A tool call is run by the backend, its result goes back to the model, then the model answers."""
    settings()
    chat = new_chat("tool")
    script({"tool_calls": [{"name": "os.get_date", "arguments": {}}]}, {"text": "Done."})
    s = turn(chat, "What day is it?")
    eq(s["last_end"]["reason"], "answered", "run end")
    eq(roles(chat), ["user", "assistant", "tool", "assistant"], "stored roles")
    eq(messages(chat)[1]["tool_calls"][0]["tool_name"], "os.get_date", "the call")
    second = calls("main")[1]["messages"]
    eq([m["role"] for m in second][-3:], ["user", "assistant", "tool"], "the second request ends with the tool result")
    has(second[-1]["content"], "utc", "the result is in the second request")
    assert not any("Current real date" in str(m["content"]) for m in second[:-1]), "the date note only rides on the newest message"


@scenario
def tools_off_sends_no_tools():
    """A chat without tools sends none, and its system prompt is the short one."""
    settings()
    chat = new_chat("no-tools", tools=False)
    script({"text": "Hi."})
    turn(chat, "Hello")
    main = calls("main")[0]
    assert not main["has_tools"], "no tool definitions"
    system = main["messages"][0]["content"]
    assert "tool" not in system.lower(), "the short prompt names no tool"
    assert len(system) < 3000, f"the short prompt is short ({len(system)})"


@scenario
def step_limit_with_a_tool_call_only():
    """At the step limit a reply that is only a tool call is not run, and not stored empty."""
    settings(max_turn_steps=2)
    chat = new_chat("limit")
    script({"tool_calls": [{"name": "os.get_date", "arguments": {}}]}, {"tool_calls": [{"name": "os.get_date", "arguments": {}}]})
    s = turn(chat, "go")
    eq(s["last_end"]["reason"], "step_limit", "run end")
    last = messages(chat)[-1]
    eq(last["role"], "assistant", "last message")
    eq(last["tool_calls"], [], "the refused call is not stored")
    has(last["content"], "step limit", "a placeholder instead of an empty reply")
    has(calls("main")[1]["messages"][-1]["content"], "Step limit reached", "the last request carries the note")
    assert "Step limit reached" not in str(calls("main")[0]["messages"][-1]["content"]), "the first request does not"
    settings()


@scenario
def empty_reply_is_asked_again_once():
    settings()
    chat = new_chat("empty")
    script({"text": ""}, {"text": "Now an answer."})
    s = turn(chat, "say something")
    eq(messages(chat)[-1]["content"], "Now an answer.", "the second reply is the one stored")
    eq(len(calls("main")), 2, "model calls")
    eq(roles(chat), ["user", "assistant"], "stored roles")


@scenario
def tool_call_written_as_text_is_asked_again():
    settings()
    chat = new_chat("astext")
    bad = {"text": "<tool_call>\n<function=os.get_date>\n</function>\n</tool_call>"}
    script(bad, bad, {"text": "Fine."})
    turn(chat, "go")
    eq(messages(chat)[-1]["content"], "Fine.", "reply")
    eq(len(calls("main")), 3, "two retries")
    script(bad, bad, bad)
    chat2 = new_chat("astext-2")
    turn(chat2, "go")
    eq(len(calls("main")), 6, "after two retries the third is kept")


@scenario
def cut_off_in_thinking_continues_once():
    settings()
    chat = new_chat("cutoff")
    script({"text": "", "thinking": "thinking and thinking " * 50, "finish": "length"}, {"text": "The answer."})
    s = turn(chat, "hard question")
    eq(s["last_end"]["reason"], "answered", "run end")
    eq(roles(chat), ["user", "assistant", "notice", "assistant"], "stored roles")
    has(messages(chat)[1]["content"], "thought process", "the cut thoughts are kept as a message")
    eq(messages(chat)[-1]["content"], "The answer.", "reply")


@scenario
def context_overflow_fails_the_run_with_the_reason():
    settings()
    chat = new_chat("overflow")
    script({"status": 400, "body": {"error": {"code": 400, "message": "request (50000 tokens) exceeds the available context size (40960 tokens)",
                                               "type": "exceed_context_size_error"}}})
    s = turn(chat, "go")
    eq(s["last_end"]["reason"], "failed", "run end")
    has(s["last_end"]["detail"], "exceeds the available context size", "the reason is kept")
    eq(roles(chat), ["user"], "only the user's message is stored")
    # and the chat works afterwards
    script({"text": "Back."})
    s = turn(chat, "again")
    eq(s["last_end"]["reason"], "answered", "run end after the failure")


@scenario
def stop_drops_the_call_in_flight():
    settings()
    chat = new_chat("stop")
    script({"text": "never stored", "delay": 20})
    status, _ = api("/api/agent/turn", {"chat_id": chat, "prompt": "go"})
    eq(status, 202, "start")
    wait_for(lambda: len(calls("main")) == 1, what="the model call")
    status, _ = api("/api/chats/rewind", {"chat_id": chat, "message_id": 1})
    eq(status, 409, "rewind during a run")
    t0 = time.time()
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop")
    s = wait_idle(chat, 10)
    assert time.time() - t0 < 3, "the run ends at once, not when the model call would have"
    eq(s["last_end"]["reason"], "stopped", "run end")
    eq(roles(chat), ["user"], "nothing of the reply is stored")
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 409, "stopping again")
    # the chat is usable at once
    script({"text": "Back."})
    eq(turn(chat, "again")["last_end"]["reason"], "answered", "next run")


def compact(chat):
    return ok("/api/commands/execute", {"chat_id": chat, "input": {"type": "line", "line": "/compact"}})


@scenario
def manual_compaction_respects_the_queue_and_keeps_the_latest_turn():
    settings()
    chat = new_chat("manual fold")
    compact(chat)
    wait_for(lambda: (state(chat).get("last_end") or {}).get("reason") == "compacted", what="empty fold")
    eq(calls(), [], "empty chat needs no model")
    script({"text": "first reply"}, {"text": "second reply", "delay": 1}, {"text": "third reply"})
    turn(chat, "/compact")
    ok("/api/agent/turn", {"chat_id": chat, "prompt": "keep this request"})
    wait_for(lambda: len(calls("main")) == 2, what="second turn")
    compact(chat)
    ok("/api/agent/turn", {"chat_id": chat, "prompt": "third"})
    eq([m["compact"] for m in state(chat)["queued"]], [True, False], "fold ahead of third turn")
    wait_for(lambda: len(calls("main")) == 3, what="turn after manual fold")
    wait_idle(chat)
    eq(len(calls("summary")), 1, "one explicit fold below the threshold")
    sent = calls("main")[-1]["messages"]
    has(sent[0]["content"], "The fake summary of the excerpt", "summary in next turn")
    eq([m["content"] for m in sent[-3:-1]], ["keep this request", "second reply"], "intact latest turn")
    eq([m["content"] for m in messages(chat) if m["role"] == "user"], ["/compact", "keep this request", "third"], "only literal prompts enter history")


@scenario
def stop_during_manual_compaction():
    settings()
    chat = new_chat("stop manual fold")
    script({"text": "first reply"}, {"text": "second reply"})
    turn(chat, "first")
    turn(chat, "second")
    request(FAKE, "/__slow", {"prompt_delay": 2.0})
    compact(chat)
    wait_for(lambda: state(chat).get("steps"), what="manual fold under way")
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop")
    end = wait_idle(chat, 10)
    eq(end["last_end"]["reason"], "stopped", "manual fold stopped")
    eq(end["steps"], [], "no steps left")
    eq(len(messages(chat)), 4, "messages untouched")


@scenario
def builtin_commands_are_compact_and_fork():
    settings()
    chat = new_chat("commands")
    catalog = ok("/api/commands")
    eq(sorted(c["name"] for c in catalog if "." not in c["name"]), ["compact", "fork"], "built-in commands")
    for name in ("help", "context", "model", "queue", "jobs", "stop"):
        request = {"chat_id": chat, "input": {"type": "line", "line": "/" + name}}
        eq(api("/api/commands/execute", request)[0], 404, name)
    eq(api("/api/commands/execute", {"chat_id": chat, "input": {"type": "line", "line": "/fork"}})[0], 409, "/fork on an empty chat")
    eq(messages(chat), [], "commands do not enter history")
    eq(calls("main"), [], "commands do not start a turn")


@scenario
def fork_preserves_history_without_recounting_usage():
    settings()
    chat = new_chat("fork source")
    script({"tool_calls": [{"name": "os.get_date", "arguments": {}}]}, {"text": "Done."})
    turn(chat, "What day is it?")
    source = messages(chat)
    before = ok("/api/stats/usage")
    partial = ok("/api/chats/fork", {"chat_id": chat, "message_id": source[1]["id"]})["id"]
    eq(roles(partial), ["user", "assistant", "tool"], "the cut includes the tool result")
    eq(messages(partial)[1]["tool_calls"][0]["tool_name"], "os.get_date", "copied call")
    for _ in range(2):
        result = ok("/api/commands/execute", {"chat_id": chat, "input": {"type": "line", "line": "/fork"}})
        eq(result["type"], "open_chat", "command opens the new chat")
        chat = result["chat_id"]
        eq([m["content"] for m in messages(chat)], [m["content"] for m in source], "independent history")
    eq(ok("/api/stats/usage"), before, "forked history costs no additional tokens")
    script({"text": "New reply."})
    turn(chat, "Continue")
    assert ok("/api/stats/usage") != before, "new work in a fork counts"
    eq(roles(partial), ["user", "assistant", "tool"], "sibling history stays unchanged")


@scenario
def stop_current_continues_the_queue():
    settings()
    chat = new_chat("stop-current")
    script({"text": "aborted", "delay": 20}, {"text": "second reply", "delay": 1}, {"text": "third reply"})
    ok("/api/agent/turn", {"chat_id": chat, "prompt": "first"})
    wait_for(lambda: len(calls("main")) == 1, what="first call")
    for prompt in ("second", "third"):
        assert ok("/api/agent/turn", {"chat_id": chat, "prompt": prompt})["queued"]
    first = state(chat)["started_at"]
    ok("/api/agent/stop", {"chat_id": chat, "started_at": first})
    wait_for(lambda: len(calls("main")) == 2, what="second call")
    eq(api("/api/agent/stop", {"chat_id": chat, "target": "all", "started_at": first})[0], 409, "stale stop")
    eq([m["prompt"] for m in state(chat)["queued"]], ["third"], "stale stop left the queue alone")
    wait_for(lambda: len(calls("main")) == 3, what="third call")
    eq(wait_idle(chat)["queued"], [], "no messages left")
    eq([m["content"] for m in messages(chat) if m["role"] == "user"], ["first", "second", "third"], "FIFO")
    eq(roles(chat), ["user", "user", "assistant", "user", "assistant"], "cancelled generation was discarded")


@scenario
def clear_queue_and_stop_all():
    settings()
    chat = new_chat("queue-controls")
    script({"text": "aborted", "delay": 20})
    ok("/api/agent/turn", {"chat_id": chat, "prompt": "first"})
    wait_for(lambda: len(calls("main")) == 1, what="first call")
    for target in ("queue", "all"):
        assert ok("/api/agent/turn", {"chat_id": chat, "prompt": "waiting"})["queued"]
        ok("/api/agent/stop", {"chat_id": chat, "target": target})
        eq(state(chat)["queued"], [], "queue cleared")
        if target == "queue":
            eq(state(chat)["status"], "running", "clear leaves the run alone")
    eq(wait_idle(chat)["last_end"]["reason"], "stopped", "stop all")
    eq(roles(chat), ["user"], "no queued messages promoted")


@scenario
def stop_current_during_tool_continues_queue():
    settings()
    chat = new_chat("stop-tool")
    script({"tool_calls": [{"name": "os.execute_command", "arguments": {"command": "sleep 1"}}]}, {"text": "Next."})
    ok("/api/agent/turn", {"chat_id": chat, "prompt": "run a tool"})
    wait_for(lambda: state(chat)["running_tool"] == "os.execute_command", what="tool running")
    assert ok("/api/agent/turn", {"chat_id": chat, "prompt": "next"})["queued"]
    ok("/api/agent/stop", {"chat_id": chat, "target": "current"})
    wait_for(lambda: len(calls("main")) == 2, what="next call")
    eq(wait_idle(chat)["last_end"]["reason"], "answered", "next run")
    eq(roles(chat), ["user", "assistant", "tool", "user", "assistant"], "tool result before next message")


@scenario
def stop_in_the_middle_of_a_fold_ends_the_run_and_clears_the_steps():
    """A fold is part of the run: stopping while its calls are going drops them, the run ends as stopped and the checklist
    is gone from the state (and from the pages, which are told no list is left)."""
    # In a 40,960-token window the previous 25k reply must stay below the trigger,
    # and adding BIG must cross it before the next request, not after a saved reply.
    settings(fold_mode="fraction", fold_fraction=0.70)
    chat = new_chat("fold-stop")
    events = collect_events()
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000})
    turn(chat, "part 0: " + BIG)
    turn(chat, "part 1: " + BIG)
    request(FAKE, "/__slow", {"prompt_delay": 1.0, "piece_delay": 0.02})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "part 2: " + BIG})
    wait_for(lambda: state(chat).get("steps"), what="a fold under way")
    t0 = time.time()
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop")
    s = wait_idle(chat, 10)
    assert time.time() - t0 < 3, "the run ends at once, not when the fold would have"
    eq(s["last_end"]["reason"], "stopped", "run end")
    eq(len(calls("main")), 2, "stopped before the third model request")
    eq(s["steps"], [], "no steps in the state")
    time.sleep(0.3)
    last = [e["lists"] for e in events if e.get("chat_id") == chat and e["type"] == "run_steps"][-1]
    eq(last, [], "the pages are told no list is left")


@scenario
def permission_waits_and_answers_continue():
    settings(auto_confirm=False)
    chat = new_chat("permission")
    write = {"name": "storage.write_file", "arguments": {"path": "/tmp/fake_perm_%d.txt" % os.getpid(), "content": "x"}}
    script({"tool_calls": [write]}, {"text": "Written."})
    s = turn(chat, "write it")
    eq(s["status"], "waiting_for_permission", "state")
    eq(s["last_end"]["reason"], "waiting_for_permission", "run end")
    eq(len(s["pending"]), 1, "pending calls")
    eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 3, "allowance": "deny"}]})[0], 400, "a decision pointing at nothing")
    eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "deny"}]})[0], 202, "deny")
    s = wait_idle(chat)
    eq(s["last_end"]["reason"], "answered", "run end after the answer")
    tool = [m for m in messages(chat) if m["role"] == "tool"][0]
    eq(tool["tool_denied"], True, "the call was recorded as denied")
    assert not os.path.exists(write["arguments"]["path"]), "the file was not written"
    has(calls("main")[1]["messages"][-1]["content"], "declined", "the model is told it was declined")
    settings()


@scenario
def stop_closes_a_permission_wait_without_running_the_tool():
    settings(auto_confirm=False)
    chat = new_chat("stop-permission")
    path = "/tmp/fake_stop_permission_%d.txt" % os.getpid()
    script({"tool_calls": [{"name": "storage.write_file", "arguments": {"path": path, "content": "must not write"}}]})
    eq(turn(chat, "write it")["status"], "waiting_for_permission", "permission pause")
    script({"text": "Continued safely."})
    assert ok("/api/agent/turn", {"chat_id": chat, "prompt": "continue with text"})["queued"]
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop the pause")
    s = wait_idle(chat)
    eq(s["status"], "idle", "pause is closed")
    eq(s["pending"], [], "no pending calls")
    assert not os.path.exists(path), "Stop must not execute the pending write"
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 409, "nothing remains to stop")
    eq(s["last_end"]["reason"], "answered", "the queued prompt continued")
    eq(len(calls("main")), 2, "one model call per prompt, without replaying the old write")
    assert not os.path.exists(path)
    settings()


@scenario
def a_question_returns_as_soon_as_it_is_shown():
    settings(auto_confirm=True)
    chat = new_chat("ask")
    ask = {"name": "ui.ask_question", "arguments": {
        "question": "Which port?",
        "options": [{"id": "a", "label": "8080"}, {"id": "b", "label": "3000"}],
    }}
    script({"tool_calls": [ask]}, {"text": "Pick one."})
    s = turn(chat, "pick a port")
    eq(s["status"], "idle", "the question does not hold the run")
    eq(s["last_end"]["reason"], "answered", "run end")
    tool = [m for m in messages(chat) if m["role"] == "tool"][0]
    has(str(tool["content"]), "Which port?", "the result names the question")
    has(str(tool["content"]), "next user message", "and says the pick comes later")
    settings()


@scenario
def every_command_of_a_shell_line_needs_approval_and_allow_once_adds_to_the_chats_grants():
    settings(auto_confirm=False)
    chat = new_chat("shell-grants")
    first = {"name": "os.execute_command", "arguments": {"command": "cd /tmp"}}
    both = {"name": "os.execute_command", "arguments": {"command": "cd /tmp && echo once-ok"}}
    script({"tool_calls": [first]}, {"text": "ok"}, {"tool_calls": [both]}, {"text": "done"})
    eq(turn(chat, "go")["status"], "waiting_for_permission", "cd needs approving")
    eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "permanent"}]})[0], 202, "approve cd")
    eq(wait_idle(chat)["last_end"]["reason"], "answered", "first turn")
    s = turn(chat, "again")
    # `cd` is approved for the chat, but the line also runs `echo`
    eq(s["status"], "waiting_for_permission", "a chained command still asks")
    has(s["pending"][0]["permission"]["escalation"]["ui_message"], "`echo`", "the prompt names the missing command")
    eq(api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "only_now"}]})[0], 202, "allow echo once")
    eq(wait_idle(chat)["last_end"]["reason"], "answered", "second turn")
    tool = [m for m in messages(chat) if m["role"] == "tool"][-1]
    has(str(tool["content"]), "once-ok", "the line ran with the stored grant plus the one-time one")


@scenario
def allowed_call_runs_before_the_wait_and_the_step_count_carries():
    settings(auto_confirm=False, max_turn_steps=10)
    chat = new_chat("order")
    path = "/tmp/fake_order_%d.txt" % os.getpid()
    script({"tool_calls": [{"name": "os.get_date", "arguments": {}}, {"name": "storage.write_file", "arguments": {"path": path, "content": "y"}}]},
           {"text": "Both done."})
    s = turn(chat, "two calls")
    eq(s["status"], "waiting_for_permission", "state")
    eq([p["name"] for p in s["pending"]], ["storage.write_file"], "only the call needing permission is pending")
    msgs = messages(chat)
    eq([m["role"] for m in msgs], ["user", "assistant", "tool"], "the allowed call ran")
    assert "Interrupted" not in msgs[-1]["content"], "and was not taken for a cut-short one"
    state(chat)  # reading changes nothing
    eq(len(messages(chat)), 3, "reading the state writes nothing")
    api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "only_now"}]})
    time.sleep(0.2)
    s = wait_idle(chat)
    eq(s["last_end"]["reason"], "answered", "run end")
    assert os.path.exists(path), "the file was written"
    os.remove(path)
    settings()
