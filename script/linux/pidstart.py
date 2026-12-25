import ctypes
import errno
import os
import signal
import sys


class BsdInfo(ctypes.Structure):
    _fields_ = [("head", ctypes.c_uint32 * 3), ("pid", ctypes.c_uint32), ("rest", ctypes.c_uint8 * 104), ("seconds", ctypes.c_uint64), ("microseconds", ctypes.c_uint64)]


def start(pid):
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    info = BsdInfo()
    size = libproc.proc_pidinfo(ctypes.c_int(pid), 3, ctypes.c_uint64(0), ctypes.byref(info), ctypes.c_int(ctypes.sizeof(info)))
    if size == ctypes.sizeof(info) and info.pid == pid:
        return f"{info.seconds}.{info.microseconds:06d}"
    if size <= 0 and ctypes.get_errno() == errno.ESRCH:
        return ""
    raise OSError(f"the start of PID {pid} cannot be read")


def main(command, pid, *given):
    now = start(int(pid))
    if command == "start":
        print(now)
        return 0
    expected, name = given
    if not now:
        return 1
    if now != expected:
        print(f"PID {pid} is not the process this run started, so nothing was signalled", file=sys.stderr)
        return 2
    try:
        os.kill(int(pid), getattr(signal, f"SIG{name}"))
    except ProcessLookupError:
        return 1
    return 0


try:
    sys.exit(main(*sys.argv[1:]))
except OSError as error:
    print(f"PID {sys.argv[2]} could not be checked, so nothing was signalled: {error}", file=sys.stderr)
    sys.exit(2)
