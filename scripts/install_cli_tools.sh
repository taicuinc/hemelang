#!/bin/sh
# Build and install the pure-Heme command-line tools.
set -eu

backend=${HEME_BACKEND:-best}
prefix=${PREFIX:-$HOME/.local/bin}
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

case "$backend" in
  best|llvm|native) ;;
  *) echo "HEME_BACKEND must be best, llvm, or native" >&2; exit 2 ;;
esac

mkdir -p "$prefix"
cd "$root"
cargo build --release --quiet

for spec in \
  hgrep:examples/hgrep.heme:llvm \
  hfd:examples/hfd.heme:llvm \
  hdu:examples/hdu.heme:native \
  hawk:examples/hawk.heme:llvm \
  hjq:examples/hjq.heme:llvm
do
  name=${spec%%:*}
  rest=${spec#*:}
  source=${rest%%:*}
  best_backend=${rest#*:}
  compile_backend=$backend
  if [ "$backend" = best ]; then compile_backend=$best_backend; fi
  tmp="$prefix/.$name.tmp.$$"
  target/release/heme "$compile_backend" "$source" -o "$tmp"
  chmod 755 "$tmp"
  mv "$tmp" "$prefix/$name"
  echo "installed $prefix/$name ($compile_backend)"
done
