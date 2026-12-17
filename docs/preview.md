# Local developer previews

Heme is ready for evaluation on Apple Silicon, Intel macOS and x86-64 Linux. The language, ABI and tooling can change. New projects check ownership and declared effects. General lifetimes, language-level proof checking, full compatibility with the reference command-line tools and a stable ABI remain open.

## Build for this machine

Use a recent stable Rust toolchain with Cargo, Python 3.9 or newer and a C compiler for bundled SQLite. The seven programs also need Clang. On macOS install the Xcode Command Line Tools.

```sh
python3 scripts/package_preview.py
```

The [packager](../scripts/package_preview.py) builds a stripped compiler and seven tools, checks executable formats, verifies relative documentation links and runs the host package's smoke test. It writes a tarball and its SHA-256 digest under `target/preview`. Set `--output-dir` to choose a different directory. No files are published or installed.

Each archive includes `bin/heme`, the seven tools, their Heme sources, libraries, a starter, examples, reference material and test scripts. The packager normalizes member order, timestamps and permissions. Compilers and SDKs can still change binary content.

## Build from a source snapshot

Run `python3 scripts/package_preview.py --source-only` to capture the working code before it is committed. The tarball includes the compiler, tools, tests, website, benchmarks and reference docs. It includes new files of the supported source types in those directories. Review the contents before sharing. Git data, handoff notes, dependency caches and built binaries are omitted. Building the compiler still needs the Cargo dependencies locally or access to their registry.

```sh
cd target/preview
name=heme-0.1.0-preview-source
shasum -a 256 -c "$name.tar.gz.sha256"
work=$(mktemp -d)
tar -xzf "$name.tar.gz" -C "$work"
cd "$work/$name"
shasum -a 256 -c SHA256SUMS
cargo build --release --locked --bin heme
./target/release/heme run examples/start.heme
```

On Linux, use `sha256sum -c` in place of `shasum -a 256 -c`. Run `python3 tests/preview_packages.py` to verify archive contents and confirm that repacking the extracted sources reproduces the same bytes with the same Python and compression runtime.

## Check an extracted archive

Use the filename matching your host. Change `macos-arm64` to `macos-x86_64` or `linux-x86_64` as appropriate.

```sh
cd target/preview
name=heme-0.1.0-preview-macos-arm64
shasum -a 256 -c "$name.tar.gz.sha256"
work=$(mktemp -d)
tar -xzf "$name.tar.gz" -C "$work"
cd "$work/$name"
./scripts/check_preview.sh
export PATH="$PWD/bin:$PATH"
heme new hello
heme test hello --locked --json
heme std --find matmul --json
heme run hello/main.heme
```

On Linux, `sha256sum -c "$name.tar.gz.sha256"` also works. The [smoke test](../scripts/check_preview.sh) checks the file manifest, project creation, refusal to overwrite the project, diagnostics, native execution, the Wasm and component outputs and all seven tools. It also verifies a package lock, runs pure task, matrix, image and GPU reference tests, and emits WGSL and JavaScript. It needs no GPU. For the full [comparison suite](cli-tools.md), install the reference utilities and run the checks from the extracted directory.

```sh
python3 scripts/check_cli_tools.py bin
python3 scripts/check_hawk.py bin/hawk
python3 scripts/check_hjq.py bin/hjq
```

## Cross-builds

Repeat `--target` to create several archives in one invocation. Mac builds require a Mac with an Apple SDK. A Mac with both Apple Rust targets can build both architectures.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
python3 scripts/package_preview.py --target macos-arm64 --target macos-x86_64
```

The native Linux build uses the host's GNU or musl Rust target. Cross-building Linux from macOS uses `x86_64-unknown-linux-musl`. Install that Rust target, make Linux-capable Clang and `ld.lld` available on `PATH` and configure a musl cross compiler and archiver for SQLite. For example, with the standard musl cross tools installed, run the following.

```sh
rustup target add x86_64-unknown-linux-musl
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CC_x86_64_unknown_linux_musl=x86_64-linux-musl-gcc
export AR_x86_64_unknown_linux_musl=x86_64-linux-musl-ar
python3 scripts/package_preview.py --target linux-x86_64
```

Always run `./scripts/check_preview.sh` from the extracted directory on a compatible host. Building a file with a valid header establishes only its format. Rosetta and QEMU help with correctness checks. Use native hardware for performance comparisons.

## Release status

These are local evaluation builds. Checksums identify the bytes when obtained from a trusted source. The Mac archives lack a Developer ID signature and notarization. Before public distribution the project still needs a licensing decision, signed release artifacts, a supported platform policy and a repeatable release process.

The [offline site](../website/README.md) omits local binaries by default. After building and testing the archives, run `python3 website/build.py --with-previews` to include the locally available packages and matching checksums in the guide and portable ZIP. This command writes local files only.
