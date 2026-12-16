#!/usr/bin/env python3
"""fedora-hypr-screensaver in a pty that stands in for an Alacritty window (check.sh runs this).

A stub `alacritty` answers `msg config` by resizing the pty's cells the way Alacritty does: the
font's own cell plus font.offset, never below 1x1. Covers what the crate's unit tests cannot: sizing
the cells, ending on a key, and leaving font, cursor and tty modes as they were.
"""
import fcntl
import os
import pty
import select
import struct
import sys
import tempfile
import termios
import time

STUB = r'''#!/usr/bin/env python3
import fcntl, os, re, struct, sys, termios
if os.environ.get("STUB_FAIL"):
    sys.exit(1)
args = " ".join(sys.argv[1:])
assert args.startswith("msg config -w 7 "), args
if "--reset" in args:
    w, h = 22, 50
else:
    x, y = map(int, re.search(r"font.offset=\{x=(-?\d+),y=(-?\d+)\}", args).groups())
    w, h = max(1, 1 + x), max(1, 4 + y)
with open("/dev/tty") as tty:
    cols, rows = 1920 // w, 1200 // h
    fcntl.ioctl(tty, termios.TIOCSWINSZ, struct.pack("4H", rows, cols, cols * w, rows * h))
with open(os.environ["STUB_LOG"], "a") as log:
    print(w, h, file=log)
'''
DEFAULT = (24, 87, 87 * 22, 24 * 50)


def run(duration, key=None, grow=False, **env):
    """Returns (exit status, seconds, output, cell sizes set, winsize after, tty modes unchanged)."""
    with tempfile.TemporaryDirectory() as tmp:
        with open(f"{tmp}/alacritty", "w") as f:
            f.write(STUB)
        os.chmod(f"{tmp}/alacritty", 0o755)
        go, ready = os.pipe()
        pid, fd = pty.fork()
        if pid == 0:
            os.read(go, 1)                      # until the window has its size
            os.environ.update(env, PATH=f"{tmp}:{os.environ['PATH']}", ALACRITTY_WINDOW_ID="7", STUB_LOG=f"{tmp}/log")
            os.execvp(PROGRAM, [PROGRAM, "--duration", str(duration)])
        first = (23, 80, 80 * 22, 23 * 50) if grow else DEFAULT
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("4H", *first))
        modes = termios.tcgetattr(fd)
        os.write(ready, b"x")
        start, out, after, status = time.monotonic(), b"", None, None
        while status is None:
            assert time.monotonic() - start < 30, "it does not end"
            if grow and time.monotonic() - start > .06:      # only now fullscreen
                fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("4H", *DEFAULT))
                grow = False
            if key and b"\x1b[48;2;" in out:
                os.write(fd, key)
                key = None
            if select.select([fd], [], [], .02)[0]:
                try:
                    out += os.read(fd, 1 << 16)
                except OSError:                 # the last of the output has been read
                    pass
            done, code = os.waitpid(pid, os.WNOHANG)
            if done:
                status = os.waitstatus_to_exitcode(code)
        took = time.monotonic() - start
        while select.select([fd], [], [], .1)[0]:
            try:
                out += os.read(fd, 1 << 16)
            except OSError:
                break
        after = struct.unpack("4H", fcntl.ioctl(fd, termios.TIOCGWINSZ, bytes(8)))
        same = termios.tcgetattr(fd) == modes
        os.close(fd)
        log = open(f"{tmp}/log").read().split("\n")[:-1] if os.path.exists(f"{tmp}/log") else []
        return status, took, out, log, after, same


def shows_cursor(out):
    return out.rfind(b"\x1b[?25h") > out.rfind(b"\x1b[?25l") >= 0


PROGRAM = sys.argv[1] if len(sys.argv) > 1 else "fedora-hypr-screensaver"

status, took, out, cells, after, same = run(2)
assert status == 0, (status, out[-300:])
assert cells[-2:] == ["3 6", "22 50"], cells
assert b"\xe2\x96\x80" in out
assert after == DEFAULT and shows_cursor(out) and same, (after, same)

# the window reaches fullscreen while the cells are being sized
status, took, out, cells, after, same = run(2, grow=True)
assert status == 0 and "3 6" in cells and after == DEFAULT, (status, cells, after)

# Ctrl-C, like any key, ends it with the same clean-up
status, took, out, cells, after, same = run(25, key=b"\x03")
assert status == 0 and took < 10, (status, took)
assert after == DEFAULT and shows_cursor(out) and same, (after, same)

# Alacritty refuses: 2, so that fh-screensaver plays something else
status, took, out, cells, after, same = run(5, STUB_FAIL="1")
assert status == 2 and shows_cursor(out) and same, (status, same)
