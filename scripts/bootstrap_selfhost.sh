#!/bin/sh
# Check the Heme-written LLVM driver at a fixed point on the current host.
set -eu

cd "$(dirname "$0")/.."
host=$(uname -s)
case "$host-$(uname -m)" in
  Darwin-arm64) default=macos-arm64 ;;
  Darwin-x86_64) default=macos-x86_64 ;;
  Linux-x86_64) default=linux-x86_64 ;;
  *) echo "unsupported bootstrap host" >&2; exit 2 ;;
esac
target=${1:-$default}
case "$host-$target" in
  Darwin-macos-arm64|Darwin-macos-x86_64|Linux-linux-x86_64) ;;
  *) echo "choose a target this host can execute" >&2; exit 2 ;;
esac
if [ $# -gt 1 ]; then echo "usage: $0 [target]" >&2; exit 2; fi
if [ -z "${HEME_BIN:-}" ]; then
  cargo build --release --locked --quiet
  HEME_BIN=target/release/heme
fi
work=$(mktemp -d "${TMPDIR:-/tmp}/heme-bootstrap.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

link_driver() {
  if [ "$host" = Darwin ]; then
    # Prefer the native clang even when the shell is running under Rosetta.
    /usr/bin/arch -arm64 -x86_64 clang -O3 -Wno-override-module -arch "${target#macos-}" "$1" -o "$2"
  else
    clang -O3 -Wno-override-module -nostdlib -static "$1" -o "$2"
  fi
}

src=selfhost/llvm_driver.heme
"$HEME_BIN" llvm "$src" --target "$target" -o "$work/stage1"
"$work/stage1" "$src" "$work/stage2.ll" --target "$target"
link_driver "$work/stage2.ll" "$work/stage2"
"$work/stage2" "$src" "$work/stage3.ll" --target "$target"
cmp "$work/stage2.ll" "$work/stage3.ll"
echo "identical $target LLVM output ($(wc -c < "$work/stage3.ll" | tr -d ' ') bytes)"
if [ "$host" = Darwin ]; then
  # No cross linker is needed to verify deterministic Linux text.
  "$work/stage1" "$src" "$work/linux2.ll" --target linux-x86_64
  "$work/stage2" "$src" "$work/linux3.ll"
  cmp "$work/linux2.ll" "$work/linux3.ll"
  echo "identical Linux LLVM output ($(wc -c < "$work/linux3.ll" | tr -d ' ') bytes)"
fi
for fixture in iteration tree layout raw floats float32 division unit parallelism; do
  "$work/stage2" "tests/fixtures/$fixture.heme" "$work/$fixture.ll" --target "$target"
  link_driver "$work/$fixture.ll" "$work/$fixture"
  result=0
  "$work/$fixture" || result=$?
  if [ "$result" -ne 42 ]; then
    echo "$fixture exited $result, expected 42" >&2
    exit 1
  fi
done
echo "self-hosted LLVM smoke tests passed ($target)"
