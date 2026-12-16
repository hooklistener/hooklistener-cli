"""Unix PTY exercise with a private loopback HTTP handler and a disposable home."""
import fcntl
import os
import pty
import re
import select
import socket
import struct
import subprocess
import termios
import time
from pathlib import Path
from tempfile import TemporaryDirectory

work = Path(__file__).resolve().parents[2] / "target/ux-audit"
exe = max((x for x in (work / "target/release/deps").glob("hooklistener-*")
           if x.is_file() and os.access(x, os.X_OK)), key=lambda x: x.stat().st_mtime)


def probe(mode, home, server):
    master, slave = pty.openpty()
    rows, cols = (32, 120) if mode == "split" else (24, 80)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    initial_state = termios.tcgetattr(slave)
    proc = subprocess.Popen([exe, "--exact", "ui::tests::ux_audit::terminal_probe", "--nocapture"],
                            stdin=slave, stdout=slave, stderr=slave, cwd=work,
                            env=dict(HOME=home, AUDIT_MODE=mode, AUDIT_PORT=str(server.getsockname()[1]),
                                     TERM="xterm-256color"))
    raw = bytearray()

    def drain(timeout):
        end = time.monotonic() + timeout
        while time.monotonic() < end and select.select([master], [], [], max(0, end-time.monotonic()))[0]:
            raw.extend(os.read(master, 65536))
        return re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]", b"", raw)

    def quit_app():
        started = time.monotonic()
        os.write(master, b"q")
        while proc.poll() is None and time.monotonic() - started < 1:
            drain(.003)
        assert proc.poll() == 0, raw[-500:]
        print(mode, "quit", round((time.monotonic() - started)*1000), "ms")

    try:
        initial = drain(.15)
        if mode == "early":
            assert proc.wait(timeout=2) == 0
        elif mode == "split":
            assert b"503" in initial and b"Same route" in initial, initial[-500:]
            os.write(master, b"]]")
            drain(.1)
            os.write(master, b"d")
            detail = drain(.15)
            # Ratatui can leave a blank cell in place instead of writing a space.
            assert b"req-0001" in detail and re.search(rb"62\s*ms", detail), detail[-800:]
            os.write(master, b"\x1b")
            drain(.1)
            quit_app()
            assert b'SELECTED=Some("req-0001") TAB=3' in drain(.05), raw[-500:]
        elif mode == "tunnel":
            assert b"201" in initial and b"created" in initial, initial[-500:]
            quit_app()
            assert b"LIVE=Some(201) DETAIL=Some(201) row_ms=42 avg_ms=42" in drain(.05)
        elif mode == "paste":
            assert b"Destination URL" in initial
            url = f"http://127.0.0.1:{server.getsockname()[1]}/orders".encode()
            os.write(master, b"\x1b[200~" + url + b"\r\n\x1b[201~")
            assert b"/orders" in drain(.15)
            assert not select.select([server], [], [], .1)[0], "Paste sent a request"
            os.write(master, b"\x1b")
            drain(.1)
            os.write(master, b"\x1b[200~rpq\r\n\x1b[201~")
            drain(.1)
            assert proc.poll() is None, "A pasted shortcut ran"
            quit_app()
        elif mode in ("partial", "cancel"):
            assert b"Replay target" not in initial
            os.write(master, b"fr" if mode == "partial" else b"r")
            assert not select.select([server], [], [], .15)[0], "Unexpected send"
            assert b"Forwarding request" not in drain(.05)
            quit_app()
        else:
            assert b"Destination URL" in initial
            os.write(master, b"\r")
            # A PTY has a small output buffer. Keep consuming progress frames
            # while the single-threaded test runtime establishes the request.
            deadline = time.monotonic() + 3
            while not select.select([server], [], [], 0)[0] and time.monotonic() < deadline:
                drain(.02)
            assert select.select([server], [], [], 0)[0], raw[-800:]
            with server.accept()[0] as connection:
                connection.settimeout(3)
                while not select.select([connection], [], [], 0)[0] and time.monotonic() < deadline:
                    drain(.02)
                assert select.select([connection], [], [], 0)[0], raw[-900:]
                stream = connection.makefile("rb")
                assert stream.readline().strip() == b"POST /orders?tenant=northwind HTTP/1.1"
                headers = {}
                for line in stream:
                    if not line.strip():
                        break
                    k, v = line.split(b":", 1)
                    headers[k.lower()] = v.strip()
                body = stream.read(int(headers[b"content-length"]))
                assert body == b'{"event":"deployment.finished","environment":"production","ok":true}', body
                assert b"Forwarding request" in drain(.2)
                os.write(master, b"rr\r")
                assert not select.select([server], [], [], .05)[0], "Duplicate send"
                if mode == "quit":
                    quit_app()
                else:
                    connection.sendall(b"HTTP/1.1 503 Service Unavailable\r\n"
                                       b"Content-Length: 4\r\nConnection: close\r\n\r\nbusy")
                    after = drain(.2)
                    assert b"503 HTTP error" in after and b"busy" in after, after[-500:]
                    print("503 HTTP error, preview present,", len(body), "request bytes")
                    quit_app()
        drain(.05)
        final_state = termios.tcgetattr(slave)
        # macOS sets the kernel's pending-input bit on returning to canonical mode.
        # It also does this on a bare setraw / tcsetattr round trip.
        for state in (initial_state, final_state):
            state[3] &= ~getattr(termios, "PENDIN", 0)
        assert final_state == initial_state, (mode, "TTY state not restored")
        assert raw.count(b"\x1b[?1049h") == raw.count(b"\x1b[?1049l") == 1
        assert raw.count(b"\x1b[?2004h") == raw.count(b"\x1b[?2004l") == 1
        print(mode, "restored terminal exactly once")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


with TemporaryDirectory(dir=work) as home, socket.socket() as server:
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    server.settimeout(2)
    for mode in ["early", "split", "tunnel", "partial", "cancel", "paste", "listen", "quit"]:
        probe(mode, home, server)
