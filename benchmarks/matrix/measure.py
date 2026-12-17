"""Time one f32 row-major product per process, checking every result digest."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SIZES = [(127, 129, 131), (255, 257, 259), (256, 256, 256), (384, 384, 384), (512, 512, 512)]


def checksum(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def metadata(compilers):
    sources = [HERE / file for file in ("bench.heme", "bench.rs", "measure.py")]
    sources.extend(ROOT / "lib" / file for file in ("matrix.heme", "integer.heme"))
    return {
        "platform": platform.platform(),
        "rustc": subprocess.check_output(["rustc", "-V"], text=True).strip(),
        "clang": subprocess.check_output(["clang", "--version"], text=True).splitlines()[0],
        "compilers": {name: checksum(shutil.which(str(path)) or path)
                      for name, path in compilers.items()},
        "sources": {p.relative_to(ROOT).as_posix(): checksum(p) for p in sources},
    }


def measure(exes, sizes, rounds):
    order = list(exes)
    samples = {key: [] for key in order}
    expected = None
    # Rotate the first program in each round, including a full warmup cycle.
    for r in range(-len(order), rounds):
        start = r % len(order)
        for key in order[start:] + order[:start]:
            elapsed, digest = subprocess.check_output(
                [exes[key], *map(str, sizes)], text=True
            ).split()
            if expected is None:
                expected = digest
            if digest != expected:
                raise RuntimeError(f"{key} {sizes} got {digest}, expected {expected}")
            if int(elapsed) <= 0:
                raise RuntimeError(f"{key} {sizes} returned an invalid time")
            if r >= 0:
                samples[key].append(int(elapsed))
    medians = {k: statistics.median(v) / 1e6 for k, v in samples.items()}
    return dict(shape=sizes, digest=expected, median_ms=medians, samples_ns=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--heme", default=os.environ.get("HEME_BIN", ROOT / "target/release/heme"))
    parser.add_argument("--before", help="optional previous Heme binary")
    parser.add_argument("--rounds", type=int, default=15)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("expected --rounds >= 1")
    compilers = {"heme": args.heme}
    if args.before:
        compilers["before"] = args.before
    report = metadata(compilers)
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        exes = {"heme": out / "heme", "rust": out / "rust"}
        subprocess.run([args.heme, "llvm", HERE / "bench.heme", "--strict", "-o", exes["heme"]],
                       check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["rustc", "--edition=2024", "-O", HERE / "bench.rs", "-o", exes["rust"]], check=True)
        if args.before:
            exes["before"] = out / "before"
            subprocess.run([args.before, "llvm", HERE / "bench.heme", "-o", exes["before"]],
                           check=True, stdout=subprocess.DEVNULL)
        report.update(order="rotating", warmups=len(exes), rounds=args.rounds,
                      binary_sha256={k: checksum(p) for k, p in exes.items()})
        results = [measure(exes, size, args.rounds) for size in SIZES]
    if any(report[key] != value for key, value in metadata(compilers).items()):
        raise RuntimeError("compiler or sources changed during measurement")
    if args.json:
        print(json.dumps(dict(report, results=results), indent=2))
    else:
        print("m x k x n", *[f"{k} (ms)" for k in exes], "digest", sep="\t")
        for res in results:
            print("x".join(map(str, res["shape"])),
                  *[f"{x:.4f}" for x in res["median_ms"].values()], res["digest"], sep="\t")


if __name__ == "__main__":
    main()
