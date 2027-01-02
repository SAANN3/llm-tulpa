"""Compaction folds, thinking levels, tool images, suggestions, jobs, regenerate, and sub-agents."""

import base64
import os
import time

from .harness import (
    BIG, api, calls, collect_events, eq, fake, has, messages, new_chat, ok,
    roles, scenario, script, settings, state, turn, wait_for, wait_idle,
)


@scenario
def a_fold_asks_for_notes_summary_and_facts_and_the_next_request_carries_them():
    settings()
    chat = new_chat("fold")
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000},
           {"text": "Final."})
    for i in range(3):
        turn(chat, f"part {i}: " + BIG)
    kinds = [c["kind"] for c in calls()]
    for kind in ("memory", "notes", "summary", "facts"):
        assert kind in kinds, f"a {kind} request was made ({kinds})"
    # what to remember and the notes are asked while the prompt is still the cached one: before the summary
    assert kinds.index("memory") < kinds.index("notes") < kinds.index("summary"), "memory, then notes, then the summary"
    turn(chat, "what now?")
    system = calls("main")[-1]["messages"][0]["content"]
    has(system, "Earlier parts of this conversation were summarized", "the fold header")
    has(system, "never reconstruct a value from memory", "the header tells the model not to fill gaps")
    has(system, "The fake summary of the excerpt", "the summary")
    has(system, "fake fact one", "the key facts")
    has(system, "Your own working notes", "the notes")
    has(system, "part 0:", "the user's first message is pinned")


@scenario
def a_fold_in_a_run_of_one_request_and_many_tool_calls_still_sends_a_user_message():
    settings()
    chat = new_chat("fold-one-ask")
    call = {"name": "os.get_date", "arguments": {}}
    script({"text": BIG, "tool_calls": [call], "prompt_tokens": 25000}, {"text": BIG, "tool_calls": [call], "prompt_tokens": 25000},
           {"text": BIG, "tool_calls": [call], "prompt_tokens": 25000}, {"text": "Done."})
    state_after = turn(chat, "port the page to the phone")
    assert "summary" in [c["kind"] for c in calls()], "the run folded"
    mains = calls("main")
    folded = [c for c in mains if "Earlier parts of this conversation were summarized" in c["messages"][0]["content"]]
    assert folded, "a request went out after the fold"
    for c in folded:
        users = [m for m in c["messages"] if m["role"] == "user"]
        assert users, "a request after the fold carries a user message"
    eq(folded[0]["messages"][1]["role"], "user", "the user message leads what the fold left")
    has(folded[0]["messages"][1]["content"], "port the page to the phone", "it is the user's own words")
    eq(roles(chat)[-1], "assistant", "the run ended on the reply")
    eq(messages(chat)[-1]["content"], "Done.", "the final reply")


@scenario
def a_chat_keeps_the_thinking_level_it_was_sent_with_and_a_model_has_a_default_level():
    settings()
    chat = new_chat("think-level")
    chat_out = lambda: ok(f"/api/chats?id={chat}")
    eq(chat_out()["think_level"], None, "no level before a turn names one")
    turn(chat, "first", think="low")
    eq(chat_out()["think_level"], "low", "the level the turn was sent with")
    turn(chat, "second", think=False)
    eq(chat_out()["think_level"], "off", "no thinking is a level too")
    turn(chat, "third", think=True)
    eq(chat_out()["think_level"], "on", "plain thinking")
    turn(chat, "fourth")
    eq(chat_out()["think_level"], "on", "a turn that names none leaves the level as it was")

    model = {"model": "fake.gguf", "provider": "llama-cpp"}
    default = lambda: [d for d in ok("/api/llm/thinking_defaults") if d["model"] == "fake.gguf"]
    eq(api("/api/llm/thinking_default", model)[0], 204, "a default left by an earlier run is taken away")
    eq(default(), [], "no default level to begin with")
    eq(api("/api/llm/thinking_default", {**model, "level": "low"})[0], 204, "a default level is saved")
    eq(default(), [{**model, "level": "low"}], "the default is listed")
    eq(api("/api/llm/thinking_default", {**model, "level": "medium"})[0], 204, "a second one replaces the first")
    eq([d["level"] for d in default()], ["medium"], "one level per model")
    eq(api("/api/llm/thinking_default", {**model, "level": "  "})[0], 400, "an empty level is refused")
    eq(api("/api/llm/thinking_default", {**model, "level": "x" * 40})[0], 400, "an overlong level is refused")
    eq(api("/api/llm/thinking_default", {"model": "nothing.gguf", "level": "low"})[0], 404, "a model that isn't registered")
    eq(api("/api/llm/thinking_default", model)[0], 204, "no level takes the choice away")
    eq(default(), [], "and the list is empty again")


@scenario
def a_picture_a_tool_returns_reaches_the_model_as_a_user_message_after_the_results():
    import tempfile
    settings()
    png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
    with tempfile.NamedTemporaryFile(suffix=".png", delete=False) as shot:
        shot.write(png)
    chat = new_chat("read-image")
    script({"text": "", "tool_calls": [{"name": "llm.read_image", "arguments": {"path": shot.name}}]}, {"text": "A one pixel image."})
    turn(chat, "what does the page look like?")
    eq(roles(chat), ["user", "assistant", "tool", "assistant"], "the chat holds no message the user did not write")
    tool = messages(chat)[2]
    eq(len(tool.get("images") or []), 1, "the picture is kept on the tool's own message")
    has(tool["content"], "The image follows in the next message", "the result the model reads")
    assert "attached_images" not in tool["content"] and len(tool["content"]) < 500, "the result carries no base64: " + tool["content"][:200]

    second = calls("main")[1]["messages"]
    eq([m["role"] for m in second[-4:]], ["user", "assistant", "tool", "user"], "the request has the picture after the tool result")
    eq(isinstance(second[-2]["content"], str), True, "the tool message is text")
    parts = second[-1]["content"]
    eq([p["type"] for p in parts], ["text", "image_url"], "a user message with the note and the image")
    has(parts[0]["text"], "llm.read_image", "the note names the tool that returned it")
    has(parts[0]["text"], "not written by the user", "and says the user did not send it")
    assert parts[1]["image_url"]["url"].startswith("data:image/png;base64,"), "the picture itself"

    # a later request in the chat still carries it, in the same place
    script({"text": "Still one pixel."})
    turn(chat, "and now?")
    later = calls("main")[-1]["messages"]
    eq(sum(1 for m in later if isinstance(m["content"], list) and any(p["type"] == "image_url" for p in m["content"])), 1, "once, not twice")

    # a model without vision is refused before anything is stored
    fake("/__vision", False)
    try:
        other = new_chat("read-image-no-vision")
        script({"text": "", "tool_calls": [{"name": "llm.read_image", "arguments": {"path": shot.name}}]}, {"text": "I can't."})
        turn(other, "look at it")
        refused = messages(other)[2]
        eq(refused.get("images") or [], [], "nothing is attached")
        has(refused["content"], "can't take images", "the model is told why")
        assert not any(isinstance(m["content"], list) for m in calls("main")[-1]["messages"]), "and no picture goes out"
    finally:
        fake("/__vision", True)
        os.unlink(shot.name)


@scenario
def a_reply_leaves_a_suggestion_for_the_next_message_that_the_next_message_replaces():
    chat = new_chat("suggest")
    suggestion = lambda: ok(f"/api/chats?id={chat}")["suggestion"]
    settings()
    turn(chat, "first, with the setting off")
    time.sleep(1.5)
    eq(calls("suggestion"), [], "nothing is asked while the setting is off")
    eq(suggestion(), None, "and nothing is kept")

    settings(suggest_next=True)
    turn(chat, "second")
    wait_for(suggestion, what="a suggestion")
    eq(suggestion(), "And what about the themes?", "the line the model wrote")
    main, asked = calls("main")[-1], calls("suggestion")[-1]
    eq(asked["messages"][0], main["messages"][0], "the system message is the turn's own, so the server's cached prompt serves it")
    eq(asked["tool_names"], main["tool_names"], "and so are the tools")
    eq(asked["messages"][-2]["role"], "assistant", "the reply is the last message before the question")
    eq(asked["max_tokens"] is not None and asked["max_tokens"] <= 64, True, "a few tokens to spend")
    eq(asked["chat_template_kwargs"], {"enable_thinking": False}, "with thinking off")

    # a message of the user's makes it stale at once, and the run's own reply brings a new one
    script({"text": "Slow.", "delay": 2.0})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "third"})
    eq(suggestion(), None, "the line is about a reply that is no longer the newest message")
    wait_idle(chat)
    wait_for(suggestion, what="the suggestion for the new reply")

    # a run the user stops, and a chat of a sub-agent or a plugin, get none
    before = len(calls("suggestion"))
    script({"text": "Never finished.", "delay": 5.0})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "fourth"})
    wait_for(lambda: state(chat)["status"] == "running", what="the run")
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop")
    wait_idle(chat, 10)
    time.sleep(1.5)
    eq(len(calls("suggestion")), before, "a stopped run asks for none")
    eq(suggestion(), None, "and keeps none")
    settings()


@scenario
def the_context_is_measured_by_part_and_memory_edits_reach_the_next_request():
    settings()
    chat = new_chat("memory")
    context = lambda: ok(f"/api/chats/context?chat_id={chat}")
    edit = lambda what, body: api(f"/api/chats/{what}", {"chat_id": chat, **body})[0]
    eq(context()["memory"]["folded"], False, "folded before the first fold")
    eq(edit("facts", {"facts": ["x"]}), 409, "facts before the first fold")
    eq(edit("summary", {"summary": "x"}), 409, "a summary before the first fold")
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000},
           {"text": "Final.", "prompt_tokens": 9000, "completion_tokens": 500}, {"text": "slow", "delay": 1.5}, {"text": "Edited."})
    for i in range(3):
        turn(chat, f"part {i}: " + BIG)
    turn(chat, "what now?")

    c = context()
    memory, parts = c["memory"], {p["kind"]: p for p in c["parts"]}
    eq((memory["folded"], memory["goal"], memory["facts"]), (True, "the fake goal", ["fake fact one", "fake fact two"]), "the memory after a fold")
    has(memory["summary"], "The fake summary of the excerpt", "the summary")
    has(memory["notes"], "the fake goal", "the notes")
    eq((c["measured"], c["used"]), (True, 9500), "the measured prompt and the reply, which the next prompt carries")
    assert abs(sum(p["tokens"] for p in c["parts"]) - 9500) <= len(c["parts"]), "the parts add up to the measurement"
    eq(parts["tools"]["count"], len(calls("main")[-1]["tool_names"]), "the tools counted")
    # The parts of the system message are what the request carried, apart from the joins and the summary's heading
    system = calls("main")[-1]["messages"][0]["content"].encode()
    # (the memory and a plugin's prompt part are in the message when there are any)
    lead = sum(parts[k]["chars"] for k in ("system_prompt", "key_facts", "pinned", "summary", "notes", "memory", "plugin_sections") if k in parts)
    assert 0 <= len(system) - lead < 100, f"the system message measured: {len(system)} sent, {lead} counted"
    sent = calls("main")[-1]["messages"][1:]
    eq((parts["user_messages"]["count"], parts["replies"]["count"]),
       (sum(m["role"] == "user" for m in sent), sum(m["role"] == "assistant" for m in sent) + 1), "the messages since the fold, and the reply to the last")

    eq(edit("facts", {"facts": ["the user's fact", "  ", "fake fact two"]}), 204, "facts saved")
    eq(edit("summary", {"summary": "The user's summary."}), 204, "summary saved")
    eq(edit("notes", {"notes": "The user's notes."}), 204, "notes saved")
    c = context()
    eq((c["memory"]["goal"], c["memory"]["facts"]), ("the fake goal", ["the user's fact", "fake fact two"]), "the goal kept, blank facts dropped")
    eq(c["measured"], False, "an edit drops the measurement")

    api("/api/agent/turn", {"chat_id": chat, "prompt": "go"})
    wait_for(lambda: len(calls("main")) == 5, what="the slow call")
    for what, body in (("facts", {"facts": []}), ("summary", {"summary": "x"}), ("notes", {"notes": "x"})):
        eq(edit(what, body), 409, f"{what} during a run")
    wait_idle(chat)
    turn(chat, "and now?")
    system = calls("main")[-1]["messages"][0]["content"]
    for part in ("The user's summary.", "- the user's fact", "Goal: the fake goal", "The user's notes."):
        has(system, part, "the edit in the next request")
    assert "fake fact one" not in system and "The fake summary" not in system, "the replaced text is gone"


@scenario
def a_fold_in_a_tools_off_chat_has_no_notes_and_no_tool_pointers():
    settings()
    chat = new_chat("fold-off", tools=False)
    events = collect_events()
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000},
           {"text": "Final."})
    for i in range(3):
        turn(chat, f"part {i}: " + BIG)
    kinds = [c["kind"] for c in calls()]
    assert "notes" not in kinds, "no notes request without tools"
    assert "summary" in kinds, "the fold itself still happens"
    # The checklist says why the notes step was skipped, and keeps what the other steps did
    time.sleep(0.5)
    last = [e["lists"][0]["steps"] for e in events if e.get("chat_id") == chat and e["type"] == "run_steps" and e["lists"]][-1]
    by_kind = {step["id"]: step for step in last}
    eq(by_kind["notes"]["state"], "skipped", "the notes step")
    has(by_kind["notes"]["detail"], "no tools", "why it was skipped")
    assert by_kind["summary"]["call"]["prompt"]["total"] > 0, "the summary step keeps what its call read"
    assert by_kind["summary"]["call"]["generation"]["tokens"] > 0, "and what it wrote"
    turn(chat, "what now?")
    system = calls("main")[-1]["messages"][0]["content"]
    has(system, "Earlier parts of this conversation were summarized", "the fold header")
    assert "chat.get_messages" not in system and "chat.list_messages" not in system, "no pointer to a tool"
    assert "Your own working notes" not in system, "no notes block"


@scenario
def a_huge_tool_result_is_stored_cut():
    settings()
    chat = new_chat("cap")
    script({"tool_calls": [{"name": "os.execute_command", "arguments": {"command": "python3 -c \"print('x' * 60000)\""}}]}, {"text": "Seen."})
    s = turn(chat, "print a lot")
    eq(s["last_end"]["reason"], "answered", "run end")
    tool = [m for m in messages(chat) if m["role"] == "tool"][0]
    has(tool["content"], "This result was cut", "the cut is said")
    assert len(tool["content"]) < 31500, f"stored result is {len(tool['content'])} characters"


@scenario
def a_finished_job_wakes_the_chat_with_nothing_open():
    settings()
    chat = new_chat("wake")
    script({"tool_calls": [{"name": "os.start_job", "arguments": {"command": "sleep 2; echo woke", "wait_seconds": 1}}]}, {"text": "Started."},
           {"text": "The job is done."})
    s = turn(chat, "start a job")
    eq(s["last_end"]["reason"], "answered", "first run")
    wait_for(lambda: roles(chat)[-2:] == ["notice", "assistant"], limit=30, what="the notice and the reply to it")
    eq(messages(chat)[-1]["content"], "The job is done.", "the reply the backend asked for by itself")
    has(messages(chat)[-2]["content"], "finished", "the notice")
    wait_for(lambda: state(chat)["status"] == "idle", what="idle")


@scenario
def regenerate_replaces_the_reply():
    settings()
    chat = new_chat("regen")
    script({"text": "First."}, {"text": "Second."})
    turn(chat, "question")
    old = messages(chat)[-1]
    eq(api("/api/agent/regenerate", {"chat_id": chat, "message_id": old["id"]})[0], 202, "regenerate")
    time.sleep(0.2)
    wait_idle(chat)
    eq([(m["role"], m["content"][:20]) for m in messages(chat)], [("user", "question"), ("assistant", "Second.")], "stored messages")
    sent = calls("main")[1]["messages"]
    eq([m["role"] for m in sent], ["system", "user"], "the old reply is not sent again")
    # a reply that is not the newest can't be regenerated
    eq(api("/api/agent/regenerate", {"chat_id": chat, "message_id": old["id"]})[0], 409, "a stale reply")


@scenario
def a_sub_agent_runs_and_its_result_wakes_the_parent():
    settings()
    parent = new_chat("parent")
    sub = {"system_contains": "You are a sub-agent"}
    notsub = {"system_lacks": "You are a sub-agent"}
    script({"match": notsub, "tool_calls": [{"name": "llm.run_agent", "arguments": {"prompt": "find the number"}}]},
           {"match": sub, "tool_calls": [{"name": "llm.return_agent", "arguments": {"output": "the number is 42"}}]},
           {"match": notsub, "text": "Delegated."},
           {"match": notsub, "text": "It is 42."})
    s = turn(parent, "please delegate")
    eq(s["last_end"]["reason"], "answered", "first run")
    wait_for(lambda: roles(parent)[-2:] == ["notice", "assistant"], limit=30, what="the result reaching the parent")
    eq(messages(parent)[-1]["content"], "It is 42.", "the parent's reply to the result")
    has(messages(parent)[-2]["content"], "the number is 42", "the sub-agent's result is in the notice")
    wait_for(lambda: state(parent)["status"] == "idle", what="idle")


@scenario
def the_tools_switch_is_refused_during_a_run_and_applies_after():
    settings()
    chat = new_chat("switch")
    script({"text": "slow", "delay": 1.5}, {"text": "Without tools."})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "go"})
    wait_for(lambda: len(calls("main")) == 1, what="the call")
    s = state(chat)
    eq(s["status"], "running", "state")
    eq(s["step"], 1, "step")
    assert s["call_started_at"] is not None and s["running_tool"] is None, "a model call is in flight, no tool"
    eq(api("/api/chats/tools", {"chat_id": chat, "mode": "whitelist", "tools": []})[0], 409, "the switch during a run")
    wait_idle(chat)
    eq(api("/api/chats/tools", {"chat_id": chat, "mode": "whitelist", "tools": []})[0], 204, "the switch afterwards")
    turn(chat, "again")
    assert calls("main")[0]["has_tools"] and not calls("main")[1]["has_tools"], "the next request has no tools"
