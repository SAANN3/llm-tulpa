"""SSE live events, streaming progress, multi-user isolation, concurrent runs, and unseen state."""

import json
import os
import time
import urllib.request

from .harness import (
    BACKEND, BIG, FAKE, TOKEN, api, calls, collect_events, eq, has, messages, new_chat, ok,
    request, roles, scenario, script, settings, state, token_for, turn, wait_for, wait_idle,
)


@scenario
def seen_is_announced_only_when_there_was_something_to_clear():
    settings()
    chat = new_chat("seen-event")
    events = collect_events()
    script({"text": "Done."})
    turn(chat, "go")
    eq(api("/api/chats/seen", {"chat_id": chat})[0], 204, "seen")
    eq(api("/api/chats/seen", {"chat_id": chat})[0], 204, "seen again")
    time.sleep(0.5)
    mine = [e for e in events if e.get("chat_id") == chat]
    eq([e["type"] for e in mine if e["type"] == "chat_seen"], ["chat_seen"], "one chat_seen for two calls")
    assert [e["type"] for e in mine].index("run_ended") < [e["type"] for e in mine].index("chat_seen"), "after the end"
    # another user's chat can't be marked, so nothing goes out for it
    status, _ = request(BACKEND, "/api/chats/seen", {"chat_id": chat}, token=token_for(2, "testuser", "user"))
    assert status in (404, 401), status


@scenario
def the_reply_is_streamed_and_the_stored_one_matches_the_pieces():
    """Only the turn's own request streams; its thinking and text reach the page as reply_piece events, in order, and
    put together they are what gets stored. A tool call's arguments arrive in pieces too and still parse."""
    settings()
    chat = new_chat("stream")
    events = collect_events()
    thinking = "Let me think about this carefully, step by step."
    text = "Here is a fairly long answer, written out in many small pieces."
    script({"tool_calls": [{"name": "os.get_date", "arguments": {"note": "some argument text"}}]},
           {"thinking": thinking, "text": text, "piece_delay": 0.03})
    s = turn(chat, "stream please")
    eq(s["last_end"]["reason"], "answered", "run end")
    eq(messages(chat)[1]["tool_calls"][0]["tool_name"], "os.get_date", "the streamed call")
    eq(messages(chat)[-1]["content"], text, "the stored reply")
    eq(messages(chat)[-1].get("thinking"), thinking, "the stored thinking")
    time.sleep(0.3)
    pieces = [e for e in events if e.get("chat_id") == chat and e["type"] == "reply_piece"]
    eq("".join(p["thinking"] for p in pieces), thinking, "the thinking pieces")
    eq("".join(p["text"] for p in pieces), text, "the text pieces")
    assert 2 <= len(pieces) < len(text) // 7, f"pieces are batched, not one per token: {len(pieces)}"
    assert all(c["stream"] == (c["kind"] == "main") for c in calls()), "only the turn streams"


@scenario
def the_prompt_being_read_and_the_speed_are_reported_for_the_call_in_flight():
    """A streamed call asks the server for its progress on the prompt and its speed: a page is told how far the prompt is
    read (the cached part counted as read), then how fast the reply comes, and the call ends with nothing. The same
    picture is in the turn's state for a page that opens midway."""
    settings()
    chat = new_chat("progress")
    events = collect_events()
    script({"text": "A reply with some length to it, so there are several pieces.", "prompt_tokens": 2000, "cached": 800,
            "prompt_delay": 0.4, "piece_delay": 0.02})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "go"})
    wait_for(lambda: ((state(chat).get("call") or {}).get("prompt") or {}).get("processed", 0) > 800, what="the prompt being read")
    midway = state(chat)["call"]
    eq(midway["kind"], "reply", "the call in the state")
    assert midway["prompt"]["total"] == 2000 and midway["prompt"]["cached"] == 800, midway
    assert midway["prompt"]["processed"] < 2000 and midway["generation"] is None, midway
    wait_idle(chat)
    time.sleep(0.3)
    calls_seen = [e["call"] for e in events if e.get("chat_id") == chat and e["type"] == "call_progress"]
    assert calls_seen[0] == {"kind": "reply", "prompt": None, "generation": None}, calls_seen[0]
    processed = [c["prompt"]["processed"] for c in calls_seen if c and c["prompt"] and c["generation"] is None]
    eq(processed[0], 800, "the first report is the cached part")
    assert processed == sorted(processed) and processed[-1] == 2000, processed
    speeds = [c["generation"] for c in calls_seen if c and c["generation"]]
    assert speeds and speeds[0]["tokens"] >= 1 and speeds[0]["tokens_per_second"] == 20.0, speeds
    eq(calls_seen[-1], None, "the call ends with nothing")
    eq(state(chat)["call"], None, "no call in the state once it is over")


@scenario
def a_fold_reports_its_steps_and_each_calls_progress():
    """The fold's four model calls are steps of a checklist a page can show: every one is waiting, then running, then
    done, in order, and each call reports its own prompt and speed. When the fold is over the checklist is gone."""
    settings()
    chat = new_chat("fold-steps")
    events = collect_events()
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000})
    for i in range(3):
        turn(chat, f"part {i}: " + BIG)
    time.sleep(0.5)
    snapshots = [e["lists"] for e in events if e.get("chat_id") == chat and e["type"] == "run_steps"]
    assert snapshots, "a fold was reported"
    # Each fold is a run of snapshots ending with the one that says no list is left
    folds, current = [], []
    for snapshot in snapshots:
        if not snapshot:
            folds.append(current)
            current = []
        else:
            eq(len(snapshot), 1, "one list at a time here")
            current.append(snapshot[0])
    eq(current, [], "the last fold was ended")
    assert folds, "a fold ended"
    ids = ["memory", "notes", "summary", "facts"]
    for fold in folds:
        eq(fold[0]["title"], "Compacting the chat", "the work is named")
        eq(len({snap["id"] for snap in fold}), 1, "one list throughout")
        eq([(step["id"], step["state"]) for step in fold[0]["steps"]], [(i, "pending") for i in ids], "all waiting at the start")
        eq([step["label"] for step in fold[0]["steps"]], ["Saving memory", "Saving notes", "Summarizing", "Extracting facts"], "the labels come from the backend")
        for step_id in ids:
            states = [next(step["state"] for step in snap["steps"] if step["id"] == step_id) for snap in fold]
            # Each step is only ever waiting, then running, then done
            eq([a for i, a in enumerate(states) if i == 0 or a != states[i - 1]], ["pending", "running", "done"], f"the {step_id} step")
    # A finished step says what it produced, and keeps what its call came to
    for fold in folds:
        done = {step["id"]: step for step in fold[-1]["steps"]}
        assert "messages folded" in (done["summary"]["detail"] or ""), done["summary"]
        assert "facts found" in (done["facts"]["detail"] or ""), done["facts"]
        assert done["summary"]["call"]["prompt"], done["summary"]
    # A step's call is reported with its step: the prompt, then the speed
    for step_id in ids:
        mine = [next(step for step in e["lists"][0]["steps"] if step["id"] == step_id)["call"]
                for e in events if e.get("chat_id") == chat and e["type"] == "run_steps" and e["lists"]]
        mine = [c for c in mine if c]
        assert any(c["prompt"] for c in mine) and any(c["generation"] for c in mine), f"the {step_id} call reported its prompt and speed"
    # ... and not as the run's own call
    assert not any(e["call"] and e["call"]["kind"] != "reply" for e in events if e.get("chat_id") == chat and e["type"] == "call_progress")
    eq(state(chat)["steps"], [], "no checklist in the state afterwards")


@scenario
def a_page_opened_during_a_fold_gets_its_steps_from_the_state():
    """The steps of the work going on are in the turn's state, so a page that is opened (or a chat switched to) in the
    middle of a fold shows what a page that watched it from the start does: its title, the steps done, the one running."""
    settings()
    chat = new_chat("fold-restore")
    script({"text": "Noted.", "prompt_tokens": 25000}, {"text": "Noted again.", "prompt_tokens": 25000}, {"text": "And again.", "prompt_tokens": 25000})
    turn(chat, "part 0: " + BIG)
    turn(chat, "part 1: " + BIG)
    request(FAKE, "/__slow", {"prompt_delay": 0.4, "piece_delay": 0.02})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "part 2: " + BIG})
    wait_for(lambda: state(chat).get("steps"), what="a fold under way")
    midway = state(chat)["steps"]
    eq(len(midway), 1, "one list")
    eq(midway[0]["title"], "Compacting the chat", "the work's title in the state")
    assert any(step["state"] == "running" for step in midway[0]["steps"]), midway
    wait_for(lambda: any(step["state"] == "done" and step["detail"] for lst in state(chat)["steps"] for step in lst["steps"]), what="a step done")
    wait_idle(chat)
    eq(state(chat)["steps"], [], "no steps in the state once it is over")


@scenario
def a_page_opened_midway_gets_the_reply_so_far_and_the_pieces_continue_it():
    """The state read during a reply carries what was sent of it; the pieces numbered after its `seq` add exactly the
    rest, nothing twice, nothing missing. Once the reply is stored the state has none."""
    settings()
    chat = new_chat("midway")
    events = collect_events()
    thinking = "thinking it over " * 6
    text = "A reply long enough to be read in the middle of being written, piece by piece."
    script({"thinking": thinking, "text": text, "piece_delay": 0.04})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "go"})
    wait_for(lambda: (state(chat).get("reply") or {}).get("seq", 0) >= 3, what="a reply under way")
    so = state(chat)["reply"]
    assert so["number"] == 1 and so["thinking"] and len(so["thinking"]) < len(thinking), so
    wait_idle(chat)
    time.sleep(0.3)
    later = [e for e in events if e.get("chat_id") == chat and e["type"] == "reply_piece" and e["seq"] > so["seq"]]
    eq([e["seq"] for e in later], list(range(so["seq"] + 1, so["seq"] + 1 + len(later))), "the pieces after it, in order")
    eq(so["thinking"] + "".join(e["thinking"] for e in later), thinking, "the thinking put together")
    eq(so["text"] + "".join(e["text"] for e in later), text, "the text put together")
    eq(state(chat).get("reply"), None, "no reply in the state once it is stored")


@scenario
def another_users_stream_hears_nothing_of_a_streamed_reply():
    """Each stream remembers whose chats are whose: the owner's gets every piece, another user's none."""
    settings()
    chat = new_chat("private")
    other = token_for(2, "testuser", "user")
    if request(BACKEND, "/api/agent/runs", token=other)[0] == 401:
        print("      (no second user in this database: 401, ownership not checked)")
        return
    mine, theirs = collect_events(), collect_events(token=other)
    script({"thinking": "private thoughts " * 5, "text": "A private reply, in pieces.", "piece_delay": 0.02})
    turn(chat, "go")
    time.sleep(0.3)
    assert any(e["type"] == "reply_piece" and e.get("chat_id") == chat for e in mine), "the owner's stream has the pieces"
    eq([e["type"] for e in theirs if e.get("chat_id") == chat], [], "another user's stream")


@scenario
def a_regenerated_reply_restarts_the_live_one():
    """An empty reply is asked again; the page is told to drop what it showed of the first one."""
    settings()
    chat = new_chat("restart")
    events = collect_events()
    script({"thinking": "hmm", "text": ""}, {"text": "Second try."})
    eq(turn(chat, "go")["last_end"]["reason"], "answered", "run end")
    time.sleep(0.3)
    mine = [e["type"] for e in events if e.get("chat_id") == chat and e["type"] in ("reply_piece", "reply_restart")]
    eq(mine, ["reply_piece", "reply_restart", "reply_piece"], "a piece, the restart, the new reply")


@scenario
def the_chat_list_changes_are_announced():
    settings()
    events = collect_events()
    chat = new_chat("listed")
    eq(api("/api/chats/rename", {"chat_id": chat, "name": "Renamed"})[0], 204, "rename")
    eq(api(f"/api/chats?id={chat}", None, "DELETE")[0], 204, "delete")
    time.sleep(0.5)
    mine = [e for e in events if e.get("chat_id") == chat]
    eq([e["type"] for e in mine], ["chat_created", "chat_renamed", "chat_deleted"], "the list changes, in order")
    eq(mine[1]["name"], "Renamed", "the new name")


@scenario
def removed_messages_are_announced():
    settings()
    chat = new_chat("removed")
    events = collect_events()
    script({"text": "First."}, {"text": "Second."})
    turn(chat, "one")
    reply = messages(chat)[-1]["id"]
    eq(api("/api/agent/regenerate", {"chat_id": chat, "message_id": reply})[0], 202, "regenerate")
    wait_idle(chat)
    kept = messages(chat)
    eq(api("/api/chats/rewind", {"chat_id": chat, "message_id": kept[0]["id"]})[0], 200, "rewind")
    time.sleep(0.5)
    removed = [sorted(e["message_ids"]) for e in events if e.get("chat_id") == chat and e["type"] == "messages_removed"]
    eq(removed, [[reply], sorted(m["id"] for m in kept)], "the replaced reply, then everything the rewind took")


@scenario
def messages_after_an_id_and_the_run_events():
    settings()
    chat = new_chat("events")
    import threading
    seen = []

    def listen():
        req = urllib.request.Request(BACKEND + "/api/live", headers={"Authorization": "Bearer " + TOKEN, "Accept": "text/event-stream"})
        try:
            with urllib.request.urlopen(req, timeout=8) as r:
                for line in r:
                    if line.startswith(b"data:"):
                        event = json.loads(line[5:])
                        if event.get("chat_id") == chat:
                            seen.append(event)
        except Exception:
            pass

    threading.Thread(target=listen, daemon=True).start()
    time.sleep(0.5)
    script({"tool_calls": [{"name": "os.get_date", "arguments": {}}]}, {"text": "Done."})
    turn(chat, "go")
    time.sleep(1)
    types = [e["type"] for e in seen]
    for wanted in ("run_started", "messages_changed", "tool_started", "turn_progress", "run_ended"):
        assert wanted in types, f"{wanted} was sent ({types})"
    ended = [e for e in seen if e["type"] == "run_ended"][-1]
    eq(ended["reason"], "answered", "run_ended reason")
    assert ended["eval_tokens"] > 0 and ended["started_at"], "run_ended carries its start and tokens"
    assert types.index("run_started") < types.index("run_ended"), "start before end"
    msgs = messages(chat)
    newer = ok(f"/api/chats/messages?chat_id={chat}&after_id={msgs[1]['id']}")["messages"]
    eq([m["id"] for m in newer], [m["id"] for m in reversed(msgs[2:])], "messages after an id, newest first")


@scenario
def two_chats_run_at_once():
    settings()
    a, b = new_chat("a"), new_chat("b")
    script({"text": "A", "delay": 1.0, "match": {"system_contains": "private, self-hosted"}}, {"text": "B", "delay": 1.0})
    api("/api/agent/turn", {"chat_id": a, "prompt": "go a"})
    api("/api/agent/turn", {"chat_id": b, "prompt": "go b"})
    t0 = time.time()
    wait_idle(a)
    wait_idle(b)
    assert time.time() - t0 < 3, "the two runs went on together"
    eq(sorted([messages(a)[-1]["content"], messages(b)[-1]["content"]]), ["A", "B"], "each chat got a reply")


@scenario
def running_chats_are_listed_for_their_owner_only():
    settings()
    a, b = new_chat("run-a"), new_chat("run-b")
    eq(ok("/api/agent/runs"), [], "nothing runs yet")
    script({"text": "A", "delay": 1.5}, {"text": "B", "delay": 1.5})
    api("/api/agent/turn", {"chat_id": a, "prompt": "go a"})
    api("/api/agent/turn", {"chat_id": b, "prompt": "go b"})
    wait_for(lambda: len(ok("/api/agent/runs")) == 2, what="both runs listed")
    listed = ok("/api/agent/runs")
    eq(sorted(r["chat_id"] for r in listed), sorted([a, b]), "the running chats")
    assert all(r["state"]["status"] == "running" for r in listed), listed
    # another user (the second account of the database, when there is one) sees none of them
    status, other = request(BACKEND, "/api/agent/runs", token=token_for(2, "testuser", "user"))
    if status == 200:
        eq(other, [], "another user's list")
    else:
        print(f"      (no second user in this database: {status}, ownership not checked)")
    wait_idle(a)
    wait_idle(b)
    wait_for(lambda: ok("/api/agent/runs") == [], what="the list empty again")


def unseen(chat):
    return ok(f"/api/chats?id={chat}")["unseen_end"]


@scenario
def the_end_of_a_run_is_marked_until_the_chat_is_seen():
    settings(auto_confirm=False)
    chat = new_chat("unseen")
    eq(unseen(chat), None, "a new chat has nothing new")
    script({"text": "Done."})
    turn(chat, "go")
    eq(unseen(chat), "answered", "marked when the run ends")
    chats = ok("/api/chats?limit=50")["chats"]
    eq([c["unseen_end"] for c in chats if c["id"] == chat], ["answered"], "the list carries it")
    eq(api("/api/chats/seen", {"chat_id": chat})[0], 204, "seen")
    eq(unseen(chat), None, "cleared")
    # a stopped run has nothing to tell
    script({"text": "never stored", "delay": 20})
    api("/api/agent/turn", {"chat_id": chat, "prompt": "again"})
    wait_for(lambda: len(calls("main")) == 2, what="the second model call")
    eq(api("/api/agent/stop", {"chat_id": chat})[0], 204, "stop")
    wait_idle(chat, 10)
    eq(unseen(chat), None, "a stopped run leaves no mark")
    # a wait for permission is marked, and the answer's run clears it
    write = {"name": "storage.write_file", "arguments": {"path": "/tmp/fake_seen_%d.txt" % os.getpid(), "content": "x"}}
    script({"tool_calls": [write]}, {"text": "Written."})
    turn(chat, "write it")
    eq(unseen(chat), "waiting_for_permission", "marked while waiting")
    api("/api/agent/answer", {"chat_id": chat, "decisions": [{"index": 0, "allowance": "deny"}]})
    wait_for(lambda: unseen(chat) in (None, "answered"), what="the answer's run to start")
    wait_idle(chat)
    eq(unseen(chat), "answered", "marked again at the end")
    # a failed run is marked as failed; another user's chat can't be marked
    script({"status": 500, "body": "not json at all"})
    turn(chat, "fail")
    eq(unseen(chat), "failed", "failed run")
    status, _ = request(BACKEND, "/api/chats/seen", {"chat_id": chat}, token=token_for(2, "testuser", "user"))
    assert status in (404, 401), f"another user marking the chat: {status}"
    eq(unseen(chat), "failed", "still marked")


@scenario
def a_sub_agents_run_names_its_parent():
    settings()
    parent = new_chat("parent-of-run")
    sub = {"system_contains": "You are a sub-agent"}
    notsub = {"system_lacks": "You are a sub-agent"}
    script({"match": notsub, "tool_calls": [{"name": "llm.run_agent", "arguments": {"prompt": "find the number"}}]},
           {"match": sub, "delay": 2.0, "tool_calls": [{"name": "llm.return_agent", "arguments": {"output": "42"}}]},
           {"match": notsub, "text": "Delegated."},
           {"match": notsub, "text": "It is 42."})
    events = collect_events()
    api("/api/agent/turn", {"chat_id": parent, "prompt": "delegate"})
    wait_for(lambda: any(r["parent_chat_id"] == parent for r in ok("/api/agent/runs")), what="the sub-agent listed with its parent")
    wait_for(lambda: ok("/api/agent/runs") == [] and state(parent)["status"] == "idle", limit=60, what="every run over")
    starts = [e for e in events if e["type"] == "run_started"]
    assert all(e["parent_chat_id"] is None for e in starts if e["chat_id"] == parent), "the parent's own starts name no parent"
    assert any(e["parent_chat_id"] == parent for e in starts), f"the sub-agent's start names its parent ({starts})"


@scenario
def a_crash_in_the_model_server_connection_fails_the_run_cleanly():
    settings()
    chat = new_chat("badbody")
    script({"status": 500, "body": "not json at all"})
    s = turn(chat, "go")
    eq(s["last_end"]["reason"], "failed", "run end")
    eq(s["status"], "idle", "the chat is free")
    script({"text": "OK again."})
    eq(turn(chat, "again")["last_end"]["reason"], "answered", "the next run")
