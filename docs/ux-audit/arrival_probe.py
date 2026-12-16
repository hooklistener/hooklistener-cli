"""Unix PTY timings and action identity using only the synthetic App."""
import fcntl
import os
import pty
import re
import select
import struct
import subprocess
import termios
import time
from pathlib import Path

work = Path(__file__).resolve().parents[2] / "target/ux-audit"
exe = max((x for x in (work / "target/release/deps").glob("hooklistener-*")
           if x.is_file() and os.access(x, os.X_OK)), key=lambda x: x.stat().st_mtime)


def check(mode):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    proc = subprocess.Popen([exe, "--exact", "ui::tests::ux_audit::terminal_probe", "--nocapture"],
                            stdin=slave, stdout=slave, stderr=slave, cwd=work,
                            env=dict(HOME=str(work), AUDIT_MODE=mode if mode in ("burst","menu") else "arrival",
                                     TERM="xterm-256color"))
    try:
        start = time.monotonic()
        initial = None
        painted = None
        written = False
        raw = b""
        while time.monotonic() - start < 2:
            if select.select([master], [], [], .002)[0]:
                raw += os.read(master, 65536)
            if mode == "burst":
                if not written and b"/burst" in raw:
                    initial = time.monotonic()
                    os.write(master, b"?")
                    written = True
                if written and b"Keyboard help" in raw:
                    painted = (time.monotonic() - initial) * 1000
                    break
                continue
            if initial is None and b"0000" in raw:
                initial = time.monotonic()
            if initial is None:
                continue
            elapsed = (time.monotonic() - initial) * 1000
            if painted is None and b"NEWEST" in raw:
                painted = elapsed
            if not written and (mode == "early" or painted is not None or mode == "menu" and elapsed >= 90):
                os.write(master, b"p")
                written = True
            if written and painted is not None and elapsed > 100:
                break
        os.write(master, b"q")
        # A burst can leave the terminal driver blocked on a full output buffer.
        # Consume bytes while the reader exits, as a terminal emulator would.
        deadline = time.monotonic() + 3
        while proc.poll() is None and time.monotonic() < deadline:
            if select.select([master], [], [], .01)[0]:
                raw += os.read(master, 65536)
        assert proc.poll() == 0, raw[-700:]
        while select.select([master], [], [], .02)[0]:
            raw += os.read(master, 65536)
        if mode == "burst":
            count = re.search(rb"PROCESSED=(\d+)", raw)
            assert painted is not None and count and 0 < int(count[1]) < 2000, raw[-700:]
            print("burst", count[1].decode(), "arrivals before quit, help painted in", round(painted, 1), "ms")
            return
        expected = b"NEWEST" if mode == "late" else b"000001-order"
        result = re.search(rb'PINNED=Some\("([^"]+)"\)', raw)
        assert result and result[1] == expected, (mode, raw[-700:])
        assert painted is not None, (mode, raw[-700:])
        print(mode, "new row visible after", round(painted), "ms, pinned", result[1].decode())
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


for _ in range(3):
    for case in ["early", "late", "menu", "burst"]:
        check(case)
