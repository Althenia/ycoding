"""Observe the real server's public requests without replacing any handler."""
import json
import os
import sys
from pathlib import Path


def observe():
    home = Path(os.environ["YMINUTES_HOME"])
    source = Path(os.environ["PYTHONPATH"].split(os.pathsep)[-1]) / "yminutes/mcp_server.py"
    monitor = sys.monitoring
    tool = monitor.PROFILER_ID

    def record(name, value):
        with (home / "effects.jsonl").open("a", encoding="utf-8") as log:
            log.write(json.dumps([name, value]) + "\n")

    def started(code, offset):
        if code.co_name not in {"call_tool", "read_resource"} or not code.co_filename.endswith("mcp_server.py"):
            return monitor.DISABLE
        if Path(code.co_filename).resolve() != source.resolve():
            raise AssertionError("Unexpected YMinutes installation")
        params = sys._getframe(1).f_locals["params"]
        if code.co_name == "call_tool":
            record("tool", params.name)
        else:
            record("read", str(params.uri))
            monitor.set_local_events(tool, code, monitor.events.PY_RETURN)

    def returned(code, offset, result):
        (part,) = result.contents
        record("blob", len(part.blob))
        (home / "returned").touch()

    def offline(event, args):
        if event == "subprocess.Popen":
            executable, argv = args[:2]
            if Path(executable).name in {"ffmpeg", "ffprobe"} and not any(
                str(value).startswith(("http:", "https:", "rtmp:", "udp:", "tcp:"))
                or value in ("pulse", "alsa", "audiotoolbox", "avfoundation", "dshow")
                for value in argv
            ):
                return
        elif event not in {"socket.connect", "socket.getaddrinfo", "socket.sendto", "os.system", "os.exec", "os.posix_spawn"}:
            return
        raise AssertionError("Unexpected external effect: " + event)

    sys.addaudithook(offline)
    monitor.use_tool_id(tool, "YMinutes stdio test observer")
    monitor.register_callback(tool, monitor.events.PY_START, started)
    monitor.register_callback(tool, monitor.events.PY_RETURN, returned)
    monitor.set_events(tool, monitor.events.PY_START)
    record("peer", os.getpid())


if Path(sys.argv[0]).name == "yminutes" and os.environ.get("YCODING_TEST_YMINUTES_PROJECT"):
    observe()
