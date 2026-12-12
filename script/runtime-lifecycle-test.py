"""Run locally: python3 script/runtime-lifecycle-test.py target/debug/ycoding-tui

Build ycoding-tui and its sibling ycoding-runtime first. Set YCODING_CHANNEL to
the channel compiled into the CLI if it differs from the source default (latest).
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


PASSWORD = "synthetic-lifecycle-password"


class Profile:
    def __init__(self, cli, directory):
        self.cli = cli
        self.directory = directory
        self.env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH")
                    if k in os.environ}
        for key in ("HOME", "TMPDIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                    "XDG_CACHE_HOME", "XDG_STATE_HOME"):
            path = directory / key
            path.mkdir(parents=True)
            self.env[key] = str(path)
        self.env.update(YCODING_DISABLE_MODELS_FETCH="true", YCODING_CONFIG_PROJECT_DISABLE="true",
                        YCODING_CHANNEL=os.environ.get("YCODING_CHANNEL", "latest"))
        paths = json.loads(subprocess.check_output(
            [cli.with_name("ycoding-runtime"), "--paths"], env=self.env, cwd=directory))
        self.registration = Path(paths["state"]) / paths["serviceFilename"]
        config = Path(paths["config"]) / paths["serviceFilename"]
        assert all(p.is_relative_to(directory) for p in (self.registration, config))
        self.registration.parent.mkdir(parents=True, exist_ok=True)
        config.parent.mkdir(parents=True, exist_ok=True)
        with socket.socket() as available:
            available.bind(("127.0.0.1", 0))
            config.write_text(json.dumps({"hostname": "127.0.0.1", "port": available.getsockname()[1],
                                          "password": PASSWORD}))

    def run(self, *args, code=0, contains=None):
        result = subprocess.run([self.cli, *args], cwd=self.directory, env=self.env,
                                capture_output=True, text=True, timeout=145)
        output = result.stdout + result.stderr
        assert PASSWORD not in output, "credential in CLI output"
        assert result.returncode == code, (args, result.returncode, output)
        assert contains is None or contains in output, (args, output)
        return result.stdout

    def info(self):
        return json.loads(self.registration.read_text())


def lifecycle(cli, root):
    main = Profile(cli, root / "managed")
    other = Profile(cli, root / "other")
    main.run("--help", contains="ycoding service")
    main.run("service", "--help", contains="restart")
    main.run("service", "restart", "--server", "http://127.0.0.1:1", code=2)
    main.run("service", "status", contains="stopped")
    main.run("service", "stop", contains="stopped")
    assert not main.registration.exists()
    main.registration.write_text("{")
    for action in ("start", "stop", "restart"):
        main.run("service", action, code=1, contains="registration")
        assert main.registration.read_text() == "{"
    with socket.socket() as refused:
        refused.bind(("127.0.0.1", 0))
        refused_port = refused.getsockname()[1]
    stale = {"password": PASSWORD, "id": "stale-epoch", "pid": os.getpid(),
             "version": "older", "url": f"http://127.0.0.1:{refused_port}"}
    main.registration.write_text(json.dumps(stale))
    main.run("service", "stop", contains="stopped")
    assert main.info() == stale
    with ThreadPoolExecutor(max_workers=3) as calls:
        list(calls.map(lambda _: main.run("service", "start"), range(3)))
    try:
        first = main.info()
        main.run("service", "start", contains="already running")
        assert main.info() == first
        main.run("service", "status", contains=first["url"])

        # A copied registration still authenticates the original peer.
        # Even an independently held local lock must not authorize stopping it.
        other.registration.write_text(json.dumps(first))
        with Path(str(other.registration) + ".lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            for action in ("stop", "restart"):
                other.run("service", action, code=1, contains="lease")
                assert main.info() == first
        other.registration.unlink()
        other.run("service", "restart", contains="started")
        second = other.info()
        try:
            created = json.loads(main.run("api", "session.create", "--data",
                                          '{"title":"Lifecycle persistence fixture"}'))
            session_id = created["data"]["id"]
            main.run("service", "restart", contains="restarted")
            assert main.info()["id"] != first["id"]
            main.run("api", "session.get", "--param", f"sessionID={session_id}",
                     contains="Lifecycle persistence fixture")
            main.run("service", "stop", contains="stopped")
            main.run("service", "stop", contains="already stopped")
            assert not main.registration.exists()
            assert other.info() == second
            other.run("service", "status", contains=second["url"])
        finally:
            other.run("service", "stop")
    finally:
        main.run("service", "stop")
    print("PASS real CLI, isolated profiles, ownership, stale state, restart and durable Session", flush=True)


def existing_versions(cli, root):
    profile = Profile(cli, root / "existing-version")
    process = subprocess.Popen([cli.with_name("ycoding-runtime"), "serve", "--service"],
                               cwd=profile.directory,
                               env={**profile.env, "YCODING_VERSION": "synthetic-older-version"},
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 40
        while not profile.registration.exists():
            assert process.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        profile.run("service", "start", contains="already running")
        assert profile.info()["pid"] == process.pid
        profile.run("service", "restart", contains="restarted")
        assert process.wait(timeout=5) == 0
        assert profile.info()["version"] != "synthetic-older-version"
    finally:
        profile.run("service", "stop")
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=10)

    profile.env["YCODING_CONFIG_CONTENT"] = json.dumps(
        {"model": "{file:" + str(profile.directory / "missing-model") + "}"})
    try:
        profile.run("service", "start", code=1, contains="startup failed")
        profile.run("service", "status", code=1, contains="startup failed")
        profile.run("service", "stop", contains="stopped")
        assert not profile.registration.exists()
    finally:
        profile.run("service", "stop")
    print("PASS older managed runtime reuse, explicit replacement and failed startup cleanup", flush=True)


def timeouts(cli, root):
    profile = Profile(cli, root / "timeouts")
    stops = []

    class Peer(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, code, value):
            body = json.dumps(value).encode()
            self.send_response(code)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            assert self.path == "/api/health"
            self.reply(self.server.health, {"healthy": True, "pid": os.getpid(), "version": "older",
                       "sourceEpoch": self.server.epoch,
                       "moq": {"port": 1, "certificateSha256": ["0" * 64]}})

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert self.path == "/api/service/stop" and body == {"instanceID": "timeout-fixture"}
            stops.append(body)
            if self.server.accept:
                self.server.on_stop()
            self.reply(200, {"accepted": self.server.accept})

    with ThreadingHTTPServer(("127.0.0.1", 0), Peer) as server, \
            Path(str(profile.registration) + ".lock").open("w") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        registration = {"id": "timeout-fixture", "pid": os.getpid(), "version": "older",
                        "url": f"http://127.0.0.1:{server.server_port}", "password": PASSWORD}
        profile.registration.write_text(json.dumps(registration))
        try:
            server.epoch = "foreign-epoch"
            server.health = 200
            profile.run("service", "stop", code=1, contains="does not match")
            assert not stops
            server.epoch = "timeout-fixture"
            server.health = 401
            profile.run("service", "restart", code=1, contains="authentication")
            assert not stops
            server.health = 503
            profile.run("service", "start", code=1, contains="timed out waiting for managed runtime readiness")
            assert not stops
            server.health = 500
            server.accept = False
            profile.run("service", "restart", code=1, contains="refused the stop request")
            assert len(stops) == 1 and profile.info() == registration
            server.accept = True
            replacement = {**registration, "id": "concurrent-owner"}
            server.on_stop = lambda: profile.registration.write_text(json.dumps(replacement))
            profile.run("service", "restart", code=1, contains="another runtime")
            assert len(stops) == 2 and profile.info() == replacement

            profile.registration.write_text(json.dumps(registration))
            server.on_stop = profile.registration.unlink
            profile.run("service", "restart", code=1, contains="shutdown timed out")
            assert len(stops) == 3 and not profile.registration.exists()
        finally:
            server.shutdown()
            thread.join()
    print("PASS authentication, readiness deadline and unconfirmed shutdown without replacement", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ycoding-lifecycle-") as tmp:
        root = Path(tmp).resolve()
        lifecycle(args.cli.resolve(), root)
        existing_versions(args.cli.resolve(), root)
        timeouts(args.cli.resolve(), root)
