"""Measure launch to first draw on a 140×40 PTY. Run on Unix with Python 3."""

import argparse
import errno
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import struct
import tempfile
import termios
import time


FIRST_DRAW = b'tide_startup: startup phase phase="first_draw"'
TIMEOUT = 10


def run(binary, cwd, file):
    args = [binary] if file is None else [binary, file]
    with tempfile.TemporaryDirectory(prefix="tide-first-frame-") as config_home:
        config_dir = Path(config_home) / "tide"
        config_dir.mkdir()
        (config_dir / "config.toml").write_text('log_level = "info"\n')
        started = time.perf_counter()
        pid, fd = pty.fork()
        if pid == 0:
            try:
                os.chdir(cwd)
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
                env = {
                    **os.environ,
                    "TERM": "xterm-256color",
                    "COLORTERM": "truecolor",
                    "XDG_CONFIG_HOME": config_home,
                    "TIDE_TRACE_STARTUP": "1",
                }
                env.pop("NO_COLOR", None)
                os.execve(binary, args, env)
            except OSError as error:
                os.write(2, f"{error}\n".encode())
                os._exit(1)

        output = bytearray()
        first_frame = None
        try:
            deadline = started + TIMEOUT
            while True:
                remaining = deadline - time.perf_counter()
                if remaining <= 0:
                    raise TimeoutError("Tide did not draw and exit within the timeout")
                readable, _, _ = select.select([fd], [], [], remaining)
                if not readable:
                    raise TimeoutError("Tide did not draw and exit within the timeout")
                try:
                    data = os.read(fd, 65536)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break
                if not data:
                    break
                if first_frame is None:
                    output.extend(data)
                    if FIRST_DRAW in output:
                        first_frame = time.perf_counter() - started
                        os.write(fd, b"\x03")  # Ctrl+C exits Tide's clean buffer.
            if first_frame is None:
                tail = bytes(output[-1000:]).decode(errors="replace")
                raise RuntimeError(f"Tide did not report a first draw\n{tail}")
            _, status = os.waitpid(pid, 0)
            pid = None
            exit_code = os.waitstatus_to_exitcode(status)
            if exit_code != 0:
                raise RuntimeError(f"Tide exited with status {exit_code}")
            return first_frame
        finally:
            os.close(fd)
            if pid is not None:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("cwd", type=Path)
    parser.add_argument("file", nargs="?")
    args = parser.parse_args()
    binary = str(args.binary.resolve(strict=True))
    cwd = args.cwd.resolve(strict=True)
    for _ in range(3):
        print(f"first-frame {run(binary, cwd, args.file) * 1000:.1f} ms")
