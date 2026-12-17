#!/usr/bin/env python3
"""Compare Heme, Blood and system CLIs with identical inputs and verified outputs."""
import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EFFECTS = dict(row.split() for row in (ROOT / "scripts/cli-effects.txt").read_text().splitlines())
FAMILIES = ("hgrep", "hfd", "hdu", "hawk", "hjq", "hwc", "hcat")


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def high_spread(samples):
    if len(samples) < 4:
        return False
    q1, med, q3 = statistics.quantiles(samples, n=4, method="inclusive")
    return q3 - q1 > med / 4


def needs_recheck(case):
    """Follow the comparison shown in the report, using unrounded medians."""
    tool = case["case"].partition("-")[0]
    stats = case["tools"]
    peer = min((t for t in stats if t != tool), key=lambda t: statistics.median(stats[t]["runs"]))
    return any(high_spread(stats[t]["runs"]) for t in (tool, peer))


def write_hawk_corpus(p):
    rows = []
    state = 1
    with p.open("w", encoding="ascii", newline="\n") as out:
        for i in range(16_000_000):
            state = (state * 1103515245 + 12345) & 0x7fffffff
            value = (state % 199999) - 99999
            rows.append(f"{i},{value},{i % 97}x\n")
            if len(rows) >= 100_000:
                out.write("".join(rows))
                rows.clear()
        if rows:
            out.write("".join(rows))


def write_hjq_corpus(p):
    """Build the deterministic NDJSON access-log corpus used by hjq cases."""
    with p.open("w", encoding="ascii", newline="\n") as out:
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


def corpus(folder, name, writer, expected):
    """Never accept a stale fixture or overwrite a user's file."""
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / name
    if not path.exists():
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            fresh = Path(tmp) / name
            writer(fresh)
            if digest(fresh) != expected:
                raise RuntimeError(f"unexpected contents generated for {name}")
            os.link(fresh, path)
    elif not path.is_file() or digest(path) != expected:
        raise RuntimeError(f"{path} differs from the benchmark fixture, choose a new --work-dir")
    return path


def synthetic_tree(path):
    for x in range(32):
        for y in range(32):
            d = path / f"src{x}" / f"pkg{y}"
            d.mkdir(parents=True)
            for z in range(40):
                stem = ("lib", "core", "file", "Alpha")[z % 4]
                ext = ("rs", "txt", "js", "ts", "md")[z % 5]
                (d / f"{stem}{z}.{ext}").touch()
    return path


def describe_tree(root):
    if not root.is_dir():
        raise RuntimeError(f"missing directory {root}")
    entries = 0
    h = hashlib.sha256()

    def visit(path):
        nonlocal entries
        with os.scandir(path) as it:
            for entry in sorted(it, key=lambda e: e.name):
                directory = entry.is_dir(follow_symlinks=False)
                h.update(os.fsencode(entry.name) + (b"/\0" if directory else b"\0"))
                entries += 1
                if directory:
                    visit(entry.path)
                    h.update(b"../\0")
    visit(root)
    return {"entries": entries, "names_sha256": h.hexdigest()}


def make_cases(selected, fixtures, extended):
    """Map tool names to argv. Only parallel directory walks may reorder output."""
    cases = []
    if "hgrep" in selected:
        for suffix, flag in [("files-with-matches", "-l"), ("count", "-c")]:
            cases.append(("hgrep-cargo-" + suffix, {
                t: ["-F", flag, "fn ", "$CARGO"] for t in ("hgrep", "bgrep", "rg")
            }, b"\n"))
    if "hfd" in selected:
        patterns = [
            ("synthetic-all", ["-H", "-I", "", "$TREE"]),
            ("cargo-all", ["-H", "-I", "", "$CARGO"]),
            ("cargo-extension", ["-H", "-I", "-e", "rs", "", "$CARGO"]),
        ]
        if extended:
            patterns += [
                ("cargo-default", ["", "$CARGO"]),
                ("cargo-smart-case", ["lib", "$CARGO"]),
                ("cargo-fixed", ["-F", "file", "$CARGO"]),
                ("cargo-suffix", [r"\.rs$", "$CARGO"]),
                ("cargo-alternation", ["lib|core", "$CARGO"]),
                ("cargo-pattern", [r"fn [a-z_]+\(", "$CARGO"]),
            ]
        for name, args in patterns:
            cases.append(("hfd-" + name, {
                t: ["-0", *args] for t in ("hfd", "bfd", "fd")
            }, b"\0"))
    if "hdu" in selected:
        for name, path in [("synthetic", "$TREE"), ("cargo", "$CARGO")]:
            cases.append(("hdu-" + name + "-summary", {
                t: ["-s", "-k", path] for t in ("hdu", "bdu", "du")
            }, None))
    if "hawk" in selected:
        for name, args in [
            ("sum-column", ["-F,", "{ s += $2 } END { print s }"]),
            ("count-records", ["END { print NR }"]),
        ]:
            cases.append(("hawk-big-" + name, {
                t: [*args, "$CSV"] for t in ("hawk", "bawk", "mawk", "gawk")
            }, None))
    if "hjq" in selected:
        query = "select(.status >= 400) | {id: .user.id, path, ms}"
        cases.append(("hjq-select-project", {
            t: ["-c", query, "$NDJSON"] for t in ("hjq", "bjq", "jq")
        }, None))
        if extended:
            for name, query in [("length", "length"),
                                ("filtered-count", "map(select(.status >= 400)) | length")]:
                cases.append(("hjq-slurp-" + name, {
                    t: ["-s", query, "$NDJSON"] for t in ("hjq", "jq")
                }, None))
    if "hwc" in selected:
        for name, flags in [("lines", "-l"), ("all", "-lwc")]:
            cases.append(("hwc-csv-" + name, {
                t: [flags, "$CSV"] for t in ("hwc", "wc")
            }, "wc"))
    if "hcat" in selected:
        cases.append(("hcat-copy", {t: ["$NDJSON"] for t in ("hcat", "cat")}, None))
    return cases


def canonical(data, sep):
    if not sep or not data:
        return data
    if not data.endswith(sep):
        raise RuntimeError("unterminated output record")
    # Preserve duplicates, trailing whitespace, empty rows and the final terminator.
    return sep.join(sorted(data[:-1].split(sep))) + sep


def run_checked(cmd, out, sep):
    out.seek(0)
    out.truncate()
    start = time.perf_counter_ns()
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.PIPE)
    ms = (time.perf_counter_ns() - start) / 1e6
    if sep == "grep-count" and not proc.stderr:
        out.seek(0)
        data = out.read()
        # Both commands omit zero counts and exit 1 on a miss.
        if (proc.returncode == 1 and not data) or (
                proc.returncode == 0 and re.fullmatch(rb"[1-9][0-9]*\n", data)):
            return ms, data
        raise RuntimeError(f"{cmd[0]} exited {proc.returncode}, invalid count {data[:100]!r}")
    if proc.returncode or proc.stderr:
        raise RuntimeError(f"{cmd[0]} exited {proc.returncode}, stderr {proc.stderr[:300]!r}")
    out.seek(0)
    data = out.read()
    if sep == "wc":
        # BSD and GNU wc pad numeric columns. Require the exact path,
        # count of decimal columns and LF, allowing only horizontal padding.
        cols = 3 if cmd[1] == "-lwc" else 1
        path = os.fsencode(cmd[-1])
        match = re.fullmatch(rb"[ \t]*" + rb"([0-9]+)[ \t]+" * cols + re.escape(path) + rb"\n", data)
        if not match:
            raise RuntimeError(f"unexpected wc line {data[:120]!r}")
        return ms, b" ".join(match.groups()) + b" " + path + b"\n"
    return ms, canonical(data, sep)


def bench_case(case, rounds, binaries, fixtures):
    name, args, sep = case
    commands = {
        t: [binaries[t], *(fixtures.get(a, a) for a in argv)]
        for t, argv in args.items()
    }
    tools = list(commands)
    times = {t: [] for t in tools}
    expected = None
    print(f"checking and measuring {name}", file=sys.stderr, flush=True)
    with tempfile.TemporaryFile() as out:
        # One warm-up round, then cycle which tool runs first to avoid order bias.
        for r in range(rounds + 1):
            offset = (r - 1) % len(tools) if r else 0
            for tool in tools[offset:] + tools[:offset]:
                ms, data = run_checked(commands[tool], out, sep)
                if expected is None:
                    expected = data
                elif data != expected:
                    i = next((i for i, (a, b) in enumerate(zip(data, expected)) if a != b),
                             min(len(data), len(expected)))
                    raise RuntimeError(
                        f"{name} round {r}: {tools[0]} and {tool} differ at byte {i}, "
                        f"{expected[i:i+80]!r} vs {data[i:i+80]!r}")
                if r:
                    times[tool].append(ms)
    return {
        "case": name,
        "args": args,
        "comparison": {None: "exact", "wc": "exact counts and path, ignore column padding",
                       "grep-count": "exact count and exit status",
                       b"\0": "sorted NUL records", b"\n": "sorted LF records"}[sep],
        "output_bytes": len(expected),
        "output_sha256": hashlib.sha256(expected).hexdigest(),
        "tools": {
            tool: {"median_ms": round(statistics.median(values), 5), "min_ms": round(min(values), 5),
                   "runs": values}
            for tool, values in times.items()
        },
    }


def build_tools(args, tmp, names):
    paths = {}
    details = {}
    for name in sorted(names):
        if name in FAMILIES:
            if args.bin_dir:
                exe = args.bin_dir / name
                backend = "provided"
            else:
                exe = tmp / name
                backend = "native" if name == "hdu" and platform.system() == "Linux" else "llvm"
                subprocess.run([args.heme_bin, backend, f"examples/{name}.heme", "-o", exe,
                                "--strict", "--allow", EFFECTS[name]],
                               cwd=ROOT, stdout=sys.stderr, check=True)
            details[name] = {"backend": backend}
        else:
            if name == "bgrep" and args.bgrep:
                exe = args.bgrep
            elif name == "bgrep" and not (args.blood_dir / name).exists():
                exe = Path("/tmp/bgrep-install/bgrep")
            elif name.startswith("b"):
                exe = args.blood_dir / name
            else:
                exe = Path(shutil.which(name) or name)
            if not exe.is_file() or not os.access(exe, os.X_OK):
                advice = " (or pass --without-blood)" if name.startswith("b") else ""
                raise RuntimeError(f"missing executable {exe}{advice}")
            if platform.system() == "Darwin" and exe in map(Path, ["/usr/bin/du", "/usr/bin/wc", "/bin/cat"]):
                version = "macOS " + platform.mac_ver()[0]
            else:
                flag = "-Wversion" if name == "mawk" else "--version"
                version = subprocess.check_output([exe, flag], stderr=subprocess.STDOUT,
                                                  stdin=subprocess.DEVNULL, text=True).splitlines()[0]
            details[name] = {"version": version}
        if not exe.is_file() or not os.access(exe, os.X_OK):
            raise RuntimeError(f"missing executable {exe}")
        paths[name] = exe.resolve()
        details[name]["sha256"] = digest(exe)
    return paths, details


def recheck(report, cases, bins, paths):
    """Repeat each flagged primary comparison once, keeping its timings separate."""
    pending = {case["case"]: case for case in report["cases"] if needs_recheck(case)}
    if not pending:
        return None
    rounds = 2 * report["rounds"]
    followup = []
    for case in cases:
        name = case[0]
        if name not in pending:
            continue
        original = pending.pop(name)
        measured = bench_case(case, rounds, bins, paths)
        for field in ("case", "args", "comparison", "output_bytes", "output_sha256"):
            if original[field] != measured[field]:
                raise RuntimeError(f"{name} changed {field} during follow-up")
        followup.append(measured)
    if pending:
        raise RuntimeError(f"missing follow-up cases: {sorted(pending)}")
    # All verification happens outside the timed intervals. Directory
    # fingerprints cover entry names and types, like the original report.
    for tool, path in bins.items():
        if digest(path) != report["executables"][tool]["sha256"]:
            raise RuntimeError(f"{tool} changed during benchmarking")
    for key, path in paths.items():
        fixture = report["fixtures"][key]
        if "entries" in fixture:
            changed = describe_tree(path) != fixture
        else:
            changed = digest(path) != fixture["sha256"]
        if changed:
            raise RuntimeError(f"{key} changed during benchmarking")
    return {**report, "rounds": rounds, "cases": followup}


def prepare(args, tmp):
    selected = set(args.only or FAMILIES)
    folder = args.work_dir or tmp
    paths, info = {}, {}
    if selected.intersection(("hgrep", "hfd", "hdu")):
        paths["$CARGO"] = args.cargo_root.resolve()
        info["$CARGO"] = describe_tree(paths["$CARGO"])
    if selected.intersection(("hfd", "hdu")):
        paths["$TREE"] = args.tree.resolve() if args.tree else synthetic_tree(tmp / "fdtree")
        info["$TREE"] = describe_tree(paths["$TREE"])
    for key, tool, filename, writer, lines, sha in [
        ("$CSV", "hawk", "hawkbig.csv", write_hawk_corpus, 16000000,
         "129deec5fc2d1734f9273c9da64dd222a3f79ee8a3c4792db8e3370cb6e3e27c"),
        ("$NDJSON", "hjq", "access.ndjson", write_hjq_corpus, 150000,
         "04c87fa80730533d8d67dc2ef3c63a2005bfa42a4c8f1231624f24e24e8ed58d"),
    ]:
        consumers = {"hawk": {"hawk", "hwc"}, "hjq": {"hjq", "hcat"}}
        if selected & consumers[tool]:
            p = corpus(folder, filename, writer, sha)
            paths[key] = p.resolve()
            info[key] = {"file": filename, "lines": lines, "bytes": p.stat().st_size, "sha256": sha}
    cases = make_cases(selected, paths, args.extended)
    if args.without_blood:
        cases = [(name, {t: argv for t, argv in commands.items() if not t.startswith("b")}, sep)
                 for name, commands, sep in cases]
    bins, details = build_tools(args, tmp, {t for _, tools, _ in cases for t in tools})
    return paths, info, bins, details, cases


def main():
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--heme-bin", type=Path, default=ROOT / "target/release/heme")
    ap.add_argument("--bin-dir", type=Path, help="explicitly use prebuilt Heme tools")
    ap.add_argument("--blood-dir", type=Path, default=Path("/tmp/blood-tools"))
    ap.add_argument("--bgrep", type=Path)
    ap.add_argument("--without-blood", action="store_true",
                    help="compare only against system tools, explicitly omitting Blood")
    ap.add_argument("--cargo-root", type=Path, default=home / "registry/src")
    ap.add_argument("--tree", type=Path, help="use an existing tree instead of generating one")
    ap.add_argument("--work-dir", type=Path, help="reuse hash-checked CSV and NDJSON files")
    ap.add_argument("--only", choices=FAMILIES, action="append", help="limit families (repeatable)")
    ap.add_argument("--extended", action="store_true", help="also compare more search patterns and slurp counts")
    ap.add_argument("--rounds", type=int, default=7)
    ap.add_argument("--recheck-output", type=Path,
                    help="save a separate JSON repeat of high-variation cases with twice as many runs")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args()
    if args.rounds < 1:
        ap.error("--rounds must be positive")
    if args.recheck_output and (args.recheck_output.exists() or args.recheck_output.is_symlink()):
        ap.error("--recheck-output needs an unused file path")
    args.heme_bin = args.heme_bin.resolve()
    os.environ["LC_ALL"] = "C"
    os.environ.pop("RIPGREP_CONFIG_PATH", None)
    with tempfile.TemporaryDirectory(prefix="heme-bench-") as d:
        paths, info, bins, details, cases = prepare(args, Path(d))
        result = {
            "rounds": args.rounds,
            "baselines": "system" if args.without_blood else "blood and system",
            "machine": {
                "os": platform.system(),
                "version": platform.mac_ver()[0] or platform.release(),
                "architecture": platform.machine(),
                "logical_cpus": os.cpu_count(),
            },
            "method": "process wall time, rotating order, one warmup, temporary file stdout, LC_ALL=C",
            "fixtures": info,
            "executables": details,
            "cases": [bench_case(c, args.rounds, bins, paths) for c in cases],
        }
        if not args.bin_dir:
            result["compiler_sha256"] = digest(args.heme_bin)
        if args.recheck_output:
            followup = recheck(result, cases, bins, paths)
            if followup:
                with args.recheck_output.open("x", encoding="utf-8") as output:
                    json.dump(followup, output, indent=2)
                    output.write("\n")
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for case in result["cases"]:
            print(case["case"])
            values = case["tools"]
            fastest = min(v["median_ms"] for v in values.values())
            for tool, stats in values.items():
                ratio = stats["median_ms"] / fastest
                print(f"  {tool:8s} {stats['median_ms']:8.3f} ms median  {stats['min_ms']:8.3f} ms min  {ratio:.2f}x")


if __name__ == "__main__":
    main()
