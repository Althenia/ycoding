"""Exercise /goal across restarts of the native private server.

Build ycoding-tui and its sibling ycoding-runtime, then run
python3 apps/runtime/tests/fixtures/goal/private.py target/debug/ycoding-tui
"""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from tui import run


def verify(binary, root):
    project = root / "project"
    project.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH")
           if key in os.environ}
    env.update(HOME=str(root / "home"), TERM="xterm-256color",
               OPENAI_API_KEY="synthetic", YCODING_DISABLE_MODELS_FETCH="true",
               YCODING_CONFIG_PROJECT_DISABLE="true")
    for kind in ("config", "data", "state", "cache"):
        env[f"XDG_{kind.upper()}_HOME"] = str(root / kind)
    (root / "home").mkdir()
    config = root / "config" / "ycoding"
    config.mkdir(parents=True)
    catalog = root / "models.json"
    model = {"id": "fixture", "name": "Fixture", "release_date": "2026-01-01",
             "attachment": False, "reasoning": False, "tool_call": True,
             "modalities": {"input": ["text"], "output": ["text"]},
             "limit": {"context": 128000, "output": 8192}, "cost": {"input": 1, "output": 2}}
    catalog.write_text(json.dumps({"openai": {"id": "openai", "name": "Fixture",
        "env": ["OPENAI_API_KEY"], "npm": "@ai-sdk/openai-compatible", "models": {"fixture": model}}}))
    env["YCODING_MODELS_PATH"] = str(catalog)
    continued = threading.Event()
    released = threading.Event()
    objective = "Verify synthetic parser behavior."

    class Provider(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            prompt = json.dumps(body)
            if "Recent conversation context:" not in prompt and objective in prompt:
                continued.set()
                released.wait(30)
                return
            frame = {"id": "fixture", "choices": [{"index": 0, "delta": {"content": objective},
                                                   "finish_reason": None}]}
            finish = {"id": "fixture", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                      "usage": {"prompt_tokens": 3, "completion_tokens": 2}}
            payload = f"data: {json.dumps(frame)}\n\ndata: {json.dumps(finish)}\n\ndata: [DONE]\n\n".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *args):
            pass

    def api(operation, *args, check=True, after_shutdown=False):
        deadline = time.monotonic() + 30
        if after_shutdown:
            # The PTY can exit before its private runtime finishes closing the store.
            lease, = (root / "data" / "ycoding").glob("runtime*.lock")
            with lease.open("rb") as handle:
                while True:
                    try:
                        fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
                        break
                    except BlockingIOError:
                        if time.monotonic() >= deadline:
                            raise TimeoutError("The previous private runtime still owns the store")
                        time.sleep(0.05)
        completed = subprocess.run(
            [binary, "api", "--standalone", operation, *args],
            env=env, cwd=project, capture_output=True, text=True, timeout=max(0, deadline - time.monotonic()),
        )
        if check and completed.returncode:
            raise AssertionError(f"{operation} failed: {completed.stdout} {completed.stderr}")
        return completed

    def wait_for_turn():
        assert continued.wait(20), "The runner did not start the generated goal's first steer"

    session = ["--param", "sessionID=ses_goal"]
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        address = f"http://127.0.0.1:{server.server_port}"
        choice = {"providerID": "openai", "model": "fixture"}
        (config / "ycoding.json").write_text(json.dumps({"model": choice,
            "efficiency": {"helper_models": {"goal": choice}},
            "providers": {"openai": {"settings": {"baseURL": address}}}}))
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            denied = api("session.create", "-d", '{"scope":"standalone"}', check=False)
            assert denied.returncode, denied.stdout
            error = json.loads(denied.stdout)
            assert (error["_tag"], error["field"]) == ("InvalidRequestError", "scope"), error
            payload = {"id": "ses_goal", "title": "Title of ses_goal"}
            created = json.loads(api("session.create", "-d", json.dumps(payload)).stdout)["data"]
            assert (created["scope"], created["location"]["directory"]) == ("bound", str(project)), created
            run(binary, ["--standalone"], str(project), "Goal accepted", env, wait_for_turn)
            state = json.loads(api("session.autonomy.get", *session, after_shutdown=True).stdout)["data"]
            request = state["goalRequest"]
            assert (request["generation"], request["status"], state["goal"]["text"]) == (1, "active", objective), state
            intent = {"goal": "Verify the parser", "generation": request["generation"]}
            retry = json.loads(api("session.autonomy.set", *session, "-d", json.dumps(intent)).stdout)["data"]
            assert retry["goalRequest"] == request, retry
            replay = api("session.log", *session, "--param", "follow=false").stdout
            statuses = []
            for line in replay.splitlines():
                if line.startswith("data: "):
                    event = json.loads(line[6:])
                    if event["type"] == "session.autonomy.updated":
                        req = event["data"]["state"].get("goalRequest")
                        if req and req["generation"] == 1:
                            statuses.append(req["status"])
            assert statuses[:3] == ["accepted", "generating", "active"], statuses
            assert statuses.count("accepted") == 1, statuses
            print(f"Private restart recovered generation 1, {state['goal']['text']!r}, journal {statuses[:3]}")
        finally:
            released.set()
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="ycoding-goal-private-") as root:
        verify(str(Path(sys.argv[1]).resolve(strict=True)), Path(root))
