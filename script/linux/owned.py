import ctypes
import json
import os
import select
import signal
import sys
import time
from typing import NamedTuple


class Uncertain(RuntimeError):
    pass


class Process(NamedTuple):
    parent: int
    group: int
    started: int
    ended: bool


class BsdInfo(ctypes.Structure):
    _fields_ = [("head", ctypes.c_uint32 * 3), ("pid", ctypes.c_uint32), ("rest", ctypes.c_uint32 * 26), ("seconds", ctypes.c_uint64), ("microseconds", ctypes.c_uint64)]


def info(pid):
    if sys.platform == "linux":
        try:
            with open(f"/proc/{pid}/stat", "rb") as file:
                fields = file.read().rsplit(b")", 1)[1].split()
        except (FileNotFoundError, ProcessLookupError):
            return None
        return Process(int(fields[1]), int(fields[2]), int(fields[19]), fields[0] in (b"Z", b"X"))
    found = BsdInfo()
    size = ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidinfo(ctypes.c_int(pid), 3, ctypes.c_uint64(0), ctypes.byref(found), ctypes.c_int(ctypes.sizeof(found)))
    if size != ctypes.sizeof(found) or found.pid != pid:
        return None
    return Process(found.rest[0], found.rest[21], found.seconds * 1_000_000 + found.microseconds, found.head[1] == 5)


def darwin(call, argument):
    library = ctypes.CDLL("/usr/lib/libproc.dylib")
    pids = (ctypes.c_int * 4096)()
    count = getattr(library, call)(ctypes.c_int(argument), pids, ctypes.sizeof(pids))
    if count < 0 or count >= len(pids):
        raise Uncertain(f"the processes below PID {argument} cannot be listed")
    return [pid for pid in pids[:count] if pid > 0]


def children(parent):
    if sys.platform != "linux":
        return darwin("proc_listchildpids", parent)
    found = []
    try:
        for task in os.listdir(f"/proc/{parent}/task"):
            with open(f"/proc/{parent}/task/{task}/children", "rb") as file:
                found += [int(pid) for pid in file.read().split()]
    except (FileNotFoundError, ProcessLookupError):
        if info(parent):
            raise Uncertain(f"the children of PID {parent} cannot be listed")
    return found


def members(group):
    return [] if sys.platform == "linux" else darwin("proc_listpgrppids", group)


def adopt_orphans():
    if sys.platform == "linux" and ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) != 0:
        raise Uncertain("orphaned processes cannot be adopted")


def reap_orphans(leader):
    for pid in children(os.getpid()):
        if pid != leader:
            try:
                os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                pass


def send(pid, started):
    found = info(pid)
    if found is None or found.ended or found.started != started:
        return False
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return False
    return True


def exists(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def exited(pid):
    try:
        return os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT | os.WNOHANG) is not None
    except ChildProcessError:
        raise Uncertain(f"PID {pid} is no longer this run's child")


def same(pid, started):
    found = info(pid)
    return found is not None and found.started == started


def track(leader, known, adopter):
    for pid in members(leader):
        found = info(pid)
        if found and found.group == leader:
            known.setdefault(pid, found.started)
    waiting = list(known) + ([adopter] if adopter else [])
    seen = set()
    while waiting:
        parent = waiting.pop()
        if parent in seen:
            continue
        seen.add(parent)
        if parent != adopter and not same(parent, known[parent]):
            continue
        for pid in children(parent):
            found = info(pid)
            if found and found.parent == parent and (parent == adopter or same(parent, known[parent])):
                known.setdefault(pid, found.started)
                waiting.append(pid)


def alive(leader, known):
    live = []
    for pid, started in known.items():
        if pid == leader:
            if not exited(leader):
                live.append(pid)
            continue
        try:
            os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            pass
        found = info(pid)
        if (found and found.started == started and not found.ended) or (not found and exists(pid)):
            live.append(pid)
    return live


def end(leader, limit, adopts=False):
    deadline = time.monotonic() + limit
    found = info(leader)
    if found is None and not exited(leader):
        raise Uncertain(f"the identity of PID {leader} cannot be read while it runs")
    known = {leader: found.started if found else None}
    while True:
        track(leader, known, os.getpid() if adopts else None)
        live = alive(leader, known)
        if not live:
            return
        if time.monotonic() >= deadline:
            raise Uncertain(f"PID {', '.join(map(str, live))} did not end within {limit} seconds")
        for pid in live:
            send(pid, known[pid])
        time.sleep(0.05)


def run(launch, timeout, limit):
    adopt_orphans()
    process = launch()
    deadline = time.monotonic() + timeout
    timed_out = False
    try:
        while not exited(process.pid) and not timed_out:
            reap_orphans(process.pid)
            timed_out = time.monotonic() >= deadline
            time.sleep(0.05)
    finally:
        end(process.pid, limit, adopts=True)
    status = process.wait(timeout=0)
    return "timeout" if timed_out else status


def supervise(launch, timeout, limit):
    read, write = os.pipe()
    supervisor = os.fork()
    if supervisor == 0:
        os.close(read)
        try:
            message = {"status": run(launch, timeout, limit)}
        except BaseException as error:
            message = {"error": str(error) or type(error).__name__}
        os.write(write, json.dumps(message).encode())
        os._exit(0)
    os.close(write)
    deadline = time.monotonic() + timeout + limit + 30
    received = b""
    while True:
        if not select.select([read], [], [], max(0, deadline - time.monotonic()))[0]:
            os.kill(supervisor, signal.SIGKILL)
            os.waitpid(supervisor, 0)
            os.close(read)
            raise Uncertain("the supervisor of this program did not report in time")
        part = os.read(read, 65536)
        if not part:
            break
        received += part
    os.close(read)
    os.waitpid(supervisor, 0)
    message = json.loads(received) if received else {"error": "the supervisor of this program ended without a report"}
    if "error" in message:
        raise Uncertain(message["error"])
    return message["status"]
