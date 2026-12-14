#!/usr/bin/env python3
"""Render bench_wasm_matrix.py JSON output as a Markdown report section."""
from __future__ import annotations

import json
import sys
from pathlib import Path


def fmt_ms(v: float | None) -> str:
    if v is None:
        return "-"
    if v < 0.1:
        return f"{v*1000:.0f} µs"
    return f"{v:.2f} ms"


def cell(row: dict | None, engine: str) -> str:
    if row is None:
        return "-"
    data = row.get(engine)
    if data is None:
        return "-"
    if "error" in data:
        err = data["error"]
        if "unreachable" in err:
            return "TRAP"
        if err.startswith("skipped"):
            return "skipped"
        return "ERR"
    if "compile_error" in row:
        return "compile error"
    return fmt_ms(data.get("mean_ms") or data.get("median_ms"))


def result_of(row: dict | None, engine: str) -> int | None:
    if row is None:
        return None
    data = row.get(engine)
    if data is None or "error" in data:
        return None
    return data.get("result")


def main() -> None:
    report = json.load(open(sys.argv[1] if len(sys.argv) > 1 else "/tmp/wasm_matrix_final.json"))
    out = []
    out.append("| workload | category | heme wasm32 (wasmtime) | heme wasm64 (wasmtime) | rust wasm32 ref (wasmtime) | heme wasm32 (wasmi) | heme wasm64 (wasmi) | fastest native ref | heme wasm32 bytes | heme wasm64 bytes | rust wasm32 bytes |")
    out.append("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    inconsistent = []
    xcons = report.get("consistency", {})
    for name, wl in report["workloads"].items():
        wasm = wl["wasm"]
        h32 = wasm.get("heme wasm32")
        h64 = wasm.get("heme wasm64")
        r32 = wasm.get("rust wasm32 (reference)")
        results = [result_of(h32, "wasmtime_rust_host"), result_of(h64, "wasmtime_rust_host"), result_of(r32, "wasmtime_rust_host")]
        present = [r for r in results if r is not None]
        consistency = "consistent" if len(set(present)) <= 1 else f"MISMATCH {present}"
        if len(set(present)) > 1:
            inconsistent.append(name)
        native = wl.get("native", {})
        best_native = None
        best_name = ""
        for nname, nrow in native.items():
            if nrow.get("median_ms") is not None and "Heme" not in nname:
                if best_native is None or nrow["median_ms"] < best_native:
                    best_native = nrow["median_ms"]
                    best_name = nname.split(" ")[0]
        out.append(
            f"| `{name}` | {wl['category']} | {cell(h32, 'wasmtime_rust_host')} | {cell(h64, 'wasmtime_rust_host')} | {cell(r32, 'wasmtime_rust_host')} | {cell(h32, 'wasmi_rust_host')} | {cell(h64, 'wasmi_rust_host')} | {fmt_ms(best_native)} ({best_name}) | {h32.get('module_bytes', '-') if h32 else '-'} | {h64.get('module_bytes', '-') if h64 else '-'} | {r32.get('module_bytes', '-') if r32 and 'module_bytes' in r32 else '-'} |"
        )
    print("\n".join(out))
    print()
    if xcons:
        bad = [n for n, c in xcons.items() if not c["consistent"]]
        print(f"cross-target + native-exit-code consistency: {'ALL CONSISTENT' if not bad else 'INCONSISTENT: ' + ', '.join(bad)}")
    else:
        print(f"cross-target result consistency: {'ALL CONSISTENT' if not inconsistent else 'MISMATCHES: ' + ', '.join(inconsistent)}")


if __name__ == "__main__":
    main()
