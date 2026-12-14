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


def ensure_hawk_corpus(path):
    """Build the deterministic 263 MiB integer CSV corpus used by hawk cases."""
    p = Path(path)
    if p.exists() and p.stat().st_size > 250_000_000:
        return
    rows = []
    state = 1
    with p.open("w") as out:
        for i in range(16_000_000):
            state = (state * 1103515245 + 12345) & 0x7fffffff
            value = (state % 199999) - 99999
            rows.append(f"{i},{value},{i % 97}x\n")
            if len(rows) >= 100_000:
                out.write("".join(rows))
                rows.clear()
        if rows:
            out.write("".join(rows))


def ensure_hjq_corpus(path):
    """Build the deterministic NDJSON access-log corpus used by hjq cases."""
    p = Path(path)
    if p.exists() and p.stat().st_size > 15_000_000:
        return
    with p.open("w") as out:
        rows = []
        for i in range(150_000):
            status = 200 if i % 10 else 500 + (i % 3)
            rows.append(
                '{"id":%d,"user":{"id":%d,"name":"u%d"},"path":"/api/v1/items/%d","status":%d,"ms":%d,"method":"GET","ok":%s}\n'
                % (i, 1000 + i % 500, i % 500, i % 1000, status, (i * 37) % 400 + 1, "true" if status < 400 else "false")
            )
            if len(rows) >= 10_000:
                out.write("".join(rows))
                rows.clear()
        if rows:
            out.write("".join(rows))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--heme-bin", default=str(ROOT / "target" / "release" / "heme"))
    ap.add_argument("--blood-dir", default="/tmp/blood-tools")
    ap.add_argument("--bgrep", default="/tmp/bgrep-install/bgrep")
    ap.add_argument("--rounds", type=int, default=7)
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args()

    hgrep = Path("/tmp/hgrep")
    hfd = Path("/tmp/hfd")
    hdu = Path("/tmp/hdu")
    hawk = Path("/tmp/hawk")
    hjq = Path("/tmp/hjq")
    # Prefer binaries already built by the caller; build missing ones with the Heme compiler.
    # Use the fastest validated Heme backend for each tool when building missing binaries.
    # LLVM currently wins scan/parser-heavy workloads; direct-native wins hdu's syscall-heavy traversal.
    for source, output, backend in [
        ("examples/hgrep.heme", hgrep, "llvm"),
        ("examples/hfd.heme", hfd, "llvm"),
        ("examples/hdu.heme", hdu, "native"),
        ("examples/hawk.heme", hawk, "llvm"),
        ("examples/hjq.heme", hjq, "llvm"),
    ]:
        if not output.exists():
            subprocess.run([args.heme_bin, backend, str(ROOT / source), "-o", str(output)], check=True)

    blood = Path(args.blood_dir)
    bfd = blood / "bfd"
    bdu = blood / "bdu"
    cargo = "/home/ubuntu/.cargo/registry/src"
    cases = []
    grep_cases = [
        ("hgrep-cargo-files-with-matches", None, {
            "hgrep": [str(hgrep), "-l", "fn ", cargo],
            "bgrep": [args.bgrep, "-l", "fn ", cargo],
            "rg": ["rg", "-l", "-F", "fn ", cargo],
        }),
        ("hgrep-cargo-count", None, {
            "hgrep": [str(hgrep), "-c", "fn ", cargo],
            "bgrep": [args.bgrep, "-c", "fn ", cargo],
            "rg": ["rg", "-c", "-F", "fn ", cargo],
        }),
    ]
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

    hawkbig = "/tmp/hawkbig.csv"
    ensure_hawk_corpus(hawkbig)
    sumprog = "{ s += $2 } END { print s }"
    countprog = "END { print NR }"
    awk_cases = [
        ("hawk-big-sum-column", None, {
            "hawk": [str(hawk), "-F,", sumprog, hawkbig],
            "bawk": [str(blood / "bawk"), "-F,", sumprog, hawkbig],
            "mawk": ["mawk", "-F,", sumprog, hawkbig],
            "gawk": ["gawk", "-F,", sumprog, hawkbig],
        }),
        ("hawk-big-count-records", None, {
            "hawk": [str(hawk), countprog, hawkbig],
            "bawk": [str(blood / "bawk"), countprog, hawkbig],
            "mawk": ["mawk", countprog, hawkbig],
            "gawk": ["gawk", countprog, hawkbig],
        }),
    ]

    accesslog = "/tmp/access.ndjson"
    ensure_hjq_corpus(accesslog)
    jqquery = "select(.status >= 400) | {id: .user.id, path, ms}"
    jq_cases = [
        ("hjq-select-project", None, {
            "hjq": [str(hjq), "-c", jqquery, accesslog],
            "bjq": [str(blood / "bjq"), "-c", jqquery, accesslog],
            "jq": ["jq", "-c", jqquery, accesslog],
        }),
    ]

    for name, cwd, commands in grep_cases + fd_cases:
        check_case(name, commands, cwd, lines_bytes)
    for name, cwd, commands in du_cases:
        check_case(name, commands, cwd, lambda p: p.stdout.strip())
    for name, cwd, commands in awk_cases:
        check_case(name, commands, cwd, lambda p: p.stdout.strip())
    for name, cwd, commands in jq_cases:
        check_case(name, commands, cwd, lambda p: p.stdout.strip())

    for name, cwd, commands in grep_cases + fd_cases + du_cases + awk_cases + jq_cases:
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
