"""Compare two or three release builds on one host with the existing NFR probe."""
import itertools
import json
from pathlib import Path
import statistics
import subprocess
import sys


def compare(harness, binaries):
    if len(binaries) not in (2, 3):
        raise ValueError("expected two or three desktop binaries")
    if len(set(binaries)) != len(binaries):
        raise ValueError("each executable must have a distinct path")
    # Each binary runs in every position equally often, including the first.
    orders = list(itertools.permutations(binaries))
    samples = {binary: [] for binary in binaries}
    for order in orders * (6 // len(orders)):
        for binary in order:
            result = subprocess.run(
                [harness, "--binary", binary, "--runs", "1",
                 "--dwell-secs", "20", "--echo-samples", "40"],
                check=True, stdout=subprocess.PIPE,
                text=True, timeout=60,
            )
            run = json.loads(result.stdout)
            if run["kind"] != "Run" or not run["window_active"]:
                raise ValueError(f"missing active-window measurement for {binary}")
            phases = run["phases_ms"]
            sample = {
                "cold_ms": run["cold_start_ms"],
                "event_loop_ms": phases["event_loop"],
                "font_ms": phases["fonts"] - phases["event_loop"],
                "window_ms": phases["window_created"] - phases["before_window"],
                "echo_p99_ms": run["echo_p99_ms"],
                "rss_mib": run["rss_mib"],
                "fps": run["fps"],
            }
            print("sample", binary, json.dumps(sample), flush=True)
            samples[binary].append(sample)
    for binary, runs in samples.items():
        medians = {key: round(statistics.median(r[key] for r in runs), 3)
                   for key in runs[0]}
        print("median", binary, json.dumps(medians))
    return samples


if __name__ == "__main__":
    results = compare(sys.argv[1], sys.argv[2:])
    Path("desktop-comparison.json").write_text(json.dumps(results, indent=2) + "\n")
