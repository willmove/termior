#!/usr/bin/env python3
"""Compare desktop Termior executables on macOS using a real, isolated zsh PTY."""

import argparse
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import statistics
import subprocess
import tempfile
import time


# EPOCHREALTIME uses the same clock as time.time(). Timestamp inside zsh so
# Python's polling interval cannot inflate the measured protocol round trip.
PROFILE = r"""
zmodload zsh/datetime
print -r -- "$EPOCHREALTIME" > "$HOME/start"
function probe_cursor() {
    local reply
    /bin/stty -echo -icanon
    printf '\033[6n'
    IFS= read -r -d R -t 4 reply
    local timestamp=$EPOCHREALTIME
    /bin/stty echo icanon
    print -r -- "$timestamp $reply" > "$HOME/$1"
}
if [[ "$PROFILE_CASE" = query-profile ]]; then probe_cursor query; fi
if [[ "$PROFILE_CASE" = *-profile ]]; then /bin/sleep 0.2; fi
function precmd() {
    probe_cursor reply
    unfunction precmd
}
"""

CASES = ("nfr", "normal", "slow-profile", "query-profile", "slow-agent")


def cursor_response(path, start):
    raw = path.read_text()
    match = re.fullmatch(r"([\d.]+) \x1b\[\d+;\d+\n", raw)
    if not match:
        raise RuntimeError(f"Invalid cursor response: {raw!r}")
    return (float(match[1]) - start) * 1000


def measure(binary, case, home):
    env = {k: v for k, v in os.environ.items() if not k.startswith("TERMIOR_")}
    env.update(HOME=str(home), ZDOTDIR=str(home), TMPDIR=str(home), SHELL="/bin/zsh",
               TERMIOR_DATA_DIR=str(home), PROFILE_CASE=case)
    (home / ".zshenv").touch()
    (home / ".zshrc").write_text(PROFILE)
    if case != "normal":
        env["TERMIOR_NFR_MEASURE"] = "1"
    if case == "fresh-copy":
        # A new file for every run, on the temporary volume. File copying
        # itself is outside the timer. The OS and its caches are left alone.
        binary = shutil.copy(binary, home / "termior")
    task = home / "agent-tasks" / "test"
    if case == "slow-agent":
        task.mkdir(parents=True)
        # A local stand-in that stalls for 500 ms then exits without an ACP reply.
        (task / "backend-binding.json").write_text(json.dumps(dict(
            task_id="test", backend_id="acp", backend_session_id="demo",
            queryable=True, program="/bin/sleep", args=["0.5"], project_dir=str(home))))

    times = {}
    buf = b""
    start = time.time()
    clock = time.monotonic()
    with subprocess.Popen([binary, str(Path.cwd())], env=env, stdout=subprocess.PIPE,
                          bufsize=0) as app, selectors.DefaultSelector() as selector:
        try:
            selector.register(app.stdout, selectors.EVENT_READ)
            while time.monotonic() - clock < 12:
                for key, _ in selector.select(0.005):
                    buf += os.read(key.fd, 4096)
                    elapsed = (time.monotonic() - clock) * 1000
                    if "entry_estimate" not in times:
                        # The phase timestamp is measured from main. Pipe delivery
                        # and scheduling contribute to this estimate. Never subtract
                        # it from the headline spawn-to-frame or readiness times.
                        settings = re.search(rb"TERMIOR_NFR_PHASE settings=([0-9.]+)\n", buf)
                        if settings:
                            times["entry_estimate"] = elapsed - float(settings[1])
                    if "frame" not in times and b"TERMIOR_NFR_FIRST_FRAME\n" in buf:
                        times["frame"] = elapsed
                        ready = re.search(rb"TERMIOR_NFR_PHASE window_ready=([0-9.]+)\n", buf)
                        if ready:
                            times["main_to_window"] = float(ready[1])
                if app.poll() is not None:
                    raise RuntimeError(f"{binary} exited early ({app.returncode})")
                reply = home / "reply"
                if "dsr" not in times and reply.exists() and reply.read_bytes().endswith(b"\n"):
                    times["shell"] = (float((home / "start").read_text()) - start) * 1000
                    times["dsr"] = cursor_response(reply, start)
                    if case == "query-profile":
                        times["query"] = cursor_response(home / "query", start)
                if "dsr" not in times or (case != "normal" and "frame" not in times):
                    continue
                if case == "normal" and time.monotonic() - clock < 0.5:
                    # A shell can now answer before AppKit has even opened
                    # the window. Give normal startup time to finish as well.
                    continue
                if case == "slow-agent" and not (task / "recovery.json").exists():
                    continue  # Check recovery actually ran, outside the timing interval.
                if "frame" in times:
                    times["both"] = max(times["frame"], times["dsr"])
                return {k: round(v, 1) for k, v in times.items()}
            raise TimeoutError(f"{binary} {case}: {times}, stdout: {buf[-1024:]!r}")
        finally:
            if app.poll() is None:
                app.terminate()
                try:
                    app.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    app.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--fresh-copies", action="store_true",
                        help="Also launch each executable from a new copy in every round")
    args = parser.parse_args()
    if args.runs < 1 or not Path("/bin/zsh").is_file():
        parser.error("Requires /bin/zsh and at least one run")
    binaries = [str(path.resolve(strict=True)) for path in args.binaries]
    cases = CASES + ("fresh-copy",) if args.fresh_copies else CASES
    results = {b: {case: [] for case in cases} for b in binaries}
    warmup = {}
    for i in range(args.runs + 1):
        for case in cases if i else ("nfr",):
            for binary in binaries if i % 2 else reversed(binaries):
                with tempfile.TemporaryDirectory() as tmp:
                    times = measure(binary, case, Path(tmp))
                if i:
                    results[binary][case].append(times)
                else:
                    warmup[binary] = times
                time.sleep(0.15)

    medians = {}
    for binary, cases in results.items():
        medians[binary] = {
            case: {key: round(statistics.median(row[key] for row in rows), 1)
                   for key in rows[0]} for case, rows in cases.items()
        }
    print(json.dumps(dict(median_ms=medians, warmup_ms=warmup, samples_ms=results), indent=2))


if __name__ == "__main__":
    main()
