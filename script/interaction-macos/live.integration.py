import base64
import json
import os
import plistlib
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path


def wait(condition, what, seconds=8):
    deadline = time.monotonic() + seconds
    while not (value := condition()):
        if time.monotonic() > deadline:
            raise TimeoutError(what)
        time.sleep(0.02)
    return value


def front():
    return subprocess.run(["lsappinfo", "front"], capture_output=True, text=True, check=True).stdout.strip()


class Helper:
    def __init__(self, application, root):
        endpoint = root / f"{uuid.uuid4().hex[:8]}.sock"
        self.generation = str(uuid.uuid4())
        self.number = 0
        self.notices = []
        self.replies = {}
        with socket.socket(socket.AF_UNIX) as listener:
            listener.settimeout(10)
            listener.bind(str(endpoint))
            listener.listen(1)
            subprocess.run(["open", "-n", "-g", "-j", "-a", application, "--args", "--interaction", endpoint, str(os.getpid())], check=True)
            self.connection, _ = listener.accept()
        self.connection.settimeout(10)
        self.stream = self.connection.makefile("rb")

    def send(self, operation, **fields):
        self.number += 1
        message = dict(id=self.number, generation=self.generation, operation=operation, **fields)
        self.connection.sendall(json.dumps(message).encode() + b"\n")
        return self.number

    yielded = False

    def read(self):
        line = self.stream.readline(1_048_576)
        if not line:
            raise EOFError("helper closed")
        message = json.loads(line)
        if message.get("reason") == "user_takeover" or message.get("state") == "stopped":
            Helper.yielded = True
        assert message["generation"].lower() == self.generation
        return message

    def reply(self, number):
        while number not in self.replies:
            message = self.read()
            if "id" in message:
                self.replies[message["id"]] = message
            else:
                self.notices.append(message)
        return self.replies.pop(number)

    def call(self, operation, **fields):
        return self.reply(self.send(operation, **fields))

    def notice(self, state, seconds=1):
        self.connection.settimeout(seconds)
        try:
            while not any(n["state"] == state for n in self.notices):
                self.notices.append(self.read())
        finally:
            self.connection.settimeout(10)
        return next(n for n in self.notices if n["state"] == state)

    def close(self):
        self.stream.close()
        self.connection.close()


def bind(application, root, pid, control):
    helper = Helper(application, root)
    hello = helper.call("hello", version=3, maxVersion=4, ownerPID=os.getpid())
    assert hello["state"] == "ok" and hello["version"] == 4, hello
    inventory = helper.call("inventory")
    assert inventory["state"] == "ok", inventory
    target = next(item["target"] for item in inventory["targets"] if item["target"]["pid"] == pid)
    attach = helper.call("attach", target=target, control=control)
    assert attach["state"] == "ok", attach
    return helper, target, attach["lease"]


def block_cycle(application, root, pid):
    helper, target, lease = bind(application, root, pid, "attended")
    try:
        observed = helper.call("observe", target=target, lease=lease)
        assert observed["state"] == "ok", observed
        stopped_at = time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)
        helper.send("block", lease=lease, stoppedAt=stopped_at)
        blocked = helper.notice("blocked")
        assert blocked["lease"].lower() == lease.lower() and blocked["stoppedAt"] == stopped_at, blocked
        latency = blocked["blockedAt"] - stopped_at
        assert 0 <= latency < 50_000_000, blocked
        refused = helper.call("observe", target=target, lease=lease)
        assert refused["state"] == "refused" and refused["code"] == "stopped", refused
        return latency / 1e6
    finally:
        helper.close()


def uptime_ns():
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


def stream_cycle(application, root, pid):
    helper, target, lease = bind(application, root, pid, "attended")
    try:
        started_at = uptime_ns()
        started = helper.call("stream", lease=lease, scope="window", fps=10, visual="planner")
        assert started["state"] == "ok", started
        frames, after, deadline = [], None, time.monotonic() + 2.5
        while time.monotonic() < deadline:
            reply = helper.call("frame", lease=lease, **({} if after is None else {"after": after}))
            assert reply["state"] == "ok", reply
            if frame := reply.get("frame"):
                assert base64.b64decode(frame["jpeg"])[:2] == b"\xff\xd8" and frame["width"] > 0 and frame["height"] > 0, frame.keys()
                frames.append(frame)
                after = frame["sequence"]
            time.sleep(0.03)
        assert len(frames) >= 10, len(frames)
        captured = [frame["capturedAt"] for frame in frames]
        assert all(b > a for a, b in zip(captured, captured[1:])) and captured[-1] <= uptime_ns(), captured
        wall = time.time() * 1000 - (uptime_ns() - captured[-1]) / 1e6
        assert abs(frames[-1]["capturedAtMs"] - wall) < 50, (frames[-1]["capturedAtMs"], wall)
        gaps = [(b - a) / 1e6 for a, b in zip(captured, captured[1:])]
        rate = (frames[-1]["sequence"] - frames[0]["sequence"]) / ((captured[-1] - captured[0]) / 1e9)
        assert 7.5 <= rate <= 12.5, (rate, gaps)
        observed = helper.call("observe", target=target, lease=lease)
        slider = next(c for c in observed["observation"]["controls"] if c["label"] == "Parallel jobs")
        recognizing = helper.send("recognize", target=target, lease=lease, revision=observed["observation"]["revision"])
        sent = time.monotonic()
        during = helper.reply(helper.send("frame", lease=lease))
        frame_ms = (time.monotonic() - sent) * 1000
        assert during["state"] == "ok" and recognizing not in helper.replies, (during.get("state"), frame_ms)
        helper.reply(recognizing)
        frame_reply = helper.call("frame", lease=lease)
        picture = frame_reply["frame"]
        drag = dict(target=target, lease=lease, revision=observed["observation"]["revision"], action="drag",
                    controlID=slider["id"], positionPercent=60)

        def proposal(**fields):
            authorized = helper.call("authorize", **drag)
            assert authorized["state"] == "ok", authorized
            return helper.call("perform", **drag, authorization=authorized["authorization"], intent=1, **fields)

        events = Path(os.environ["LIVE_CONTROL_EVENTS_FILE"])
        before = events.read_text()
        assert picture["capturedAt"] >= frame_reply["pictureRequiredAfter"] > started_at, (frame_reply, started_at)
        old = proposal(capturedAt=started_at - 1)
        assert old["state"] == "refused" and old["code"] == "staleInputContext", old
        missing = proposal()
        assert missing["state"] == "refused" and missing["code"] == "staleInputContext", missing
        assert events.read_text() == before, "a refused proposal changed the app"
        return dict(frames=len(frames), fps=round(len(frames) / 2.5, 1), min_gap_ms=round(min(gaps), 1),
                    frame_during_recognize_ms=round(frame_ms, 1))
    finally:
        helper.close()


def shortcut_cycle(application, root):
    helper = Helper(application, root)
    try:
        assert helper.call("hello", version=3, maxVersion=4, ownerPID=os.getpid())["state"] == "ok"
        subprocess.run(["osascript", "-l", "JavaScript", "-e",
                        "ObjC.import('Foundation'); $.NSDistributedNotificationCenter.defaultCenter"
                        ".postNotificationNameObjectUserInfoDeliverImmediately('app.ycoding.interaction.shortcut.test-approval', $(), $(), true)"],
                       check=True, capture_output=True)
        assert helper.notice("shortcut", seconds=3)["state"] == "shortcut"
    finally:
        helper.close()
    agent = subprocess.Popen([str(Path(application) / "Contents/MacOS/ycoding-interaction"), "--shortcut-agent"],
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        time.sleep(1)
        assert agent.poll() is None, agent.communicate()
    finally:
        agent.terminate()
        agent.wait(5)
    plist = plistlib.loads((Path(application) / "Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist").read_bytes())
    assert plist["RunAtLoad"] is True and plist["ProgramArguments"] == ["ycoding-interaction", "--shortcut-agent"], plist


class UserTookOver(Exception):
    pass


def attempt(cycle, *arguments):
    yielded = []
    for _ in range(3):
        try:
            return cycle(*arguments), yielded
        except (AssertionError, KeyError) as failure:
            if not Helper.yielded:
                raise
            yielded.append(f"{type(failure).__name__}: {failure}"[:200])
        finally:
            Helper.yielded = False
    raise UserTookOver(yielded)


def exercise(application, apps, cycles):
    with tempfile.TemporaryDirectory(prefix="ycoding-live-") as directory:
        root = Path(directory)
        events = root / "events"
        events.write_text("")
        before = front()
        subprocess.run(["open", "-n", "-g", "-j", "-a", apps / "BuildSettings.app", "--env", f"LIVE_CONTROL_EVENTS={events}"], check=True)
        os.environ["LIVE_CONTROL_EVENTS_FILE"] = str(events)
        ready = wait(lambda: next((line for line in events.read_text().splitlines() if line.startswith("ready ")), None), "fixture ready")
        pid = int(ready.split()[1])
        try:
            runs = [attempt(block_cycle, application, root, pid) for _ in range(cycles)]
            latencies = [latency for latency, _ in runs]
            stream, yielded = attempt(stream_cycle, application, root, pid)
            print(json.dumps(dict(stream=stream, retried_after_user_takeover=[y for _, y in runs if y] + ([yielded] if yielded else []))))
            shortcut_cycle(application, root)
        finally:
            os.kill(pid, signal.SIGTERM)
        assert front() == before, "frontmost app changed"
        quantiles = statistics.quantiles(latencies, n=20) if len(latencies) > 1 else latencies * 19
        print(json.dumps(dict(cycles=cycles, p50_ms=round(statistics.median(latencies), 3),
                              p95_ms=round(quantiles[18], 3), max_ms=round(max(latencies), 3))))


if __name__ == "__main__":
    if os.environ.get("YCODING_TEST_ISOLATED_MACOS") != "1":
        raise SystemExit("Native integration requires an isolated Mac test session")
    if sys.platform != "darwin" or len(sys.argv) not in (3, 4):
        raise SystemExit("usage: live.integration.py <test-approval YCoding Interaction.app> <live-control-testapp dir> [cycles]")
    exercise(sys.argv[1], Path(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) == 4 else 20)
