import json
import os
import shutil
import subprocess
import sys
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote

from provider import REPLY, Provider

MODE = sys.argv[1]
VERSION = os.environ["BUILD_VERSION"]
NEXT = os.environ["NEXT_VERSION"]
HOME = Path.home()
BIN = HOME / ".ycoding" / "bin"
WORK = HOME / "work"
CHROME = HOME / ".config" / "google-chrome"
HOST_MANIFEST = CHROME / "NativeMessagingHosts" / "com.ycoding.extension.json"
ENV = {
    "HOME": str(HOME),
    "PATH": f"{BIN}:/usr/local/bin:/usr/bin:/bin",
    "LANG": "C.UTF-8",
    "YCODING_DISABLE_MODELS_FETCH": "true",
}


def run(*args, expect=0, cwd=WORK, env=ENV, stdin=None, timeout=180):
    result = subprocess.run([str(a) for a in args], cwd=cwd, env=env, input=stdin, capture_output=True, text=True, timeout=timeout)
    output = (result.stdout + result.stderr).strip()
    print(f"$ {' '.join(str(a) for a in args)}\nexit {result.returncode}\n{output[-2000:]}", flush=True)
    if expect is not None:
        assert (result.returncode == 0) == (expect == 0), f"unexpected exit {result.returncode}"
    return output


def passed(name):
    print(f"PASS {MODE}: {name}", flush=True)


def install(expect=0, **extra):
    return run("sh", expect=expect, env={**ENV, **extra}, stdin=Path("/source/script/install.sh").read_text(), cwd=HOME)


def api(operation, session=None, body=None):
    args = ["ycoding", "api", operation]
    if session:
        args += ["--param", f"sessionID={session}"]
    else:
        args += ["-H", f"x-ycoding-directory:{quote(str(WORK), safe='')}"]
    if body is not None:
        args += ["-d", json.dumps(body)]
    result = subprocess.run(args, cwd=WORK, env=ENV, capture_output=True, text=True, timeout=180)
    assert result.returncode == 0, f"api {operation} exit {result.returncode}: {(result.stderr or result.stdout)[-800:]}"
    value = json.loads(result.stdout) if result.stdout.strip() else {}
    return value.get("data", value) if isinstance(value, dict) else value


def turn(prompt):
    session = api("session.create", body={"title": "linux journey"})["id"]
    api("session.prompt", session, {"text": prompt})
    deadline = time.monotonic() + 180
    quiet = 0
    while quiet < 3:
        assert time.monotonic() < deadline, f"{session} still active: {json.dumps(api('session.messages', session))[-1500:]}"
        answered = REPLY in json.dumps(api("session.messages", session))
        quiet = quiet + 1 if answered and session not in json.dumps(api("session.active")) else 0
        time.sleep(1)
    return session, api("session.messages", session)


def calls(*tool_calls):
    return "Run this. CALLS=" + json.dumps(list(tool_calls))


def user_message(value):
    if isinstance(value, dict):
        if value.get("type") == "user" and "CALLS=" in str(value.get("text")):
            return value["id"]
        value = list(value.values())
    if isinstance(value, list):
        return next((found for found in map(user_message, value) if found), None)
    return None


def shell(command):
    return json.dumps(turn(calls(["shell", {"command": command}]))[1])


def sandbox():
    outside = HOME / "outside.txt"
    inside = WORK / "inside.txt"
    command = f"echo ran > {inside}; echo escaped > {outside}; true"
    output = shell(command)
    if MODE != "full":
        assert not inside.exists() and not outside.exists(), "a command ran without a working bubblewrap"
        expected = "requires bubblewrap (bwrap)" if MODE == "absent" else "bwrap"
        assert expected in output, output[-1500:]
        print(output[-1500:])
        return passed("the sandboxed command does not run and the message names bubblewrap")
    assert inside.read_text() == "ran\n", output[-1500:]
    assert not outside.exists(), "the sandbox let a command write outside the workspace"
    passed("a command runs inside bubblewrap and cannot write outside the workspace")


def main():
    WORK.mkdir()
    (CHROME / "Default").mkdir(parents=True)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    config = HOME / ".ycoding" / "config"
    config.mkdir(parents=True)
    (config / "ycoding.json").write_text(json.dumps({
        "model": "fixture/scripted",
        "permissions": [
            {"action": "*", "resource": "*", "effect": "allow"},
            {"action": "sandbox_escalation", "resource": "*", "effect": "deny"},
        ],
        "providers": {"fixture": {
            "name": "Scripted",
            "package": "@ai-sdk/openai-compatible",
            "settings": {"baseURL": f"http://127.0.0.1:{provider.server_port}/v1", "apiKey": "fixture"},
            "models": {"scripted": {"name": "Scripted", "api": "chat", "capabilities": {"tools": True, "input": ["text"], "output": ["text"]}, "limit": {"context": 200000, "output": 8000}}},
        }},
    }))

    refused = install(expect=1, YCODING_VERSION="0.4.5")
    assert "Linux x64 releases start at 0.4.6" in refused
    assert not (BIN / "ycoding").exists()
    passed("an older version is refused and the first Linux version is named")

    install()
    assert run("ycoding", "--version") == f"ycoding-tui {VERSION}"
    assert run("ycoding-runtime", "--version") == f"ycoding-runtime {VERSION}"
    assert os.access(BIN / "ycoding-chrome-host", os.X_OK)
    assert json.loads(HOST_MANIFEST.read_text())["path"] == str(BIN / "ycoding-chrome-host")
    assert list((HOME / ".ycoding").rglob("manifest.json")), "no Chrome extension was installed"
    passed("install, versions, Chrome host registration and extension")

    run("ycoding", "service", "start")
    run("ycoding", "service", "status")
    run("ycoding", "service", "restart")
    run("ycoding", "service", "stop")
    run("ycoding", "service", "start")
    passed("service start, status, restart, stop, start")

    turn("Say hello.")
    passed("one full turn against the local test provider")

    sandbox()

    target = WORK / "undo-target.txt"
    session, messages = turn(calls(["write", {"path": str(target), "content": "to be undone\n"}]))
    assert target.read_text() == "to be undone\n", json.dumps(messages)[-1500:]
    api("session.revert.stage", session, {"messageID": user_message(messages)})
    assert not target.exists(), "Undo left the written file"
    passed("Undo restores the files")

    run("ycoding", "remote", "status", expect=None)

    Path("/tmp/mirror/releases").write_text(json.dumps([{"tag_name": f"v{NEXT}", "draft": False, "prerelease": False}]) + "\n")
    run("ycoding", "update", timeout=600)
    assert run("ycoding", "--version") == f"ycoding-tui {NEXT}"
    assert run("ycoding-runtime", "--version") == f"ycoding-runtime {NEXT}"
    run("ycoding", "service", "status")
    turn("Say hello again.")
    passed("update replaces both programs and the service works afterwards")

    run("ycoding", "service", "stop")
    shutil.rmtree(BIN)
    HOST_MANIFEST.unlink()
    time.sleep(2)
    assert run("pgrep", "-u", f"tester-{MODE}", "-f", "ycoding-runtime", expect=1) == ""
    assert (HOME / ".ycoding" / "config" / "ycoding.json").exists()
    passed("removal leaves no process and keeps configuration")


main()
