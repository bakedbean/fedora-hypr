#!/usr/bin/env python3
"""Runs fh-greeter in a pty with a stub tuigreet and checks the arguments it ends up with."""
import fcntl, os, pty, select, signal, struct, tempfile, termios, time

LOGO = open("/usr/share/fedora-hypr/logo.txt", encoding="utf-8").read().rstrip("\n")
DEADLINE = 20


def set_size(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def run(rows, cols, fh_path="/usr/share/fedora-hypr", console=False, takeover=None, power="/nonexistent"):
    """Returns tuigreet's arguments and the script's output. console: pretend to be on /dev/tty1.
    takeover: the size the console changes to once something visible is printed, as the kernel does."""
    with tempfile.TemporaryDirectory() as tmp:
        def stub(name, body):
            with open(f"{tmp}/{name}", "w") as f:
                f.write(f"#!/bin/bash\n{body}\n")
            os.chmod(f"{tmp}/{name}", 0o755)

        stub("tuigreet", f'printf "%s\\0" "$@" >{tmp}/args')
        if console:
            stub("tty", "echo /dev/tty1")
        master, slave = pty.openpty()
        set_size(slave, rows, cols)
        pid = os.fork()
        if pid == 0:
            for fd in (0, 1, 2):
                os.dup2(slave, fd)
            env = dict(os.environ, PATH=f"{tmp}:/usr/bin", FH_PATH=fh_path, FH_POWER_SUPPLY_DIR=power, LC_ALL="C")
            os.execve("/usr/bin/fh-greeter", ["fh-greeter"], env)
        output, end, status = b"", time.monotonic() + DEADLINE, None
        while status is None:
            if time.monotonic() > end:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
                raise SystemExit(f"fh-greeter still running after {DEADLINE} s")
            done, code = os.waitpid(pid, os.WNOHANG)
            if done:
                status = code
            while select.select([master], [], [], 0.02)[0]:
                output += os.read(master, 4096)
            if takeover and b"\x1b[30m." in output:
                set_size(slave, *takeover)
                takeover = None
        os.close(master), os.close(slave)
        assert status == 0, f"exit status {status}"
        with open(f"{tmp}/args", encoding="utf-8") as f:
            return f.read().split("\0")[:-1], output


def value(args, flag):
    return args[args.index(flag) + 1]


def check_plain(args):
    assert "--greeting" not in args and "--width" not in args, args
    assert value(args, "--cmd") == "uwsm start -e -D Hyprland hyprland.desktop"


wide, output = run(75, 240)
assert value(wide, "--greeting") == LOGO
assert value(wide, "--cmd") == "uwsm start -e -D Hyprland hyprland.desktop"
assert output == b"", "console escapes sent to a terminal emulator"
# tuigreet's text area is the width minus twice (padding + 1); any narrower and it wraps the wordmark
inner = int(value(wide, "--width")) - 2 * (int(value(wide, "--container-padding")) + 1)
assert inner == max(map(len, LOGO.split("\n"))), f"text area is {inner} columns"

for size in ((25, 80), (75, 93), (0, 0)):
    check_plain(run(*size)[0])
check_plain(run(75, 240, "/nonexistent")[0])

# on the console: all 16 colours, and the wordmark once the deferred takeover gives the real size
args, output = run(25, 80, console=True, takeover=(75, 240))
assert output.count(b"\x1b]P") == 16 and b"\x1b]P0191724" in output and b"\x1b]PFe0def4" in output, output
assert value(args, "--greeting") == LOGO
# a console that really is 80x25 gets the plain prompt after the bounded wait
check_plain(run(25, 80, console=True)[0])

# the battery: a snapshot after the clock, with the % escaped for tuigreet's strftime; the clock alone without one
CLOCK = "%A %-d %B  %H:%M"


def clock(**supplies):
    """The time format with these power supplies, each given as (capacity, status)."""
    with tempfile.TemporaryDirectory() as power:
        for name, (capacity, status) in supplies.items():
            os.mkdir(f"{power}/{name}")
            for file, text in (("capacity", capacity), ("status", status)):
                if text is not None:
                    with open(f"{power}/{name}/{file}", "w") as f:
                        f.write(text + "\n")
        args, output = run(75, 240, power=power)
        assert output == b"", output
        return value(args, "--time-format")


assert value(wide, "--time-format") == CLOCK
assert clock(BAT1=("83", "Discharging")) == CLOCK + "   Battery 83%%"
assert clock(BAT0=("7", "Charging")) == CLOCK + "   Battery 7%%, charging"
assert clock(BAT1=("100", "Not charging")) == CLOCK + "   Battery 100%%"
assert clock(BAT1=("50", None)) == CLOCK + "   Battery 50%%"
assert clock(BAT0=(None, "Unknown"), BAT1=("60", "Full")) == CLOCK + "   Battery 60%%"
for bad in ({"hid-pen-battery": ("0", "Unknown")}, {"BAT1": ("%Q", "Charging")}, {"BAT1": (None, None)}):
    assert clock(**bad) == CLOCK, bad
print("greeter_pty_test: ok")
