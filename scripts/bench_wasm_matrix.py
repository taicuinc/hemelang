#!/usr/bin/env python3
"""Reproducible wasm32/wasm64 benchmark + capability matrix for Heme.

Compares, per workload:
  - Heme WASM32 (`heme compile --target wasm32`)
  - Heme WASM64 (`heme compile --target wasm64`, memory64)
  - Rust WASM32 reference (`rustc -O --target wasm32-unknown-unknown`), where a
    `bench_wasm.rs` fixture exists
  - Native reference points (Heme direct ELF, C gcc -O3, Rust rustc -O) where
    meaningful, clearly labeled as not apples-to-apples with in-process WASM

Engines:
  - wasmtime Python bindings (in-process, Python host imports)
  - wasmtime Rust host (`benchmarks/wasm_host`), which provides native-code
    host imports so host-call cost is not dominated by Python FFI trampolines

Capabilities audited:
  - scalar recursion/loops, memory/arrays, string/composite, host calls,
    startup + module size, large-memory (>4 GiB) addressing (memory64)
  - honest reporting of where wasm64 is slower for sub-4 GiB workloads

Losses and failures are reported, never hidden. Nothing here tunes workloads
to favor Heme; fixtures are shared verbatim across implementations.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BENCH_DIR = ROOT / "benchmarks"
WASM_HOST = BENCH_DIR / "wasm_host" / "target" / "release" / "wasm_host"


@dataclass(frozen=True)
class Workload:
    name: str
    category: str
    arg: str | None
    rust_wasm: bool
    native_refs: bool
    bigmem: bool = False
    host_call: bool = False
    note: str = ""
    fixture: str | None = None


WORKLOADS: list[Workload] = [
    Workload("exit42", "startup/module-size", None, False, True,
             note="minimal module: instantiation + module bytes"),
    Workload("fib_argv", "scalar", "30", True, True),
    Workload("tak_argv", "scalar", "24", True, True),
    Workload("sum_argv", "scalar", "20000000", True, True),
    Workload("lcg_mix_argv", "scalar", "20000000", True, True),
    Workload("sieve_argv", "memory", "200000", True, True),
    Workload("array_sum_argv", "memory", "3000000", True, True,
             note="12 MB array; wasm32 previously documented as unsupported (stale)"),
    Workload("str_scan_argv", "string/composite", "4000", False, True),
    Workload("str_concat_argv", "string/composite", "10000", False, True),
    Workload("tree_enum_argv", "string/composite", "18", True, True,
             note="recursive enum tree build+sum, depth 18 (allocation + match heavy)"),
    Workload("host_print_argv", "host-call", "100000", True, True, host_call=True,
             note="100k print host calls; Python-host numbers dominated by FFI trampoline"),
    Workload("host_clock_argv", "host-call", "100000", True, True, host_call=True,
             note="100k clock_monotonic_ns host calls"),
    Workload("bigmem_probe", "large-memory", "1200000000", False, True, bigmem=True,
             note="1.2e9 i32 (4.8 GiB) sparse array; requires >32-bit addressing"),
    Workload("bigmem_control", "large-memory", "500000000", False, True, bigmem=True,
             note="control: 500M i32 (2 GiB) sparse array — fits in wasm32; same fixture as bigmem_probe", fixture="bigmem_probe"),
]


def sh(cmd: list[str], check=True, capture=True) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, check=check, capture_output=capture, text=True)


def median_of(samples: list[float]) -> float:
    return statistics.median(samples) if samples else float("nan")


def compile_heme(heme: Path, src: Path, out: Path, target: str) -> None:
    sh([str(heme), "compile", str(src), "-o", str(out), "--target", target])


def compile_rust_wasm(src: Path, out: Path) -> bool:
    r = sh(["rustc", "-O", "--target", "wasm32-unknown-unknown", "--crate-type", "cdylib",
            "-C", "lto=yes", "-C", "link-args=--allow-undefined", str(src), "-o", str(out)], check=False)
    return r.returncode == 0


def run_host_once(binary: Path, wasm: Path, arg: str | None) -> dict | None:
    cmd = [str(binary), str(wasm), arg if arg is not None else "-", "1"]
    r = sh(cmd, check=False)
    if r.returncode != 0:
        return {"error": (r.stderr or r.stdout).strip().splitlines()[-1] if (r.stderr or r.stdout).strip() else "error"}
    m = dict(re.findall(r"(\w+)=([\d.]+)", r.stdout.strip()))
    return {
        "result": int(float(m.get("result", -1))),
        "mean_ms": float(m["mean_ms"]),
        "compile_ms": float(m["compile_ms"]),
    }


def run_host_timed(binary: Path, wasm: Path, arg: str | None, reps: int, wasmi: bool = False) -> dict | None:
    """reps separate fresh store+instance+run cycles in one process; returns mean/min over reps."""
    cmd = [str(binary)] + (["--wasmi"] if wasmi else []) + [str(wasm), arg if arg is not None else "-", str(reps)]
    r = sh(cmd, check=False)
    if r.returncode != 0:
        errlines = (r.stderr or "").strip().splitlines()
        return {"error": errlines[-1] if errlines else "error"}
    m = dict(re.findall(r"(\w+)=([\d.]+)", r.stdout.strip()))
    return {
        "result": int(float(m.get("result", -1))),
        "mean_ms": float(m["mean_ms"]),
        "min_ms": float(m["min_ms"]),
        "compile_ms": float(m["compile_ms"]),
    }


def run_python_wasm(wasmtime_mod, engine, wasm: Path, arg: str | None, rounds: int) -> dict:
    times = []
    result = None
    error = None
    try:
        module = wasmtime_mod.Module(engine, wasm.read_bytes())
    except Exception as e:  # module may not even parse (e.g. memory64 disabled)
        return {"error": str(e)}
    for _ in range(rounds):
        try:
            t0 = time.perf_counter()
            store = wasmtime_mod.Store(engine)
            imports = []
            for imp in module.imports:
                if imp.name == "arg_count":
                    imports.append(wasmtime_mod.Func(store, imp.type, lambda: 2))
                elif imp.name == "arg":
                    imports.append(wasmtime_mod.Func(store, imp.type, lambda _i: 0))
                elif imp.name == "print":
                    imports.append(wasmtime_mod.Func(store, imp.type, lambda _p: None))
                elif imp.name in ("clock_monotonic_ns", "sys_clock_gettime_ns"):
                    imports.append(wasmtime_mod.Func(store, imp.type, lambda: time.monotonic_ns()))
                else:
                    raise RuntimeError(f"unsupported import {imp.name}")
            inst = wasmtime_mod.Instance(store, module, imports)
            fn = inst.exports(store)["run"]
            res = fn(store) if arg is None else fn(store, int(arg))
            times.append((time.perf_counter() - t0) * 1000.0)
            result = int(res)
        except Exception as e:
            error = str(e).strip().splitlines()[-1]
            break
    if error:
        return {"error": error}
    return {"result": result, "median_ms": median_of(times), "min_ms": min(times)}


def compile_native(workdir: Path, wl: Workload) -> dict[str, Path]:
    """Build native reference binaries; returns name -> path."""
    out = {}
    d = BENCH_DIR / (wl.fixture or wl.name)
    c = d / "bench.c"
    rs = d / "bench.rs"
    if c.exists():
        p = workdir / f"{wl.name}-c"
        if sh(["gcc", "-O3", str(c), "-o", str(p)], check=False).returncode == 0:
            out["C gcc -O3 (native process)"] = p
    if rs.exists():
        p = workdir / f"{wl.name}-rs"
        if sh(["rustc", "-O", str(rs), "-o", str(p)], check=False).returncode == 0:
            out["Rust rustc -O (native process)"] = p
    return out


def run_native_timed(binary: Path, arg: str | None, rounds: int) -> dict:
    times = []
    code = None
    argv = [str(binary)] + ([arg] if arg is not None else [])
    for _ in range(rounds):
        t0 = time.perf_counter()
        proc = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        times.append((time.perf_counter() - t0) * 1000.0)
        code = proc.returncode
    return {"exit": code, "median_ms": median_of(times), "min_ms": min(times)}


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--rounds", type=int, default=9)
    ap.add_argument("--host-reps", type=int, default=5)
    ap.add_argument("--only", type=str, default=None)
    ap.add_argument("--json", type=str, default=None)
    ap.add_argument("--no-python-engine", action="store_true")
    ap.add_argument("--no-native", action="store_true")
    ap.add_argument("--wasmi-bigmem", action="store_true",
                    help="Opt in to running the 4.8 GiB bigmem probe in wasmi. Off by default because wasmi eagerly zero-commits grown memory (multi-GiB RSS + seconds), risking OOM on small machines.")
    args = ap.parse_args()

    heme = ROOT / "target" / "release" / "heme"
    if not heme.exists():
        raise SystemExit("build heme first: cargo build --release")
    if not WASM_HOST.exists():
        print("building rust wasmtime host...", file=sys.stderr)
        sh(["cargo", "build", "--release"], capture=False, check=True) if False else None
        r = subprocess.run(["cargo", "build", "--release"], cwd=WASM_HOST.parent, capture_output=True)
        if r.returncode != 0:
            raise SystemExit("failed to build wasm_host: " + r.stderr.decode()[-500:])

    wasmtime_mod = None
    engine = None
    if not args.no_python_engine:
        try:
            import wasmtime as wt
            cfg = wt.Config()
            # wasmtime-python enables memory64 in recent versions by default;
            # if not, wasm64 rows will record a parse error honestly.
            wasmtime_mod = wt
            engine = wt.Engine(cfg)
        except ImportError:
            print("warning: python wasmtime not installed; skipping python-engine rows", file=sys.stderr)

    only = set(args.only.split(",")) if args.only else None
    results = {}
    env_info = {
        "os": platform.platform(),
        "cpu": platform.processor() or "unknown",
        "machine": platform.machine(),
        "python": platform.python_version(),
        "gcc": sh(["gcc", "--version"], check=False).stdout.splitlines()[0] if sh(["gcc","--version"],check=False).returncode==0 else "missing",
        "rustc": sh(["rustc", "--version"], check=False).stdout.strip(),
        "heme_git": sh(["git", "rev-parse", "--short", "HEAD"], check=False).stdout.strip(),
    }

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        for wl in WORKLOADS:
            if only and wl.name not in only:
                continue
            print(f"[{wl.name}]", file=sys.stderr)
            entry: dict = {"category": wl.category, "arg": wl.arg, "note": wl.note, "wasm": {}, "native": {}}
            src = BENCH_DIR / (wl.fixture or wl.name) / "bench.heme"
            # compile heme wasm32/wasm64
            for target in ("wasm32", "wasm64"):
                out = tmp / f"{wl.name}-{target}.wasm"
                t0 = time.perf_counter()
                r = sh([str(heme), "compile", str(src), "-o", str(out), "--target", target], check=False)
                compile_ms = (time.perf_counter() - t0) * 1000.0
                if r.returncode != 0:
                    entry["wasm"][f"heme {target}"] = {"compile_error": r.stderr.strip()[-300:]}
                    continue
                row = {"module_bytes": out.stat().st_size, "heme_compile_ms": compile_ms}
                # wasmtime rust host
                timed = run_host_timed(WASM_HOST, out, wl.arg, 1 if wl.bigmem else args.host_reps)
                row["wasmtime_rust_host"] = timed
                if wl.bigmem and not args.wasmi_bigmem:
                    row["wasmi_rust_host"] = {"error": "skipped: wasmi eagerly commits grown memory (multi-GiB RSS); opt in with --wasmi-bigmem"}
                else:
                    row["wasmi_rust_host"] = run_host_timed(WASM_HOST, out, wl.arg, 1 if wl.bigmem or wl.host_call else max(1, args.host_reps // 2), wasmi=True)
                # python engine
                if wasmtime_mod is not None:
                    row["wasmtime_python"] = run_python_wasm(wasmtime_mod, engine, out, wl.arg, 1 if wl.bigmem else args.rounds)
                entry["wasm"][f"heme {target}"] = row
            # rust wasm32 reference
            rw = BENCH_DIR / wl.name / "bench_wasm.rs"
            if wl.rust_wasm and rw.exists():
                out = tmp / f"{wl.name}-rust32.wasm"
                if compile_rust_wasm(rw, out):
                    row = {"module_bytes": out.stat().st_size}
                    row["wasmtime_rust_host"] = run_host_timed(WASM_HOST, out, wl.arg, args.host_reps)
                    row["wasmi_rust_host"] = run_host_timed(WASM_HOST, out, wl.arg, max(1, args.host_reps // 2), wasmi=True)
                    if wasmtime_mod is not None:
                        row["wasmtime_python"] = run_python_wasm(wasmtime_mod, engine, out, wl.arg, 1 if wl.bigmem else args.rounds)
                    entry["wasm"]["rust wasm32 (reference)"] = row
                else:
                    entry["wasm"]["rust wasm32 (reference)"] = {"compile_error": "rustc failed"}
            # native references
            if wl.native_refs and not args.no_native:
                for name, binary in compile_native(tmp, wl).items():
                    rounds = 3 if wl.bigmem else args.rounds
                    entry["native"][name] = run_native_timed(binary, wl.arg, rounds)
                heme_native = tmp / f"{wl.name}-heme-elf"
                r = sh([str(heme), "native", str(src), "-o", str(heme_native)], check=False)
                if r.returncode == 0:
                    rounds = 3 if wl.bigmem else args.rounds
                    entry["native"]["Heme direct ELF (native process)"] = run_native_timed(heme_native, wl.arg, rounds)
            results[wl.name] = entry

    # cross-target consistency: wasm results must match each other and the
    # native process exit codes (exit codes are truncated to 8 bits by the OS,
    # which matches the `& 127` fixture convention).
    consistency = {}
    for name, entry in results.items():
        wasm_results = set()
        for row in entry["wasm"].values():
            for eng in ("wasmtime_rust_host", "wasmi_rust_host", "wasmtime_python"):
                data = row.get(eng)
                if isinstance(data, dict) and "result" in data:
                    wasm_results.add(data["result"] & 0xFF)
        native_exits = {row["exit"] & 0xFF for row in entry.get("native", {}).values() if "exit" in row and row["exit"] is not None and row["exit"] >= 0}
        ok = len(wasm_results) <= 1 and (not native_exits or wasm_results <= native_exits or not wasm_results)
        consistency[name] = {
            "wasm_results": sorted(wasm_results),
            "native_exit_codes": sorted(native_exits),
            "consistent": ok,
        }
    report = {"environment": env_info, "workloads": results, "consistency": consistency}
    if args.json:
        Path(args.json).write_text(json.dumps(report, indent=2))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
