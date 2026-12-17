#!/bin/sh
# Run from any directory, against an extracted package. Do not depend on a checkout.
set -eu

if [ "$#" -gt 1 ]; then
  echo "usage: $0 [unpacked-preview-directory]" >&2
  exit 2
fi
package=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
if [ "$#" = 1 ]; then package=$(CDPATH= cd -- "$1" && pwd -P); fi
if [ ! -f "$package/SHA256SUMS" ] || [ ! -x "$package/bin/heme" ]; then
  echo "expected an unpacked Heme preview in $package" >&2
  exit 1
fi
(
  cd "$package"
  if command -v sha256sum >/dev/null; then
    sha256sum -c SHA256SUMS >/dev/null
  else
    shasum -a 256 -c SHA256SUMS >/dev/null
  fi
)
export LC_ALL=C
work=$(mktemp -d "${TMPDIR:-/tmp}/heme-preview.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
bin=$package/bin

equal() {
  if [ "$1" != "$2" ]; then
    printf '%s\nExpected <%s>\nReceived <%s>\n' "$3" "$2" "$1" >&2
    exit 1
  fi
}

for program in heme hcat hwc hdu hfd hgrep hawk hjq; do
  "$bin/$program" --version
  "$bin/$program" --help >/dev/null
done

"$bin/heme" new 'hello world'
src='hello world/main.heme'
cmp "$src" "$package/examples/start.heme"
if "$bin/heme" new 'hello world' 2>/dev/null; then echo "overwrote a project" >&2; exit 1; fi
cmp "$src" "$package/examples/start.heme"
"$bin/heme" check "$src" --json --symbols > symbols.json
count=$("$bin/hjq" -c '.symbols | length' symbols.json)
equal "$count" 3 symbols
"$bin/heme" check - --symbols < "$src" > stdin.json
equal "$("$bin/hjq" -c '.symbols | length' stdin.json)" 3 stdin-symbols
"$bin/heme" test 'hello world' --locked --json > test.json
equal "$("$bin/hjq" -c .passed test.json)" 1 tests
"$bin/heme" new numbers --lib
"$bin/heme" pkg add 'hello world' numbers
"$bin/heme" pkg verify 'hello world'
"$bin/heme" check 'hello world' --locked
printf '%s\n' 'import "pkg:numbers"; fn main() -> i32 { twice(21) }' >'hello world/linked.heme'
"$bin/heme" native 'hello world/linked.heme' --locked --allow pure -o linked
"$bin/heme" artifact verify linked --source 'hello world/linked.heme' --locked --allow pure
rm 'hello world/linked.heme'
"$bin/heme" pkg remove 'hello world' numbers
while read -r tool effects; do
  "$bin/heme" check "$package/examples/$tool.heme" --strict --allow "$effects" </dev/null
done < "$package/scripts/cli-effects.txt"
"$bin/heme" std png_stream --json >png_stream.json
equal "$("$bin/hjq" -c '.modules[0].strict' png_stream.json)" true png-stream-strict
"$bin/heme" std io --json >io.json
equal "$("$bin/hjq" -c '.modules[0].strict' io.json)" true io-strict
"$bin/heme" std matrix --find matmul --json >matrix.json
equal "$("$bin/hjq" -c '.modules[0].functions | length' matrix.json)" 2 matmul
for example in tasks matrix image gpu; do
  "$bin/heme" test "$package/examples/$example.heme" --allow pure
done
"$bin/heme" gpu "$package/examples/gpu.heme" --fn gpu_matmul32 -o kernel.wgsl
"$bin/heme" gpu "$package/examples/gpu.heme" --fn gpu_axpy32 --js -o kernel.mjs
test -s kernel.wgsl && test -s kernel.mjs || exit 1
printf '%s\n' 'fn main() -> i32 { 4 * 5 }' >base.heme
printf '%s\n' 'fn main() -> i32 { 6 * 5 }' >ours.heme
printf '%s\n' 'fn main() -> i32 { 4 * 7 }' >theirs.heme
"$bin/heme" merge base.heme ours.heme theirs.heme --dry-run --json >merge.json
equal "$("$bin/hjq" -r .source merge.json)" 'fn main() -> i32 { (6 * 7) }' merge
printf '%s\n' 'fn main() -> i32 { 8 * 5 }' >theirs.heme
status=0
"$bin/heme" merge base.heme ours.heme theirs.heme --dry-run --json >merge.json || status=$?
equal "$status" 1 conflict-status
equal "$("$bin/hjq" -c '.conflicts' merge.json)" '["main"]' conflict
test ! -e .heme
test ! -e merged.heme
"$bin/heme" run "$src" > run.txt
printf 'hello from Heme\n' > expected.txt
cmp expected.txt run.txt
"$bin/heme" build "$src" -o 'hello world/app'
'./hello world/app' > built.txt
cmp expected.txt built.txt
"$bin/heme" compile "$src" -o example.wasm
"$bin/heme" wit "$package/examples/fib.heme" -o example.wit
"$bin/heme" component "$package/examples/fib.heme" -o example.component.wasm
test -s example.wasm && test -s example.wit && test -s example.component.wasm || exit 1

"$bin/hcat" run.txt built.txt > combined
lines=$("$bin/hwc" -lwc < combined)
equal "$lines" '2 6 32' hwc
usage=$("$bin/hdu" -s -b combined)
equal "$usage" "$(printf '32\tcombined')" hdu
matches=$("$bin/hgrep" -n -F Heme combined)
equal "$matches" "$(printf '1:hello from Heme\n2:hello from Heme')" hgrep
found=$("$bin/hfd" -e heme '^main\.heme$' 'hello world')
equal "$found" "$src" hfd
mkdir second
touch second/main.heme
printf '%s\000' "$src" second/main.heme "$src" > expected.paths
"$bin/hfd" -0 -j 1 '^main\.heme$' 'hello world' second 'hello world' > found.paths
cmp expected.paths found.paths
total=$(printf 'x,18\ny,24\n' | "$bin/hawk" -F, '{ s += $2 } END { print s }')
equal "$total" 42 hawk
json=$("$bin/hjq" -nc '[1,2,3] | map(. * .)')
equal "$json" '[1,4,9]' hjq
echo 'Preview checks passed.'
