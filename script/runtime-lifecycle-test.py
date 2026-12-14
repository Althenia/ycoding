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

    def run(self, *args, code=0, contains=None, watchdog=145):
        result = subprocess.run([self.cli, *args], cwd=self.directory, env=self.env,
                                capture_output=True, text=True, timeout=watchdog)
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
            readiness_seconds = 300
            started = time.monotonic()
            profile.run("service", "start", code=1, watchdog=readiness_seconds + 5,
                        contains="timed out waiting for managed runtime readiness")
            elapsed = time.monotonic() - started
            assert readiness_seconds <= elapsed < readiness_seconds + 5, elapsed
            print(f"Managed readiness expired in {elapsed:.3f}s", flush=True)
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


def process_sample(runtime, inspect_heap):
    import sys

    cpu = runtime.cpu_times()
    switches = runtime.num_ctx_switches()
    sample = dict(rss=runtime.memory_info().rss, threads=runtime.num_threads(),
                  cpu=cpu.user + cpu.system, descriptors=runtime.num_fds(),
                  sockets=len(runtime.net_connections(kind="inet")),
                  children=len(runtime.children()),
                  switches=switches.voluntary + switches.involuntary)
    if sys.platform == "darwin":
        import ctypes
        import re

        counters = (ctypes.c_uint64 * 37)()
        libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        if libproc.proc_pid_rusage(runtime.pid, 4, ctypes.byref(counters)) != 0:
            raise OSError(ctypes.get_errno(), "runtime resource sampling failed")
        sample.update(physical=counters[9], peak_physical=counters[30],
                      interrupt_wakeups=counters[5], idle_wakeups=counters[4])
        if inspect_heap:
            output = subprocess.check_output(["heap", "-s", str(runtime.pid)], text=True, timeout=60)
            match = re.search(r"All zones: (\d+) nodes \((\d+) bytes\)", output)
            assert match, "Missing live heap totals"
            sample.update(live_allocations=int(match[1]), live_bytes=int(match[2]))
    return sample


def measured_workload(binary, case):
    import psutil

    started_at = time.monotonic()
    peak = {}
    samples = 0
    with subprocess.Popen([binary, "--exact", case, "--nocapture"], text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as child:
        try:
            owner = psutil.Process(child.pid)
            while True:
                left = 240 - (time.monotonic() - started_at)
                if left <= 0:
                    raise subprocess.TimeoutExpired(child.args, 240)
                try:
                    output, _ = child.communicate(timeout=min(left, 0.5))
                    break
                except subprocess.TimeoutExpired:
                    tree = {"rss": 0, "threads": 0, "descriptors": 0, "processes": 0}
                    try:
                        for process in [owner, *owner.children(recursive=True)]:
                            with process.oneshot():
                                tree["rss"] += process.memory_info().rss
                                tree["threads"] += process.num_threads()
                                tree["descriptors"] += process.num_fds()
                                tree["processes"] += 1
                    except psutil.NoSuchProcess:
                        continue
                    samples += 1
                    for key, value in tree.items():
                        peak[key] = max(peak.get(key, 0), value)
        except BaseException:
            child.kill()
            child.communicate()
            raise
    print(json.dumps(dict(case=case, seconds=time.monotonic() - started_at,
                          tree_samples=samples, tree_sampled_peak=peak)), flush=True)
    if child.returncode:
        print(output[-4096:], flush=True)
        raise subprocess.CalledProcessError(child.returncode, child.args)
    assert "test result: ok. 1 passed;" in output
    return output


def exercise_session(profile, sessions, requests, positions):
    index = requests % len(sessions)
    session = sessions[index]
    param = f"sessionID={session}"
    title = f"soak-{index}"
    if requests % 9 == 0:
        title += f"-{requests}"
        profile.run("api", "session.rename", "--param", param, "--data", json.dumps({"title": title}))
        snapshot = json.loads(profile.run("api", "session.snapshot", "--param", param))
        assert snapshot["session"]["title"] == title
        mark = snapshot["watermark"]
        assert mark["aggregateID"] == session and mark["seq"] > positions.get(session, 0)
        positions[session] = mark["seq"]
    profile.run("api", "session.get", "--param", param, contains=title)
    if (requests + 1) % 10 == 0:
        profile.run("api", "usage.get")


def check_retirement(warm, settled):
    for metric, headroom in (("descriptors", 8), ("sockets", 0), ("threads", 4),
                             ("children", 0), ("rss", 128 * 1024 * 1024)):
        assert settled[metric] <= warm[metric] + headroom, (metric, warm, settled)
    assert settled["children"] == 0, ("children", settled)


def fixed_churn(cli, root, cycles):
    import psutil

    profile = Profile(cli, root / "fixed")
    started = time.monotonic()

    def sample(stage, count, heap=True):
        assert profile.info()["pid"] == runtime.pid and runtime.is_running()
        values = process_sample(runtime, heap)
        print(json.dumps(dict(stage=stage, pid=runtime.pid, cycles=count,
                              elapsed=time.monotonic() - started,
                              db_bytes=sum(p.stat().st_size for p in root.rglob("*.redb")),
                              **values)), flush=True)
        return values

    def cycle():
        created = json.loads(profile.run("api", "session.create", "--data", '{"title":"fixed"}'))
        param = "sessionID=" + created["data"]["id"]
        profile.run("api", "session.snapshot", "--param", param, contains="fixed")
        profile.run("api", "session.remove", "--param", param)

    def empty():
        page = json.loads(profile.run("api", "session.list", "--param", "limit=1"))
        assert page["data"] == [], "retired Session is still listed"

    try:
        profile.run("service", "start", contains="started")
        runtime = psutil.Process(profile.info()["pid"])
        assert Path(runtime.exe()).samefile(cli.with_name("ycoding-runtime"))
        sample("before", 0)
        for _ in range(16):
            cycle()
        empty()
        time.sleep(65)
        warm = sample("warm", 0)
        for count in range(1, cycles + 1):
            cycle()
            if count % 50 == 0:
                empty()
                sample("active", count, count % 250 == 0)
        empty()
        sample("drained", cycles)
        time.sleep(65)
        retired = sample("retired", cycles)
        idle = time.monotonic()
        time.sleep(30)
        settled = sample("settled", cycles)
        print(json.dumps(dict(idle_cpu_percent=100 * (settled["cpu"] - retired["cpu"]) /
                              (time.monotonic() - idle))), flush=True)
        check_retirement(warm, settled)
    finally:
        if profile.registration.exists():
            profile.run("service", "stop", contains="stopped")
            assert not profile.registration.exists()


def sustained_pressure(binary, seconds):
    import psutil
    import re

    stages = {}
    pid = None
    env = dict(os.environ, YCODING_PRESSURE_SECONDS=str(seconds))
    command = [binary, "--exact", "combined_pressure", "--nocapture"]
    with subprocess.Popen(command, env=env, text=True, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as child:
        for line in child.stdout:
            print(line.rstrip(), flush=True)
            match = re.search(r"soak pid=(\d+) stage=(\w+) elapsed=(\d+) rounds=(\d+)", line)
            if not match:
                continue
            current, stage, elapsed, rounds = match.groups()
            if pid is None:
                pid = int(current)
            assert int(current) == pid
            process = psutil.Process(pid)
            assert process.ppid() == child.pid and Path(process.exe()).samefile(binary)
            inspect = stage in ("baseline", "drained", "retired") or (
                stage == "active" and (int(rounds) == 1 or int(rounds) % 128 == 0))
            sample = process_sample(process, inspect)
            print(json.dumps(dict(stage=stage, pid=pid, elapsed=int(elapsed), rounds=int(rounds), **sample)), flush=True)
            stages.setdefault(stage, []).append(sample)
            if stage == "drained":
                assert int(elapsed) >= seconds and int(rounds) > 0
        if child.wait():
            raise subprocess.CalledProcessError(child.returncode, command)
    assert list(stages) == ["baseline", "active", "drained", "retired", "settled"]
    check_retirement(stages["active"][0], stages["settled"][0])


def mixed_soak(cli, root, minutes, pressure, relay):
    import psutil

    tests = [(pressure, "combined_pressure"),
             (relay, "real_workerd_enrollment_snapshot_events_and_release_are_driven_by_the_rust_connector")]
    for binary, case in tests:
        listing = subprocess.check_output([binary, "--list", "--exact", case], text=True)
        assert f"{case}: test" in listing.splitlines()

    profile = Profile(cli, root / "soak")

    def workload(binary, case):
        for line in measured_workload(binary, case).splitlines():
            if line.startswith(("storage_growth=", "peak_rss_bytes=", "remote_loopback_ms ", "remote_path_ms ",
                                "held_burst_recovery_ms=", "restore_to_live_ms=", "snapshot_us ", "usage_cursor=",
                                "uncredited=", "recovered=", "test result:", "thread '", "assertion ")):
                print(case, line, flush=True)

    def measure(stage, inspect_heap=False):
        assert profile.info()["pid"] == runtime.pid and runtime.is_running()
        sample = process_sample(runtime, inspect_heap)
        historical = json.loads(profile.run("api", "monitoring.get"))["data"]["historical"]
        history = {row["metric"]: row["mean"] for row in historical.get("rows", [])
                   if "mean" in row and row["metric"] in ("event_subscribers", "core_queued_jobs", "core_active_tasks",
                                        "session_view_cached_bytes", "session_view_cache_eviction",
                                        "transcript_resident_bytes", "projection_lag", "event_subscriber_depth",
                                        "event_subscriber_lag_micros", "store_active_snapshots")}
        print(json.dumps(dict(stage=stage, pid=runtime.pid, elapsed=time.monotonic() - started,
                              db_bytes=sum(p.stat().st_size for p in root.rglob("*.redb")),
                              requests=requests, completed=completed, window_means=history,
                              window_at=historical.get("generatedAtMs"), **sample)), flush=True)
        return sample

    try:
        profile.run("service", "start", contains="started")
        runtime = psutil.Process(profile.info()["pid"])
        assert Path(runtime.exe()).samefile(cli.with_name("ycoding-runtime"))
        sessions = [json.loads(profile.run("api", "session.create", "--data",
                                           json.dumps({"title": f"soak-{i}"})))["data"]["id"] for i in range(4)]
        requests = 0
        positions = {}
        completed = {case: 0 for _, case in tests}
        started = time.monotonic()
        measure("before", True)
        for _ in range(20):
            exercise_session(profile, sessions, requests, positions)
            requests += 1
        time.sleep(65)
        warm = measure("warm", True)
        deadline = time.monotonic() + minutes * 60
        next_sample = time.monotonic() + 30
        next_heap = time.monotonic() + 600
        with ThreadPoolExecutor(max_workers=len(tests) + 1) as pool:
            sustained = pool.submit(sustained_pressure, pressure, minutes * 60)
            jobs = {pool.submit(workload, *test): test for test in tests}
            while jobs:
                if sustained.done():
                    sustained.result()
                exercise_session(profile, sessions, requests, positions)
                requests += 1
                if time.monotonic() >= next_sample:
                    inspect_heap = time.monotonic() >= next_heap
                    measure("active", inspect_heap)
                    next_sample += 30
                    if inspect_heap:
                        next_heap += 600
                for job in list(jobs):
                    if job.done():
                        job.result()
                        test = jobs.pop(job)
                        completed[test[1]] += 1
                        if time.monotonic() < deadline:
                            jobs[pool.submit(workload, *test)] = test
                time.sleep(0.25)
            sustained.result()
        assert all(completed.values())
        measure("drained", True)
        time.sleep(65)
        measure("retired")
        time.sleep(30)
        check_retirement(warm, measure("settled", True))
    finally:
        if profile.registration.exists():
            profile.run("service", "stop", contains="stopped")
            assert not profile.registration.exists()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--soak-minutes", type=int, help="Mixed load with psutil and release-mode test executables")
    mode.add_argument("--fixed-cycles", type=int, help="Create, read and retire Sessions on one managed service")
    parser.add_argument("--pressure", type=Path)
    parser.add_argument("--relay", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ycoding-lifecycle-") as tmp:
        root = Path(tmp).resolve()
        if args.fixed_cycles is not None:
            if args.fixed_cycles < 1:
                parser.error("--fixed-cycles must be positive")
            fixed_churn(args.cli.resolve(), root, args.fixed_cycles)
            raise SystemExit(0)
        if args.soak_minutes is not None:
            if args.soak_minutes < 1 or not args.pressure or not args.relay:
                parser.error("a positive --soak-minutes requires --pressure and --relay")
            mixed_soak(args.cli.resolve(), root, args.soak_minutes, args.pressure.resolve(), args.relay.resolve())
            raise SystemExit(0)
        lifecycle(args.cli.resolve(), root)
        existing_versions(args.cli.resolve(), root)
        timeouts(args.cli.resolve(), root)
