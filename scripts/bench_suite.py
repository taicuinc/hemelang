#!/usr/bin/env python3
"""Reproducible multi-language benchmark suite for Heme.

Compares:
  - Heme direct x86-64 ELF (`heme native`)
  - Heme LLVM IR + clang -O3 static no-libc (`heme llvm`)
  - Heme WebAssembly via Python `wasmtime` (`heme compile`), where applicable
  - C (`gcc -O3`, plus `-s` stripped size comparison for startup)
  - C++ (`g++ -O3`, plus `-s` stripped size comparison for startup)
  - Rust (`rustc -O`, plus `-C strip=symbols` size comparison for startup)

All native timings include OS process creation (fork/exec/exit); per-process
peak RSS is measured in a separate pass via GNU `/usr/bin/time -f %M`. WASM
timings run inside the Python `wasmtime` host (pre-compiled `Module`, fresh
`Store` + `Instance` + exported `run` call per round) and are labeled separately
because they do not incur OS process creation.

Every workload verifies identical exit codes / return values across all targets.
Losses are labeled as clearly as wins.
"""
from __future__ import annotations

import argparse
import importlib.metadata
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
BENCH_DIR = ROOT / "benchmarks"


@dataclass(frozen=True)
class Workload:
    name: str
    category: str
    arg: str | None
    wasm_supported: bool
    wasm_note: str
    description: str


WORKLOADS: list[Workload] = [
    Workload(
        name="exit42",
        category="startup",
        arg=None,
        wasm_supported=True,
        wasm_note="in-process instantiation + run()",
        description="Minimal process startup and exit(42); also compares stripped C/C++/Rust binary sizes.",
    ),
    Workload(
        name="fib_static",
        category="recursion",
        arg=None,
        wasm_supported=True,
        wasm_note="in-process instantiation + run() (unmemoized bootstrap WASM)",
        description="Compile-time literal fib(30) & 127 (measures constant folding / partial evaluation vs runtime recursion).",
    ),
    Workload(
        name="fib_argv",
        category="recursion",
        arg="30",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(30) (unmemoized bootstrap WASM)",
        description="Runtime argv fib(30) & 127 (Heme native/LLVM apply automatic unary memoization; C/C++/Rust/WASM do not).",
    ),
    Workload(
        name="tak_argv",
        category="recursion",
        arg="24",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(24)",
        description="Runtime argv Takeuchi tak(24, 16, 8) & 127 (3-arg unmemoized recursion; tests raw call/recursion overhead).",
    ),
    Workload(
        name="sum_argv",
        category="loops",
        arg="20000000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(20000000)",
        description="Runtime argv wrapping 32-bit sum(0..20,000,000) & 127 (reducible integer loop).",
    ),
    Workload(
        name="lcg_mix_argv",
        category="loops",
        arg="20000000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(20000000)",
        description="Runtime argv 20,000,000-step LCG + XOR/shift mix (non-reducible data-dependent integer loop).",
    ),
    Workload(
        name="levenshtein_argv",
        category="dynamic programming",
        arg="4096",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(4096)",
        description="Runtime argv Levenshtein edit distance over two deterministic 4096-byte strings using rolling rows.",
    ),
    Workload(
        name="levenshtein_bitparallel_argv",
        category="dynamic programming",
        arg="4096",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(4096)",
        description="Runtime argv exact Levenshtein edit distance over the same 4096-byte strings using banded multiword 64-bit Myers with Ukkonen doubling.",
    ),
    Workload(
        name="sieve_argv",
        category="arrays",
        arg="200000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(200000) (800 KB array)",
        description="Runtime argv Sieve of Eratosthenes up to 200,000 (mutable i32 array, indexed reads/writes, bounds checks).",
    ),
    Workload(
        name="array_sum_argv",
        category="arrays",
        arg="3000000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(3000000) (12 MB array uses dynamically grown WASM linear memory)",
        description="Runtime argv allocate 3,000,000 i32 (12 MB), fill (i & 7) + 1, and sum.",
    ),
    Workload(
        name="str_scan_argv",
        category="strings",
        arg="4000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(4000)",
        description="Runtime argv 4,000 passes over a 1,024-byte string built via concat doubling (byte scan + periodic substring ==).",
    ),
    Workload(
        name="str_concat_argv",
        category="strings",
        arg="10000",
        wasm_supported=True,
        wasm_note="in-process instantiation + run(10000)",
        description="Runtime argv 10,000 iterations of string concat + substring + equality + byte index (Heme bump-allocates without freeing).",
    ),
]


def cmd_version(cmd: list[str]) -> str:
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
        line = (proc.stdout or proc.stderr).strip().splitlines()
        return line[0] if line else "unknown"
    except FileNotFoundError:
        return "not installed"


def cpu_info() -> tuple[str, int]:
    model = platform.processor() or "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                model = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    return model, os.cpu_count() or 1


def git_rev() -> str:
    try:
        out = subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT, text=True).strip()
        dirty = subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, text=True).strip()
        return f"{out}{'-dirty' if dirty else ''}"
    except Exception:
        return "unknown"


def run_process_timed(argv: list[str]) -> tuple[float, int]:
    """Run a child process directly and return (wall_ms, exit_code)."""
    start = time.perf_counter()
    proc = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    wall_ms = (time.perf_counter() - start) * 1000.0
    return wall_ms, proc.returncode


def measure_peak_rss_kib(argv: list[str], runs: int = 3) -> int | None:
    """Measure true child peak RSS (KiB) via GNU `/usr/bin/time -f %M` (separate from timing)."""
    time_bin = Path("/usr/bin/time")
    if not time_bin.exists():
        return None
    samples: list[int] = []
    for _ in range(runs):
        proc = subprocess.run(
            [str(time_bin), "-f", "%M", *argv],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            check=False,
        )
        lines = [ln.strip() for ln in proc.stderr.splitlines() if ln.strip().isdigit()]
        if lines:
            samples.append(int(lines[-1]))
    return int(statistics.median(samples)) if samples else None


def percentile(sorted_vals: list[float], p: float) -> float:
    if not sorted_vals:
        return 0.0
    idx = (len(sorted_vals) - 1) * p
    lo = int(idx)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    return sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac


def summarize(samples: list[float]) -> dict[str, float]:
    s = sorted(samples)
    med = statistics.median(s)
    q1 = percentile(s, 0.25)
    q3 = percentile(s, 0.75)
    return {
        "median_ms": med,
        "iqr_ms": q3 - q1,
        "min_ms": s[0],
        "max_ms": s[-1],
    }


def measure_compile(cmd: list[str], rounds: int) -> float:
    # Warmup compile
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    times = []
    for _ in range(rounds):
        t0 = time.perf_counter()
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        times.append((time.perf_counter() - t0) * 1000.0)
    return statistics.median(times)


def run_wasm_once(wasmtime_mod: Any, engine: Any, module: Any, arg: str | None) -> tuple[float, int]:
    t0 = time.perf_counter()
    store = wasmtime_mod.Store(engine)
    imports = []
    for imp in module.imports:
        if imp.name == "arg_count":
            imports.append(wasmtime_mod.Func(store, imp.type, lambda: 2 if arg is not None else 1))
        elif imp.name == "arg":
            imports.append(wasmtime_mod.Func(store, imp.type, lambda _idx: 0))
        elif imp.name == "print":
            imports.append(wasmtime_mod.Func(store, imp.type, lambda _ptr: None))
        else:
            raise RuntimeError(f"unsupported WASM import: {imp.module}.{imp.name}")
    instance = wasmtime_mod.Instance(store, module, imports)
    fn = instance.exports(store)["run"]
    res = fn(store) if arg is None else fn(store, int(arg))
    wall_ms = (time.perf_counter() - t0) * 1000.0
    return wall_ms, int(res)


def verdict_label(ratio: float) -> str:
    if ratio < 0.95:
        return "WIN"
    if ratio <= 1.05:
        return "TIE"
    return "LOSS"


def resolve_heme_binary(explicit: str | None) -> tuple[Path, str]:
    if explicit:
        p = Path(explicit).resolve()
        if not p.exists():
            raise SystemExit(f"heme binary not found at {p}")
        return p, "explicit"
    rel = ROOT / "target" / "release" / "heme"
    if rel.exists():
        return rel, "release"
    dbg = ROOT / "target" / "debug" / "heme"
    if dbg.exists():
        return dbg, "debug"
    raise SystemExit("heme binary not found; run `cargo build --release` first")


def main() -> None:
    parser = argparse.ArgumentParser(description="Reproducible Heme multi-language benchmark suite")
    parser.add_argument("--rounds", type=int, default=15, help="Interleaved execution rounds per workload (default: 15)")
    parser.add_argument("--compile-rounds", type=int, default=5, help="Compile-time measurement rounds (default: 5)")
    parser.add_argument("--only", type=str, default=None, help="Comma-separated workload names to run")
    parser.add_argument("--heme", type=str, default=None, help="Path to heme compiler binary")
    parser.add_argument("--no-wasm", action="store_true", help="Disable WASM benchmarks")
    parser.add_argument("--no-llvm", action="store_true", help="Disable Heme LLVM benchmarks")
    parser.add_argument("--json", type=str, default=None, help="Optional path to write full JSON results")
    args = parser.parse_args()

    heme_bin, heme_profile = resolve_heme_binary(args.heme)
    has_clang = (not args.no_llvm) and (shutil.which("clang") is not None)
    wasmtime_mod = None
    wasmtime_ver = "not installed"
    if not args.no_wasm:
        try:
            import wasmtime as wt  # type: ignore

            wasmtime_mod = wt
            wasmtime_ver = importlib.metadata.version("wasmtime")
        except Exception:
            wasmtime_mod = None

    selected = WORKLOADS
    if args.only:
        wanted = {w.strip() for w in args.only.split(",") if w.strip()}
        selected = [w for w in WORKLOADS if w.name in wanted]
        if not selected:
            raise SystemExit(f"no workloads matched --only={args.only}")

    cpu_model, cpu_cores = cpu_info()
    env_info = {
        "os": platform.platform(),
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "cpu_cores": cpu_cores,
        "git_rev": git_rev(),
        "heme_bin": str(heme_bin.relative_to(ROOT)) if heme_bin.is_relative_to(ROOT) else str(heme_bin),
        "heme_profile": heme_profile,
        "gcc": cmd_version(["gcc", "--version"]),
        "g++": cmd_version(["g++", "--version"]),
        "clang": cmd_version(["clang", "--version"]),
        "rustc": cmd_version(["rustc", "--version"]),
        "wasmtime_py": wasmtime_ver,
        "rounds": args.rounds,
        "compile_rounds": args.compile_rounds,
    }

    print("# Heme Benchmark Suite Results\n")
    print("## Environment\n")
    for k, v in env_info.items():
        print(f"- **{k}**: `{v}`")
    print()

    all_results: dict[str, Any] = {"env": env_info, "workloads": {}, "stripped_startup": {}, "compiler_scale": {}}

    with tempfile.TemporaryDirectory(prefix="heme-bench-suite-") as td:
        tmp = Path(td)

        for wl in selected:
            wdir = BENCH_DIR / wl.name
            heme_src = wdir / "bench.heme"
            c_src = wdir / "bench.c"
            cpp_src = wdir / "bench.cpp"
            rs_src = wdir / "bench.rs"

            targets: list[tuple[str, str, Path, list[str]]] = [
                ("Heme direct ELF", "native", tmp / f"{wl.name}-heme-native", [str(heme_bin), "native", str(heme_src), "-o", str(tmp / f"{wl.name}-heme-native")]),
            ]
            if has_clang:
                targets.append(
                    ("Heme LLVM clang -O3", "native", tmp / f"{wl.name}-heme-llvm", [str(heme_bin), "llvm", str(heme_src), "-o", str(tmp / f"{wl.name}-heme-llvm")])
                )
            targets.extend(
                [
                    ("C gcc -O3", "native", tmp / f"{wl.name}-c", ["gcc", "-O3", str(c_src), "-o", str(tmp / f"{wl.name}-c")]),
                    ("C++ g++ -O3", "native", tmp / f"{wl.name}-cpp", ["g++", "-O3", str(cpp_src), "-o", str(tmp / f"{wl.name}-cpp")]),
                    ("Rust rustc -O", "native", tmp / f"{wl.name}-rs", ["rustc", "-O", str(rs_src), "-o", str(tmp / f"{wl.name}-rs")]),
                ]
            )
            if wasmtime_mod is not None and wl.wasm_supported:
                targets.append(
                    ("Heme WASM (wasmtime)", "wasm", tmp / f"{wl.name}-heme.wasm", [str(heme_bin), "compile", str(heme_src), "-o", str(tmp / f"{wl.name}-heme.wasm")])
                )

            compile_ms: dict[str, float] = {}
            sizes: dict[str, int] = {}
            for label, _kind, out_path, cmd in targets:
                compile_ms[label] = measure_compile(cmd, args.compile_rounds)
                sizes[label] = out_path.stat().st_size

            # Prepare WASM module once (AOT/JIT compilation in wasmtime happens here,
            # separate from per-round instantiation + execution).
            wasm_engine = None
            wasm_module = None
            if wasmtime_mod is not None and wl.wasm_supported:
                wasm_engine = wasmtime_mod.Engine()
                wasm_module = wasmtime_mod.Module.from_file(wasm_engine, str(tmp / f"{wl.name}-heme.wasm"))

            # Warmup & exit-code agreement check
            expected_code: int | None = None
            for label, kind, out_path, _cmd in targets:
                for _ in range(3):
                    if kind == "native":
                        argv = [str(out_path)] + ([wl.arg] if wl.arg is not None else [])
                        _, code = run_process_timed(argv)
                    else:
                        _, code = run_wasm_once(wasmtime_mod, wasm_engine, wasm_module, wl.arg)
                    if expected_code is None:
                        expected_code = code
                    elif code != expected_code:
                        raise RuntimeError(
                            f"mismatch on {wl.name}: {label} returned {code}, expected {expected_code}"
                        )

            # Interleaved ABBA-style rounds (wall time only, no wrapper overhead)
            times: dict[str, list[float]] = {label: [] for label, _, _, _ in targets}
            for r in range(args.rounds):
                order = targets if (r % 2 == 0) else list(reversed(targets))
                for label, kind, out_path, _cmd in order:
                    if kind == "native":
                        argv = [str(out_path)] + ([wl.arg] if wl.arg is not None else [])
                        dt, code = run_process_timed(argv)
                        if code != expected_code:
                            raise RuntimeError(f"unstable exit code on {wl.name} ({label}): {code} != {expected_code}")
                        times[label].append(dt)
                    else:
                        dt, code = run_wasm_once(wasmtime_mod, wasm_engine, wasm_module, wl.arg)
                        if code != expected_code:
                            raise RuntimeError(f"unstable WASM result on {wl.name}: {code} != {expected_code}")
                        times[label].append(dt)

            # Separate Peak RSS pass using /usr/bin/time -f %M
            rss_kib: dict[str, int | None] = {}
            for label, kind, out_path, _cmd in targets:
                if kind == "native":
                    argv = [str(out_path)] + ([wl.arg] if wl.arg is not None else [])
                    rss_kib[label] = measure_peak_rss_kib(argv)
                else:
                    rss_kib[label] = None

            # Compute summaries and fastest baseline among C / C++ / Rust
            stats: dict[str, dict[str, Any]] = {}
            for label, kind, _out, _cmd in targets:
                s = summarize(times[label])
                s["compile_ms"] = compile_ms[label]
                s["size_bytes"] = sizes[label]
                s["peak_rss_kib"] = rss_kib[label]
                s["kind"] = kind
                stats[label] = s

            baselines = ["C gcc -O3", "C++ g++ -O3", "Rust rustc -O"]
            fastest_baseline_name = min(baselines, key=lambda b: stats[b]["median_ms"])
            fastest_baseline_ms = stats[fastest_baseline_name]["median_ms"]

            print(f"## {wl.name} ({wl.category}, arg={wl.arg if wl.arg is not None else 'none'}, exit={expected_code})\n")
            print(f"{wl.description}\n")
            if not wl.wasm_supported:
                print(f"_WASM note: {wl.wasm_note}._\n")
            print("| implementation | median | IQR | min..max | vs fastest C/C++/Rust | verdict | binary size | peak RSS | compile time |")
            print("|---|---:|---:|---:|---:|---|---:|---:|---:|")
            for label, kind, _out, _cmd in targets:
                st = stats[label]
                ratio = st["median_ms"] / fastest_baseline_ms if fastest_baseline_ms > 0 else 0.0
                if kind == "wasm":
                    verdict = "WASM (in-proc)"
                    ratio_str = f"{ratio:.2f}×*"
                    rss_str = "in-host"
                elif label in baselines:
                    verdict = "baseline" if label != fastest_baseline_name else "fastest baseline"
                    ratio_str = f"{ratio:.2f}×"
                    rss_str = f"{st['peak_rss_kib']:,} KiB" if st["peak_rss_kib"] is not None else "n/a"
                else:
                    verdict = verdict_label(ratio)
                    ratio_str = f"{ratio:.2f}×"
                    rss_str = f"{st['peak_rss_kib']:,} KiB" if st["peak_rss_kib"] is not None else "n/a"
                print(
                    f"| {label} | {st['median_ms']:.3f} ms | {st['iqr_ms']:.3f} ms | "
                    f"{st['min_ms']:.3f}..{st['max_ms']:.3f} ms | {ratio_str} | {verdict} | "
                    f"{st['size_bytes']:,} B | {rss_str} | {st['compile_ms']:.1f} ms |"
                )
            print()

            all_results["workloads"][wl.name] = {
                "category": wl.category,
                "arg": wl.arg,
                "exit_code": expected_code,
                "fastest_baseline": fastest_baseline_name,
                "wasm_note": wl.wasm_note,
                "targets": stats,
            }

            # Stripped binary size comparison on exit42
            if wl.name == "exit42":
                stripped_specs = [
                    ("C gcc -O3 -s (stripped)", ["gcc", "-O3", "-s", str(c_src), "-o", str(tmp / "exit42-c-stripped")], tmp / "exit42-c-stripped"),
                    ("C++ g++ -O3 -s (stripped)", ["g++", "-O3", "-s", str(cpp_src), "-o", str(tmp / "exit42-cpp-stripped")], tmp / "exit42-cpp-stripped"),
                    ("Rust rustc -O -C strip=symbols", ["rustc", "-O", "-C", "strip=symbols", str(rs_src), "-o", str(tmp / "exit42-rs-stripped")], tmp / "exit42-rs-stripped"),
                ]
                print("### Startup binary size comparison (stripped vs unstripped)\n")
                print("| implementation | binary size |")
                print("|---|---:|")
                print(f"| Heme direct ELF | {stats['Heme direct ELF']['size_bytes']:,} B |")
                if has_clang:
                    print(f"| Heme LLVM clang -O3 (static no-libc) | {stats['Heme LLVM clang -O3']['size_bytes']:,} B |")
                if wasmtime_mod is not None:
                    print(f"| Heme WASM module | {stats['Heme WASM (wasmtime)']['size_bytes']:,} B |")
                for sname, scmd, sout in stripped_specs:
                    subprocess.run(scmd, check=True, stdout=subprocess.DEVNULL)
                    sz = sout.stat().st_size
                    all_results["stripped_startup"][sname] = sz
                    print(f"| {sname} | {sz:,} B |")
                print()

        # Compiler-scale compile-time & binary-size check on selfhost/wasm_driver.heme
        driver_src = ROOT / "selfhost" / "wasm_driver.heme"
        if driver_src.exists() and not args.only:
            print("## Compiler-scale build (`selfhost/wasm_driver.heme`)\n")
            print("| backend | median compile time | output size |")
            print("|---|---:|---:|")
            driver_targets: list[tuple[str, list[str], Path]] = [
                ("Heme direct ELF (`heme native`)", [str(heme_bin), "native", str(driver_src), "-o", str(tmp / "wasm-driver-native")], tmp / "wasm-driver-native"),
            ]
            if has_clang:
                driver_targets.append(
                    ("Heme LLVM (`heme llvm`)", [str(heme_bin), "llvm", str(driver_src), "-o", str(tmp / "wasm-driver-llvm")], tmp / "wasm-driver-llvm")
                )
            if not args.no_wasm:
                driver_targets.append(
                    ("Heme WASM (`heme compile`)", [str(heme_bin), "compile", str(driver_src), "-o", str(tmp / "wasm-driver.wasm")], tmp / "wasm-driver.wasm")
                )
            for label, cmd, out_path in driver_targets:
                c_ms = measure_compile(cmd, args.compile_rounds)
                sz = out_path.stat().st_size
                all_results["compiler_scale"][label] = {"compile_ms": c_ms, "size_bytes": sz}
                print(f"| {label} | {c_ms:.1f} ms | {sz:,} B |")
            print()

    if args.json:
        Path(args.json).write_text(json.dumps(all_results, indent=2) + "\n")


if __name__ == "__main__":
    main()
