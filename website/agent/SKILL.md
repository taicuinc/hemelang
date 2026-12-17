---
name: heme
description: Write, check, test and build programs in Heme, a systems language with checked effects that compiles to native code and WebAssembly. Use when the user says "use Heme", works in a project with heme.json or .heme files, or wants code whose side effects are checked by the compiler.
---

# Heme

Heme functions declare the effects they use (`with console`, `with fs`, `with args`, `with memory`). A function without effects is pure, and the checker rejects any call that reaches an undeclared effect.

## Set up

Heme ships as native executables, so no Rust toolchain is needed. Download the package for the machine (`macos-arm64`, `macos-x86_64` or `linux-x86_64`) with its `.sha256` file, then install it. The installer verifies the checksum and installs into `~/.heme`.

```sh
sh install.sh --from heme-0.1.0-preview-macos-arm64.tar.gz
export PATH="$HOME/.heme/bin:$PATH"
heme --version
```

Native builds on macOS use Clang from the Xcode Command Line Tools. Linux packages emit static ELF directly. Only if no package is available, build from source: clone `https://github.com/taicuinc/heme-lang` and run `cargo install --locked --path . --bin heme`.

## Learn what exists

The CLI works offline and answers in JSON. Ask it before guessing an API.

```sh
heme capabilities --json          # targets, effects, limits, standard modules
heme std --find NAME --json       # search signatures and effects
heme std MODULE --source          # read a standard module
```

## Feedback loop

```sh
heme new app --json
heme check app --locked --symbols --json
heme test app --locked --json
```

- Keep logic in pure functions and test it with `fn test_name() -> bool`. `heme test` and `heme eval` run pure code in fresh Wasm instances with no host imports and fuel limits.
- Add only the effects a function needs. Use `--strict --allow pure` for code that must not touch the outside world.
- Diagnostics give the file, a 1-based line, a UTF-8 byte column, a code such as `H0102` and a `help` hint. Fix the cause, then check again.
- Run `heme check` and `heme test` before committing.

## Build

```sh
heme run app/main.heme            # native, host default backend
heme build app/main.heme -o app/bin
heme compile app/main.heme -o app.wasm
```

`build` and `run` produce native programs with normal process privileges. Only run code you trust.
