#!/usr/bin/env python3
"""Reproducible faithful bddicken/languages Levenshtein benchmark for Heme par_map."""

import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BENCH_DIR = ROOT / "benchmarks" / "levenshtein_par"
WORDS = BENCH_DIR / "words.txt"
EXPECTED = "554324"


def run_cmd(cmd, **kwargs):
    subprocess.run(cmd, check=True, **kwargs)


def measure(binary: Path, passes: int, trials: int) -> tuple[float, float, str]:
    per_pass = []
    last_out = ""
    for _ in range(trials):
        t0 = time.perf_counter()
        out = subprocess.check_output(
            [str(binary), str(passes), str(WORDS)], text=True
        ).strip()
        dt_ms = (time.perf_counter() - t0) * 1000.0
        if out != EXPECTED:
            raise RuntimeError(f"{binary} returned {out!r}, expected {EXPECTED!r}")
        last_out = out
        per_pass.append(dt_ms / passes)
    return statistics.median(per_pass), min(per_pass), last_out


def main() -> int:
    passes = int(sys.argv[1]) if len(sys.argv) > 1 else 20
    trials = int(sys.argv[2]) if len(sys.argv) > 2 else 3

    run_cmd(["cargo", "build", "--release", "--bin", "heme"], cwd=ROOT)
    heme = ROOT / "target" / "release" / "heme"

    with tempfile.TemporaryDirectory(prefix="heme-lev-bench-") as tmp:
        tmp_path = Path(tmp)
        c_bin = tmp_path / "lev_c"
        rs_bin = tmp_path / "lev_rs"
        heme_seq = tmp_path / "lev_heme_seq"
        heme_par = tmp_path / "lev_heme_par"

        run_cmd(["clang", "-O3", str(BENCH_DIR / "bench.c"), "-o", str(c_bin)])
        run_cmd(["rustc", "-O", str(BENCH_DIR / "bench.rs"), "-o", str(rs_bin)])
        run_cmd([str(heme), "llvm", str(BENCH_DIR / "bench_seq.heme"), "-o", str(heme_seq)])
        run_cmd([str(heme), "llvm", str(BENCH_DIR / "bench.heme"), "-o", str(heme_par)])

        print(f"Levenshtein benchmark ({os.cpu_count()} CPUs, {passes} passes x {trials} trials, expected={EXPECTED})")
        print(f"{'Implementation':22s} | {'Median ms/pass':>14s} | {'Min ms/pass':>11s} | {'Output':>8s}")
        print("-" * 66)
        results = {}
        for label, binary in [
            ("C (-O3, scalar)", c_bin),
            ("Rust (-O, scalar)", rs_bin),
            ("Heme LLVM (seq)", heme_seq),
            ("Heme LLVM (par_map)", heme_par),
        ]:
            med, mn, out = measure(binary, passes, trials)
            results[label] = med
            print(f"{label:22s} | {med:14.2f} | {mn:11.2f} | {out:>8s}")

        speedup_vs_seq = results["Heme LLVM (seq)"] / results["Heme LLVM (par_map)"]
        speedup_vs_c = results["C (-O3, scalar)"] / results["Heme LLVM (par_map)"]
        print("-" * 66)
        print(f"par_map speedup vs Heme seq: {speedup_vs_seq:.2f}x")
        print(f"par_map speedup vs C (-O3) : {speedup_vs_c:.2f}x")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
