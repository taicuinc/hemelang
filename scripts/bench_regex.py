#!/usr/bin/env python3
"""Compare hgrep search strategies and single-worker rg on the same path list."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile

from bench_cli_tools import EFFECTS, ROOT, bench_case, digest

# Include shared suffixes, character classes and an anchored fallback control.
PATTERNS = (
    "lib|core", "core|lib|access|types", "lib[0-9]|src.|File", "(?:lib|core)[:.]",
    "abc|def", "cache|parse|scan|free|out", "init|sys|[0123]xx", "lib$|^core",
)
LITERALS = (
    "lib", "SRC", "[a]", "fixture", "index", "ab", "rs", "tests", "algorithm",
    "e", "zzzyyxx", "3f4bbbaaa",
)


def path_corpus(root, dest):
    def fail(error):
        raise error

    count = 0
    with dest.open("wb") as output:
        for here, dirs, files in os.walk(root, onerror=fail):
            dirs.sort()
            for name in dirs + sorted(files):
                record = os.fsencode((Path(here) / name).relative_to(root))
                if b"\n" in record:
                    raise ValueError("Each path must fit on one line")
                output.write(record + b"\n")
                count += 1
    if not count:
        raise ValueError(f"No paths under {root}")
    return {"bytes": dest.stat().st_size, "records": count, "sha256": digest(dest)}


def compile_pair(compiler, tmp):
    # Compile an optimization-off control from the same tree. Leave the
    # pre-existing literal plans, CLI parsing, file I/O and output intact.
    for lib in ("lib", "examples/lib"):
        shutil.copytree(ROOT / lib, tmp / lib, ignore=shutil.ignore_patterns(".*"))
    source = Path("examples/hgrep.heme")
    original = (ROOT / source).read_text(encoding="utf-8")
    control = original
    for optimized, basic in (
        ("regex_compile_search(", "regex_compile("),
        ("hgrep_fold_next(", "rx_find_icase_range("),
    ):
        if control.count(optimized) != 1:
            raise ValueError(f"Expected one {optimized} call in hgrep")
        control = control.replace(optimized, basic)
    binaries = {}
    for name, program in (("hgrep", original), ("control", control)):
        (tmp / source).write_text(program, encoding="utf-8")
        binaries[name] = tmp / name
        subprocess.run([compiler, "llvm", source, "-o", binaries[name],
                        "--strict", "--allow", EFFECTS["hgrep"]],
                       cwd=tmp, stdout=sys.stderr, check=True)
    return binaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--heme-bin", type=Path, default=ROOT / "target/release/heme")
    home = Path(os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")))
    parser.add_argument("--cargo-root", type=Path, default=home / "registry/src")
    parser.add_argument("--rounds", type=int, default=9, help="Use a multiple of three for balanced ordering")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    rg = shutil.which("rg")
    if not rg:
        parser.error("Install ripgrep to run the reference checks")
    compiler = args.heme_bin.resolve()
    os.environ["LC_ALL"] = "C"
    os.environ.pop("RIPGREP_CONFIG_PATH", None)
    with tempfile.TemporaryDirectory(prefix="heme-regex-") as folder:
        tmp = Path(folder)
        names = tmp / "paths.txt"
        info = path_corpus(args.cargo_root.resolve(strict=True), names)
        bins = compile_pair(compiler, tmp)
        bins["rg"] = Path(rg)
        report = {
            "system": platform.system(), "arch": platform.machine(),
            "release": platform.mac_ver()[0] or platform.release(),
            "compiler_sha256": digest(compiler), "rounds": args.rounds,
            "binaries_sha256": {tool: digest(exe) for tool, exe in bins.items()},
            "rg": subprocess.check_output([rg, "--version"], text=True).splitlines()[0],
            "paths": info,
            "method": "One worker, ASCII case folding, one warmup, rotating order, wall time including startup",
            "control": "Same hgrep without Shift-And, alternative prefilter or word-at-a-time literal search",
            "cases": [],
        }
        for kind, patterns in (("regex", PATTERNS), ("literal", LITERALS)):
            for pattern in patterns:
                common = ["-c", "-i", "-j1", "--", pattern, "$PATHS"]
                rg_flags = ["--no-unicode"] + (["-F"] if kind == "literal" else [])
                flags = ["-F" if kind == "literal" else "-E"]
                argv = {tool: [*(rg_flags if tool == "rg" else flags), *common] for tool in bins}
                case = (pattern, argv, "grep-count")
                measured = bench_case(case, args.rounds, bins, {"$PATHS": names})
                measured["kind"] = kind
                report["cases"].append(measured)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
