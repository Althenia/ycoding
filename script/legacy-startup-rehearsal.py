"""Run a prior packaged frontend and upgrade its disposable native store."""

import base64
from contextlib import contextmanager
import hashlib
import json
import os
from queue import Queue
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory, TemporaryFile
from threading import Thread
from urllib.parse import quote
from urllib.request import urlopen
from zipfile import ZipFile


RELEASES = "https://github.com/Althenia/ycoding/releases/download/"
PACKAGES = {
    "darwin": (
        "v0.14.0/ycoding-0.14.0-darwin-arm64.tar.gz",
        "4c5ec218d582308d46b11d64aba47f5933d1100288f9ab4f4606d9d649a3eaf3",
    ),
    "win32": (
        "v0.13.0/prior-45334366522-1-ycoding-0.13.0-windows-x64.zip",
        "fb6acc323fbc9982787ca364cde909b83651195933581e0e1db984f37da64c1a",
    ),
}
SESSION_ID = "ses_packaged_upgrade_fixture"
TITLE = "Packaged upgrade fixture"


def package(root):
    asset, checksum = PACKAGES[sys.platform]
    archive = root / Path(asset).name
    with urlopen(RELEASES + asset, timeout=120) as response, archive.open("wb") as output:
        shutil.copyfileobj(response, output)
    with archive.open("rb") as data:
        assert hashlib.file_digest(data, "sha256").hexdigest() == checksum
    destination = root / "package"
    if sys.platform == "darwin":
        with tarfile.open(archive) as contents:
            contents.extractall(destination, filter="data")
    else:
        with ZipFile(archive) as contents:
            contents.extractall(destination)
    executable = "ycoding.exe" if sys.platform == "win32" else "ycoding-runtime"
    [frontend] = [path for path in destination.rglob(executable) if path.is_file()]
    print(f"Verified prior package {Path(asset).name}", flush=True)
    return frontend


def api(frontend, environment, directory, *args, transport=("--standalone",)):
    command = [*frontend, "api", *args, *transport]
    result = subprocess.run(
        command, cwd=directory, env=environment, capture_output=True, text=True, timeout=120
    )
    if result.returncode:
        raise RuntimeError(f"{args[0]} failed ({result.returncode}): {result.stderr.strip()}")
    return json.loads(result.stdout)


@contextmanager
def candidate(runtime, environment, project, root):
    authorization = base64.b64encode(f"ycoding:{environment['YCODING_PASSWORD']}".encode()).decode()
    with TemporaryFile() as diagnostics:
        with subprocess.Popen(
            [str(runtime), "serve", "--stdio", "--port", "0"],
            cwd=project,
            env=environment,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=diagnostics,
        ) as child:
            lines = Queue()
            Thread(target=lambda: lines.put(child.stdout.readline()), daemon=True).start()
            try:
                line = lines.get(timeout=120)
                if not line:
                    child.wait(timeout=30)
                    diagnostics.seek(0)
                    error = diagnostics.read(8192).decode(errors="replace").replace(str(root), "<fixture>")
                    raise RuntimeError(f"Candidate exited before readiness ({child.returncode}): {error.strip()}")
                ready = json.loads(line)
                yield ("--server", ready["url"], "-H", f"Authorization:Basic {authorization}")
            finally:
                child.stdin.close()
                try:
                    child.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                    raise


def rehearse(root):
    repo = Path(__file__).resolve().parent.parent
    frontend = package(root)
    project = root / "project"
    home = root / "home"
    project.mkdir()
    home.mkdir()
    config = root / "config" / "ycoding"
    data = root / "data"
    database = data / "ycoding" / "core.redb"
    environment = {key: value for key, value in os.environ.items() if not key.startswith("YCODING_")}
    environment.update(
        HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(root / "config"),
        XDG_DATA_HOME=str(data), XDG_CACHE_HOME=str(root / "cache"), XDG_STATE_HOME=str(root / "state"),
        YCODING_CONFIG_DIR=str(config), YCODING_DB=str(database), YCODING_CHANNEL="latest",
        YCODING_DISABLE_MODELS_FETCH="true", YCODING_CONFIG_PROJECT_DISABLE="true",
    )
    location = ("-H", f"x-ycoding-directory:{quote(str(project), safe='')}")
    current = ["bun", str(repo / "packages" / "cli" / "src" / "tui.ts")]
    seed_session = sys.platform == "darwin"
    if seed_session:
        environment["YCODING_RUNTIME_EXECUTABLE"] = str(frontend)
        old = api(current, environment, project, "session.create", *location, "-d",
                  json.dumps({"id": SESSION_ID, "title": TITLE}))
        assert old["data"]["id"] == SESSION_ID
    else:
        # This archived client cannot complete the old named Session request.
        health = api([str(frontend)], environment, project, "get", "/health")
        assert health["healthy"] is True
        print("Archived Windows native service started; checking its real store without a seeded Session.", flush=True)
    assert database.is_file() and database.stat().st_size > 0
    prompts = config / "prompts"
    assert not (prompts / "project.md").exists(), "The prior package already provides canonical prompts"
    prompts.mkdir(parents=True, exist_ok=True)
    settings = config / "ycoding.jsonc"
    settings.write_bytes(b'{\n  // packaged upgrade fixture\n  "default_agent": "god"\n}\n')
    custom = prompts / "main.md"
    custom.write_bytes(b"Packaged upgrade custom prompt.\n")
    log = database.parent / "log"
    log.mkdir(exist_ok=True)
    sentinel = log / "legacy-log-fixture.log"
    sentinel.write_bytes(b"Existing diagnostics fixture.\n")
    if sys.platform == "darwin":
        log.chmod(0o755)
        old_logs = {path.name: path.read_bytes() for path in log.iterdir() if path.is_file()}
    original = (settings.read_bytes(), custom.read_bytes(), sentinel.read_bytes())

    target_dir = Path(environment.get("CARGO_TARGET_DIR", repo / "rust" / "target"))
    native = target_dir / "debug" / ("ycoding-runtime.exe" if sys.platform == "win32" else "ycoding-runtime")
    assert native.is_file(), f"Candidate runtime is missing at {native}"
    environment["YCODING_PASSWORD"] = "synthetic-rehearsal-password"
    client_environment = dict(environment, XDG_DATA_HOME=str(root / "candidate-client"))
    preserved_backups = None
    for _ in range(2):
        with candidate(native.resolve(), environment, project, root) as transport:
            if seed_session:
                restored = api(current, client_environment, project, "session.get", "--param",
                               f"sessionID={SESSION_ID}", transport=transport)
                assert restored["data"]["title"] == TITLE
            else:
                listed = api(current, client_environment, project, "session.list", "--param",
                             "limit=1", transport=transport)
                assert listed["data"] == []
            api(current, client_environment, project, "agent.list", *location, transport=transport)
        assert (prompts / "project.md").is_file() and (prompts / "base.md").is_file()
        assert (config / "agents" / "god.md").is_file()
        assert (settings.read_bytes(), custom.read_bytes(), sentinel.read_bytes()) == original
        if sys.platform == "darwin":
            assert log.stat().st_mode & 0o7777 == 0o755
            assert {path.name: path.read_bytes() for path in log.iterdir() if path.is_file()} == old_logs
        else:
            backups = {}
            for path in database.parent.glob(f"{database.name}.pre-upgrade*-backup"):
                with path.open("rb") as file:
                    backups[path.name] = hashlib.file_digest(file, "sha256").hexdigest()
            assert backups, "The archived Windows store is missing its pre-upgrade backup"
            if preserved_backups is not None:
                assert backups == preserved_backups, "The second startup changed the pre-upgrade backup"
            preserved_backups = backups
    store_evidence = "Existing Session" if seed_session else "Existing empty native store"
    print(f"{store_evidence} survived two candidate starts; canonical prompts, customizations and log preservation verified.")


if __name__ == "__main__":
    with TemporaryDirectory(prefix="ycoding-packaged-upgrade-") as temporary:
        rehearse(Path(temporary).resolve())
