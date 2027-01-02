"""Shared HTTP, fake-llama, chat, SSE, and assertion helpers for scripted scenarios."""

import base64
import hashlib
import hmac
import json
import pathlib
import threading
import time
import urllib.error
import urllib.request

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]

SETTINGS = ""
PROFILE = 0
BACKEND = "http://127.0.0.1:3105"
FAKE = "http://127.0.0.1:18300"
TOKEN = ""

_b64 = lambda d: base64.urlsafe_b64encode(d).rstrip(b"=")
_h = _b64(json.dumps({"alg": "HS256", "typ": "JWT"}).encode())
_secret = ""


def configure(settings_path, profile_id, backend_url="http://127.0.0.1:3105", fake_url="http://127.0.0.1:18300"):
    global SETTINGS, PROFILE, BACKEND, FAKE, TOKEN, _secret
    SETTINGS = settings_path
    PROFILE = int(profile_id)
    BACKEND = backend_url
    FAKE = fake_url
    with open(SETTINGS) as f:
        _secret = json.load(f)["jwt_secret"]
    TOKEN = token_for(1, "scenarios", "owner")


def token_for(user_id, username, role):
    claims = _b64(json.dumps({"sub": user_id, "username": username, "role": role, "exp": int(time.time()) + 86400}).encode())
    return (_h + b"." + claims + b"." + _b64(hmac.new(_secret.encode(), _h + b"." + claims, hashlib.sha256).digest())).decode()


def request(base, path, body=None, method=None, token=True):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + (TOKEN if token is True else token)
    req = urllib.request.Request(
        base + path,
        data=json.dumps(body).encode() if body is not None else None,
        method=method or ("POST" if body is not None else "GET"),
        headers=headers,
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            raw = r.read()
            return r.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        try:
            return e.code, json.loads(raw)
        except Exception:
            return e.code, raw


def api(path, body=None, method=None):
    return request(BACKEND, path, body, method)


def fake(path, body=None):
    return request(FAKE, path, body, token=False)


def ok(path, body=None, method=None):
    status, data = api(path, body, method)
    assert status < 300, f"{path} -> {status} {data}"
    return data


def script(*items):
    fake("/__script", list(items))


def calls(kind=None):
    items = fake("/__calls")[1]
    return [c for c in items if kind is None or c["kind"] == kind]


def new_chat(name, tools=True):
    body = {"name": name, "launch_profile_id": PROFILE}
    if not tools:
        body.update(tool_mode="whitelist", tools=[])
    return ok("/api/chats", body)["id"]


def state(chat):
    return ok(f"/api/agent/turn?chat_id={chat}")


def wait_idle(chat, limit=60):
    t0 = time.time()
    while time.time() - t0 < limit:
        s = state(chat)
        if s["status"] != "running":
            return s
        time.sleep(0.1)
    raise AssertionError("the run did not end")


def wait_for(cond, limit=30, what="a condition"):
    t0 = time.time()
    while time.time() - t0 < limit:
        if cond():
            return
        time.sleep(0.1)
    raise AssertionError(f"timed out waiting for {what}")


def turn(chat, prompt, **extra):
    status, data = api("/api/agent/turn", {"chat_id": chat, "prompt": prompt, **extra})
    assert status == 202, f"POST /turn -> {status} {data}"
    return wait_idle(chat)


def messages(chat):
    return sorted(ok(f"/api/chats/messages?chat_id={chat}&limit=500")["messages"], key=lambda m: m["id"])


def roles(chat):
    return [m["role"] for m in messages(chat)]


def settings(**kw):
    status, _ = api(
        "/api/settings",
        {
            "auto_confirm": True,
            "max_turn_steps": 0,
            "use_tools": True,
            "trim_old_thinking": False,
            "memory_enabled": True,
            "memory_max_entries": 300,
            "memory_slice_chars": 3000,
            "suggest_next": False,
            **kw,
        },
    )
    assert status < 300


def eq(actual, expected, what):
    assert actual == expected, f"{what}: expected {expected!r}, got {actual!r}"


def has(text, part, what):
    assert part in (text or ""), f"{what}: {part!r} not in {str(text)[:200]!r}"


BIG = "word " * 3000  # ~15,000 characters: three of them are more than a 40k window's tail budget


def collect_events(seconds=10, token=None):
    """Every event the backend sends this user (or the one `token` signs in) while the stream is open, in a list that
    fills in the background"""
    events = []

    def listen():
        req = urllib.request.Request(
            BACKEND + "/api/live",
            headers={"Authorization": "Bearer " + (token or TOKEN), "Accept": "text/event-stream"},
        )
        try:
            with urllib.request.urlopen(req, timeout=seconds) as r:
                for line in r:
                    if line.startswith(b"data:"):
                        events.append(json.loads(line[5:]))
        except Exception:
            pass

    threading.Thread(target=listen, daemon=True).start()
    time.sleep(0.5)
    return events


def system_of_last_main_call():
    content = calls("main")[-1]["messages"][0]["content"]
    return content if isinstance(content, str) else " ".join(part.get("text", "") for part in content)


def tool_results(chat):
    return [m for m in messages(chat) if m["role"] == "tool"]


SCENARIOS = {}


def scenario(fn):
    SCENARIOS[fn.__name__] = fn
    return fn


class Skip(Exception):
    """Raised by a scenario that needs something this backend was not set up with; reported, not counted as a failure."""
