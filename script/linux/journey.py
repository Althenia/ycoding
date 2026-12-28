import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote

from proof import ALPHAS, fixture_version
from provider import REPLY, Provider

MODE = sys.argv[1]
VERSION = os.environ["BUILD_VERSION"]
NEXT = fixture_version(VERSION)
INSTALLER = Path("/source/script/install.sh")
PROC = Path("/proc")
RELEASES = Path("/tmp/mirror/releases")
MIRROR = Path("/tmp/mirror/Althenia/ycoding/releases/download")
PACKAGES = Path("/packages")
RUNTIMES = {}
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


def facts(reply):
    data = reply.encode()
    return f"{len(data)} bytes of reply, sha256 {hashlib.sha256(data).hexdigest()[:16]}"


def shaped(value, pattern):
    return value if re.fullmatch(pattern, value) else "an unlisted value"


def run(*args, expect=0, cwd=WORK, env=ENV, stdin=None, timeout=180):
    result = subprocess.run([str(a) for a in args], cwd=cwd, env=env, input=stdin, capture_output=True, text=True, timeout=timeout)
    output = (result.stdout + result.stderr).strip()
    print(f"$ {' '.join(str(a) for a in args)}\nexit {result.returncode}, {facts(output)}", flush=True)
    if expect is not None:
        assert (result.returncode == 0) == (expect == 0), f"unexpected exit {result.returncode}"
    return output


def passed(name):
    print(f"PASS {MODE}: {name}", flush=True)


def install(script=INSTALLER, expect=0, **extra):
    return run("sh", expect=expect, env={**ENV, **extra}, stdin=script.read_text(), cwd=HOME, timeout=600)


def installed_versions(version):
    assert run(BIN / "ycoding", "--version") == f"ycoding-tui {version}", f"ycoding does not match {version}"
    assert run(BIN / "ycoding-runtime", "--version") == f"ycoding-runtime {version}", f"ycoding-runtime does not match {version}"
    passed(f"installed ycoding-tui {version} and ycoding-runtime {version}")


def mirror_stable(version):
    RELEASES.write_text(json.dumps([{"tag_name": f"v{version}", "draft": False, "prerelease": False}]) + "\n")


def install_from_mirror():
    if VERSION in ALPHAS:
        install(YCODING_VERSION=VERSION)
    else:
        install()
    installed_versions(VERSION)


def api(operation, session=None, body=None, request=None):
    args = ["ycoding", "api", operation]
    if session:
        args += ["--param", f"sessionID={session}"]
        args += ["--param", f"requestID={request}"] if request else []
    else:
        args += ["-H", f"x-ycoding-directory:{quote(str(WORK), safe='')}"]
    if body is not None:
        args += ["-d", json.dumps(body)]
    result = subprocess.run(args, cwd=WORK, env=ENV, capture_output=True, text=True, timeout=180)
    assert result.returncode == 0, f"api {operation} exit {result.returncode}, {facts(result.stderr or result.stdout)}"
    value = json.loads(result.stdout) if result.stdout.strip() else {}
    return value.get("data", value) if isinstance(value, dict) else value


def turn(prompt):
    session = api("session.create", body={"title": "linux journey"})["id"]
    api("session.prompt", session, {"text": prompt})
    deadline = time.monotonic() + 180
    quiet = 0
    while quiet < 3:
        assert time.monotonic() < deadline, f"a Session is still active: {facts(json.dumps(api('session.messages', session)))}"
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


def refused_escalation(command):
    session = api("session.create", body={"title": "linux journey"})["id"]
    api("session.prompt", session, {"text": calls(["shell", {"command": command}])})
    deadline = time.monotonic() + 180
    while not (waiting := api("session.permission.list", session)):
        assert time.monotonic() < deadline, f"a Session asked nothing: {facts(json.dumps(api('session.messages', session)))}"
        time.sleep(1)
    asked = json.dumps(waiting[0])
    api("session.permission.reply", session, {"reply": "reject"}, waiting[0]["id"])
    return asked


def sandbox():
    outside = HOME / "outside.txt"
    inside = WORK / "inside.txt"
    command = f"echo ran > {inside}; echo escaped > {outside}; true"
    output = refused_escalation(command) if MODE == "absent" else shell(command)
    if MODE != "full":
        assert not inside.exists() and not outside.exists(), "a command ran without a working bubblewrap"
        expected = "requires bubblewrap (bwrap)" if MODE == "absent" else "bwrap"
        assert expected in output, f"the message does not name {expected}: {facts(output)}"
        return passed("the sandboxed command does not run and the message names bubblewrap")
    if "Can't open source /: Function not implemented" in output:
        assert not inside.exists() and not outside.exists()
        print(f"UNPROVEN {MODE}: this bubblewrap cannot run under Rosetta emulation; the command did not run", flush=True)
        return
    assert inside.read_text() == "ran\n", f"the command did not write inside the workspace: {facts(output)}"
    assert not outside.exists(), "the sandbox let a command write outside the workspace"
    passed("a command runs inside bubblewrap and cannot write outside the workspace")


def installed():
    return {name: hashlib.sha256((BIN / name).read_bytes()).hexdigest() for name in ["ycoding", "ycoding-runtime", "ycoding-chrome-host"]}


def digest_of(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def released(version, archive):
    with tarfile.open(archive) as packed:
        RUNTIMES[version] = hashlib.sha256(packed.extractfile("ycoding-runtime").read()).hexdigest()


def process_start(pid):
    return (PROC / str(pid) / "stat").read_text().rsplit(")", 1)[1].split()[19]


def mapped_runtime(pid):
    runtime = BIN / "ycoding-runtime"
    rows = [line.split(maxsplit=5) for line in (PROC / str(pid) / "maps").read_text().splitlines()]
    found = {(fields[4], fields[5]) for fields in rows if len(fields) == 6 and "x" in fields[1] and Path(fields[5].removesuffix(" (deleted)")).name == "ycoding-runtime"}
    assert found, f"PID {pid} is not the installed runtime: it maps no ycoding-runtime"
    assert len(found) == 1, f"PID {pid} is not the installed runtime: it maps {len(found)} ycoding-runtime files"
    [(inode, path)] = found
    assert (inode, path) == (str(runtime.stat().st_ino), str(runtime)), f"PID {pid} is not the installed runtime: the file it maps was deleted or replaced"


def running():
    said = run("ycoding", "service", "status")
    found = re.search(r"Managed runtime already running at \S+ \(PID (\d+)\)", said)
    assert found, f"the service is not running: {facts(said)}"
    pid = int(found[1])
    runtime = BIN / "ycoding-runtime"
    started, inode = process_start(pid), runtime.stat().st_ino
    mapped_runtime(pid)
    translated = os.path.islink(PROC / str(pid) / "exe") and os.readlink(PROC / str(pid) / "exe").endswith("rosetta")
    digest = digest_of(runtime)
    assert translated or digest_of(PROC / str(pid) / "exe") == digest, f"the file PID {pid} runs is not the installed runtime"
    version = run(runtime, "--version")
    assert RUNTIMES.get(version.removeprefix("ycoding-runtime ")) == digest, f"PID {pid}: the installed file reports {shaped(version, r'ycoding-runtime [0-9]+[.][0-9]+[.][0-9]+')} and is not the released runtime of that version"
    mapped_runtime(pid)
    assert (process_start(pid), runtime.stat().st_ino, digest_of(runtime)) == (started, inode, digest), f"PID {pid} or the installed runtime changed while it was checked"
    return pid


def through(prompt):
    before = running()
    result = turn(prompt)
    after = running()
    assert after == before, f"the service PID changed from {before} to {after} across a call"
    return result


def ended(pid):
    deadline = time.monotonic() + 10
    while (PROC / str(pid) / "exe").exists():
        assert time.monotonic() < deadline, f"the old service process {pid} is still running"
        time.sleep(0.2)


def replaced(old):
    new = running()
    assert new != old, f"the service PID did not change from {old}"
    ended(old)
    return new


def public():
    release = f"https://github.com/Althenia/ycoding/releases/download/v{VERSION}"
    checksums = f"ycoding-{VERSION}-checksums.txt"
    archive = f"ycoding-{VERSION}-linux-x64.tar.gz"
    for name in [checksums, archive]:
        run("curl", "--proto", "=https", "--proto-redir", "=https", "-fsSL", "-o", HOME / name, f"{release}/{name}", cwd=HOME, timeout=600)
    built = os.environ["BUILT_SHA256"]
    digest = hashlib.sha256((HOME / archive).read_bytes()).hexdigest()
    listed = [fields[0] for line in (HOME / checksums).read_text().splitlines() if (fields := line.split())[1:] == [archive]]
    assert listed == [digest], f"the published checksums list {len(listed)} other or unlisted digests for {archive}, the published archive is {digest}"
    assert digest == built, f"the published archive is {digest}, the built one is {built}"
    released(VERSION, HOME / archive)
    passed("the published archive matches the published checksums and the built set")

    installer = HOME / "install.sh"
    run("curl", "--proto", "=https", "--proto-redir", "=https", "-fsSL", "-o", installer, f"https://raw.githubusercontent.com/Althenia/ycoding/v{VERSION}/script/install.sh", cwd=HOME)
    served = hashlib.sha256(installer.read_bytes()).hexdigest()
    assert served == os.environ["INSTALLER_SHA256"], f"the installer at the release tag is {served}, the frozen one is {os.environ['INSTALLER_SHA256']}"
    passed("the installer at the release tag is the frozen one")

    install(installer, YCODING_VERSION=VERSION, YCODING_EXPECTED_CLI_SHA256=built)
    installed_versions(VERSION)
    passed("pinned install from GitHub and both versions")

    run("ycoding", "service", "start")
    through("Say hello.")
    passed("service start and one turn against the local test provider")

    before, kept = installed(), running()
    run("ycoding", "update", "--version", VERSION, timeout=600)
    assert installed() == before, "a pinned update to the installed version changed a program"
    assert running() == kept, f"the service PID changed from {kept} on an update that changed nothing"
    through("Say hello again.")
    passed("a pinned update to the installed version changes no program and the service still completes a turn")
    print("UNPROVEN public: this update proves only the no-change path, not a version change; the local mirror journey tests a version change", flush=True)
    run("ycoding", "service", "stop")


def forward(port):
    listener = socket.create_server(("127.0.0.1", port))

    def pump(source, target):
        while data := source.recv(65536):
            target.sendall(data)
        target.shutdown(socket.SHUT_WR)

    def accept():
        while True:
            client = listener.accept()[0]
            host = socket.create_connection(("host.containers.internal", port))
            for pair in [(client, host), (host, client)]:
                threading.Thread(target=pump, args=pair, daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()


def browser():
    port = int(os.environ["RELAY_PORT"])
    origin = f"http://127.0.0.1:{port}"
    forward(port)
    install_from_mirror()
    run("ycoding", "service", "start")
    session = turn("Say hello.")[0]
    enrolled = run("ycoding", "remote", "enroll", os.environ["ENROLLMENT_ID"], "--relay", origin, stdin=os.environ["ENROLLMENT_CODE"] + "\n")
    device = (re.findall(r"\(([A-Za-z0-9_-]{1,64})\)", enrolled) or [""])[0]
    assert device and re.fullmatch(r"[A-Za-z0-9_-]{1,64}", session), f"the enrollment or the Session gave no listed ID: {facts(enrolled)}"
    run("ycoding", "remote", "connect")
    print(f"BROWSER {session} {device}", flush=True)
    sys.stdin.read()
    run("ycoding", "service", "stop")


def main():
    if MODE in ("full", "absent", "restricted") and os.environ.get("NEXT_VERSION") != NEXT:
        sys.exit(f"Expected local update fixture {NEXT}")
    WORK.mkdir()
    run("git", "init", "-q")
    (CHROME / "Default").mkdir(parents=True)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    config = HOME / ".ycoding" / "config"
    config.mkdir(parents=True)
    (config / "ycoding.json").write_text(json.dumps({
        "model": "fixture/scripted",
        "permissions": [
            {"action": "*", "resource": "*", "effect": "allow"},
            {"action": "sandbox_escalation", "resource": "*", "effect": "ask" if MODE == "absent" else "deny"},
        ],
        "providers": {"fixture": {
            "name": "Scripted",
            "package": "@ai-sdk/openai-compatible",
            "settings": {"baseURL": f"http://127.0.0.1:{provider.server_port}/v1", "apiKey": "fixture"},
            "models": {"scripted": {"name": "Scripted", "api": "chat", "capabilities": {"tools": True, "input": ["text"], "output": ["text"]}, "limit": {"context": 200000, "output": 8000}}},
        }},
    }))

    if MODE == "public":
        return public()
    mirror_stable("0.4.2" if VERSION in ALPHAS else VERSION)
    if MODE == "browser":
        return browser()

    for version in [VERSION, NEXT]:
        released(version, MIRROR / f"v{version}" / f"ycoding-{version}-linux-x64.tar.gz")
    refused = install(expect=1, YCODING_VERSION="0.4.6")
    assert "Linux x64 releases start at 0.4.3-alpha.2" in refused
    assert not (BIN / "ycoding").exists()
    passed("an older version is refused and the first Linux version is named")

    install_from_mirror()
    assert os.access(BIN / "ycoding-chrome-host", os.X_OK)
    assert json.loads(HOST_MANIFEST.read_text())["path"] == str(BIN / "ycoding-chrome-host")
    assert list((HOME / ".ycoding").rglob("manifest.json")), "no Chrome extension was installed"
    passed("install, versions, Chrome host registration and extension")

    run("ycoding", "service", "start")
    started = running()
    run("ycoding", "service", "restart")
    restarted = replaced(started)
    run("ycoding", "service", "stop")
    ended(restarted)
    run("ycoding", "service", "start")
    replaced(restarted)
    passed("service start, status, restart, stop, start")

    first, before = through("Say hello.")
    passed("one full turn against the local test provider")

    sandbox()

    target = WORK / "undo-target.txt"
    session, messages = turn(calls(["write", {"path": str(target), "content": "to be undone\n"}]))
    assert target.read_text() == "to be undone\n", f"the write did not happen: {facts(json.dumps(messages))}"
    api("session.revert.stage", session, {"messageID": user_message(messages)})
    assert not target.exists(), "Undo left the written file"
    passed("Undo restores the files")

    print(f"FIXTURE: {NEXT} is a local build of the same source, used only to test update and going back. It is never released.", flush=True)
    old = running()
    if VERSION in ALPHAS:
        run("ycoding", "update", "--version", NEXT, timeout=600)
    else:
        mirror_stable(NEXT)
        run("ycoding", "update", timeout=600)
    installed_versions(NEXT)
    updated = replaced(old)
    through("Say hello again.")
    passed(f"update to the local fixture {NEXT} replaces both programs and the service works afterwards")

    run("ycoding", "update", "--version", VERSION, timeout=600)
    installed_versions(VERSION)
    replaced(updated)
    assert first in json.dumps(api("session.list")), "the earlier Session is gone after going back"
    assert api("session.messages", first) == before, "the earlier Session's messages changed after going back"
    through("Say hello once more.")
    passed(f"going back from the local fixture {NEXT} keeps the Session and the service completes a turn")

    run("ycoding", "service", "stop")
    shutil.rmtree(BIN)
    HOST_MANIFEST.unlink()
    time.sleep(2)
    assert run("pgrep", "-u", f"tester-{MODE}", "-x", "ycoding-runtime", expect=1) == ""
    assert (HOME / ".ycoding" / "config" / "ycoding.json").exists()
    passed("removal leaves no process and keeps configuration")


def entry():
    try:
        main()
    except AssertionError as error:
        print(f"FAIL {MODE}: {error}", flush=True)
        sys.exit(1)
    except Exception as error:
        frame = error.__traceback__
        while frame.tb_next:
            frame = frame.tb_next
        print(f"FAIL {MODE}: unexpected {type(error).__name__} in {Path(frame.tb_frame.f_code.co_filename).name} line {frame.tb_lineno}", flush=True)
        sys.exit(1)


if __name__ == "__main__":
    entry()
