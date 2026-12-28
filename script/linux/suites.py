import functools
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import tomllib
from pathlib import Path

import owned

PACKAGES = ["ycoding-store", "ycoding-core", "ycoding-runtime", "ycoding-tui"]
SYSTEMS = ["ubuntu-24.04", "debian-13"]
WEB_READERS = ["runtime-combined_pressure", "runtime-connector_relay"]
PASSING_CLASSES = ["test assumption", "environment"]
CLASSES = [*PASSING_CLASSES, "product fault"]
SIZE = 48
KEPT = ["PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "TMPDIR", "CI", "CCA_NOISE_REFERENCE_BIN"]
RUNNING = re.compile(r"^running (\d+) tests?$", re.M)
SUMMARY = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out.*$", re.M)
RECORD = re.compile(r"(?P<name>.+)\.(?P<attempt>[1-9][0-9]*)\.json")
LINKER = '#!/bin/sh\nexec "$(rustc --print sysroot)/lib/rustlib/aarch64-unknown-linux-gnu/bin/gcc-ld/ld.lld" "$@" --strip-all\n'


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def inventory(metadata, source):
    found = {}
    for package in metadata["packages"]:
        if package["name"] not in PACKAGES:
            continue
        folder = Path(package["manifest_path"]).parent.name
        manifest = tomllib.loads((source / "apps" / folder / "Cargo.toml").read_text())
        plain = {item["name"] for key in ("test", "bin") for item in manifest.get(key, []) if item.get("harness") is False}
        for target in package["targets"]:
            kind = next((kind for kind in ("lib", "bin", "test") if kind in target["kind"]), None)
            if kind and target.get("test"):
                found[f"{folder}-{target['name']}"] = {"package": package["name"], "kind": kind, "name": target["name"], "harness": target["name"] not in plain}
    return found


def expectation(folder, source, digest):
    programs = inventory(json.loads((folder / "metadata.json").read_text()), source)
    listed = "".join(f"{name}\t{facts['package']}\t{facts['kind']}\t{facts['name']}\t{int(facts['harness'])}\n" for name, facts in sorted(programs.items())).encode()
    return programs, {"source": digest, "inventory": hashlib.sha256(listed).hexdigest()}


def platform():
    release = Path("/etc/os-release")
    fields = dict(line.split("=", 1) for line in release.read_text().splitlines() if "=" in line) if release.is_file() else {}
    name = "-".join(fields.get(key, "unknown").strip('"') for key in ("ID", "VERSION_ID"))
    return {"os": name, "machine": os.uname().machine}


def batches(metadata):
    tests = sorted({target["name"] for package in metadata["packages"] if package["name"] in PACKAGES for target in package["targets"] if "test" in target["kind"]})
    groups = [" ".join(f"--test {name}" for name in tests[start:start + SIZE]) for start in range(0, len(tests), SIZE)]
    return ["--lib --bins", *groups]


def attempts(logs, name):
    found = {}
    for path in logs.glob("*.json"):
        match = RECORD.fullmatch(path.name)
        if match and match["name"] == name:
            found[int(match["attempt"])] = path
    return dict(sorted(found.items()))


@functools.lru_cache(maxsize=1)
def frozen_inputs(path, digest):
    if not path.is_file():
        return None
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        return None
    common, web = hashlib.sha256(), hashlib.sha256()
    for line in data.splitlines(keepends=True):
        name = line.rstrip(b"\n").partition(b"  ")[2]
        if name.startswith(b"apps/web/"):
            web.update(line)
        elif not re.match(rb"docs/|[^/]*\.md$|apps/desktop/.*\.rs$", name):
            common.update(line)
    return common.hexdigest(), web.hexdigest()


def stale(logs, name, attempt, record, present, system):
    log = logs / f"{name}.{attempt}.log"
    wanted = {**present, "program": name, "attempt": attempt, "platform": {"os": system, "machine": "x86_64"}}
    wrong = [key for key, value in wanted.items() if record.get(key) != value]
    if not log.is_file() or sha256(log) != record.get("log"):
        wrong.append("log")
    if not re.fullmatch(r"[0-9a-f]{64}", str(record.get("executable"))):
        wrong.append("executable")
    if type(record.get("exit")) is not int and record.get("exit") != "timeout":
        wrong.append("exit")
    if any(field in record for field in ("carried_from", "carried_inputs", "carried_web")):
        keys = frozen_inputs(logs.parent.parent / "source.sha256", present["source"])
        if (not keys or not isinstance(record.get("carried_from"), str)
                or not re.fullmatch(r"[0-9a-f]{64}", record["carried_from"])
                or record.get("carried_inputs") != keys[0] or record.get("exit") != 0
                or (record.get("carried_web") != keys[1] if name in WEB_READERS else "carried_web" in record)):
            wrong.append("carry")
    return wrong


def closing(text):
    running = RUNNING.findall(text)
    summaries = list(SUMMARY.finditer(text))
    if not running or len(running) != len(summaries) or text[summaries[-1].end():].strip():
        return None
    last = [int(value) for value in summaries[-1].groups()]
    return last[:3] if sum(last[:4]) == int(running[0]) and last[4] == 0 else None


def contradicts(text, status, tests, names):
    words = re.findall(r"^test result: (\w+)\.", text, re.M)
    return (len(words) > 1 or (words[-1] == "ok") != (tests[1] == 0) or tests[1] != len(names) or (status == 0) != (tests[1] == 0))


def judge(logs, name, attempt, harness, status):
    text = (logs / f"{name}.{attempt}.log").read_text(errors="replace")
    tests = closing(text) if harness else None
    listed = [name for block in re.findall(r"^failures:\n((?:    \S+\n)+)", text, re.M) for name in block.split()]
    names = sorted(set(re.findall(r"^test (\S+) .*\.\.\. FAILED$", text, re.M)) | set(listed))
    if status == "timeout" or status < 0:
        return "killed", tests or [0, 0, 0], names
    if harness and tests is None:
        return "no-summary", [0, 0, 0], names
    if harness and contradicts(text, status, tests, names):
        return "contradiction", tests, names
    if status != 0 or (tests and tests[1]):
        return "failed", tests or [0, 0, 0], names
    return "passed", tests or [0, 0, 0], []


def latest(logs, name, harness, present, system):
    found = attempts(logs, name)
    if not found:
        return "unrun", None, [0, 0, 0], []
    attempt, path = list(found.items())[-1]
    try:
        record = json.loads(path.read_text())
    except ValueError:
        return "stale", None, [0, 0, 0], []
    if not isinstance(record, dict):
        return "stale", None, [0, 0, 0], []
    if stale(logs, name, attempt, record, present, system):
        return "stale", record.get("exit"), [0, 0, 0], []
    verdict, tests, names = judge(logs, name, attempt, harness, record["exit"])
    return verdict, record["exit"], tests, names


def rerun_list(path):
    if str(path) == "-":
        return set()
    return {tuple(line.split()) for line in Path(path).read_text().splitlines() if line.strip()}


def carry_key(name):
    inputs = os.environ.get("SUITE_INPUTS")
    if not inputs or (name in WEB_READERS and not os.environ.get("SUITE_WEB")):
        return None
    return {"inputs": inputs, **({"web": os.environ.get("SUITE_WEB")} if name in WEB_READERS else {})}


def stored(system, name):
    folder = os.environ.get("SUITE_CARRY")
    return (Path(folder) / system / f"{name}.json", Path(folder) / system / f"{name}.log") if folder else None


def carried(system, name, key):
    paths = stored(system, name)
    if not key or not paths or not all(path.is_file() for path in paths):
        return None
    try:
        entry = json.loads(paths[0].read_text())
    except ValueError:
        return None
    if not isinstance(entry, dict) or entry.get("key") != key or sha256(paths[1]) != entry.get("log"):
        return None
    if not isinstance(entry.get("source"), str) or not re.fullmatch(r"[0-9a-f]{64}", entry["source"]):
        return None
    return entry, paths[1]


def keep(system, name, key, digest, log):
    paths = stored(system, name)
    if not key or not paths:
        return
    paths[0].parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(log, paths[1])
    paths[0].write_text(json.dumps({"key": key, "source": digest, "log": sha256(log)}) + "\n")


def run(listing, logs, folder, source, digest, system, rerun):
    programs, present = expectation(folder, source, digest)
    named = rerun_list(rerun)
    logs.mkdir(parents=True, exist_ok=True)
    for message in compiled(listing):
        directory = Path(message["manifest_path"]).parent
        name = f"{directory.name}-{message['target']['name']}"
        if name not in programs:
            sys.exit(f"{name} was built but is not in the inventory")
        executable = sha256(Path(message["executable"]))
        found = attempts(logs, name)
        verdict = latest(logs, name, programs[name]["harness"], present, system)[0]
        same = bool(found) and verdict != "stale" and json.loads(list(found.values())[-1].read_text()).get("executable") == executable
        if same and (verdict == "passed" or (system, name) not in named):
            continue
        attempt = max(found, default=0) + 1
        while (logs / f"{name}.{attempt}.log").exists():
            attempt += 1
        log = logs / f"{name}.{attempt}.log"
        started = int(time.time())
        key = carry_key(name)
        earlier = None if found else carried(system, name, key)
        if earlier:
            entry, ran = earlier
            shutil.copyfile(ran, log)
            record = {**present, "program": name, "attempt": attempt, "platform": platform(), "executable": executable, "exit": 0, "log": entry["log"], "started": started, "ended": started, "carried_from": entry["source"], "carried_inputs": key["inputs"]}
            if "web" in key:
                record["carried_web"] = key["web"]
            (logs / f"{name}.{attempt}.json").write_text(json.dumps(record) + "\n")
            print(f"{name} carried over from source {entry['source'][:12]}", flush=True)
            continue
        print(f"{name} attempt {attempt}", flush=True)
        with log.open("x") as output:
            environment = {**{key: os.environ[key] for key in KEPT if key in os.environ}, "CARGO_MANIFEST_DIR": str(directory)}
            launch = lambda: subprocess.Popen([message["executable"]], cwd=directory, env=environment, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                status = owned.supervise(launch, int(os.environ.get("TEST_TIMEOUT", "900")), int(os.environ.get("END_TIMEOUT", "30")))
            except owned.Uncertain as error:
                sys.exit(f"{name} attempt {attempt}: {error}; no record was written and {logs} is kept")
        record = {**present, "program": name, "attempt": attempt, "platform": platform(), "executable": executable, "exit": status, "log": sha256(log), "started": started, "ended": int(time.time())}
        writing = logs / f".{name}.{attempt}.writing"
        writing.write_text(json.dumps(record) + "\n")
        os.replace(writing, logs / f"{name}.{attempt}.json")
        if judge(logs, name, attempt, programs[name]["harness"], status)[0] == "passed":
            keep(system, name, key, digest, log)


def compiled(listing):
    for line in listing.read_text().splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("executable") and message["profile"]["test"]:
            yield message


def link(command):
    real = subprocess.run(["x86_64-linux-gnu-gcc", "-print-prog-name=ld"], check=True, capture_output=True, text=True).stdout.strip()
    target = os.path.realpath(shutil.which(real) or real)
    Path(target).write_text(LINKER)
    os.chmod(target, 0o755)
    os.execvp(command[0], command)


def compile_batch(listing, target, batch):
    cargo = ["cargo", "test", "--locked", "--target", target, *(flag for name in PACKAGES for flag in ("-p", name)), "--no-run", "--message-format=json-render-diagnostics"]
    words = batch.replace("--test ", "--test=").split()
    with listing.open("w") as output:
        if subprocess.run([*cargo, *words], stdout=output).returncode == 0:
            return
        output.seek(0)
        output.truncate()
        for word in words:
            output.flush()
            if subprocess.run([*cargo, word], stdout=output).returncode != 0:
                print(f"not compiled: {word}", flush=True)


def needed(output, folder, digest, rerun, batch):
    programs, present = expectation(folder, output / "source", digest)
    words = batch.split()
    chosen = [name for name, facts in programs.items() if (facts["kind"] != "test" if "--lib" in words else facts["kind"] == "test" and facts["name"] in words)]
    named = rerun_list(rerun)
    for system in SYSTEMS:
        for name in chosen:
            verdict = latest(folder / system, name, programs[name]["harness"], present, system)[0]
            if verdict in ("unrun", "stale") or ((system, name) in named and verdict != "passed"):
                return True
    return False


def causes_of(output):
    path = output / "suite-causes.json"
    return json.loads(path.read_text()) if path.is_file() else {}


def named_cause(causes, logs, digest, system, name, key):
    cause = causes.get(f"{system}/{key}", {})
    found = attempts(logs, name)
    if not found:
        return None
    attempt = max(found)
    log = logs / f"{name}.{attempt}.log"
    bound = {"source": digest, "system": system, "program": name, "attempt": attempt, "log": sha256(log) if log.is_file() else None}
    if cause.get("class") in CLASSES and str(cause.get("evidence", "")).strip() and all(cause.get(field) == value for field, value in bound.items()):
        return cause["class"], " ".join(cause["evidence"].split())


def assess(output, folder, digest, system, package):
    programs, present = expectation(folder, output / "source", digest)
    causes = causes_of(output)
    logs = folder / system
    own = {name: facts for name, facts in sorted(programs.items()) if facts["package"] == package}
    lines = [f"SUITE source={digest} system={system} package={package}", f"INVENTORY {present['inventory']}"]
    open_items = [] if own else [f"{system}/{package}: the inventory has no program"]
    totals, closed = [0, 0, 0], 0
    for name, facts in own.items():
        verdict, status, tests, failed = latest(logs, name, facts["harness"], present, system)
        totals = [total + value for total, value in zip(totals, tests)]
        closed += verdict in ("passed", "failed")
        records = attempts(logs, name)
        if verdict == "passed":
            facts_of = json.loads(records[max(records)].read_text())
            if came := facts_of.get("carried_from"):
                lines.append(f"CARRIED {name} from source={came}: it passed there, and its Rust code, tests, fixtures, Cargo files and compiler are the same here (inputs={facts_of['carried_inputs'][:12]})")
        lines.append(f"PROGRAM {name} verdict={verdict} exit={status} passed={tests[0]} failed={tests[1]} ignored={tests[2]}")
        for attempt, record in records.items():
            log = logs / f"{name}.{attempt}.log"
            lines.append(f"RECORD {name} {attempt} record={sha256(record)} log={sha256(log) if log.is_file() else 'missing'}")
        if verdict == "passed":
            continue
        for key in [f"{name}::{test}" for test in failed] or [name]:
            lines.append(f"FAILURE {key}")
            cause = named_cause(causes, logs, digest, system, name, key)
            if cause:
                lines.append(f"CAUSE {key} {cause[0]}: {cause[1]}")
            if verdict in ("unrun", "stale"):
                open_items.append(f"{system}/{key}: {verdict}")
            elif verdict != "failed":
                open_items.append(f"{system}/{key}: {verdict}, which no cause completes")
            elif not cause:
                open_items.append(f"{system}/{key}: failed, no named cause")
            elif cause[0] not in PASSING_CLASSES:
                open_items.append(f"{system}/{key}: product fault, blocked until the fix is in the source")
    unknown = [path.name for path in sorted(logs.glob("*.json")) if not (match := RECORD.fullmatch(path.name)) or match["name"] not in programs]
    lines += [f"UNKNOWN {name}" for name in unknown]
    open_items += [f"{system}/{name}: unknown record" for name in unknown]
    lines.append(f"TOTAL passed={totals[0]} failed={totals[1]} ignored={totals[2]}")
    lines.append(f"CLOSED {closed} of {len(own)} programs")
    return lines, open_items


def check_rerun(output, folder, digest, rerun):
    programs, present = expectation(folder, output / "source", digest)
    causes = causes_of(output)
    for entry in sorted(rerun_list(rerun)):
        if len(entry) != 2 or entry[0] not in SYSTEMS or entry[1] not in programs:
            sys.exit(f"rerun list: unknown program {' '.join(entry)}")
        system, name = entry
        verdict, _, _, failed = latest(folder / system, name, programs[name]["harness"], present, system)
        if verdict in ("passed", "unrun"):
            sys.exit(f"rerun list: {system} {name} is {verdict}, not open")
        if verdict == "stale":
            continue
        found = [named_cause(causes, folder / system, digest, system, name, key) for key in [f"{name}::{test}" for test in failed] or [name]]
        if not all(found):
            sys.exit(f"rerun list: {system} {name} has no recorded cause yet")
        if any(cause[0] not in PASSING_CLASSES for cause in found):
            sys.exit(f"rerun list: {system} {name} is a product fault, which needs a fix in the source, not a rerun")


def report(output, folder, digest):
    open_items = []
    for system in SYSTEMS:
        for package in PACKAGES:
            lines, found = assess(output, folder, digest, system, package)
            (output / f"suite-{system}-{package.removeprefix('ycoding-')}.log").write_text("\n".join(lines) + "\n")
            open_items += [item for item in found if item not in open_items]
    for old in sorted(output.glob("suites-*")):
        if old.is_dir() and old != folder:
            print(f"stale, not carried over: {old.name}")
    print("".join(f"{item}\n" for item in open_items[:40]), end="")
    print(f"{len(open_items)} open items")


def main():
    command, *args = sys.argv[1:]
    if command == "inputs":
        keys = frozen_inputs(Path(args[0]), args[1])
        if not keys:
            sys.exit("The frozen source list is missing or changed")
        print(*keys)
    elif command == "batches":
        print("\n".join(batches(json.loads(Path(args[0]).read_text()))))
    elif command == "run":
        listing, logs, folder, source, digest, system, rerun = args
        run(Path(listing), Path(logs), Path(folder), Path(source), digest, system, rerun)
    elif command == "compile":
        listing, target, batch = args
        compile_batch(Path(listing), target, batch)
    elif command == "needed":
        output, folder, digest, rerun, batch = args
        sys.exit(0 if needed(Path(output), Path(folder), digest, rerun, batch) else 3)
    elif command == "check-rerun":
        output, folder, digest, rerun = args
        check_rerun(Path(output), Path(folder), digest, rerun)
    elif command == "clean":
        for message in compiled(Path(args[0])):
            Path(message["executable"]).unlink(missing_ok=True)
    elif command == "link":
        link(args)
    elif command == "report":
        report(Path(args[0]), Path(args[1]), args[2])
    else:
        sys.exit("usage: suites.py inputs|batches|compile|run|needed|check-rerun|clean|link|report")


if __name__ == "__main__":
    main()
