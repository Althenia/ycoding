"""Run locally: python3 script/runtime-lifecycle-test.py target/debug/ycoding-tui

Build ycoding-tui and its sibling ycoding-runtime first. Set YCODING_CHANNEL to
the channel compiled into the CLI if it differs from the source default (latest).
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, nullcontext
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import signal
import socket
import statistics
import subprocess
import sys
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
                        WRANGLER_SEND_METRICS="false",
                        YCODING_CHANNEL=os.environ.get("YCODING_CHANNEL", "latest"))
        paths = json.loads(subprocess.check_output(
            [cli.with_name("ycoding-runtime"), "--paths"], env=self.env, cwd=directory, timeout=10))
        for key in ("state", "config", "data", "cache"):
            assert Path(paths[key]).resolve().is_relative_to(directory), key
        self.data = Path(paths["data"])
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


def report(**fields):
    print(json.dumps(fields, allow_nan=False), flush=True)


def darwin_swap(text, size):
    if size <= 0 or re.findall(r"page size of (\d+) bytes", text) != [str(size)]:
        raise ValueError("UNVERIFIED: invalid vm_stat page size")
    counts = []
    for name in ("Swapins", "Swapouts"):
        lines = [s for s in text.splitlines() if s.startswith(name + ":")]
        match = len(lines) == 1 and re.fullmatch(name + r":\s*(\d+)\.\s*", lines[0])
        if not match:
            raise ValueError(f"UNVERIFIED: invalid vm_stat {name}")
        counts.append(int(match[1]) * size)
    return tuple(counts)


def contention(host, owned, cores, services, jobs, swap, streak, admission):
    streak = streak + 1 if host - owned / cores > 25 else 0
    busy = bool(jobs) or max(services.values(), default=0) >= 5 or sum(services.values()) >= 10
    return swap or busy or streak >= 3 or (admission and host > 20), streak


def host_sample():
    import psutil

    owner = psutil.Process()
    owned = {p.pid for p in owner.children(recursive=True)} | {owner.pid}
    processes = {}
    jobs = Counter()
    unknown = Counter()
    for process in psutil.process_iter(['name']):
        name = process.info['name'] or ''
        ours = process.pid in owned
        if not ours:
            if name in {'rustc', 'ld', 'ld64', 'ld.lld', 'cc', 'cc1', 'gcc', 'g++', 'clang', 'clang++',
                        'clippy-driver', 'rustfmt', 'swift-frontend', 'cargo-test', 'cargo-clippy',
                        'xcodebuild', 'ninja', 'cmake'} or name.startswith((
                        'combined_pressur', 'session_read_lat', 'connector_relay', 'connector_events',
                        'criterion', 'sysbench', 'stress-ng', 'hyperfine', 'ffmpeg')):
                jobs[name] += 1
            if name not in {'cargo', 'workerd', 'bun', 'bun-debug', 'esbuild', 'vite', 'node',
                            'chrome-headless-', 'chrome-headless-shell'}:
                continue
        try:
            born = process.create_time()
            cpu = process.cpu_times()
            processes[(process.pid, born, 'owned' if ours else name)] = cpu.user + cpu.system
        except psutil.NoSuchProcess:
            continue
        except psutil.AccessDenied:
            unknown[name] += 1
    if sys.platform == 'darwin':
        swap = darwin_swap(subprocess.check_output(['/usr/bin/vm_stat'], text=True, timeout=3),
                           os.sysconf('SC_PAGE_SIZE'))
    else:
        counters = psutil.swap_memory()
        swap = counters.sin, counters.sout
    cpu = psutil.cpu_times()
    return (time.monotonic(), time.time(), cpu.idle, sum(cpu), swap, jobs, processes, unknown)


def assess(previous, current, streak, admission):
    at, wall, idle, total, swap, jobs, processes, _ = previous
    now, _, idle_now, total_now, swap_now, active, latest, unknown = current
    elapsed = now - at
    if total_now <= total or elapsed <= 0:
        raise ValueError('UNVERIFIED: missing interval CPU')
    host = max(0, 100 * (1 - (idle_now - idle) / (total_now - total)))
    services = Counter()
    launches = Counter()
    for key, cpu in latest.items():
        _, born, name = key
        if key not in processes and name != 'owned':
            launches[name] += 1
        prior = processes.get(key, 0 if born >= wall else cpu)
        services[name] += max(0, cpu - prior) * 100 / elapsed
    owned = services.pop('owned', 0)
    busy = jobs | active
    if launches['bun'] >= 2 or launches['chrome-headless-'] + launches['chrome-headless-shell'] >= 2:
        busy['workload-launch'] += 1
    cores = os.cpu_count()
    refused, streak = contention(host, owned, cores, services, busy, swap != swap_now, streak, admission)
    report(phase='admission' if admission else 'load', at=now, seconds=elapsed, host=host, owned=owned,
           other=max(0, host - owned / cores), cores=cores, load1=os.getloadavg()[0], swap_before=swap,
           swap_after=swap_now, services=services, busy=busy, inaccessible=unknown, refused=refused)
    return refused, streak


@contextmanager
def quiet_host():
    before = host_sample()
    time.sleep(2)
    first = host_sample()
    if assess(before, first, 0, True)[0]:
        raise SystemExit(75)
    done = threading.Event()

    def monitor():
        previous = first
        invalid = False
        streak = 0
        while True:
            final = done.wait(1)
            current = host_sample()
            if current[0] - previous[0] >= 0.02 or current[4] != previous[4]:
                refused, streak = assess(previous, current, streak, False)
                invalid |= refused
            if final:
                return invalid
            previous = current

    with ThreadPoolExecutor(max_workers=1) as pool:
        result = pool.submit(monitor)
        try:
            yield
        finally:
            done.set()
            contaminated = result.result()
            report(contamination=contaminated)
        if contaminated:
            raise SystemExit(75)


@contextmanager
def owned(command, descendants=None, **options):
    child = subprocess.Popen(command, start_new_session=True, **options)
    try:
        yield child
    finally:
        if descendants is not None:
            import psutil
            if child.poll() is None:
                try:
                    descendants.update(psutil.Process(child.pid).children(recursive=True))
                except psutil.NoSuchProcess:
                    pass
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait(timeout=5)
        if descendants:
            survivors = [p for p in descendants if p.is_running()]
            for process in survivors:
                try:
                    process.terminate()
                except psutil.NoSuchProcess:
                    pass
            _, stalled = psutil.wait_procs(survivors, timeout=5)
            for process in stalled:
                try:
                    process.kill()
                except psutil.NoSuchProcess:
                    pass
            assert not psutil.wait_procs(stalled, timeout=5)[1], "fixture descendants survived teardown"


def run_fixture(command, log, seconds, *, env=None, tick=None, cwd=None):
    deadline = time.monotonic() + seconds
    descendants = set() if tick else None
    with owned(command, descendants, stdin=subprocess.PIPE if tick else subprocess.DEVNULL,
               stdout=log, stderr=subprocess.STDOUT, env=env, cwd=cwd) as child:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise subprocess.TimeoutExpired(command, seconds)
            try:
                code = child.wait(timeout=min(0.5, remaining) if tick else remaining)
                break
            except subprocess.TimeoutExpired:
                if not tick:
                    raise
                import psutil
                try:
                    descendants.intersection_update([p for p in descendants if p.is_running()])
                    descendants.update(psutil.Process(child.pid).children(recursive=True))
                except psutil.NoSuchProcess:
                    pass
                response = tick(child.pid)
                if response:
                    child.stdin.write(response)
                    child.stdin.flush()
        if code:
            raise subprocess.CalledProcessError(code, command)


@contextmanager
def managed(profile):
    import psutil

    executable = profile.cli.with_name("ycoding-runtime")
    with owned([executable, "serve", "--service"], env=profile.env, cwd=profile.directory,
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
        deadline = time.monotonic() + 45
        while not profile.registration.exists():
            assert child.poll() is None, f"managed process exited {child.returncode}"
            if time.monotonic() >= deadline:
                raise subprocess.TimeoutExpired(child.args, 45)
            time.sleep(0.05)
        runtime = psutil.Process(child.pid)
        assert Path(runtime.exe()).samefile(executable)
        info = profile.info()
        assert info["pid"] == child.pid and info["url"].startswith("http://127.0.0.1:")
        assert info["password"] == PASSWORD
        report(role="managed", pid=child.pid, executable=str(executable), version=info["version"],
               cli=str(profile.cli), channel=profile.env["YCODING_CHANNEL"],
               cli_identity=binary_identity(profile.cli),
               runtime_identity=binary_identity(executable))
        try:
            profile.run("service", "start", contains="already running", watchdog=45)
            yield runtime
        finally:
            if child.poll() is None and profile.registration.exists() and profile.info() == info:
                profile.run("service", "stop", contains="stopped", watchdog=75)
            assert child.wait(timeout=10) == 0
            assert not profile.registration.exists(), "service registration survived exit"


def binary_identity(path):
    resolved = Path(path).resolve(strict=True)
    digest = hashlib.sha256()
    with resolved.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    stat = resolved.stat()
    return dict(realpath=str(resolved), sha256=digest.hexdigest(), size_bytes=stat.st_size)


def _parse_vmmap_size(token):
    match = re.fullmatch(r"(\d+(?:\.\d+)?)([BKMGT]?)", token.strip())
    if not match:
        raise ValueError(f"UNVERIFIED: invalid vmmap size {token!r}")
    scale = {"": 1, "B": 1, "K": 1024, "M": 1024 ** 2, "G": 1024 ** 3, "T": 1024 ** 4}[match[2]]
    return int(round(float(match[1]) * scale))


def parse_vmmap_summary(text):
    stack_resident = 0
    stack_dirty = 0
    total_resident = None
    total_dirty = None
    for line in text.splitlines():
        match = re.search(r"\[\s*([0-9.]+[BKMGT]?)\s+([0-9.]+[BKMGT]?)\s+([0-9.]+[BKMGT]?)\s+([0-9.]+[BKMGT]?)\s*\]", line)
        if not match:
            continue
        label = line[:match.start()].strip()
        resident = _parse_vmmap_size(match[2])
        dirty = _parse_vmmap_size(match[3])
        if label.startswith("Stack"):
            stack_resident += resident
            stack_dirty += dirty
        elif label == "TOTAL":
            total_resident = resident
            total_dirty = dirty
    result = dict(stack_resident_bytes=stack_resident, stack_dirty_bytes=stack_dirty)
    if total_resident is not None:
        result["total_resident_bytes"] = total_resident
        result["total_dirty_bytes"] = total_dirty
    return result


def process_sample(runtime, inspect_heap, inspect_vmmap=False):

    cpu = runtime.cpu_times()
    switches = runtime.num_ctx_switches()
    children = runtime.children(recursive=True)
    child_rss = 0
    for child in children:
        try:
            child_rss += child.memory_info().rss
        except Exception:
            pass
    sample = dict(rss=runtime.memory_info().rss, threads=runtime.num_threads(),
                  cpu=cpu.user + cpu.system, descriptors=runtime.num_fds(),
                  sockets=len(runtime.net_connections(kind="inet")),
                  children=len(children), child_rss=child_rss,
                  switches=switches.voluntary + switches.involuntary)
    if sys.platform == "darwin":
        import ctypes
        counters = (ctypes.c_uint64 * 37)()
        libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        if libproc.proc_pid_rusage(runtime.pid, 4, ctypes.byref(counters)) != 0:
            raise OSError(ctypes.get_errno(), "runtime resource sampling failed")
        sample.update(physical=counters[9], peak_physical=counters[30],
                      disk_read_bytes=counters[18], disk_write_bytes=counters[19],
                      interrupt_wakeups=counters[5], idle_wakeups=counters[4])
        if inspect_heap:
            started = time.monotonic()
            output = subprocess.check_output(["heap", "-s", str(runtime.pid)], text=True, timeout=60)
            match = re.search(r"All zones: (\d+) nodes \((\d+) bytes\)", output)
            if not match:
                raise ValueError("UNVERIFIED: missing live heap totals")
            sample.update(live_allocations=int(match[1]), live_bytes=int(match[2]),
                          profiler_seconds=time.monotonic() - started)
        if inspect_vmmap:
            vmmap_output = subprocess.check_output(["vmmap", "-summary", str(runtime.pid)], text=True, timeout=60)
            sample.update(parse_vmmap_summary(vmmap_output))
    else:
        sample["private_bytes"] = runtime.memory_full_info().uss
    return sample


TREND = ("rss", "live_bytes", "live_allocations")
LOADS = ("streams", "tools", "compactions", "commands", "analytics", "reads", "remote", "slow", "reconnects")
GAUGES = {"event_subscribers", "core_queued_jobs", "core_active_tasks", "read_active_tasks",
          "read_queued_jobs", "blocking_queued_jobs", "store_active_snapshots"}
SPARSE = {"session_view_cached_bytes", "transcript_resident_bytes", "projection_lag",
          "event_subscriber_depth", "event_subscriber_lag_micros", "store_observer_lag_micros"}
MONITOR = GAUGES | SPARSE
GAUGE_INTERVAL_MS = 60_000
PUBLICATION_GRACE_MS = 15_000


def metric(sample, key):
    value = sample.get(key)
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        raise ValueError(f"UNVERIFIED: missing or invalid {key}")
    return value


def check_retirement(warm, settled):
    for key, headroom in (("descriptors", 8), ("sockets", 0), ("threads", 4),
                          ("children", 0), ("rss", 128 * 1024 * 1024)):
        assert metric(settled, key) <= metric(warm, key) + headroom, (key, warm, settled)
    assert settled["children"] == 0, ("children", settled)


def check_idle_ceiling(sample, *, max_rss_mib=512.0, max_threads=96):
    max_bytes = int(max_rss_mib * 1024 * 1024)
    rss = metric(sample, "rss")
    assert rss <= max_bytes, ("idle_rss_ceiling", rss, max_bytes)
    if "physical" in sample:
        physical = metric(sample, "physical")
        assert physical <= max_bytes, ("idle_physical_ceiling", physical, max_bytes)
    threads = metric(sample, "threads")
    assert threads <= max_threads, ("idle_threads_ceiling", threads, max_threads)


def resolve_settle_deadline(explicit, duration_seconds):
    if explicit is not None:
        if explicit < 0:
            raise ValueError("UNVERIFIED: negative settle deadline")
        return int(explicit)
    return 660 if duration_seconds >= 3600 else 65


def mixed_cpu_cost(start_cpu, end_cpu, rounds):
    cpu_seconds = end_cpu - start_cpu
    if not math.isfinite(cpu_seconds) or cpu_seconds < 0:
        raise ValueError("UNVERIFIED: invalid mixed CPU delta")
    total_ops = sum(sum(metric(row, key) for key in LOADS) for row in rounds)
    cpu_ms_per_op = (cpu_seconds * 1000.0 / total_ops) if total_ops > 0 else 0.0
    return dict(cpu_seconds=cpu_seconds, total_ops=total_ops, cpu_ms_per_op=cpu_ms_per_op,
                rounds=len(rounds))


def noise_bounds(trials):
    if len(trials) < 2 or any(len(samples) < 4 for samples in trials):
        raise ValueError("UNVERIFIED: need two warmed controls of four idle samples")
    keys = list(TREND)
    if all("physical" in sample for samples in trials for sample in samples):
        keys.append("physical")
    bounds = {}
    for key in keys:
        runs = [[metric(s, key) for s in samples] for samples in trials]
        bounds[key] = max(max(run) - min(run) for run in runs)
    return bounds


def check_windows(samples, noise):
    if len(samples) < 4:
        raise ValueError("UNVERIFIED: fewer than four equivalent settled windows")
    for sample in samples:
        assert metric(sample, "idle_cpu_percent") < 1, ("idle_cpu_percent", sample)
    keys = list(TREND)
    if "physical" in noise and all("physical" in s for s in samples):
        keys.append("physical")
    for key in keys:
        values = [metric(s, key) for s in samples]
        slopes = [(b - a) / (j - i) for i, a in enumerate(values)
                  for j, b in enumerate(values) if i < j]
        band = metric(noise, key)
        if values[-1] - values[0] > band and statistics.median(slopes) * (len(values) - 1) > band:
            raise AssertionError((key, "sustained growth", values, band))


def latencies(name, samples, expected):
    if not samples or len(samples) != expected:
        raise ValueError(f"UNVERIFIED: {name}: {len(samples)} of {expected}")
    values = sorted(metric({name: value}, name) for value in samples)
    limits = {"read": (10, 25), "fresh": (100, 500), "ack": (50, None), "local": (1000, None),
              "remote_read": (3000, 5000), "remote_live": (3000, 5000)}
    summary = {f"p{p}": values[math.ceil(p * expected / 100) - 1] for p in (50, 95, 99)}
    summary.update(n=expected, max=values[-1])
    report(latency_ms=name, **summary)
    if name in limits:
        for key, limit in zip(('p95', 'p99'), limits[name]):
            if limit is not None:
                assert summary[key] <= limit, (name, key, limit, summary)
    return summary


def check_mixed(rows, pid, seconds, epoch):
    elapsed = 0
    for index, row in enumerate(rows):
        assert row["pid"] == pid and row["start"] == elapsed, ("mixed discontinuity", row)
        assert row["epoch"] == epoch and row["round"] == index, ("mixed generation", row)
        elapsed = metric(row, "end")
        assert 0 < elapsed - row["start"] <= 60, ("mixed stall", row)
        for key in LOADS:
            assert metric(row, key) > 0, ("missing load", key, row)
    assert elapsed >= seconds, ("short mixed workload", elapsed, seconds)


def monitoring_publication(monitoring, at, previous=None):
    history = monitoring['historical']
    if history.get('availability') != 'fresh':
        raise ValueError('UNVERIFIED: monitoring history is not fresh')
    generated = metric(history, 'generatedAtMs')
    window = metric(history, 'windowStartMs')
    observed = metric(monitoring['live'], 'observedAtMs')
    if not window <= generated <= observed:
        raise ValueError('UNVERIFIED: invalid monitoring publication times')
    generation = metric(history, 'runtimeGeneration')
    dropped = metric(history, 'droppedSamples')
    if previous and (generation != previous['generation'] or dropped < previous['dropped']):
        raise ValueError('UNVERIFIED: monitoring generation changed or drop counter regressed')
    metrics = {}
    for row in history.get('rows', []):
        name = row.get('metric')
        if name not in MONITOR or not metric(row, 'samples'):
            continue
        metric(row, 'mean')
        stamp = metric(row, 'lastObservedAtMs')
        if not window <= stamp <= generated:
            raise ValueError(f'UNVERIFIED: {name} observation outside report window')
        metrics[name] = max(metrics.get(name, 0), stamp)
    return dict(at=at, observed=observed, generated=generated, metrics=metrics, generation=generation,
                dropped=dropped, dropped_delta=dropped - previous['dropped'] if previous else None)


def check_gauges(row, previous=None):
    observed = metric(row, 'observed')
    for name in sorted(GAUGES):
        stamp = metric(row['metrics'], name)
        age = observed - stamp
        if not 0 <= age <= GAUGE_INTERVAL_MS + PUBLICATION_GRACE_MS:
            raise ValueError(f'UNVERIFIED: {name} observation age {age} ms')
        if previous:
            gap = stamp - previous['metrics'][name]
            if not 0 <= gap <= GAUGE_INTERVAL_MS + PUBLICATION_GRACE_MS:
                raise ValueError(f'UNVERIFIED: {name} observation gap {gap} ms')


def monitoring_coverage(rows, start, end):
    if not rows or len({metric(row, 'generation') for row in rows}) != 1:
        raise ValueError('UNVERIFIED: missing or inconsistent monitoring generation')
    last = start
    published = -1
    missing = MONITOR.copy()
    previous = None
    for row in rows:
        at = metric(row, 'at')
        generated = metric(row, 'generated')
        observed = metric(row, 'observed')
        if not 0 <= at - last <= 45 or generated <= published or not 0 <= observed - generated <= 45_000:
            raise ValueError('UNVERIFIED: stalled monitoring publication')
        check_gauges(row, previous)
        start_ms = observed - (at - start) * 1000
        missing.difference_update(name for name, stamp in row['metrics'].items() if stamp >= start_ms)
        previous = row
        last, published = at, generated
    if not 0 <= end - last <= 45:
        raise ValueError('UNVERIFIED: missing final monitoring publication')
    if missing:
        raise ValueError(f'UNVERIFIED: no active observation for {sorted(missing)}')


def quiet(runtime):
    started = time.monotonic()
    before = runtime.cpu_times()
    time.sleep(30)
    after = runtime.cpu_times()
    elapsed = time.monotonic() - started
    return dict(idle_seconds=elapsed, idle_cpu_percent=100 * (
        after.user + after.system - before.user - before.system) / elapsed)


class Measurement:
    def __init__(self, profile, runtime):
        self.profile = profile
        self.runtime = runtime
        self.started = time.monotonic()
        self.epoch = profile.info()["id"]
        self.publications = []

    def sample(self, stage, count, heap=True, idle=False, vmmap=False):
        profile = self.profile
        runtime = self.runtime
        info = profile.info()
        assert (info["pid"], info["id"]) == (runtime.pid, self.epoch) and runtime.is_running()
        values = quiet(runtime) if idle else {}
        values.update(process_sample(runtime, heap, inspect_vmmap=vmmap))
        sizes = {p.relative_to(profile.data).as_posix(): p.stat().st_size
                 for p in profile.data.rglob("*") if p.suffix in (".redb", ".duckdb", ".wal") and p.exists()}
        if not any(path.endswith('.redb') and size > 0 for path, size in sizes.items()):
            raise ValueError('UNVERIFIED: missing service database')
        monitoring = json.loads(profile.run("api", "monitoring.get", watchdog=15))["data"]
        assert monitoring['live']['state'] == 'healthy'
        historical = monitoring['historical']
        rows = [row for row in historical.get("rows", []) if row.get("metric") in MONITOR]
        at = time.monotonic()
        publication = None
        if stage != 'before' or historical.get('availability') == 'fresh':
            previous = self.publications[-1] if self.publications else None
            publication = monitoring_publication(monitoring, at, previous)
            self.publications.append(publication)
        values.update(db_bytes=sum(sizes.values()), databases=sizes)
        report(stage=stage, pid=runtime.pid, epoch=self.epoch, at=at, elapsed=at - self.started,
               generation=historical.get('runtimeGeneration'), dropped=historical.get('droppedSamples'),
               dropped_delta=publication['dropped_delta'] if publication else None,
               observed_at=monitoring['live'].get('observedAtMs'),
               cycles=count, windows=rows, window_at=historical.get("generatedAtMs"), **values)
        if stage != 'before':
            check_gauges(publication)
        return values

    def settle(self, count, settle_deadline=65, vmmap=False):
        self.sample("drained", count)
        first_wait = min(65, settle_deadline)
        if first_wait > 0:
            time.sleep(first_wait)
        self.sample("retired", count)
        settled = self.sample("settled", count, idle=True, vmmap=vmmap)
        if settle_deadline > 65:
            time.sleep(settle_deadline - 65)
            settled = self.sample("post_retirement_settled", count, idle=True, vmmap=vmmap)
        return settled


def create_session(profile, title):
    return json.loads(profile.run("api", "session.create", "--data", json.dumps({"title": title})))["data"]["id"]


def empty(profile):
    page = json.loads(profile.run("api", "session.list", "--param", "limit=1"))
    assert page["data"] == [], "retired Session is still listed"


def cycle(profile):
    session = create_session(profile, "fixed")
    param = "sessionID=" + session
    snapshot = json.loads(profile.run("api", "session.snapshot", "--param", param))
    assert snapshot["session"]["id"] == session and snapshot["session"]["title"] == "fixed"
    profile.run("api", "session.remove", "--param", param)


def warmup(measurement):
    measurement.sample("before", 0)
    for _ in range(16):
        cycle(measurement.profile)
    empty(measurement.profile)
    time.sleep(65)
    return measurement.sample("warm", 0, idle=True)


def calibration(cli, root):
    trials = []
    for index in range(2):
        profile = Profile(cli, root / f"control-{index}")
        with managed(profile) as runtime:
            measurement = Measurement(profile, runtime)
            observations = [warmup(measurement)]
            for _ in range(3):
                observations.append(measurement.sample("control", 0, idle=True))
            trials.append(observations)
    bounds = noise_bounds(trials)
    report(noise=bounds)
    return dict(platform=platform.platform(), cores=os.cpu_count(), cli=str(cli),
                trials=trials, noise=bounds)


def fixed_churn(cli, root, cycles, noise):
    profile = Profile(cli, root / "fixed")
    with managed(profile) as runtime:
        measurement = Measurement(profile, runtime)
        warm = warmup(measurement)
        windows = [warm]
        for count in range(1, cycles + 1):
            cycle(profile)
            if count % 50 == 0:
                empty(profile)
                measurement.sample("active", count, count % 250 == 0)
            if count in {cycles * i // 4 for i in range(1, 5)}:
                empty(profile)
                windows.append(measurement.settle(count))
                empty(profile)
        for settled in windows[1:]:
            check_retirement(warm, settled)
        check_windows(windows, noise)


def growing_history(cli, root, cycles, noise):
    profile = Profile(cli, root / "history")
    with managed(profile) as runtime:
        measurement = Measurement(profile, runtime)
        warm = warmup(measurement)
        param = "sessionID=" + create_session(profile, "history")
        snapshot = lambda: json.loads(profile.run("api", "session.snapshot", "--param", param))
        initial = snapshot()["watermark"]["seq"]
        created = measurement.sample("created", 0)
        for count in range(1, cycles + 1):
            title = f"history-{count}"
            profile.run("api", "session.rename", "--param", param, "--data", json.dumps({"title": title}))
            if count % 100 == 0 or count == cycles:
                page = snapshot()
                assert page["session"]["title"] == title
                retained = page["watermark"]["seq"] - initial
                assert retained == count, (retained, count)
                sample = measurement.sample("growing", count)
                report(retained_events=retained, per_event={key: (metric(sample, key) - metric(created, key)) / retained
                       for key in (*TREND, "db_bytes")})
        profile.run("api", "session.remove", "--param", param)
        empty(profile)
        windows = [measurement.settle(cycles)]
        for _ in range(3):
            windows.append(measurement.sample("settled", cycles, idle=True))
        check_windows(windows, noise)
        for window in windows:
            check_retirement(warm, window)
        empty(profile)


def measured_workload(binary, case, directory, env, seconds, tick=None, ignored=False):
    import psutil

    command = [binary, "--exact", case, "--nocapture"]
    if ignored:
        command.append("--ignored")
    listing = subprocess.check_output([binary, "--list", "--exact", case], env=env, text=True, timeout=15)
    assert f"{case}: test" in listing.splitlines()
    started = time.monotonic()
    peak = {}
    samples = 0

    def observe(pid):
        nonlocal samples
        tree = dict(rss=0, threads=0, descriptors=0, processes=0)
        try:
            owner = psutil.Process(pid)
            for process in [owner, *owner.children(recursive=True)]:
                with process.oneshot():
                    tree["rss"] += process.memory_info().rss
                    tree["threads"] += process.num_threads()
                    tree["descriptors"] += process.num_fds()
                    tree["processes"] += 1
        except psutil.NoSuchProcess:
            pass
        else:
            samples += 1
            for key, value in tree.items():
                peak[key] = max(peak.get(key, 0), value)
        if tick:
            return tick(pid)

    log = directory / f"{case}.log"
    report(case=case, binary=str(binary), log=str(log), deadline_seconds=seconds)
    with log.open("x") as output:
        try:
            run_fixture(command, output, seconds, env=env, tick=observe)
        finally:
            report(case=case, seconds=time.monotonic() - started, tree_samples=samples, tree_sampled_peak=peak)
    data = log.read_text()
    assert "test result: ok. 1 passed;" in data, case
    return data


def sustained_pressure(binary, seconds, profile, directory):
    import psutil

    stages = {}
    owner = None
    offset = 0
    env = dict(profile.env, YCODING_PRESSURE_SECONDS=str(seconds))

    def observe(parent):
        nonlocal offset, owner
        with (directory / "combined_pressure.log").open() as log:
            log.seek(offset)
            for line in log:
                if not line.endswith("\n"):
                    break
                offset += len(line.encode())
                match = re.search(r"soak pid=(\d+) stage=(\w+) elapsed=(\d+) rounds=(\d+)", line)
                if not match:
                    continue
                current, stage, elapsed, rounds = match.groups()
                if owner is None:
                    owner = psutil.Process(int(current))
                assert int(current) == owner.pid and owner.is_running()
                assert owner.ppid() == parent and Path(owner.exe()).samefile(binary)
                inspect = stage != "active" or int(rounds) == 1 or int(rounds) % 128 == 0
                sample = process_sample(owner, inspect)
                if stage == "retired":
                    sample.update(quiet(owner))
                report(stage=stage, pid=owner.pid, elapsed=int(elapsed), rounds=int(rounds), **sample)
                stages.setdefault(stage, []).append(sample)
                if stage == "drained":
                    assert int(elapsed) >= seconds and int(rounds) > 0
                if stage == "settled":
                    return b"sampled\n"

    measured_workload(binary, "combined_pressure", directory, env, seconds + 300, observe)
    assert list(stages) == ["baseline", "active", "drained", "retired", "settled"]
    check_retirement(stages["active"][0], stages["settled"][0])
    assert metric(stages["retired"][0], "idle_cpu_percent") < 1, "pressure idle_cpu_percent"
    for key in TREND:
        metric(stages["settled"][0], key)


def idle_stability(cli, root, seconds, noise, directory, *, sample_interval=None,
                   max_rss_mib=512.0, max_threads=96, inspect_vmmap=False):
    interval = sample_interval if sample_interval is not None else (300 if seconds >= 3600 else 30)
    if interval <= 0:
        raise ValueError("UNVERIFIED: --sample-interval-seconds must be positive")
    profile = Profile(cli, root / "idle")
    checkpoints = directory / "idle-samples.jsonl"
    with managed(profile) as runtime:
        measurement = Measurement(profile, runtime)
        warm = warmup(measurement)
        check_idle_ceiling(warm, max_rss_mib=max_rss_mib, max_threads=max_threads)
        started = time.monotonic()
        deadline = started + seconds
        samples = []
        index = 0
        with checkpoints.open("a") as log:
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                sleep_for = min(interval, remaining)
                if sleep_for > 30:
                    time.sleep(sleep_for - 30)
                index += 1
                sample = measurement.sample("idle", index, heap=True, idle=True,
                                            vmmap=inspect_vmmap and index % 12 == 0)
                check_retirement(warm, sample)
                check_idle_ceiling(sample, max_rss_mib=max_rss_mib, max_threads=max_threads)
                samples.append(sample)
                log.write(json.dumps(dict(index=index, elapsed=time.monotonic() - started,
                                          **sample), allow_nan=False) + "\n")
                log.flush()
        settled = [measurement.sample("settled", index, idle=True, vmmap=inspect_vmmap)
                   for _ in range(4)]
        for window in settled:
            check_retirement(warm, window)
            check_idle_ceiling(window, max_rss_mib=max_rss_mib, max_threads=max_threads)
        check_windows(settled, noise)
        summary = dict(mode="idle_stability", duration_seconds=seconds,
                       actual_seconds=time.monotonic() - started,
                       sample_interval_seconds=interval,
                       pid=runtime.pid, epoch=measurement.epoch,
                       cli_identity=binary_identity(cli),
                       runtime_identity=binary_identity(cli.with_name("ycoding-runtime")),
                       samples_collected=len(samples),
                       warm=warm, settled_final=settled[-1])
        (directory / "summary.json").write_text(json.dumps(summary, indent=2, allow_nan=False))
        report(idle_stability_summary=summary)


def mixed_soak(cli, root, seconds, pressure, relay, noise, directory, *,
               settle_deadline=65, max_rss_mib=512.0, max_threads=96, inspect_vmmap=False):
    profile = Profile(cli, root / "soak")
    for binary, case in [(pressure, "combined_pressure"),
                         (relay, "real_workerd_enrollment_snapshot_events_and_release_are_driven_by_the_rust_connector")]:
        measured_workload(binary, case, directory, profile.env, 300)
    models = profile.directory / "catalog.json"
    models.write_text(json.dumps({"openai": {"id": "openai", "name": "OpenAI", "env": ["OPENAI_API_KEY"],
        "npm": "@ai-sdk/openai-compatible", "models": {"gpt-runtime": {"id": "gpt-runtime", "name": "Runtime",
        "release_date": "2026-01-01", "attachment": False, "reasoning": False, "tool_call": True,
        "limit": {"context": 128000, "output": 8192}}}}}))
    (profile.directory / "note.txt").write_text("synthetic-tool-result")
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]
    profile.env.update(YCODING_MODELS_PATH=str(models), OPENAI_API_KEY="synthetic-combined-pressure",
        YCODING_CONFIG_CONTENT=json.dumps({
            "model": {"providerID": "openai", "model": "gpt-runtime"},
            "providers": {"openai": {"settings": {"baseURL": f"http://127.0.0.1:{port}"}}},
            "efficiency": {"title": "off", "prediction": "off"},
            "compaction": {"keep_recent_messages": 0},
            "permissions": [{"action": "read", "resource": "*", "effect": "allow"}]}))
    with managed(profile) as runtime:
        measurement = Measurement(profile, runtime)
        sessions = [create_session(profile, f"soak-{i}") for i in range(4)]
        measurement.sample("before", 0)
        for i in range(20):
            profile.run("api", "session.get", "--param", f"sessionID={sessions[i % 4]}")
        time.sleep(65)
        warm = measurement.sample("warm", 0, idle=True)
        env = dict(profile.env, YCODING_TEST_REGISTRATION=str(profile.registration), YCODING_TEST_EPOCH=measurement.epoch,
                   YCODING_TEST_PID=str(runtime.pid), YCODING_TEST_PROVIDER_PORT=str(port),
                   YCODING_TEST_SESSIONS=",".join(sessions), YCODING_TEST_MIXED_SECONDS=str(seconds))
        started = time.monotonic()
        start_cpu_times = runtime.cpu_times()
        start_cpu = start_cpu_times.user + start_cpu_times.system
        next_sample = started + 30
        first = len(measurement.publications)

        def observe(_):
            nonlocal next_sample
            if time.monotonic() >= next_sample:
                index = round((next_sample - started) / 30)
                measurement.sample("active", index, index % 20 == 0)
                next_sample += 30

        watchdog_margin = max(240, int(seconds * 0.05))
        log = measured_workload(pressure, "managed_mixed_load", directory, env,
                                int(seconds) + watchdog_margin, observe, True)
        finished = time.monotonic()
        end_cpu_times = runtime.cpu_times()
        end_cpu = end_cpu_times.user + end_cpu_times.system
        active = measurement.publications[first:]
        rounds = [json.loads(line.removeprefix("mixed ")) for line in log.splitlines() if line.startswith("mixed ")]
        check_mixed(rounds, runtime.pid, seconds, measurement.epoch)
        cpu_cost = mixed_cpu_cost(start_cpu, end_cpu, rounds)
        report(mixed_seconds=rounds[-1]["end"], pid=runtime.pid, rounds=len(rounds),
               totals={key: sum(row[key] for row in rounds) for key in LOADS},
               cpu_cost=cpu_cost)
        monitoring_coverage(active, started, finished)
        windows = [measurement.settle(len(rounds), settle_deadline=settle_deadline, vmmap=inspect_vmmap)]
        for _ in range(3):
            windows.append(measurement.sample("settled", len(rounds), idle=True, vmmap=inspect_vmmap))
        times = [dict(re.findall(r"(\w+)=(\d+)", line)) for line in log.splitlines() if line.startswith('mixed_us ')]
        attachments = re.findall(r'^mixed_attachment_us ready=\d+ read=(\d+)$', log, re.M)
        remote = [json.loads(line.removeprefix('mixed_remote ')) for line in log.splitlines() if line.startswith('mixed_remote ')]
        assert [s['title'] for s in remote] == [f'remote-{i}' for i in range(len(rounds))]
        for key in ('detect', 'backoff', 'handshake', 'rtt', 'read', 'live'):
            latencies('remote_' + key, [metric(s, key) for s in remote], len(rounds))
        latencies('local', [int(t) / 1000 for t in attachments], len(rounds))
        for key in ('read', 'ack', 'fresh'):
            latencies(key, [int(t[key]) / 1000 for t in times], sum(row['reads'] for row in rounds))
        for window in windows:
            check_retirement(warm, window)
            check_idle_ceiling(window, max_rss_mib=max_rss_mib, max_threads=max_threads)
        check_windows(windows, noise)
        summary = dict(mode="mixed_soak", duration_seconds=seconds,
                       actual_seconds=finished - started,
                       settle_deadline_seconds=settle_deadline,
                       pid=runtime.pid, epoch=measurement.epoch,
                       cli_identity=binary_identity(cli),
                       runtime_identity=binary_identity(cli.with_name("ycoding-runtime")),
                       rounds=len(rounds), cpu_cost=cpu_cost,
                       warm=warm, settled_final=windows[-1])
        (directory / "summary.json").write_text(json.dumps(summary, indent=2, allow_nan=False))


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--calibrate", type=Path, help="Write noise bounds from two disposable warmed controls")
    mode.add_argument("--growth-cycles", type=int, help="Retain one rename event per cycle, then retire the Session")
    mode.add_argument("--pressure-seconds", type=int, help="Measure the separate sustained pressure fixture")
    mode.add_argument("--soak-minutes", type=int, help="Mixed load with psutil and release-mode test executables")
    mode.add_argument("--soak-hours", type=float, help="Mixed load in hours (e.g. 8) with release-mode test executables")
    mode.add_argument("--idle-minutes", type=float, help="Long idle stability check in minutes on an isolated host")
    mode.add_argument("--idle-hours", type=float, help="Long idle stability check in hours (e.g. 24) on an isolated host")
    mode.add_argument("--fixed-cycles", type=int, help="Create, read and retire Sessions on one managed service")
    parser.add_argument("--noise", type=Path, help="Use the reviewed release's --calibrate output")
    parser.add_argument("--pressure", type=Path)
    parser.add_argument("--relay", type=Path)
    parser.add_argument("--artifacts", type=Path, help="New attempt directory for fixture logs")
    parser.add_argument("--settle-deadline-seconds", type=int, default=None,
                        help="Post-retirement settle wait in seconds (default 660 for >=1h runs, 65 otherwise)")
    parser.add_argument("--sample-interval-seconds", type=int, default=None,
                        help="Idle stability sample interval in seconds (default 300 for >=1h runs, 30 otherwise)")
    parser.add_argument("--max-idle-rss-mib", type=float, default=512.0,
                        help="Flat-excessive idle RSS/physical footprint ceiling in MiB")
    parser.add_argument("--max-idle-threads", type=int, default=96,
                        help="Flat-excessive idle thread ceiling")
    parser.add_argument("--vmmap", action="store_true",
                        help="Collect macOS vmmap -summary stack/resident metrics on settled/idle windows")
    return parser


if __name__ == "__main__":
    parser = build_parser()
    args = parser.parse_args()
    if not __debug__:
        parser.error("validation requires Python assertions")
    cli = args.cli.resolve(strict=True)
    soak_seconds = (args.soak_minutes * 60 if args.soak_minutes is not None else
                    int(round(args.soak_hours * 3600)) if args.soak_hours is not None else None)
    idle_seconds = (int(round(args.idle_minutes * 60)) if args.idle_minutes is not None else
                    int(round(args.idle_hours * 3600)) if args.idle_hours is not None else None)
    if soak_seconds is not None or args.pressure_seconds is not None:
        if not args.pressure or not args.artifacts:
            parser.error("sustained load requires --pressure and a new --artifacts path")
        args.artifacts.mkdir()
    if idle_seconds is not None:
        if not args.artifacts:
            parser.error("idle stability requires a new --artifacts path")
        args.artifacts.mkdir()
    if any(value is not None for value in (args.fixed_cycles, args.growth_cycles, soak_seconds, idle_seconds)):
        if not args.noise:
            parser.error("UNVERIFIED: supply baseline --noise before measuring")
        baseline = json.loads(args.noise.read_text())
        assert baseline["platform"] == platform.platform() and baseline["cores"] == os.cpu_count()
        noise = noise_bounds(baseline["trials"])
        assert noise == baseline["noise"]
        report(noise=noise, source=str(args.noise.resolve()))
    measured = any(value is not None for value in (args.calibrate, args.fixed_cycles, args.growth_cycles,
                                                   args.pressure_seconds, soak_seconds, idle_seconds))
    with (quiet_host() if measured else nullcontext()), tempfile.TemporaryDirectory(prefix="ycoding-lifecycle-") as tmp:
        root = Path(tmp).resolve()
        if args.calibrate:
            if args.calibrate.exists():
                parser.error("use a new calibration destination")
            control = calibration(cli, root)
        elif args.fixed_cycles is not None:
            if args.fixed_cycles < 4:
                parser.error("--fixed-cycles requires at least four cycles")
            fixed_churn(cli, root, args.fixed_cycles, noise)
        elif args.growth_cycles is not None:
            if args.growth_cycles < 1:
                parser.error("--growth-cycles must be positive")
            growing_history(cli, root, args.growth_cycles, noise)
        elif args.pressure_seconds is not None:
            if args.pressure_seconds < 1:
                parser.error("--pressure-seconds must be positive")
            sustained_pressure(args.pressure.resolve(), args.pressure_seconds,
                               Profile(cli, root / "pressure"), args.artifacts)
        elif soak_seconds is not None:
            if soak_seconds < 60 or not args.pressure or not args.relay:
                parser.error("a positive soak duration (>= 60s) requires --pressure and --relay")
            mixed_soak(cli, root, soak_seconds, args.pressure.resolve(), args.relay.resolve(), noise,
                       args.artifacts,
                       settle_deadline=resolve_settle_deadline(args.settle_deadline_seconds, soak_seconds),
                       max_rss_mib=args.max_idle_rss_mib, max_threads=args.max_idle_threads,
                       inspect_vmmap=args.vmmap)
        elif idle_seconds is not None:
            if idle_seconds < 60:
                parser.error("a positive idle duration (>= 60s) is required")
            idle_stability(cli, root, idle_seconds, noise, args.artifacts,
                           sample_interval=args.sample_interval_seconds,
                           max_rss_mib=args.max_idle_rss_mib, max_threads=args.max_idle_threads,
                           inspect_vmmap=args.vmmap)
        else:
            lifecycle(cli, root)
            existing_versions(cli, root)
            timeouts(cli, root)
    if args.calibrate:
        with args.calibrate.open("x") as output:
            json.dump(control, output, allow_nan=False)
