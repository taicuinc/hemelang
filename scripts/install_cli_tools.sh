#!/bin/sh
# Build and install the pure-Heme command-line tools.
set -eu

case "${1-}" in
  -h|--help)
    cat <<'USAGE'
usage: [PREFIX=dir] [HEME_BACKEND=best|llvm|native] [HEME_BIN=path] scripts/install_cli_tools.sh
Install hcat, hwc, hgrep, hfd, hdu, hawk and hjq in PREFIX (default $HOME/.local/bin).
The default uses LLVM on macOS. On Linux x86-64 it uses direct ELF for hdu and LLVM for the rest.
Set HEME_BIN to use an existing compiler and skip the Cargo build.
USAGE
    exit 0 ;;
esac
if [ "$#" -ne 0 ]; then
  echo "unexpected argument $1. Run scripts/install_cli_tools.sh --help" >&2
  exit 2
fi

backend=${HEME_BACKEND:-best}
prefix=${PREFIX:-$HOME/.local/bin}
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
policy="$root/scripts/cli-effects.txt"

case "$backend" in
  best|llvm|native) ;;
  *) echo "HEME_BACKEND must be best, llvm, or native" >&2; exit 2 ;;
esac

if [ "$(uname -s)" = Darwin ]; then
  if [ "$backend" = native ]; then
    echo "HEME_BACKEND=native emits Linux ELF. Use llvm to install on macOS." >&2
    exit 2
  fi
  backend=llvm
fi

mkdir -p -- "$prefix"
# Resolve paths before switching to the source tree, including a relative
# prefix supplied from another working directory.
prefix=$(CDPATH= cd -- "$prefix" && pwd -P)
while read -r name effects; do
  if [ -d "$prefix/$name" ]; then
    echo "cannot install over directory $prefix/$name" >&2
    exit 1
  fi
done < "$policy"
if [ -n "${HEME_BIN:-}" ]; then
  compiler=$(command -v "$HEME_BIN") || { echo "cannot find compiler $HEME_BIN" >&2; exit 1; }
  case "$compiler" in /*) ;; *) compiler="$PWD/$compiler" ;; esac
else
  compiler="$root/target/release/heme"
fi
cd "$root"
if [ -z "${HEME_BIN:-}" ]; then cargo build --release --locked --quiet; fi
stage=$(mktemp -d "$prefix/.heme-install.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

while read -r name effects; do
  source="examples/$name.heme"
  compile_backend=$backend
  if [ "$backend" = best ]; then
    case "$name" in hdu) compile_backend=native ;; *) compile_backend=llvm ;; esac
  fi
  tmp="$stage/$name"
  set -- "$compile_backend" "$source" -o "$tmp"
  set -- "$@" --strict --allow "$effects"
  "$compiler" "$@" </dev/null
  chmod 755 "$tmp"
  "$tmp" --version </dev/null
  echo "built $name ($compile_backend)"
done < "$policy"

# Do not replace any installed tools if compilation fails midway.
while read -r name effects; do
  mv "$stage/$name" "$prefix/$name"
  echo "installed $prefix/$name"
done < "$policy"
