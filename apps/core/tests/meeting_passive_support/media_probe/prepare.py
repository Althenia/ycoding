"""Size synthetic, decodable PNGs before any media selection."""
import os
import random
import struct
import subprocess
import sys
import zlib
from pathlib import Path

from yminutes.storage import Store


def prepare(handle, sizes):
    store = Store(Path.cwd(), Path(os.environ["YMINUTES_HOME"]))
    package = store.artifact(handle)
    meeting = package.parent.name
    with store.lock(meeting):
        manifest = store.manifest(meeting)
        records = store.records(meeting)
        frames = [item["frame_id"] for item in records if item["type"] == "ocr"]
        for index, (frame, size) in enumerate(zip(frames, sizes, strict=True)):
            path = package / "screenshots" / f"{frame}.png"
            original = path.read_bytes()
            assert original[-8:-4] == b"IEND"
            length = size - len(original) - 12
            payload = b"ycAD" + random.Random(index).randbytes(length)
            ancillary = struct.pack(">I", length) + payload + struct.pack(">I", zlib.crc32(payload))
            path.write_bytes(original[:-12] + ancillary + original[-12:])
            assert path.stat().st_size == size
            subprocess.run(
                ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", path, "-f", "null", "-"],
                check=True, timeout=30,
            )
        store.save(manifest, records)


prepare(sys.argv[1], list(map(int, sys.argv[2:])))
