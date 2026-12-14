#!/usr/bin/env python3
"""Correctness-gated interleaved benchmarks for Heme CLI tools."""
import argparse, json, statistics, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def run(cmd, cwd=None, capture=False):
    kw = dict(cwd=cwd, stdout=subprocess.PIPE if capture else subprocess.DEVNULL,
              stderr=subprocess.PIPE if capture else subprocess.DEVNULL)
    start = time.perf_counter()
    proc = subprocess.run(cmd, **kw)
    elapsed = (time.perf_counter() - start) * 1000
    return proc, elapsed


def lines_bytes(proc):
    return sorted(proc.stdout.splitlines())


def check_case(name, commands, cwd, compare):
    outputs = {}
    for tool, cmd in commands.items():
        proc, _ = run(cmd, cwd, True)
        if proc.returncode != 0:
            raise RuntimeError(f"{name}/{tool} exited {proc.returncode}: {proc.stderr[:300]!r}")
        outputs[tool] = compare(proc)
    first = next(iter(outputs))
    for tool in list(outputs)[1:]:
        if outputs[tool] != outputs[first]:
            raise RuntimeError(f"{name}: {first} and {tool} outputs differ")
    return outputs[first]


def bench_case(name, commands, cwd, rounds):
    times = {tool: [] for tool in commands}
    for _ in range(rounds):
        for tool, cmd in commands.items():
            _, ms = run(cmd, cwd, False)
            times[tool].append(ms)
    return {
        "case": name,
        "tools": {
            tool: {"median_ms": round(statistics.median(values), 3), "min_ms": round(min(values), 3), "runs": [round(v, 3) for v in values]}
            for tool, values in times.items()
        },
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--heme-bin", default=str(ROOT / "target" / "release" / "heme"))
    ap.add_argument("--blood-dir", default="/tmp/blood-tools")
    ap.add_argument("--rounds", type=int, default=7)
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args()

    hfd = Path("/tmp/hfd")
    hdu = Path("/tmp/hdu")
    # Prefer binaries already built by the caller; build missing ones with the Heme compiler.
    for source, output in [("examples/hfd.heme", hfd), ("examples/hdu.heme", hdu)]:
        if not output.exists():
            subprocess.run([args.heme_bin, "llvm", str(ROOT / source), "-o", str(output)], check=True)

    blood = Path(args.blood_dir)
    bfd = blood / "bfd"
    bdu = blood / "bdu"
    cargo = "/home/ubuntu/.cargo/registry/src"
    cases = []
    fd_cases = [
        ("hfd-synthetic-all", "/tmp", {
            "hfd": [str(hfd), "-H", "-I", "", "fdtree"],
            "bfd": [str(bfd), "-H", "-I", "", "fdtree"],
        }),
        ("hfd-cargo-all", None, {
            "hfd": [str(hfd), "-H", "-I", "", cargo],
            "bfd": [str(bfd), "-H", "-I", "", cargo],
        }),
        ("hfd-cargo-extension", None, {
            "hfd": [str(hfd), "-H", "-I", "-e", "rs", "", cargo],
            "bfd": [str(bfd), "-H", "-I", "-e", "rs", "", cargo],
        }),
    ]
    du_cases = [
        ("hdu-synthetic-summary", None, {
            "hdu": [str(hdu), "-s", "-k", "/tmp/fdtree"],
            "bdu": [str(bdu), "-s", "-k", "/tmp/fdtree"],
            "du": ["du", "-sk", "/tmp/fdtree"],
        }),
        ("hdu-cargo-summary", None, {
            "hdu": [str(hdu), "-s", "-k", cargo],
            "bdu": [str(bdu), "-s", "-k", cargo],
            "du": ["du", "-sk", cargo],
        }),
    ]

    for name, cwd, commands in fd_cases:
        check_case(name, commands, cwd, lines_bytes)
    for name, cwd, commands in du_cases:
        check_case(name, commands, cwd, lambda p: p.stdout.strip())

    for name, cwd, commands in fd_cases + du_cases:
        cases.append(bench_case(name, commands, cwd, args.rounds))

    result = {"rounds": args.rounds, "cases": cases}
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for case in cases:
            print(case["case"])
            values = case["tools"]
            fastest = min(v["median_ms"] for v in values.values())
            for tool, stats in values.items():
                ratio = stats["median_ms"] / fastest
                print(f"  {tool:8s} {stats['median_ms']:8.3f} ms median  {stats['min_ms']:8.3f} ms min  {ratio:.2f}x")


if __name__ == "__main__":
    main()
