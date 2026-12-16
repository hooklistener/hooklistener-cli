"""Generate offline review captures from a copy of the current checkout."""

import base64
import gzip
import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
WORK = REPO / "target" / "ux-audit"
CASES = {"Demo data": 3, "Worst case": 21, "Empty": 0, "One": 1, "1,284 events": 1284}
PROBES = [
    "--json",
    "--json config show",
    "config show --json",
    "--json org list",
    "--json org list --ids",
    "endpoint list --ids --json",
    "endpoint list --ids",
    "org list --ids",
    "--json login",
    "--json completions bash",
    "--json tunnel --org northwind list",
    "--json tunnel list --org northwind",
    "--json tunnel stauts",
    "--json tunnel --check list",
    "--json tunnel 0 --check",
    "--json tunnel 3000 --capture-replay",
    "--json tunnel list --limit 0",
    "--json listen",
    "--json inbox wait test --timeout 90m",
    "--json inbox wait test --code --link",
    "--json inbox wait test --code",
    "--json anon tunnel 3000 --ttl 30s",
    "--json endpoint requests ep --page-size 101",
    "--json inbox emails em --page-size 101",
    "--json tunnel prepare --target http://localhost:3000/path?debug=1",
]


def build_fixture_tests():
    WORK.mkdir(exist_ok=True, parents=True)
    for path in ("Cargo.toml", "Cargo.lock"):
        shutil.copy(REPO / path, WORK)
    for path in ("src", "fixtures"):
        shutil.copytree(REPO / path, WORK / path, dirs_exist_ok=True)
    ui = WORK / "src/ui.rs"
    anchor = "mod tests {"
    original = ui.read_text()
    assert original.count(anchor) == 1
    ui.write_text(original.replace(anchor, anchor + "\n" + (HERE / "fixtures.rs").read_text()))
    # Expose two private table printers only inside the disposable test crate.
    for module, printer in [("cases", "print_cases"), ("static_tunnel", "print_static_tunnels")]:
        path = WORK / "src/commands" / (module + ".rs")
        path.write_text(path.read_text().replace("fn " + printer + "(", "pub(crate) fn " + printer + "("))

    cargo = ["cargo", "test", "--offline", "--locked", "--release", "--no-run", "--message-format=json"]
    build = subprocess.run(cargo, cwd=WORK, stdout=subprocess.PIPE, text=True)
    exe = None
    for line in build.stdout.splitlines():
        msg = json.loads(line)
        if msg["reason"] == "compiler-message":
            print(msg["message"]["rendered"])
        if msg.get("executable") and msg["target"]["name"] == "hooklistener":
            exe = msg["executable"]
    build.check_returncode()
    assert exe
    return exe


def capture_fixtures(exe, env):
    def test(name, **extra):
        command = [exe, "--exact", "ui::tests::ux_audit::" + name, "--nocapture", "--test-threads=1"]
        result = subprocess.run(command, cwd=WORK, env={**env, **extra}, stdout=subprocess.PIPE, text=True)
        if result.returncode or "1 passed" not in result.stdout:
            raise RuntimeError(result.stdout[:3000])
        return result.stdout

    for name in ["behavior", "screens", "performance"]:
        log = test(name)
        print(log, flush=True)
        (WORK / (name + ".log")).write_text(log)

    frames = json.loads((WORK / "frames.json").read_text())
    tables = {}
    for width in sorted({s.split("x")[0] for s in frames}):
        for label, count in CASES.items():
            output = test("cli_tables", COLUMNS=width, AUDIT_COUNT=str(count))
            for block in output.split("@@")[1:-1]:
                name, content = block.split("\n", 1)
                tables.setdefault(width + "/" + label, {})[name] = content
        for n in [50, 51]:
            page = test("cli_tables", COLUMNS=width, AUDIT_COUNT=str(n))
            assert f"PAGE 1/{1 if n == 50 else 2}  PAGE SIZE 50  TOTAL {n}" in page
    verify_layouts(frames, tables)
    return frames, tables


def verify_layouts(frames, tables):
    """Check the rendered text, including compact variants and scroll endpoints."""
    request_id = "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f"
    sizes = {key.split("/")[0] for key in frames}
    assert {"40x12", "60x18", "80x24", "92x24", "120x36", "240x60"} <= sizes
    for size in sizes:
        width, height = size.split("x")
        for label in CASES:
            for name, rows in frames[f"{size}/{label}"].items():
                assert len(rows) == int(height), (size, label, name)
            assert tables[f"{width}/{label}"], (width, label)
        views = frames[f"{size}/Worst case"]
        checks = {
            "Tunnel": ["created", "deleted", "OPTIONS"],
            "Find ID": [request_id, "1/1" if width == "40" else "1 of 1"],
            "Response · End": ["validation issue 31"],
            "Stored body": ["Preview"],
            "Stored export": ["Off", "JSON"],
            "History gap": ["42 skipped"],
            "Forward result": ["503 HTTP error"],
            "Forward result · End": ["END-OF-BATCH"],
            "No matches": ["No matching requests"],
            "Delivery status": ["Failed", "Connection refused by local handler"],
            "Actions": ["Off", "Copy URL", "Copy ID"],
        }
        demo = frames[f"{size}/Demo data"]["Expanded"]
        shown = " ".join(span[1] for row in demo for span in row)
        assert "billing_queue_unavailable" in shown, (size, "Expanded")
        if int(width) >= 120 and int(height) >= 20:
            checks["Expanded"] = ["│", "Response headers", "Same route", "Full details"]
            for token in ("req-0005", "Invoice queue is full", "200", "503"):
                assert token in shown, (size, "Expanded", token)
        for name, expected in checks.items():
            text = "\n".join("".join(span[1] for span in row) for row in views[name])
            for token in expected:
                assert token in text.replace("Copy request ", "Copy "), (size, name, token)
        for command in ["inbox list", "endpoint list", "org list"]:
            assert request_id in tables[f"{width}/Worst case"][command], (width, command)


def capture_commands(env):
    subprocess.run(["cargo", "build", "--offline", "--locked"], cwd=REPO, check=True)
    cli = REPO / "target/debug/hooklistener"

    def run(args, closed=False):
        if closed:
            reader, writer = os.pipe()
            os.close(reader)
            with os.fdopen(writer, "wb") as stream:
                p = subprocess.run([cli, *args], env=env, text=True, timeout=10,
                                   stdout=stream, stderr=subprocess.PIPE)
        else:
            p = subprocess.run([cli, *args], env=env, text=True, timeout=10, capture_output=True)
        return dict(exit=p.returncode, stdout=(p.stdout or "").replace(env["HOME"], "~"),
                    stderr=p.stderr.replace(env["HOME"], "~"))

    helps = {}

    def visit(path):
        item = run([*path, "--help"])
        assert item["exit"] == 0 and not item["stderr"]
        content = item["stdout"]
        helps[" ".join(["hooklistener", *path])] = content
        if "\nCommands:\n" in content:
            section = content.split("\nCommands:\n")[1].split("\n\n")[0]
            for name in re.findall(r"^  ([a-z][a-z-]+) ", section, re.M):
                if name != "help":
                    visit([*path, name])

    visit([])
    probes = {args: run(args.split()) for args in PROBES}
    guide = probes["(no arguments)"] = run([])
    assert guide["exit"] == 0 and not guide["stderr"]
    assert "hooklistener tunnel 3000" in guide["stdout"] and "hooklistener --help" in guide["stdout"]
    assert probes["--json config show"] == probes["config show --json"]
    for shell in ["bash", "zsh", "fish", "elvish", "powershell"]:
        result = run(["completions", shell])
        assert result["exit"] == 0 and "hooklistener" in result["stdout"]
    for args in ["--json config show", "--json org list", "completions bash"]:
        probes[args + "  # stdout reader closed"] = run(args.split(), closed=True)
    for label, probe in probes.items():
        assert probe["exit"] in (0, 1, 2) and "panicked" not in probe["stderr"], (label, probe)
        if "reader closed" in label:
            assert probe["exit"] == int("org list" in label), (label, probe)
        elif "--json" in label:
            result = json.loads(probe["stdout"])
            assert not probe["stderr"]
            if probe["exit"] == 2:
                assert result["error"]["code"] == "usage_error", (label, probe)
            elif probe["exit"]:
                assert not result["ok"] and result["error"]["code"] != "command_failed", (label, probe)
    assert probes["--json tunnel --org northwind list"] == probes["--json tunnel list --org northwind"]
    return helps, probes


def package(raw):
    encoded = json.dumps(base64.b64encode(gzip.compress(raw, mtime=0)).decode())
    out = WORK / "index.html"
    out.write_text((HERE / "viewer.html").read_text().replace("/*CAPTURES*/null", encoded))
    print(out)


if __name__ == "__main__":
    exe = build_fixture_tests()
    with tempfile.TemporaryDirectory(dir=WORK) as home:
        env = dict(HOME=home, PATH=os.environ["PATH"], NO_COLOR="1")
        frames, tables = capture_fixtures(exe, env)
        helps, probes = capture_commands(env)
    report = dict(frames=frames, tables=tables, helps=helps, probes=probes)
    print(sum(map(len, frames.values())), "frames,", sum(map(len, tables.values())),
          "command outputs,", len(helps), "help pages,", len(probes), "CLI checks")
    raw = json.dumps(report, ensure_ascii=False, separators=(",", ":")).encode()
    (WORK / "captures.json").write_bytes(raw)
    package(raw)
