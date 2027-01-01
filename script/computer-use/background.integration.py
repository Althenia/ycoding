import base64
import json
import os
from pathlib import Path
import plistlib
import socket
import struct
import subprocess
import sys
import tempfile
import time
import uuid


here = Path(__file__).resolve().parent
bundle = f"local.synthetic.covered-window-{os.getpid()}"


def wait_for(condition, events):
    deadline = time.monotonic() + 8
    while not condition():
        if time.monotonic() > deadline:
            raise TimeoutError("fixture or helper did not reach expected state: " + events.read_text())
        time.sleep(0.02)


def interaction_inventory(root, helper, target):
    endpoint = root / "interaction.sock"
    generation = str(uuid.uuid4())
    with socket.socket(socket.AF_UNIX) as listener:
        listener.settimeout(10)
        listener.bind(str(endpoint))
        listener.listen(1)
        subprocess.run(["open", "-n", "-g", "-j", "-a", helper, "--args", "--interaction", endpoint, str(os.getpid())], check=True)
        connection, _ = listener.accept()
        with connection, connection.makefile("rb") as stream:
            connection.settimeout(10)

            def call(number, operation, **fields):
                message = dict(id=number, generation=generation, operation=operation, **fields)
                connection.sendall(json.dumps(message).encode() + b"\n")
                reply = json.loads(stream.readline(1_048_576))
                assert reply["id"] == number and reply["generation"].lower() == generation
                return reply

            hello = call(1, "hello", version=3, ownerPID=os.getpid())
            assert hello["state"] == "ok" and hello["sessionGrants"] is False
            inventory = call(2, "inventory", bundleID=target["bundleID"])
            assert inventory["state"] == "ok", (inventory["state"], inventory.get("code"), (root / "events").read_text())
            assert all(item["target"]["bundleID"] == target["bundleID"] for item in inventory["targets"])
            matches = [item["target"] for item in inventory["targets"] if all(
                item["target"][key] == target[key] for key in ("bundleID", "pid", "windowID"))]
            assert len(matches) == 1 and matches[0]["started"]
            denied = call(3, "observe", target=matches[0], lease=str(uuid.uuid4()))
            assert denied["state"] == "refused" and denied["code"] == "stopped" and "observation" not in denied
            refused = call(4, "attach", target=matches[0], sessionGrants=True)
            assert refused["state"] == "refused" and refused["code"] == "notAuthorized" and "lease" not in refused


def exercise(root, helper):
    fixture = root / "CoveredWindow.app"
    contents = fixture / "Contents"
    binary = contents / "MacOS" / "probe"
    binary.parent.mkdir(parents=True)
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": bundle, "CFBundleExecutable": "probe", "CFBundlePackageType": "APPL", "LSUIElement": True,
    }))
    subprocess.run(["swiftc", here / "CoveredWindow.swift", "-o", binary], check=True)
    events = root / "events"
    events.touch()
    subprocess.run(["open", "-n", "-g", "-j", "-a", fixture], check=True)
    wait_for(lambda: "ready " in events.read_text(), events)
    ready, pid, window = events.read_text().splitlines()[0].split()
    assert ready == "ready"
    target = dict(platform="macos", application="desktop", bundleID=bundle, pid=int(pid), windowID=int(window))
    interaction_inventory(root, helper, target)
    launch = root / "launch.json"
    launch.write_text(json.dumps(dict(action="service", ownerPID=os.getpid(), controlDirectory=str(root))))
    subprocess.run(["open", "-n", "-g", "-j", "-a", helper, "--args", "--computer-control", launch], check=True)
    endpoint = root / "computer-use.sock"
    wait_for(endpoint.is_socket, events)
    with socket.socket(socket.AF_UNIX) as client, client.makefile("rb") as stream:
        client.settimeout(10)
        client.connect(str(endpoint))
        revision = None

        def call(action, expected_error=None, **args):
            nonlocal revision
            request = dict(action="desktop." + action, owner=dict(sessionID="probe", callID=action),
                           target=target, expectedRevision=revision, **args)
            params = dict(request=request, deadlineUnixMilliseconds=time.time() * 1000 + 10000)
            data = json.dumps(dict(jsonrpc="2.0", id=1, method="request", params=params)).encode()
            client.sendall(struct.pack("<I", len(data)) + data)
            length, = struct.unpack("<I", stream.read(4))
            reply = json.loads(stream.read(length))["result"]
            assert reply.get("code") == expected_error, (action, reply.get("code"), reply.get("message"), events.read_text())
            if not expected_error:
                revision = reply["revision"]
            return reply

        call("inspect")
        for action in ("capture", "observe"):
            snapshot = call(action)
            assert base64.b64decode(snapshot["image"]).startswith(b"\xff\xd8")
        button = next(e for e in snapshot["elements"] if e["role"] == "AXButton" and e["label"] == "Probe")
        field = next(e for e in snapshot["elements"] if e["role"] == "AXTextField")

        def center(element):
            x, y, width, height = element["frame"]
            return dict(x=round(x + width / 2), y=round(y + height / 2))

        call("click", element=button["path"])
        call("scroll", deltaX=0, deltaY=5, **center(button))
        assert events.read_text().splitlines()[1:] == ["click", "scroll"], events.read_text()
        call("type", "background_unavailable", text="wrong")
        call("key", "background_unavailable", key="tab")
        call("click", **center(button))
        call("click", **center(field))
        call("type", text="z")
        wait_for(lambda: "typed" in events.read_text(), events)
        settled = call("observe")
        assert any(e["role"] == "AXTextField" and e.get("value") == "z" for e in settled["elements"])
        history = events.read_text().splitlines()[1:]
        assert history == ["click", "scroll", "down", "click", "down", "typed"], history


if __name__ == "__main__":
    if os.environ.get("YCODING_TEST_ISOLATED_MACOS") != "1":
        raise SystemExit("Native integration requires an isolated Mac test session")
    app = Path(sys.argv[1]).resolve(strict=True)
    subprocess.run(["sh", here.parent / "macos-signing.sh", "verify", "interaction", app], check=True)
    with tempfile.TemporaryDirectory(prefix="cu-") as directory:
        exercise(Path(directory), app)
