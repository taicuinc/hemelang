"""Compare checked byte counting on identical binary input. Time whole processes."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
NEEDLES = (0, 10, 255, 32, 97, 13, 127, 128, 65, 8, 99, 90, 9, 1, 240, 44)


def digest(path):
    with Path(path).open("rb") as f:
        sha = hashlib.sha256()
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            sha.update(chunk)
        return sha.hexdigest()


def measure(commands, path, expected, rounds, *, named=False):
    # Warm up each binary and file pages, then rotate the starting position.
    samples = {key: [] for key in commands}
    order = list(commands)
    env = {**os.environ, "LC_ALL": "C"}
    expected_fields = [str(expected).encode()]
    if named:
        commands = {key: [*argv, path] for key, argv in commands.items()}
        expected_fields.extend(os.fsencode(path).split())
    with path.open("rb") as stream:
        for rnd in range(-1, rounds):
            start = rnd % len(order)
            for name in order[start:] + order[:start]:
                stream.seek(0)
                t0 = time.perf_counter_ns()
                result = subprocess.run(commands[name], stdin=subprocess.DEVNULL if named else stream,
                                        capture_output=True, env=env, check=True)
                elapsed = time.perf_counter_ns() - t0
                if result.stderr or result.stdout.split() != expected_fields:
                    raise RuntimeError(f"{name} returned {result.stdout[:120]!r}, expected {expected}")
                if rnd >= 0:
                    samples[name].append(elapsed)
    return {"expected": expected, "samples_ns": samples,
            "median_ms": {k: statistics.median(v) / 1e6 for k, v in samples.items()},
            "binary_sha256": {k: digest(cmd[0]) for k, cmd in commands.items()}}


def peak_bytes(command, path, expected):
    # wait4 isolates this child's maximum RSS from the compiler and earlier
    # measurements. Darwin reports bytes and Linux reports KiB.
    with tempfile.TemporaryFile() as out:
        with subprocess.Popen([*command, path], stdin=subprocess.DEVNULL, stdout=out,
                              stderr=out, env={**os.environ, "LC_ALL": "C"}) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        out.seek(0)
        if child.returncode or out.read().split() != [str(expected).encode(), *os.fsencode(path).split()]:
            raise RuntimeError(f"incorrect output during memory measurement from {command}")
    return usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)


def large_lines(path, commands, rounds):
    from bench_cli_tools import write_hawk_corpus

    write_hawk_corpus(path)
    with path.open("rb") as f:
        expected = sum(chunk.count(b"\n") for chunk in iter(lambda: f.read(1024 * 1024), b""))
    result = measure(commands, path, expected, rounds, named=True)
    result.update(bytes=path.stat().st_size, input_sha256=digest(path))
    result["peak_rss_bytes"] = {
        name: [peak_bytes(command, path, expected) for _ in range(3)]
        for name, command in commands.items()
    }
    return result


def large_search(path, compiler, rg, before, rounds):
    from bench_cli_tools import bench_case, EFFECTS

    binary = path.parent / "hgrep"
    subprocess.run([compiler, "llvm", ROOT / "examples/hgrep.heme", "--strict", "--allow",
                    EFFECTS["hgrep"], "-o", binary], check=True, stdout=subprocess.DEVNULL)
    tools = {"hgrep": binary, "rg": rg}
    if before:
        tools["hgrep_before"] = before.resolve()
    os.environ.pop("RIPGREP_CONFIG_PATH", None)
    os.environ["LC_ALL"] = "C"
    cases = []
    for name, mode in [("count", "-c"), ("numbered", "-n")]:
        # Match the entire second field. Both programs must produce identical
        # bytes on every invocation, including the final line number.
        args = {tool: ["-F", mode, ",123,", "$CSV"] for tool in tools}
        cases.append(bench_case((name, args, None), rounds, tools, {"$CSV": path}))
    return {"rg": subprocess.check_output([rg, "--version"], text=True).splitlines()[0],
            "binary_sha256": {key: digest(exe) for key, exe in tools.items()}, "cases": cases}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--heme", default=os.environ.get("HEME_BIN", ROOT / "target/release/heme"))
    parser.add_argument("--before-hwc", type=Path, help="previous hwc executable, for the line count")
    parser.add_argument("--large-lines", action="store_true",
                        help="also measure named-file time and peak RSS on the 16 million row CSV")
    parser.add_argument("--large-search", action="store_true",
                        help="include --large-lines and compare hgrep with ripgrep on the same CSV")
    parser.add_argument("--before-hgrep", type=Path, help="previous hgrep executable for --large-search")
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("rounds must be positive")
    compiler = shutil.which(str(args.heme))
    wc = shutil.which("wc")
    if not compiler or not wc:
        parser.error("build Heme and put wc on PATH")
    if args.before_hgrep and not args.large_search:
        parser.error("--before-hgrep requires --large-search")
    rg = shutil.which("rg")
    if args.large_search and not rg:
        parser.error("--large-search requires rg on PATH")
    with tempfile.TemporaryDirectory(prefix="heme-byte-count-") as tmp:
        root = Path(tmp)
        for source, name in [(HERE / "bench.heme", "heme"), (ROOT / "examples/hwc.heme", "hwc")]:
            subprocess.run([compiler, "llvm", source, "--strict", "--allow", "args,fs",
                            "-o", root / name], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["cargo", "build", "--release", "--locked", "--offline", "--quiet",
                        "--manifest-path", HERE / "Cargo.toml", "--target-dir", root / "cargo"],
                       env={**os.environ, "RUSTFLAGS": "-C target-cpu=native"}, check=True)
        rust = root / "cargo/release/count-reference"
        counts = {"heme": [root / "heme"], "heme_scalar": [root / "heme", "scalar"],
                  "rust_iter": [rust], "rust_memchr": [rust, "memchr"]}
        lines = {"hwc": [root / "hwc", "-l"], "wc": [wc, "-l"]}
        if args.before_hwc:
            lines["hwc_before"] = [args.before_hwc.resolve(), "-l"]

        # All byte values, dense hits, readable input, and an unaligned tail.
        block = bytes(range(256)) + b"abc 123 def ghi\n" * 16
        data = block * 32768 + block[:317]
        path = root / "input"
        path.write_bytes(data)
        expected = sum((b + 1) * data.count(b) for b in NEEDLES)
        report = {
            "platform": platform.platform(), "rounds": args.rounds,
            "method": "wall time including startup and I/O, rotating order, one warmup per command",
            "rustflags": "-C target-cpu=native", "rust_profile": "release",
            "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(),
            "clang": subprocess.check_output(["clang", "--version"], text=True).splitlines()[0],
            "heme_sha256": digest(compiler), "input_sha256": digest(path), "bytes": len(data),
            "sources": {name: digest(HERE / name) for name in
                        ("bench.heme", "bench.rs", "Cargo.toml", "Cargo.lock", "measure.py")},
            "tool_sources": {name: digest(ROOT / name) for name in
                             ("examples/hwc.heme", "examples/hgrep.heme", "scripts/bench_cli_tools.py")},
            "needles": NEEDLES, "chunk_bytes": 262144,
            "count": measure(counts, path, expected, args.rounds),
            "lines": measure(lines, path, data.count(10), args.rounds),
        }
        if args.large_lines or args.large_search:
            path = root / "hawkbig.csv"
            report["file"] = large_lines(path, lines, args.rounds)
            if args.large_search:
                report["search"] = large_search(path, compiler, rg, args.before_hgrep, args.rounds)
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"{report['bytes']} bytes, medians of {args.rounds} runs including startup and I/O")
        tests = ("count", "lines", "file") if "file" in report else ("count", "lines")
        for test in tests:
            if test == "file":
                print(f"{report[test]['bytes']} bytes, median peak RSS from 3 separate runs")
            for name, ms in report[test]["median_ms"].items():
                rss = ""
                if test == "file":
                    peak = statistics.median(report[test]["peak_rss_bytes"][name])
                    rss = f" {peak / 1048576:9.2f} MiB"
                print(f"{test:7} {name:14} {ms:9.3f} ms{rss}")
        for case in report.get("search", {}).get("cases", []):
            for name, stats in case["tools"].items():
                print(f"{case['case']:7} {name:14} {stats['median_ms']:9.3f} ms")


if __name__ == "__main__":
    main()
