#!/usr/bin/env python3
"""Render benchmark JSON files as deterministic, standalone SVG charts.

Run with the directory containing cli.json, compiler.json, runner.json and scaling.json.
The original times, never the precomputed ratios or a hand-entered score,
determine dot positions, rankings and every displayed number.
"""
import argparse
from dataclasses import dataclass
from html import escape
import json
import math
from pathlib import Path
import re
import statistics
import subprocess

if __package__:
    from .bench_cli_tools import high_spread
else:
    from bench_cli_tools import high_spread

ROOT = Path(__file__).resolve().parents[1]
DEFAULT = ROOT / "docs/benchmarks/macos-arm64"
W = 1680
INK = "#102c38"
DIM = "#49616c"
RULE = "#d7e2e5"
MUTED = "#667c86"
FAINT = "#f3f7f8"
GREEN = "#00796b"
RUST = "#b44621"
BLUE = "#345ecb"

# All extended CLI cases. Order by subject, keeping related workloads together.
CASES = {
    "hjq-select-project": "Select and project",
    "hjq-slurp-length": "Count all values",
    "hjq-slurp-filtered-count": "Count filtered values",
    "hawk-big-sum-column": "Sum column 2",
    "hawk-big-count-records": "Count records",
    "hwc-csv-lines": "Count lines",
    "hwc-csv-all": "Lines, words and bytes",
    "hdu-synthetic-summary": "Size of generated tree",
    "hdu-cargo-summary": "Size of Cargo tree",
    "hgrep-cargo-files-with-matches": "List matching files",
    "hgrep-cargo-count": "Count matching lines",
    "hfd-synthetic-all": "List generated tree",
    "hfd-cargo-all": "List all Cargo entries",
    "hfd-cargo-extension": "Rust extension",
    "hfd-cargo-default": "Default search",
    "hfd-cargo-smart-case": "Smart case",
    "hfd-cargo-fixed": "Fixed string",
    "hfd-cargo-suffix": "Regex suffix",
    "hfd-cargo-alternation": "Regex alternatives",
    "hfd-cargo-pattern": "Regex character class",
    "hcat-copy": "Copy NDJSON file",
}
PROGRAMS = {
    "exit42": "Process startup",
    "fib_static": "Static Fibonacci",
    "fib_argv": "Fibonacci",
    "tak_argv": "Takeuchi",
    "sum_argv": "Integer sum",
    "lcg_mix_argv": "LCG mix",
    "sieve_argv": "Prime sieve",
    "array_sum_argv": "Array sum",
    "str_scan_argv": "String scan",
    "str_concat_argv": "String concatenation",
}


@dataclass
class Row:
    name: str
    label: str
    times: dict
    reference: str
    variable: bool = False

    @property
    def ratio(self):
        return self.times[self.reference] / self.times["Heme"]

    @property
    def color(self):
        if self.ratio > 1.05:
            return GREEN
        if self.ratio < .95:
            return RUST
        return MUTED


def median(values, count, reported):
    if len(values) != count or not values or not all(math.isfinite(x) and x > 0 for x in values):
        raise ValueError("expected a complete set of positive finite wall times")
    value = statistics.median(values)
    if not math.isclose(value, reported, abs_tol=0.0000051):
        raise ValueError(f"reported median {reported} differs from samples ({value})")
    return value


def ratio_label(x):
    return f"{x:.2f}×" if x < 10 else f"{x:.1f}×"


def ms(x, digits=2):
    return f"{x:,.{digits}f}"


class Page:
    def __init__(self, height, title, subtitle, info, number):
        self.height = height
        self.parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{height}" '
            f'viewBox="0 0 {W} {height}" role="img" aria-labelledby="title desc">',
            f'<title id="title">Heme • {escape(title)}</title>',
            f'<desc id="desc">{escape(subtitle)} {escape(info)}</desc>',
        ]
        self.box(0, 0, W, height, "#ffffff")
        # A small vector H. Text remains selectable in the SVG.
        self.box(68, 51, 40, 40, INK, 9)
        for x in (78, 92):
            self.box(x, 60, 6, 22, "white", 1)
        self.box(84, 68, 8, 6, "#58e1c4")
        self.text(121, 82, "Heme", 34, INK, True)
        self.text(239, 80, f"BENCHMARKS    /    {number:02}", 20, DIM, True)
        self.text(1612, 80, info, 23, DIM, end=True)
        self.text(66, 175, title, 65, INK, True)
        self.text(69, 228, subtitle, 28, DIM)

    def box(self, x, y, w, h, color, radius=0):
        self.parts.append(f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" '
                          f'rx="{radius}" fill="{color}"/>')

    def line(self, x, y, x2, y2, color=RULE, width=2):
        self.parts.append(f'<line x1="{x:g}" y1="{y:g}" x2="{x2:g}" y2="{y2:g}" '
                          f'stroke="{color}" stroke-width="{width}"/>')

    def dot(self, x, y, radius, color):
        self.parts.append(f'<circle cx="{x:g}" cy="{y:g}" r="{radius}" fill="{color}"/>')

    def text(self, x, y, value, size=26, color=INK, bold=False, end=False, center=False, mono=False):
        anchor = "middle" if center else "end" if end else "start"
        font = "Menlo,monospace" if mono else "Helvetica,Arial,sans-serif"
        self.parts.append(f'<text x="{x:g}" y="{y:g}" font-family="{font}" font-size="{size}" '
                          f'font-weight="{700 if bold else 400}" text-anchor="{anchor}" '
                          f'fill="{color}">{escape(str(value))}</text>')

    def footer(self, lines):
        y = self.height - len(lines) * 35 - 28
        self.line(68, y - 37, 1612, y - 37, INK, 2)
        for i, line in enumerate(lines):
            self.text(68, y + 35 * i, line, 22, DIM)

    def write(self, path):
        path.write_text("\n".join([*self.parts, "</svg>", ""]), encoding="utf-8")


def ratio_table(rows, title, subtitle, info, foot, compiler=False, blood=False):
    # Log2 distances make a doubling and a halving equally long.
    step = 66 if compiler else 55
    y0 = 421
    bottom = y0 + len(rows) * step
    page = 5 if blood else (2 if compiler else 1)
    p = Page(bottom + 92 + len(foot)*35, title, subtitle, info, page)
    for x, color, label in [(80, GREEN, "Above 1.05×"), (389, MUTED, "0.95× to 1.05×"),
                            (739, RUST, "Below 0.95×")]:
        p.dot(x, 292, 9, color)
        p.text(x+22, 300, f"{sum(r.color == color for r in rows)}", 27, INK, True)
        p.text(x+74, 300, label, 23, DIM)
    p.text(1612, 300, "Higher ratios favor Heme", 24, DIM, end=True)
    p.box(56, 337, 1568, 74, FAINT, 10)
    if compiler:
        anchor = 1140
        cols = {"Heme": 554, "C": 704, "C++": 859, "Rust": 1010}
        p.text(70, 382, "PROGRAM", 20, DIM, True)
        p.text(417, 382, "INPUT", 20, DIM, True, end=True)
    else:
        anchor = 1024
        cols = {"Heme": 810, "Ref.": 951}
        p.text(70, 382, "TOOL", 20, DIM, True)
        p.text(214, 382, "WORKLOAD", 20, DIM, True)
        p.text(553, 382, "BLOOD" if blood else "BASELINE", 20, DIM, True)
    for field, x in cols.items():
        p.text(x, 382, f"{field} (ms)", 21, INK if field == "Heme" else DIM, True, end=True)
    p.text(1612, 382, "RATIO", 19, DIM, True, end=True)
    low = min(-1, math.floor(math.log2(min(r.ratio for r in rows))))
    high = max(1, math.ceil(math.log2(max(r.ratio for r in rows))))

    def pos(ratio):
        return anchor + (math.log2(ratio) - low) / (high - low) * (1460 - anchor)

    for tick in range(low, high + 1):
        x = pos(2**tick)
        p.line(x, y0, x, bottom, MUTED if tick == 0 else RULE, 2 if tick == 0 else 1)
        if tick == 0 or tick % 2 == 0 or high-low <= 5:
            p.text(x, 382, f"{2**tick:g}×", 19, INK if tick == 0 else DIM, tick == 0, center=True)
    previous = ""
    for i, row in enumerate(rows):
        y = y0 + step * i
        middle = y + step / 2
        if i and (previous != row.name or compiler):
            p.line(68, y, 1612, y, RULE, 1)
        if compiler:
            p.text(70, middle+8, row.name, 24, INK)
            p.text(417, middle+8, row.label, 22, DIM, end=True)
        else:
            if previous != row.name:
                p.text(70, middle+8, row.name, 26, INK, True, mono=True)
            p.text(214, middle+8, row.label + (" *" if row.variable else ""), 24)
            p.text(553, middle+8, row.reference, 23, DIM, mono=True)
        previous = row.name
        for k, x in cols.items():
            key = row.reference if k == "Ref." else k
            p.text(x, middle+8, ms(row.times[key], 3 if compiler else 2), 25,
                   INK if key == "Heme" else DIM, key == "Heme", end=True)
        end = pos(row.ratio)
        p.line(pos(1), middle, end, middle, row.color, 6)
        p.dot(end, middle, 8, row.color)
        p.text(1612, middle+8, ratio_label(row.ratio), 26, row.color, True, end=True)
    p.footer(foot)
    return p


def validate_cli(d):
    all_cases = {c["case"]: c for c in d["cases"]}
    if set(all_cases) != set(CASES) or len(d["cases"]) != len(CASES):
        raise ValueError("expected all cases from bench_cli_tools.py --extended")
    for name, case in all_cases.items():
        tools = set(case["tools"])
        if (len(tools) < 2 or name.partition("-")[0] not in tools
                or tools != set(case["args"]) or not tools.issubset(d["executables"])):
            raise ValueError(f"{name} lacks a comparator or its command")
        if (not case["comparison"] or not re.fullmatch("[0-9a-f]{64}", case["output_sha256"])
                or not isinstance(case["output_bytes"], int) or case["output_bytes"] < 0):
            raise ValueError(f"{name} lacks an output check")
    return all_cases


def cli_page(d, info, blood=False):
    all_cases = validate_cli(d)
    rows = []
    for name, label in CASES.items():
        case = all_cases[name]
        if name == "hfd-cargo-pattern" and case["output_bytes"] == 0:
            label = "Regex, no matches"
        tool = name.partition("-")[0]
        peer = "b" + tool[1:]
        if blood and peer not in case["tools"]:
            continue
        times = {
            t: median(v["runs"], d["rounds"], v["median_ms"]) for t, v in case["tools"].items()
        }
        times["Heme"] = times.pop(tool)
        ref = peer if blood else min((t for t in times if t != "Heme"), key=times.get)
        variable = any(high_spread(case["tools"][k]["runs"]) for k in (tool, ref))
        rows.append(Row(tool, label, times, ref, variable))
    if not rows:
        raise ValueError("no paired CLI measurements")
    f = d["fixtures"]
    reference = "Blood" if blood else "fastest baseline"
    subjects = "Only paired Heme and Blood runs" if blood else "Seven tools"
    return ratio_table(
        rows, "Heme and Blood" if blood else "Command-line performance",
        f"{subjects}  ·  {len(rows)} workloads with verified output  ·  Median of {d['rounds']} runs",
        info, [
            f"Ratio = {reference} time ÷ Heme time. The axis is logarithmic. Gray marks ratios within 5% of 1×.",
            f"JSON  {f['$NDJSON']['lines']:,} rows     /     CSV  {f['$CSV']['lines']:,} rows     /     "
            f"Cargo  {f['$CARGO']['entries']:,} entries     /     Generated tree  {f['$TREE']['entries']:,} entries",
            "Rotating order, one warmup, output to a temporary file. All times include process launch.",
            "* Wider spread. The interquartile range exceeded 25% of the median for at least one of the two tools shown.",
        ], blood=blood,
    )


def archived_blood_rows():
    """Read only the ten reported pairs. No per-run samples survived."""
    table = (ROOT / "docs/benchmarks/linux-historical/results.md").read_text(encoding="utf-8")
    pairs = re.findall(r"^\| .(h\w+). (.+?) \| ([0-9.]+) ms \| ([0-9.]+) ms \|", table, re.M)
    labels = {
        "files-with-matches": "List matching files", "count": "Count matching lines",
        "synthetic all": "List generated tree", "Cargo all": "List all Cargo entries",
        "Cargo extension": "Rust extension", "synthetic": "Size of generated tree",
        "Cargo": "Size of Cargo tree", "sum column": "Sum column 2",
        "count records": "Count records", "select/project": "Select and project",
    }
    if len(pairs) != 10 or {p[1] for p in pairs} != set(labels):
        raise ValueError("expected the ten original Linux comparisons in the archived table")
    rows = []
    for tool, case, a, b in pairs:
        ref = "b" + tool[1:]
        rows.append(Row(tool, labels[case], {"Heme": float(a), ref: float(b)}, ref))
    return rows


def archived_blood_page():
    rows = archived_blood_rows()
    return ratio_table(
        rows, "Heme and Blood on Linux",
        "Historical results  ·  Five tools  ·  Ten comparisons from an earlier Heme build",
        "Archive    /    Linux x86-64 VM    /    Report a114abc", [
            "Ratio = Blood time ÷ Heme time. Each pair was measured on the same Linux VM. Raw samples were unavailable.",
            "Source  PROGRESS.md at a114abc. Later single-run checks found some regex searches slightly slower than bfd.",
            "These historical results cannot establish the performance of current versions on Linux or macOS.",
        ], blood=True,
    )


def compiler_page(d, info):
    if set(PROGRAMS) != set(d["workloads"]):
        raise ValueError("expected the full compiler suite")
    rows = []
    for key, label in PROGRAMS.items():
        c = d["workloads"][key]
        times = {}
        for name, stats in c["targets"].items():
            if name.startswith("Heme LLVM") or name.split()[0] in {"C", "C++", "Rust"}:
                times[name.split()[0]] = median(stats["runs_ms"], d["env"]["rounds"], stats["median_ms"])
        ref = min(["C", "C++", "Rust"], key=times.get)
        if c["fastest_baseline"].split()[0] != ref:
            raise ValueError("fastest baseline disagrees with raw data")
        arg = f"{int(c['arg']):,}" if c["arg"] is not None else "—"
        rows.append(Row(label, arg, times, ref))
    return ratio_table(
        rows, "Native program performance",
        f"Heme LLVM, C, C++ and Rust  ·  Median of {d['env']['rounds']} runs  ·  Process startup included",
        info, [
            "Ratio = fastest of C, C++ and Rust ÷ Heme. The axis is logarithmic. Gray marks ratios within 5% of 1×.",
            "Three warmups, interleaved runs and matching exit codes. Small differences can fall within launch-time noise.",
            "Heme LLVM, C and C++ use -O3. Rust uses -O. Compilation time is excluded from the chart.",
        ], compiler=True,
    )


def validate_runner(d):
    from bench_runner import CASES as launches

    expected = [(f"examples/{name}.heme", args, stdout.decode(), code)
                for name, args, stdout, code in launches]
    if [(c["source"], c["args"], c["stdout"], c["exit"]) for c in d["cases"]] != expected:
        raise ValueError("incomplete runner suite or unexpected results")
    medians = []
    for c in d["cases"]:
        if not math.isfinite(c["empty_cache_ms"]) or c["empty_cache_ms"] <= 0:
            raise ValueError("expected a positive finite empty-cache build time")
        values = {k: median(c["runs_ms"][k], d["rounds"], c["median_ms"][k])
                  for k in ("cached", "rebuild")}
        if not math.isclose(values["rebuild"] / values["cached"], c["rebuild_over_cached"]):
            raise ValueError("runner ratio disagrees with raw data")
        medians.append(values)
    return medians


def runner_page(d, info):
    cases = d["cases"]
    medians = validate_runner(d)
    samples = []
    for c in cases:
        samples.extend(c["runs_ms"]["cached"] + c["runs_ms"]["rebuild"])
    low = math.floor(math.log10(min(samples)))
    high = math.ceil(math.log10(max(samples)))

    def pos(ms):
        return 380 + (math.log10(ms) - low) * 960 / (high - low)

    h = 493 + 180 * len(cases) + 176
    p = Page(h, "Running unchanged source",
             "LLVM runner  ·  Rebuild every time vs. reuse a verified executable", info, 3)
    for x, name, color in [(80, "Cached", GREEN), (319, "Rebuilt", BLUE)]:
        p.dot(x, 304, 9, color)
        p.text(x+22, 313, name, 26, color, True)
    p.text(1612, 313, "Wall time in milliseconds   /   Lower is better", 24, DIM, end=True)
    p.box(56, 357, 1568, 70, FAINT, 10)
    p.text(70, 400, "EXAMPLE", 21, DIM, True)
    p.text(1612, 400, "RATIO", 21, DIM, True, end=True)
    for power in range(low, high+1):
        x = pos(10**power)
        p.text(x, 400, f"{10**power:,}", 21, DIM, True, center=True)
        p.line(x, 428, x, h-190, RULE, 1)
    for i, (c, times) in enumerate(zip(cases, medians)):
        y = 539 + i*180
        if i:
            p.line(68, y-90, 1612, y-90, RULE, 1)
        p.text(70, y+9, Path(c["source"]).name, 28, INK, True, mono=True)
        p.text(1612, y+12, ratio_label(times["rebuild"]/times["cached"]), 39, INK, True, end=True)
        for side, color, offset in [("cached", GREEN, -32), ("rebuild", BLUE, 32)]:
            a = c["runs_ms"][side]
            level = y+offset
            x = pos(times[side])
            p.line(pos(min(a)), level, pos(max(a)), level, color, 3)
            p.dot(x, level, 11, color)
            to_left = x > 950
            label_at = pos(min(a)) - 23 if to_left else pos(max(a)) + 23
            p.text(label_at, level+9, f"{ms(times[side], 1)} ms", 30, color, True, end=to_left)
    p.footer([
        f"Ratio = rebuild time ÷ cached time. Dots show medians of {d['rounds']} alternating runs. Lines show the full range on a log scale.",
        "Both modes launch a fresh child and check stdout, stderr and exit status. One warmup per mode is excluded.",
        "This measures build and launch latency for unchanged Heme source. It does not compare languages or CLI execution speeds.",
    ])
    return p


def scaling_page(d, info):
    from bench_scaling import INPUTS, reference

    def points(case):
        measured = d["workloads"][case]
        if [p["arg"] for p in measured] != INPUTS[case]:
            raise ValueError(f"unexpected inputs for {case}")
        for point in measured:
            n = point["arg"]
            if point["exit_code"] != reference(case, n):
                raise ValueError(f"wrong status for {case} at {n}")
            times = {
                name: median(stats["runs_ms"], d["rounds"], stats["median_ms"])
                for name, stats in point["targets"].items()
            }
            ref = min(["C", "C++", "Rust"], key=times.get)
            yield n, times, ref

    fib = list(points("fib_argv"))
    arrays = list(points("array_sum_argv"))
    h = 1138 + len(arrays)*64 + 173
    p = Page(h, "How performance scales",
             f"Heme LLVM, C, C++ and Rust  ·  Median of {d['rounds']} runs  ·  Process startup included", info, 4)
    p.text(68, 315, "Recursive Fibonacci", 35, INK, True)
    p.text(1612, 314, "Wall time in milliseconds   /   Lower is better", 24, DIM, end=True)
    series = [
        ("Plain recursion, fastest of C, C++ and Rust", BLUE, lambda times, ref: times[ref]),
        ("C with manual memoization", RUST, lambda times, _: times["C memoized"]),
        ("Heme with automatic memoization", GREEN, lambda times, _: times["Heme LLVM"]),
    ]
    for x, (label, color, _) in zip((80, 666, 1125), series):
        p.dot(x, 368, 9, color)
        p.text(x+22, 376, label, 24, color, True)

    values = [get(t, ref) for _, t, ref in fib for _, _, get in series]
    low = math.floor(math.log10(min(values)))
    high = math.ceil(math.log10(max(values)))
    end_n, last, fastest = fib[-1]

    def x(n):
        return 169 + (n - fib[0][0]) * 814 / (end_n - fib[0][0])

    def y(t):
        return 800 - (math.log10(t) - low) * 365 / max(1, high - low)

    for power in range(low, high+1):
        z = y(10**power)
        p.text(135, z+8, f"{10**power:,g}", 22, DIM, end=True)
        p.line(155, z, 1000, z, RULE, 1)
    for n, _, _ in fib:
        p.text(x(n), 840, n, 22, DIM, center=True)
    p.text(576, 884, "Input n", 24, INK, True, center=True)
    # Different marker sizes keep coincident series visible at the process floor.
    for radius, (_, color, get) in zip((12, 9, 6), series):
        coords = [(x(n), y(get(t, ref))) for n, t, ref in fib]
        for a, b in zip(coords, coords[1:]):
            p.line(*a, *b, color, radius/2)
        for a in coords:
            p.dot(*a, radius+1, "white")
            p.dot(*a, radius, color)
    p.box(1071, 424, 553, 471, FAINT, 16)
    p.text(1110, 478, f"At n = {end_n}", 30, INK, True)
    base = last["Heme LLVM"]
    for i, (label, color, t) in enumerate([
        (f"Plain {fastest}", BLUE, last[fastest]),
        ("C, memoized", RUST, last["C memoized"]),
        ("Heme LLVM", GREEN, base),
    ]):
        v = 542 + i*53
        p.text(1110, v, label, 26, color, True)
        p.text(1582, v, f"{ms(t, 3)} ms", 26, color, end=True)
    p.line(1110, 690, 1582, 690)
    for i, (label, t) in enumerate([
        ("Plain ÷ Heme", last[fastest]), ("Memoized C ÷ Heme", last["C memoized"]),
    ]):
        v = 760 + i*73
        p.text(1110, v, label, 25, DIM)
        p.text(1582, v, ratio_label(t/base), 38, INK, True, end=True)

    p.text(68, 981, "Allocate, fill and sum an integer array", 35, INK, True)
    p.text(1612, 980, "Ratio = fastest baseline time ÷ Heme time", 24, DIM, end=True)
    p.box(56, 1023, 1568, 70, FAINT, 10)
    cols = {"Heme LLVM": 566, "C": 800, "C++": 1034, "Rust": 1268}
    p.text(70, 1067, "ELEMENTS", 21, DIM, True)
    for name, z in cols.items():
        p.text(z, 1067, f"{name} (ms)", 23, INK if name == "Heme LLVM" else DIM, True, end=True)
    p.text(1612, 1067, "RATIO", 21, DIM, True, end=True)
    for i, (n, t, ref) in enumerate(arrays):
        v = 1140 + i*64
        if i:
            p.line(68, v-41, 1612, v-41, RULE, 1)
        p.text(70, v, f"{n:,}", 26, INK)
        for name, z in cols.items():
            is_heme = name == "Heme LLVM"
            p.text(z, v, ms(t[name], 3), 26, INK if is_heme else DIM, is_heme, end=True)
        p.text(1612, v, ratio_label(t[ref]/t["Heme LLVM"]), 28, INK, True, end=True)
    p.footer([
        "Fibonacci has a logarithmic time axis. Memoization reuses repeated results, changing the amount of work.",
        "The hand-memoized C control uses the same recurrence. All programs start a fresh process for every input.",
        "Heme LLVM, C and C++ use -O3. Rust uses -O. Each exit code is checked against a separate calculation.",
    ])
    return p

def validate_search(search, machine):
    from bench_regex import PATTERNS, LITERALS

    if (search["system"] != machine["os"] or search["arch"] != machine["architecture"]
            or search["release"] != machine["version"]):
        raise ValueError("search platform differs from CLI platform")
    expected = [("regex", p) for p in PATTERNS] + [("literal", p) for p in LITERALS]
    if [(r["kind"], r["case"]) for r in search["cases"]] != expected:
        raise ValueError("incomplete search suite")
    for row in search["cases"]:
        if (set(row["tools"]) != {"hgrep", "rg", "control"} or not row["comparison"]
                or not re.fullmatch("[0-9a-f]{64}", row["output_sha256"])):
            raise ValueError("missing search comparator or output check")
        for metrics in row["tools"].values():
            median(metrics["runs"], search["rounds"], metrics["median_ms"])


def validate_platform(datasets, platform):
    if len(datasets) == 1:
        return
    arch = platform["architecture"]
    env = datasets["compiler"]["env"]
    scale = datasets["scaling"]
    if (arch != scale["arch"] or env["cpu_cores"] != scale["logical_cpus"]
            or env["os"] != scale["os"] or arch != env["arch"] or arch != datasets["runner"]["arch"]
            or env["cpu_cores"] != platform["logical_cpus"]
            or not all(platform["version"] in name for name in (env["os"], datasets["runner"]["machine"]))):
        raise ValueError("benchmark machine details disagree")
    compilers = {d.get("env", d).get("compiler_sha256", "") for d in datasets.values()}
    if len(compilers) != 1 or not re.fullmatch("[0-9a-f]{64}", next(iter(compilers))):
        raise ValueError("benchmark compiler digests disagree")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("directory", type=Path, nargs="?", default=DEFAULT)
    ap.add_argument("--output", type=Path, help="defaults to the input directory")
    ap.add_argument("--png", action="store_true", help="also render PNG with AppKit on macOS")
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--cli-only", action="store_true", help="only read cli.json and render the CLI chart")
    mode.add_argument("--archive", action="store_true", help="reproduce the archived Linux comparison")
    args = ap.parse_args()
    if args.archive:
        folder = args.output or DEFAULT.parent / "linux-historical"
        render({"blood": archived_blood_page()}, folder, args.png)
        return
    output = args.output or args.directory
    output.mkdir(parents=True, exist_ok=True)
    files = {"cli": cli_page, "compiler": compiler_page, "runner": runner_page, "scaling": scaling_page}
    if args.cli_only:
        files = {"cli": cli_page}
    datasets = {k: json.loads((args.directory / f"{k}.json").read_text()) for k in files}
    platform = datasets["cli"]["machine"]
    os_name = "macOS" if platform["os"] == "Darwin" else platform["os"]
    arch = platform["architecture"]
    validate_platform(datasets, platform)
    label = f"{os_name} {platform['version']}    /    {arch}    /    {platform['logical_cpus']} logical CPUs"
    pages = {key: fn(datasets[key], label) for key, fn in files.items()}
    if datasets["cli"]["baselines"] == "blood and system":
        pages["blood"] = cli_page(datasets["cli"], label, blood=True)
    render(pages, output, args.png)


def render(pages, output, png):
    output.mkdir(parents=True, exist_ok=True)
    paths = []
    for key, page in pages.items():
        path = output / f"{key}.svg"
        page.write(path)
        paths.append(str(path))
    if png:
        subprocess.run(["swift", str(ROOT / "scripts/render_svg.swift"), *paths], check=True)


if __name__ == "__main__":
    main()
