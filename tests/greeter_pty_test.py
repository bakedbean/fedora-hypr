#!/usr/bin/env python3
"""Runs fh-greeter in a pty with a stub tuigreet and checks the arguments it ends up with."""
import fcntl, os, pty, struct, sys, tempfile, termios

LOGO = open("/usr/share/fedora-hypr/logo.txt", encoding="utf-8").read().rstrip("\n")


def run(rows, cols, fh_path="/usr/share/fedora-hypr"):
    with tempfile.TemporaryDirectory() as tmp:
        stub, out = f"{tmp}/tuigreet", f"{tmp}/args"
        with open(stub, "w") as f:
            f.write(f'#!/bin/bash\nprintf "%s\\0" "$@" >{out}\n')
        os.chmod(stub, 0o755)
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        pid = os.fork()
        if pid == 0:
            for fd in (0, 1, 2):
                os.dup2(slave, fd)
            env = dict(os.environ, PATH=f"{tmp}:/usr/bin", FH_PATH=fh_path, LC_ALL="C")
            os.execve("/usr/bin/fh-greeter", ["fh-greeter"], env)
        os.waitpid(pid, 0)
        os.close(master), os.close(slave)
        return open(out, encoding="utf-8").read().split("\0")[:-1]


def value(args, flag):
    return args[args.index(flag) + 1]


wide = run(75, 240)
assert value(wide, "--greeting") == LOGO
# tuigreet's text area is the width minus twice (padding + 1); any narrower and it wraps the wordmark
inner = int(value(wide, "--width")) - 2 * (int(value(wide, "--container-padding")) + 1)
assert inner == max(map(len, LOGO.split("\n"))), f"text area is {inner} columns"

for args in (run(25, 80), run(75, 93), run(0, 0), run(75, 240, "/nonexistent")):
    assert "--greeting" not in args and "--width" not in args, args
    assert value(args, "--cmd") == "uwsm start -e -D Hyprland hyprland.desktop"
assert value(wide, "--cmd") == "uwsm start -e -D Hyprland hyprland.desktop"
print("greeter_pty_test: ok")
