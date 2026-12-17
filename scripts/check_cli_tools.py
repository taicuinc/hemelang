#!/usr/bin/env python3
"""Compare five installed Heme tools to fd, rg, du, cat and wc on a private tree.

This exercises the shared command subset. See check_hawk.py and check_hjq.py
for the two language interpreters. No user files or preferences are used.
"""
import argparse
from collections import Counter
from itertools import product
import os
from pathlib import Path
import random
import re
import shutil
import subprocess
import tempfile

from bench_cli_tools import canonical


def write_tree():
    files = {
        "tree/.git/info/exclude": b"local-only\n",
        "tree/.gitignore": b"*.tmp\n!kept.tmp\n/cache/\n*.log\n",
        "tree/.ignore": b"*.bak\n!special.log\n",
        "tree/.rgignore": b"rg-only\n",
        "tree/.fdignore": b"fd-only\n",
        "tree/sub/.gitignore": b"!nested.tmp\n/skip.txt\n",
        "tree/sub/.ignore": b"!keep.bak\n*.hide\n",
        "tree/sub/deep/.cargo-ok": b"",
        "tree/sub/deep/.rgignore": b"skip-rg\n",
        "tree/sub/deep/.fdignore": b"skip-fd\n",
        "tree/sub/deep/skip-rg": b"fn search\n",
        "tree/sub/deep/skip-fd": b"fn search\n",
        "tree/fn.txt": b"fn main()\nfn start()\n\n  done\nfn tail",
        "tree/Alpha.rs": b"FN alpha(123)\nfn fun()\n",
        "tree/sub/beta.RS": b"beta\nfn end\n",
        "tree/sub/path with spaces.txt": b"a\r\nb\r\nfn YES\r\n",
        "tree/sub/hello.md": b"no match",
        "tree/sub/noextension": b"",
        "tree/sub/deep/file42.rs": b"fn tool\n123\n",
        "tree/.hidden/secret.txt": b"fn hidden\n",
        "tree/sub/data.bin": b"\0fn binary\n",
        "tree/.dot": b"",
        "tree/run": b"#!/bin/sh\nexit 0\n",
        "other/core.txt": b"a\nb\n",
        "other/lib.rs": b"fn from_another_root\n",
        "words": b"\talpha \t \n\nb\r\n\v\fword\x00word",
        "large": b"a" * 131071 + b"bc \t \n" + b"aa bb\n" * 30000 + b"end",
        "--help": b"flag as operand\n",
        "nl/line\nbreak": b"filename with a newline\n",
    }
    for name in ("local-only", "kept.tmp", "ignored.tmp", "cache/x", "sub/cache/x",
                 "sub/skip.txt", "sub/deep/skip.txt", "sub/nested.tmp", "input.log",
                 "special.log", "child.bak", "sub/keep.bak", "sub/skip.hide",
                 "fd-only", "rg-only"):
        files[f"tree/{name}"] = b"fn probe\n"
    for name, data in files.items():
        path = Path(name)
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(data)
    Path("tree/run").chmod(0o755)
    Path("tree/empty").mkdir()
    Path("tree/alias").symlink_to("sub")
    Path("tree/missing-link").symlink_to("absent")
    Path("usage/empty").mkdir(parents=True)
    Path("usage/hello world").write_bytes(b"z" * 16385)
    os.link("usage/hello world", "usage/again")
    Path("usage/link").symlink_to("again")
    with open("usage/sparse", "wb") as f:
        f.seek(2**20)
        f.write(b"!")


def byte_patterns():
    """Check binary lines, shared suffixes and the 32-bit Shift-And boundary."""
    rng = random.Random(12943)
    alphabet = b"abcABCxYz12!__.\xff\x00\x10\x81"
    lines = [bytes(rng.choices(alphabet, k=rng.randrange(85))) for _ in range(240)]
    lines.extend(bytes(p) for n in range(4) for p in product(b"acAb.1!\x00", repeat=n))
    lines.extend(b"a" * n + b"X" for n in range(35))
    lines.extend(bytes([n]) for n in range(256) if n != 10)
    lines.extend([b"core", b"lib", b"foABb", b"x" * 30 + b"a", b"1234567890123456"])
    data = b"\n".join(lines) + b"\n"
    terms = ["a", "b", "A", "c", "Z", "y", "_", "0", "!", "1", "ab", "Aa", "xy",
             "a{1,4}", "[a-z]", "[^A-C]", r"[\x00-\x7f]", r"\x00", r"\xFF", "[a-zA-Z]",
             r"\d", r"\W", r"\s", r"\S", ".", r"\."]
    patterns = [
        "lib|core", "a|ab", "A|a|B", "c|a|ab|bc", "x" + "|a" * 31, "a" * 31 + "|X",
        "X|" + "a" * 32, r"\x00|\xff", "[^a]|a", "[a-z]{2}c|ab.", "a|bc|[a-z]",
        "a|b*", "a?|b", "a?b", "(a|b)cd", "(?:ab|a)c", "a*b|a{2}", "^a|b$", "^$|^ab$",
        "ab|bc|.D|e[0-9]", "a|", "|a", "a+|b?", "(a?)*|b", r"a\bb|c\B", "x{32}|y",
        "A" * 30 + "|ba", "[^a]b|c", "ax|b.|c|[0-9]", "(?:(a|a)b|[a-c]Z)|X", r"(?:\d|\.|x)y",
    ]
    for _ in range(120):
        arms = ["".join(rng.choices(terms, k=rng.randint(1, 4))) for _ in range(rng.randint(2, 6))]
        if rng.random() < .3:
            arms = ["(?:" + "|".join(arms[:-1]) + ")" + rng.choice(terms), arms[-1]]
        patterns.append("|".join(arms))
    for pattern in patterns:
        for flags in (["-a"], ["-a", "-i"]):
            yield "hgrep", [*flags, "--", pattern], data, None


def search_boundaries():
    """Compare all eight candidate offsets, line tails and parallel output."""
    rng = random.Random(51255)
    lines = []
    for record in (b"abcDEF", b"abXYZABc"):
        lines.extend(record[:i] + b"\n" + record[i:] for i in range(len(record) + 1))
    lines.extend([b"c\x00t", b"\xff\t\t", b"a\x00c", b"a\nc", b"\xff\xc8d"])
    for size in range(66):
        for word in (b"abc", b"DEF", b"a-c", b"core.", b"lib!", b"[aB]", b"{ab}", b"AB\xff", b"|\x80~"):
            lines.extend((b"_" * size + word, word + b"a" * size, b" " * size, word, b"", rng.randbytes(size)))
    data = b"\n".join(lines) + b"\n" + rng.randbytes(131171) + b"\nABC"
    for key in ("aaaaab", "AaAAAA", "abca", "abcabc"):
        for flags in (["-c"], ["-v"], ["-n"]):
            repeated = (b"abcabc\naaaadbaaaadbaaabbb\n" + b"a" * 68 + b"b\n") * 700
            yield "hgrep", ["-Fi", *flags, key], repeated, None
    for pattern in (
        "abc|def", "(?:abc|DEF)[:.]", "(?:lib|core)[:.]", r"a.c|c\wt", r"a[^X]c|XY[^a]",
        r"a\x00c|a.c", r"\xff.C|DEF", r"\x80d\xfe|\xFF.d", r"\[\w\]|ABC",
        r"123|\x00\x00\x00", r"c\wt|a.c", "abc|def|XYz", "a[ab]a|bbb", "ab|abcd",
        "abc|ab", r"a.c|def",
    ):
        for flags in ([], ["-c"], ["-i"], ["-ic"], ["-nv"], ["-niv"], ["-l"], ["-x"], ["-xi"]):
            yield "hgrep", ["-a", *flags, "--", pattern], data, None
    for key in ("abc", "DEF", "abC", "[AB]", "{ab}", "c", "\t", "@", "z", "\\", "XYZab",
                "a" * 37, "a" * 18 + "x", "a" * 30 + "z", "core.", "zzzx"):
        for flags in ([], ["-c"], ["-v"], ["-x"], ["-l"], ["-nv"], ["-n"], ["-vc"]):
            yield "hgrep", ["-a", "-Fi", *flags, "--", key], data, None

    # Trigger the regular-file partitioner, including a final unterminated line.
    big = bytearray(b"0123456789ABCD\n" * 592737)
    offsets = [0, 1, 10000, 65534, 65536, 65537, len(big) - 5]
    for pos in offsets + [rng.randrange(len(big) - 8) for _ in range(300)]:
        big[pos:pos + 5] = b"cATXY"
    Path("parallel.txt").write_bytes(big)
    for pattern in ("c.t|xyz", "CAT|dog", r"AB1|\sNd", "caTxy", "cA", "TY", "A", "W"):
        for flags in (["-c"], ["-ic"], ["-i", "-n"], ["-ivc"], ["-l"]):
            if pattern == "A" and "-n" in flags:
                continue
            literal = ["-Fi"] if "|" not in pattern else []
            yield "hgrep", ["-a", "-j4", *flags, *literal, "--", pattern, "parallel.txt"], b"", None


def cases():
    for jobs in (1, 4):
        j = ["-j", str(jobs)]
        for flags in (
            [], ["-H"], ["-HI"], ["--no-ignore-vcs"], ["-t", "f"], ["-t", "d"],
            ["-t", "l"], ["-t", "x"], ["-t", "e"], ["-d", "1"], ["--min-depth", "2"],
            ["--exact-depth", "2"], ["-e", "rs"], ["-e", "txt", "-e", "md"],
        ):
            yield "hfd", [*j, "-0", *flags, "", "tree"], b"", b"\0"
        for pattern in (["-F", "."], ["-g", "*.rs"], ["-p", r"/sub/.*\.txt$"],
                        ["alpha"], ["Alpha"], [r"^file[0-9]{2}\.rs$"], ["a|core"],
                        ["core|lib|beta|deep"], ["sub|.xt|[A-Z]S"], ["(?:skip|rg)-[af]"],
                        ["-i", "BETA"], ["-s", "beta"], [r"\.txt$"], ["does_not_exist"]):
            yield "hfd", [*j, "-0", *pattern, "tree", "other"], b"", b"\0"
        yield "hfd", [*j, "-0", "", "nl"], b"", b"\0"
        for flags in ([], ["--hidden"], ["--no-ignore"], ["--no-ignore-vcs"], ["-uu"]):
            yield "hgrep", [*j, *flags, "--files", "tree"], b"", b"\n"
        for flags in (["--files", "-0"], ["-0l", "filename"], ["-l", "--null", "newline"]):
            yield "hgrep", [*j, *flags, "nl"], b"", b"\0"
        for pattern in (["-n", "fn"], ["-H0n", "fn"], ["-vc", "fn"], ["-Icn", "fn"],
                        ["-vx", "no match"], ["-x", "fn .+|alpha"]):
            yield "hgrep", [*j, *pattern, "tree"], b"", b"\n"
        for pattern in (["-F", "fn "], ["-Fi", "FN"], ["^fn [a-z]+"], ["^$"],
                        ["[0-9]{2,3}"], ["fun|tool"], ["absent"]):
            for mode in ("-l", "-c"):
                yield "hgrep", [*j, mode, *pattern, "tree"], b"", b"\n"

    yield from byte_patterns()
    yield from search_boundaries()
    for workers in ("-j0", "--threads=1", "--threads=4"):
        yield "hgrep", [workers, "-l", "fn|abc|done", "tree"], b"", b"\n"
    for data in (b"", b"one\n\ntwo\n", b"single line", b"a" * 65535 + b"one\nthree\none",
                 b"Alpha\r\nbETA\nlast", b"\t42 a\nfirst\n"):
        for pattern in (["-F", "one"], ["-Fi", "a"], ["^$"], [r"^[a-z]+$"], ["a|42"], ["-c", "a"],
                        ["-H0n", "one"], ["-nvi", "A"], ["-x", "a|one"], ["-l0", "e"],
                        ["-vxc", "a.*"], ["-F", "-x", "a"], ["-Fi", "-vn", "one"],
                        ["--invert-match", "--line-number", "^$"], ["--line-regexp", ".*"]):
            yield "hgrep", pattern, data, None
    for flags in (["-n", "fn"], ["-I", "fn"], ["-H0c", "fn"], ["-Fi", "-nx", "fn tail"]):
        yield "hgrep", [*flags, "tree/fn.txt", "tree/Alpha.rs"], b"", b"\n"

    for files in ([], ["-"], ["words"], ["large"], ["words", "-", "large"], ["--", "--help"]):
        data = b"stdin here\na\x00b\n"
        yield "hcat", files, data, None
        for mode in ("-l", "-w", "-c", "-lwc", "-lc", "-wc"):
            yield "hwc", [mode, *files], data, "counts"
    for args in (["-sk", "usage"], ["-sk", "usage/empty"], ["-sk", "usage/hello world"],
                 ["-sk", "usage/sparse"], ["-sk", "tree"], ["-skc", "tree", "other"]):
        yield "hdu", args, b"", "du"


def normalize(data, mode, args):
    if mode in ("counts", "du"):
        # Allow padding between numeric columns. Preserve file names exactly.
        cols = len(args[0]) - 1 if mode == "counts" else 1
        prefix = rb"(?m)^[ \t]*" + rb"([0-9]+)[ \t]+" * (cols - 1) + rb"([0-9]+)(?:[ \t]+|(?=\n))"
        return re.sub(prefix, lambda m: b" ".join(m.groups()) + b" ", data)
    return canonical(data, mode)


def check(tool_dir, refs):
    passed, failed = Counter(), Counter()
    # BSD wc can interpret '-' as a literal filename. Give it the same pipe
    # via /dev/stdin and translate only the displayed path back to '-'.
    dash = subprocess.run([refs["hwc"], "-l", "-"], input=b"a\n", capture_output=True)
    use_dev_stdin = dash.returncode != 0
    if use_dev_stdin:
        print("wc reads /dev/stdin for explicit '-' operands on this host")
    for tool, args, data, mode in cases():
        reference_args = args
        if tool == "hgrep" and "--files" not in args:
            reference_args = ["--no-unicode", *args]
            if "-F" not in args and "-Fi" not in args:
                args = ["-E", *args]
        if use_dev_stdin and tool == "hwc":
            reference_args = ["/dev/stdin" if a == "-" else a for a in args]
        result = []
        for binary, flags in ((tool_dir / tool, args), (refs[tool], reference_args)):
            p = subprocess.run([binary, *flags], input=data, capture_output=True, timeout=20)
            out = normalize(p.stdout, mode, args)
            if tool == "hwc" and "/dev/stdin" in flags:
                out = out.replace(b" /dev/stdin\n", b" -\n")
            result.append((p.returncode, out, p.stderr))
        actual, expected = result
        if actual == expected and not actual[2] and actual[0] in ((0, 1) if tool == "hgrep" else (0,)):
            passed[tool] += 1
        else:
            print(f"{tool} {args!r}, stdin {len(data)} bytes")
            print("  Heme", str(actual)[:250])
            print("  Ref ", str(expected)[:250])
            failed[tool] += 1
    for tool, ref in refs.items():
        print(f"{tool} vs {Path(ref).name}: {passed[tool]}/{passed[tool] + failed[tool]} matched")
    return int(bool(failed))


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("bin_dir", type=Path)
    args = ap.parse_args()
    tool_dir = args.bin_dir.resolve()
    refs = {name: shutil.which(ref) for name, ref in
            (("hfd", "fd"), ("hgrep", "rg"), ("hdu", "du"), ("hwc", "wc"), ("hcat", "cat"))}
    refs["hfd"] = refs["hfd"] or shutil.which("fdfind")
    for tool, path in refs.items():
        if not path or not (tool_dir / tool).is_file():
            ap.error(f"missing {tool} or its system reference")
        refs[tool] = Path(path).resolve()
    previous = Path.cwd()
    with tempfile.TemporaryDirectory(prefix="heme-cli-check-") as d:
        try:
            os.chdir(d)
            os.environ.update(LC_ALL="C", HOME=d, XDG_CONFIG_HOME=d, NO_COLOR="1")
            for key in ("RIPGREP_CONFIG_PATH", "BLOCKSIZE", "BLOCK_SIZE", "DU_BLOCK_SIZE", "POSIXLY_CORRECT"):
                os.environ.pop(key, None)
            write_tree()
            return check(tool_dir, refs)
        finally:
            os.chdir(previous)


if __name__ == "__main__":
    raise SystemExit(main())
