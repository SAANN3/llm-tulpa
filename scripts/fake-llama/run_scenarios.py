#!/usr/bin/env python3
"""Runs scripted scenarios against a backend whose model server is `fake_llama.py`.

  run_scenarios.py SETTINGS_JSON PROFILE_ID [BACKEND_URL] [FAKE_URL] [scenario names...]

SETTINGS_JSON is the backend's own settings file (for the JWT secret), PROFILE_ID a launch profile of a registered
model (the chat is bound to it; the fake server answers whatever the model). Each scenario makes its own chat, scripts the
fake server, drives the backend through its public API and checks what was stored and what the model was sent.
"""
import os
import sys
import time
import traceback

from scenarios import harness, load_all
from scenarios.harness import Skip, fake, ok, wait_for


def main():
    settings_path, profile_id = sys.argv[1], int(sys.argv[2])
    backend_url = sys.argv[3] if len(sys.argv) > 3 else "http://127.0.0.1:3105"
    fake_url = sys.argv[4] if len(sys.argv) > 4 else "http://127.0.0.1:18300"
    only = sys.argv[5:]

    harness.configure(settings_path, profile_id, backend_url, fake_url)
    scenarios = load_all()

    names = only or list(scenarios)
    failed = skipped = 0
    for name in names:
        # A run the last scenario left going (a wake-up after a sub-agent's result) would take the next one's scripted replies
        wait_for(lambda: ok("/api/agent/runs") == [], what="no run going on")
        fake("/__reset", {})
        t0 = time.time()
        try:
            scenarios[name]()
            print(f"PASS  {name}  ({time.time() - t0:.1f}s)", flush=True)
        except Skip as e:
            skipped += 1
            print(f"SKIP  {name}: {e}", flush=True)
        except Exception as e:
            failed += 1
            print(f"FAIL  {name}: {e}", flush=True)
            if os.environ.get("TRACE"):
                traceback.print_exc()
    print(f"{len(names) - failed - skipped} of {len(names)} passed" + (f", {skipped} skipped" if skipped else ""), flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
