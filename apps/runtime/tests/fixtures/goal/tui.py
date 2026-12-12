"""Drive the real goal command against the loopback runtime from goal_autonomy.rs."""
import fcntl
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time


def run(binary, target, directory, expected, env, after_receipt=None):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 150, 0, 0))
    process = subprocess.Popen([binary, *target, "--session", "ses_goal", directory],
                               stdin=slave, stdout=slave, stderr=slave, env=env, start_new_session=True)
    os.close(slave)

    def observe(text, seconds):
        deadline = time.monotonic() + seconds
        received = bytearray()
        visible = b""
        while time.monotonic() < deadline:
            ready, _, _ = select.select([master], [], [], max(0, deadline - time.monotonic()))
            if not ready:
                break
            try:
                frame = os.read(master, 65536)
            except OSError:
                break
            received.extend(frame)
            visible = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", received)
            if text.replace(" ", "").encode() in visible.replace(b" ", b""):
                return
        raise AssertionError(f"Expected {text!r}. Terminal tail {visible[-2200:]!r}")

    try:
        observe("Title of ses_goal", 30)
        started = time.monotonic()
        os.write(master, b"/goal Verify the parser\r")
        observe(expected, 25)
        print(f"TUI observed {expected!r} in {time.monotonic() - started:.3f}s", flush=True)
        if after_receipt:
            after_receipt()
    finally:
        if process.poll() is None:
            process.send_signal(signal.SIGTERM)
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        os.close(master)


if __name__ == "__main__":
    binary, server, directory, expected = sys.argv[1:]
    env = {**os.environ, "TERM": "xterm-256color", "XDG_CONFIG_HOME": directory,
           "XDG_STATE_HOME": directory, "XDG_DATA_HOME": directory, "XDG_CACHE_HOME": directory}
    run(binary, ["--server", server], directory, expected, env)
