#!/usr/bin/env python3
"""Create local, relocatable Heme developer previews. Nothing is uploaded."""
import argparse
import gzip
import hashlib
import os
from pathlib import Path
import re
import shlex
import shutil
import struct
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "target" / "preview-build"
PREVIEW = ROOT / "target" / "preview"
TRIPLES = {
    "macos-arm64": "aarch64-apple-darwin",
    "macos-x86_64": "x86_64-apple-darwin",
    "linux-x86_64": "x86_64-unknown-linux-musl",
}
POLICY = ROOT / "scripts/cli-effects.txt"
EFFECTS = dict(row.split() for row in POLICY.read_text().splitlines())
TOOLS = tuple(EFFECTS)
VERSION = re.search(r'^version\s*=\s*"([0-9.]+)"', (ROOT / "Cargo.toml").read_text(), re.M)[1]


def host():
    info = subprocess.check_output(["rustc", "-vV"], text=True)
    triple = re.search(r"^host: (\S+)", info, re.M)[1]
    for target, known in TRIPLES.items():
        if triple == known or (target == "linux-x86_64" and triple == "x86_64-unknown-linux-gnu"):
            return target, triple
    raise SystemExit(f"Unsupported build host {triple}.")


def verify_format(exe, target):
    with exe.open("rb") as f:
        data = f.read(32)
    if target == "linux-x86_64":
        valid = data[:6] == b"\x7fELF\x02\x01" and data[18:20] == b"\x3e\x00"
    else:
        cpu = 0x0100000c if target == "macos-arm64" else 0x01000007
        valid = data[:8] == struct.pack("<II", 0xfeedfacf, cpu)
    if not valid:
        raise SystemExit(f"{exe} does not contain a {target} executable.")


def build_compiler(target):
    local, local_triple = host()
    triple = local_triple if target == local else TRIPLES[target]
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    flags = flags.split("\x1f") if flags else shlex.split(env.get("RUSTFLAGS", ""))
    for directory, placeholder in ((Path.home(), "/builder"),
                                   (Path(env.get("CARGO_HOME", Path.home()/".cargo")), "/cargo"),
                                   (ROOT, "/src/heme")):
        flags.append(f"--remap-path-prefix={directory}={placeholder}")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    env["CARGO_PROFILE_RELEASE_STRIP"] = "symbols"
    subprocess.run(["cargo", "build", "--release", "--locked", "--bin", "heme",
                    "--target", triple, "--target-dir", BUILD], cwd=ROOT, env=env, check=True)
    exe = BUILD / triple / "release" / "heme"
    verify_format(exe, target)
    return exe



def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build_tools(bin_dir, builder, target, scratch, *, direct_hdu=True):
    """Compile the seven Heme tools for a preview or an offline Thorn catalog."""
    bin_dir.mkdir(parents=True, exist_ok=True)
    for tool in TOOLS:
        source = f"examples/{tool}.heme"
        result = scratch/tool
        if direct_hdu and tool == "hdu" and target == "linux-x86_64":
            command = [builder, "native", source]
        else:
            command = [builder, "llvm", source, "--target", target]
        command += ["--strict", "--allow", EFFECTS[tool]]
        subprocess.run(command + ["-o", result], cwd=ROOT, check=True)
        verify_format(result, target)
        shutil.copyfile(result, bin_dir/tool)
        (bin_dir/tool).chmod(0o755)


def collect(tree, builder, compiler, target, scratch):
    """Whitelist the files in a preview. Intermediate IR stays in scratch."""
    bin_dir = tree/"bin"
    build_tools(bin_dir, builder, target, scratch)
    shutil.copyfile(compiler, bin_dir/"heme")
    (bin_dir/"heme").chmod(0o755)
    sources = [ROOT/"examples"/(name + ".heme")
               for name in (*TOOLS, "start", "library", "fib", "variants", "arrays", "imports",
                            "matrix", "tasks", "image", "gpu")]
    for folder in ("lib", "examples/lib", "tests/fixtures"):
        sources.extend((ROOT/folder).glob("*.heme"))
    sources.extend(ROOT/"benchmarks/byte_count"/name for name in
                   ("bench.heme", "bench.rs", "Cargo.toml", "Cargo.lock", "measure.py"))
    files = sources + [POLICY, ROOT/"docs/cli-tools.md", ROOT/"docs/syscall-roadmap.md",
                       ROOT/"docs/benchmarks/macos-arm64/byte-count.json",
                       ROOT/"docs/checked-bytes.md", ROOT/"proofs/ByteCount.lean",
                       ROOT/"proofs/ByteScan.lean", ROOT/"proofs/Crc32.lean", ROOT/"proofs/Adler32.lean",
                       ROOT/"docs/agents.md", ROOT/"docs/numerics.md",
                       ROOT/"tests/webgpu.mjs", ROOT/"proofs/Simd.lean", ROOT/"proofs/Affine.lean",
                       ROOT/"proofs/Regions.lean", ROOT/"proofs/Ownership.lean",
                       ROOT/"proofs/lean-toolchain",
                       ROOT/"src/runtime/macos.ll", ROOT/"src/runtime/macos.c",
                       ROOT/"src/runtime/linux_libc.ll", ROOT/"src/runtime/posix_threads.c",
                       ROOT/"tests/host_tests.rs", ROOT/"tests/fixtures/hosted_tls.c", ROOT/"tests/syscall_tests.rs",
                       ROOT/"tests/component_tests.rs",
                       ROOT/"scripts/check_preview.sh", ROOT/"scripts/bench_cli_tools.py",
                       ROOT/"scripts/bench_regex.py",
                       ROOT/"scripts/install_cli_tools.sh", ROOT/"scripts/install.sh",
                       ROOT/"scripts/check_cli_tools.py", ROOT/"scripts/check_hawk.py",
                       ROOT/"scripts/check_hjq.py", ROOT/"LANGUAGE_SPEC.md"]
    for f in files:
        if not f.is_file() or f.is_symlink():
            raise SystemExit(f"Expected a regular source file at {f}")
        dest = tree / f.relative_to(ROOT)
        dest.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(f, dest)
    for script in (tree/"scripts").glob("*.sh"):
        script.chmod(0o755)
    (tree/"README.md").write_text(readme(target), encoding="utf-8")
    check_local_links(tree)
    write_checksums(tree)


def write_checksums(tree):
    entries = [digest(p) + "  " + p.relative_to(tree).as_posix()
               for p in sorted(tree.rglob("*")) if p.is_file()]
    (tree/"SHA256SUMS").write_text("\n".join(entries) + "\n", encoding="utf-8")


THORN_FIXTURES = {Path("tools/thorn/tests/fixtures") / name for name in ("registry", "script", "sed")}


def copy_sources(tree, *, thorn_only=False):
    """Package the working sources, including new modules outside the Git index."""
    allowed = {
        "src": {".rs", ".c", ".ll", ".heme", ".txt", ".wgsl", ".mjs"},
        "tests": {".rs", ".heme", ".py", ".c", ".mjs"},
        "proofs": {".lean"},
        "lib": {".heme"},
        "tools/pokeworld": {".heme", ".md"},
        "tools/thorn": {".heme", ".c", ".h", ".sha256", ".py", ".mjs", ".js",
                        ".json", ".txt", ".md", ".sh"},
        "examples": {".heme"},
        "selfhost": {".heme", ".golden"},
        "scripts": {".py", ".sh", ".swift", ".json"},
        "benchmarks": {".heme", ".rs", ".toml", ".lock", ".txt", ".c", ".cpp", ".py", ".cjs"},
        "docs": {".md", ".json", ".svg", ".png"},
        "website": {".toml", ".lock", ".rs", ".heme", ".txt", ".woff2", ".ttf",
                    ".py", ".html", ".css", ".js", ".cjs", ".md"},
    }
    files = [POLICY] + [ROOT / name for name in ("Cargo.toml", "Cargo.lock", "README.md",
                                      "LANGUAGE_SPEC.md", "SELF_HOSTING.md",
                                      "BENCHMARKS.md", "BENCHMARKS_WASM.md",
                                      "proofs/lean-toolchain")]
    if thorn_only:
        allowed = {k: allowed[k] for k in ("src", "lib", "examples", "tools/thorn")}
        files = [POLICY] + [ROOT / name for name in ("Cargo.toml", "Cargo.lock", "scripts/package_preview.py")]
    def abort_walk(error):
        raise error

    for folder, suffixes in allowed.items():
        for directory, dirs, names in os.walk(ROOT / folder, onerror=abort_walk):
            base = Path(directory)
            if base.is_symlink():
                raise SystemExit(f"Unexpected symbolic link at {base}")
            dirs[:] = [d for d in dirs if not d.startswith(".") and d not in
                       {"target", "__pycache__", "node_modules", "dist"}]
            if base == ROOT / "tools/thorn/registry" and (base / ".index").is_dir():
                dirs.append(".index")
            for name in names:
                if (not name.startswith(".") and Path(name).suffix in suffixes
                        or (base/name).relative_to(ROOT) in THORN_FIXTURES):
                    files.append(base / name)
    for src in files:
        if src.is_symlink() or not src.is_file() or any(c in str(src.relative_to(ROOT)) for c in "\r\n\\"):
            raise SystemExit(f"Expected a regular source file at {src}")
        dest = tree / src.relative_to(ROOT)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dest)
        if src.suffix == ".sh" or src.relative_to(ROOT) in THORN_FIXTURES:
            dest.chmod(0o755)


def collect_source(tree):
    copy_sources(tree)
    # Leave the working-tree handoff and internal review instructions out.
    readme_file = tree / "README.md"
    lines = readme_file.read_text(encoding="utf-8").splitlines(keepends=True)
    readme_file.write_text("".join(line for line in lines if "(CONTINUATION.md)" not in line),
                           encoding="utf-8")
    check_local_links(tree)
    write_checksums(tree)


def check_local_links(tree):
    """All relative links in the bundled guides should also work offline."""
    for guide in tree.rglob("*.md"):
        for link in re.findall(r"\]\(([^)]+)\)", guide.read_text(encoding="utf-8")):
            path = link.split("#", 1)[0]
            if not path or re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]*:", path):
                continue
            dest = (guide.parent / path).resolve()
            if not dest.is_relative_to(tree.resolve()) or not dest.exists():
                raise SystemExit(f"Missing package link in {guide.relative_to(tree)}: {link}")


def readme(target):
    if target.startswith("macos-"):
        note = ("The compiler uses Clang and the Apple SDK for native builds. "
                "Install the Xcode Command Line Tools if needed. "
                "This local build has no Developer ID signature or notarization.")
    else:
        note = ("The compiler emits x86-64 Linux ELF by default. "
                "Install Clang to use `--backend llvm` or foreign functions.")
    return f"""# Heme {VERSION} developer preview for {target}

Local test build for this architecture. {note}

Run the following from the extracted directory. The checks use a temporary workspace.
Adding the bin directory to PATH only affects this shell.

```sh
./scripts/check_preview.sh
export PATH="$PWD/bin:$PATH"
heme new hello
heme check hello --locked
heme test hello --json
heme std --find matmul
heme run hello/main.heme
heme build hello/main.heme -o hello/app
./hello/app
heme compile hello/main.heme -o hello/app.wasm
hgrep -n -F 'fn ' examples/fib.heme
```

The starter prints `hello from Heme` and exits with status zero.
Use `heme --help` or pass `--help` to any of the seven command-line tools.
[Tool guide](docs/cli-tools.md) · [Language notes](LANGUAGE_SPEC.md) · [Agent guide](docs/agents.md) · [Numerics](docs/numerics.md)

The package includes the CLI comparison scripts. For example, run
`python3 scripts/check_cli_tools.py bin` with fd, ripgrep, du, wc and cat installed.
Use `HEME_BIN="$PWD/bin/heme" PREFIX="$HOME/.local/bin" ./scripts/install_cli_tools.sh`
to rebuild the seven tools from their bundled sources with Clang.
For prebuilt tool timings, use `python3 scripts/bench_cli_tools.py --bin-dir bin --extended --without-blood`
with the comparison utilities and a populated Cargo registry. The Cargo build and
Rust test commands in the guide require a source checkout. The linked test sources,
fixtures and Darwin runtime are included for reference.

Heme is experimental. Its syntax, ABI and tools can change. Effects constrain calls
at compile time. Projects enforce strict ownership checks. Standalone legacy
code can alias mutable arrays. Treat native programs as ordinary executables.
Checksums let you check file integrity when you trust the supplied digest.
"""


def archive_tree(tree, out):
    # Stable metadata for the same binaries and sources. Clang and rustc
    # output can vary by SDK, toolchain and host.
    name = tree.name + ".tar.gz"
    with tempfile.TemporaryDirectory(dir=out) as folder:
        archive = Path(folder)/name
        with archive.open("wb") as stream, gzip.GzipFile(filename="", mode="wb",
                                                       fileobj=stream, mtime=0) as gz:
            with tarfile.open(mode="w", fileobj=gz, format=tarfile.USTAR_FORMAT) as tar:
                for file in sorted(tree.rglob("*")):
                    if not file.is_file():
                        continue
                    member = tarfile.TarInfo(file.relative_to(tree.parent).as_posix())
                    member.size = file.stat().st_size
                    member.mode = 0o755 if file.stat().st_mode & 0o111 else 0o644
                    with file.open("rb") as data:
                        tar.addfile(member, data)
        checksum = name + ".sha256"
        expected = digest(archive)
        (Path(folder)/checksum).write_text(f"{expected}  {name}\n", encoding="ascii")
        archive.replace(out/name)
        (Path(folder)/checksum).replace(out/checksum)
    print(f"{name}  {expected}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    formats = parser.add_mutually_exclusive_group()
    formats.add_argument("--target", choices=TRIPLES, action="append",
                         help="repeat for multiple packages, defaults to host")
    formats.add_argument("--source-only", action="store_true",
                         help="archive compiler, tools, tests and website sources without binaries")
    parser.add_argument("--output-dir", type=Path, default=PREVIEW)
    args = parser.parse_args()
    out = args.output_dir.resolve()
    if args.source_only:
        out.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory() as scratch:
            tree = Path(scratch) / f"heme-{VERSION}-preview-source"
            collect_source(tree)
            archive_tree(tree, out)
        return
    local, _ = host()
    targets = list(dict.fromkeys(args.target or [local]))
    if local.startswith("linux") and any(t.startswith("macos") for t in targets):
        parser.error("Build Mac packages on a Mac with the Apple SDK.")
    out.mkdir(parents=True, exist_ok=True)
    builder = build_compiler(local)
    for target in targets:
        compiler = builder if local == target else build_compiler(target)
        with tempfile.TemporaryDirectory(dir=BUILD) as directory:
            scratch = Path(directory)
            tree = scratch/f"heme-{VERSION}-preview-{target}"
            collect(tree, builder, compiler, target, scratch)
            if local == target:
                subprocess.run([tree/"scripts/check_preview.sh"], check=True)
            else:
                print(f"Check the extracted {target} package on a compatible machine.", flush=True)
            archive_tree(tree, out)


if __name__ == "__main__":
    main()
