#!/usr/bin/env python3
"""Linux PTY smoke. Run under xvfb-run with the path to a desktop binary."""
import argparse
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import tempfile
import time
import tty


def query(position):
    os.write(1, b"\x1b[" + position + b"H\x1b[6n")
    reply = b""
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if select.select([0], [], [], 1)[0]:
            chunk = os.read(0, 128)
            if not chunk:
                break
            reply = (reply + chunk)[-256:]
            if b"\x1b[" + position + b"R" in reply:
                return
    raise RuntimeError(f"PTY did not acknowledge cursor at {position!r}")


def shell():
    # Executed as the terminal's child. Raw input exposes device status
    # replies without requiring an Enter key or echoing a response back.
    home = Path(__file__).resolve().parent
    expected = json.loads(os.environ["TERMIOR_TEST_EXPECTED_GALLIVM_PERF"])
    if os.environ.get("GALLIVM_PERF") != expected:
        (home / "renderer-env-changed").touch()
        return
    tty.setraw(0)
    query(b"3;5")
    # Start cat only after every restored PTY has answered its first query.
    ready = home / f"ready-{os.getpid()}"
    ready.touch()
    deadline = time.monotonic() + 30
    while not (home / "start").exists():
        if time.monotonic() > deadline:
            raise RuntimeError("Other PTYs did not become ready")
        time.sleep(0.01)
    index = sorted(home.glob("ready-*")).index(ready)
    subprocess.run(["cat", str(home / "output.log")], check=True)
    query(f"4;{9 + index}".encode())
    (home / f"success-{os.getpid()}").touch()


def seed_four_panes(root, workspace):
    def column(first, second):
        return {"kind": "split", "direction": "down", "ratio": 0.5,
                "first": {"kind": "pane", "id": first},
                "second": {"kind": "pane", "id": second}}

    split = {"kind": "split", "direction": "right", "ratio": 0.5,
             "first": column(1, 4), "second": column(2, 3)}
    tab = {"id": 1, "kind": "terminal", "title": "PTY smoke",
           "cwd": str(workspace), "project_dir": str(workspace),
           "private_terminal": False, "terminal_hidden": False,
           "layout": {"root": split, "focused": 4, "next_id": 5},
           "state_generation": 0}
    state = {"root": str(workspace), "tabs": [tab], "active": 1,
             "sidebar_visible": False, "sidebar_panel": "explorer",
             "composer_visible": False, "ai_tools_running": 0, "next_tab_id": 2}
    (root / "Termior-workspaces.json").write_text(json.dumps(state), encoding="utf-8")


def check(binary, root, panes):
    probe = root / "termior-pty-probe"
    shutil.copyfile(__file__, probe)
    probe.chmod(0o700)
    settings = {"version": 3, "automatic_updates": False,
                "terminal": {"shell_detection": {"manual": {"path": str(probe)}}}}
    (root / "Termior-settings.json").write_text(json.dumps(settings), encoding="utf-8")
    block = b"\x1b[32m INFO \x1b[0m sample log line 01234567890123456789012345678\r\n" * 4096
    size = 50 * 1024 * 1024
    with (root / "output.log").open("wb") as log:
        while log.tell() + len(block) <= size:
            log.write(block)
        log.write(b" " * (size - log.tell()))
    workspace = root / "workspace"
    workspace.mkdir()
    if panes == 4:
        seed_four_panes(root, workspace)
    env = {k: v for k, v in os.environ.items() if not k.startswith("TERMIOR_")}
    env.update(TERMIOR_DATA_DIR=str(root), TERMIOR_WORKSPACE=str(workspace))
    # The application can tune Mesa, but a PTY should see the caller's
    # original choice (including an explicitly empty value or no value).
    env["TERMIOR_TEST_EXPECTED_GALLIVM_PERF"] = json.dumps(env.get("GALLIVM_PERF"))
    with subprocess.Popen([binary], cwd=workspace, env=env) as app:
        try:
            for phase in ("ready", "success"):
                deadline = time.monotonic() + (30 if phase == "ready" else 60 * panes)
                while len(list(root.glob(f"{phase}-*"))) < panes:
                    if (root / "renderer-env-changed").exists():
                        raise RuntimeError("Termior changed GALLIVM_PERF in its PTY")
                    if app.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(f"{panes} PTY smoke failed or timed out at {phase}")
                    time.sleep(0.1)
                if phase == "ready":
                    (root / "start").touch()
            print(f"TERMIOR_PTY_CAT_OK bytes={size * panes} replies={2 * panes} panes={panes}",
                  flush=True)
        finally:
            if app.poll() is None:
                app.terminate()
                try:
                    app.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    app.kill()


if __name__ == "__main__":
    if Path(__file__).name == "termior-pty-probe":
        shell()
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("--panes", type=int, choices=(1, 4), default=1)
        args = parser.parse_args()
        with tempfile.TemporaryDirectory(prefix="termior-pty-") as folder:
            check(args.binary.resolve(strict=True), Path(folder), args.panes)
