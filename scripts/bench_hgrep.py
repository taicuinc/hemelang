#!/usr/bin/env python3
"""Compare hgrep with other fixed-string grep implementations on a directory tree.

Usage: python3 scripts/bench_hgrep.py CORPUS HGREP [BGREP [BIGFILE]]
Output correctness is checked before timing. Timings are interleaved wall-clock
milliseconds with stdout redirected to /dev/null.
"""

import os
import statistics
import subprocess
import sys
import time


def main() -> int:
    if len(sys.argv) < 3:
        print("usage: bench_hgrep.py CORPUS HGREP [BGREP [BIGFILE]]", file=sys.stderr)
        return 2
    corpus, heme = sys.argv[1], sys.argv[2]
    tools = [("heme", heme), ("rg", "rg")]
    if len(sys.argv) > 3:
        tools.insert(1, ("bgrep", sys.argv[3]))

    cases = [
        ("files", ["--files", corpus]),
        ("files-with-matches", ["-l", "fn ", corpus]),
        ("count", ["-c", "fn ", corpus]),
        ("tree-scan-no-match", ["unlikelyneedlexyz", corpus]),
        ("tree-print-common", ["fn ", corpus]),
    ]
    if len(sys.argv) > 4:
        bigfile = sys.argv[4]
        cases.extend([
            ("big-scan-no-match", ["unlikelyneedlexyz", bigfile]),
            ("big-print-common", ["zzz", bigfile]),
        ])

    failed = False
    for case_name, args in cases:
        print(f"\n{case_name}")
        counts = {}
        outputs = {}
        for name, tool in tools:
            proc = subprocess.run([tool] + args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            counts[name] = (proc.returncode, len(proc.stdout), proc.stdout.count(b"\n"))
            outputs[name] = proc.stdout
        print("counts", counts)
        if len(set(counts.values())) != 1:
            print("ERROR: exit status or output shape differs", file=sys.stderr)
            failed = True
        baseline_name, baseline = "rg", outputs["rg"]
        for name, output in outputs.items():
            if name != baseline_name:
                if case_name.startswith("big-"):
                    same_output = output == baseline
                else:
                    same_output = sorted(output.splitlines()) == sorted(baseline.splitlines())
                if not same_output:
                    print(f"ERROR: {name} output lines differ from {baseline_name}", file=sys.stderr)
                    failed = True

        timings = {name: [] for name, _ in tools}
        for _ in range(7):
            for name, tool in tools:
                start = time.perf_counter()
                subprocess.run([tool] + args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                timings[name].append((time.perf_counter() - start) * 1000.0)
        for name, values in timings.items():
            print(
                name,
                "median",
                round(statistics.median(values), 2),
                "min",
                round(min(values), 2),
                "all",
                [round(value, 1) for value in values],
            )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
