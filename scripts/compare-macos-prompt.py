"""Compare late first output in two macOS Release builds using real zsh PTYs.

Run from the project directory with both executable paths. A cursor position
query after a delayed .zshrc detects a blocked UI thread even if the window
is already visible. This measures terminal responsiveness, not screen time.
"""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import time


ZSHRC = r"""
zmodload zsh/datetime
/bin/sleep 0.2
function precmd() {
    unfunction precmd
    local reply
    /bin/stty -echo -icanon
    local sent=$EPOCHREALTIME
    printf '\033[6n'
    IFS= read -r -d R -t 4 reply
    local received=$EPOCHREALTIME
    /bin/stty echo icanon
    print -r -- "$sent $received $reply" > "$HOME/reply"
}
"""


def sample(binary):
    with tempfile.TemporaryDirectory(prefix="termior-prompt-") as directory:
        home = Path(directory)
        (home / ".zshenv").touch()
        (home / ".zshrc").write_text(ZSHRC)
        (home / "Termior-settings.json").write_text(
            json.dumps({"version": 3, "automatic_updates": False})
        )
        env = {k: v for k, v in os.environ.items() if not k.startswith("TERMIOR_")}
        env.update(
            HOME=directory, ZDOTDIR=directory, TMPDIR=directory,
            TERMIOR_DATA_DIR=directory, SHELL="/bin/zsh",
        )
        reply = home / "reply"
        deadline = time.monotonic() + 7
        started = time.time()
        process = subprocess.Popen([binary, Path.cwd()], env=env, stdout=subprocess.DEVNULL)
        try:
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError(f"{binary} exited early with {process.returncode}")
                if reply.exists() and (text := reply.read_text()).endswith("\n"):
                    match = re.fullmatch(r"([\d.]+) ([\d.]+) \x1b\[\d+;\d+\n", text)
                    if not match:
                        return {"error": "invalid or missing cursor position"}
                    sent, received = map(float, match.groups())
                    return {
                        "startup_ms": round((received - started) * 1000, 3),
                        "query_ms": round((received - sent) * 1000, 3),
                    }
                time.sleep(0.003)
            return {"error": "no shell reply within 7 seconds"}
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs=2, type=Path)
    parser.add_argument("--rounds", type=int, default=20)
    args = parser.parse_args()
    binaries = [path.resolve(strict=True) for path in args.binaries]
    if args.rounds < 1 or binaries[0].samefile(binaries[1]):
        parser.error("use two distinct executables and a positive round count")
    rows = {binary: [] for binary in binaries}
    for i in range(args.rounds + 1):
        for binary in binaries[::1 if i % 2 == 0 else -1]:
            row = sample(binary)
            print(json.dumps(dict(binary=str(binary), round=i, warmup=i == 0, **row)),
                  flush=True)
            if i:
                rows[binary].append(row)
            time.sleep(0.1)
    for binary, samples in rows.items():
        times = [row["query_ms"] for row in samples if "query_ms" in row]
        print(json.dumps({
            "binary": str(binary),
            "valid": len(times),
            "errors": len(samples) - len(times),
            "median_query_ms": statistics.median(times) if times else None,
            "max_query_ms": max(times, default=None),
            "over_500_ms": sum(ms > 500 for ms in times),
        }))
    if any("error" in row for samples in rows.values() for row in samples):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
