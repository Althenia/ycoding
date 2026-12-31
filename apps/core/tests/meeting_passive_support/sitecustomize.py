"""Exercise the installed YMinutes server with its synthetic device and provider only."""
import os
import sys
from pathlib import Path


def configure():
    import asyncio
    import json

    def offline(event, args):
        if event == "subprocess.Popen":
            executable, argv = args[:2]
            if Path(executable).name in {"ffmpeg", "ffprobe"} and not any(
                str(value).startswith(("http:", "https:", "rtmp:", "udp:", "tcp:"))
                or value in ("pulse", "alsa", "audiotoolbox", "avfoundation", "dshow")
                for value in argv
            ):
                return
        elif event not in {
            "socket.connect", "socket.getaddrinfo", "socket.sendto", "os.system", "os.exec", "os.posix_spawn"
        }:
            return
        raise AssertionError("Unexpected external effect: " + event)

    sys.addaudithook(offline)
    sys.path.insert(0, str(Path(os.environ["YCODING_TEST_YMINUTES_PROJECT"]) / "tests"))
    from test_live import Client, Device
    from yminutes import YMinutes, cli

    log = Path(os.environ["YMINUTES_HOME"]) / "effects.jsonl"
    log.parent.mkdir(exist_ok=True, parents=True)

    def record(name, args):
        with log.open("a", encoding="utf-8") as file:
            file.write(json.dumps([name, args]) + "\n")

    class SyntheticDevice(Device):
        async def open(self, sources):
            record("open", sources)
            result = await super().open(sources)
            if "screen" not in sources:
                self.put(0, next(iter(sources)))
            return result

        async def close(self):
            await super().close()
            record("closed", self.closes)

    class SyntheticProvider(Client):
        def connect(self, *, extra_query, max_retries):
            socket = super().connect(extra_query=extra_query, max_retries=max_retries)
            record("provider", len(self.sockets))
            append = socket.input_audio_buffer.append

            async def provisional(*, audio):
                await append(audio=audio)
                socket.transcript("data_date")

            socket.input_audio_buffer.append = provisional
            socket.completion = "ไม่บังคับ data_date"
            return socket

    def configured():
        app = YMinutes(Path.cwd(), log.parent, provider=SyntheticProvider(), capture=SyntheticDevice())
        call = app.call

        async def observed(operation, args):
            name = operation.removeprefix("meeting_")
            record(name, args)
            result = await call(operation, args)
            if name == "start" and (log.parent / "hold-start").exists():
                record("started", result["session_id"])
                await asyncio.Future()
            if name == "stop" and (log.parent / "hold-stop").exists():
                record("stopped", result["session_id"])
                await asyncio.Future()
            if name == "stop" and (log.parent / "lose-stop").exists():
                raise RuntimeError("Synthetic lost reply after stop")
            if name == "ingest" and (log.parent / "lose-ingest").exists():
                raise RuntimeError("Synthetic lost reply after ingest")
            if name == "get_timeline" and (log.parent / "lose-timeline").exists():
                raise RuntimeError("Synthetic lost timeline page")
            if name == "status" and (log.parent / "wrong-session").exists():
                return result | {"session_id": "s_" + "0" * 24}
            return result

        app.call = observed
        return app

    cli.configured = configured


if Path(sys.argv[0]).name == "yminutes" and os.environ.get("YCODING_TEST_YMINUTES_PROJECT"):
    configure()
