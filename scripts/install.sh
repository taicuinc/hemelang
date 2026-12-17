#!/bin/sh
# Install a prebuilt Heme compiler and its seven tools. No Rust toolchain is
# needed: the package contains native executables.
#
#   curl -fsSL "$HEME_RELEASE_URL/install.sh" | sh
#   sh install.sh --from heme-0.1.0-preview-macos-arm64.tar.gz
#   sh heme-0.1.0-preview-macos-arm64/scripts/install.sh   (from an extracted package)
#
# Options
#   --from FILE      install a package you already downloaded (offline)
#   --prefix DIR     where to install (default: $HOME/.heme)
#   --version VER    package version to download (default: 0.1.0)
# Environment
#   HEME_RELEASE_URL base URL that serves the .tar.gz and .tar.gz.sha256 files
set -eu

prefix="${HEME_PREFIX:-$HOME/.heme}"
version="${HEME_VERSION:-0.1.0}"
from=""
base="${HEME_RELEASE_URL:-https://github.com/taicuinc/heme-lang/releases/download/v$version}"

say() { printf '%s\n' "$*"; }
die() { printf 'heme install: %s\n' "$*" >&2; exit 1; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --from) [ "$#" -ge 2 ] || die "--from needs a file"; from="$2"; shift 2 ;;
    --prefix) [ "$#" -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift 2 ;;
    --version) [ "$#" -ge 2 ] || die "--version needs a value"; version="$2"; shift 2 ;;
    -h|--help) sed -n '2,15p' "$0" 2>/dev/null || true; exit 0 ;;
    *) die "unknown option $1" ;;
  esac
done

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=macos-arm64 ;;
  Darwin-x86_64) target=macos-x86_64 ;;
  Linux-x86_64) target=linux-x86_64 ;;
  *) die "no prebuilt package for $(uname -s) $(uname -m) yet. Build from source instead." ;;
esac

sha256() {
  if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else die "need shasum or sha256sum to verify the download"; fi
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM
name="heme-$version-preview-$target"

# Run from inside an extracted package: install that tree directly.
here=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd || true)
if [ -z "$from" ] && [ -n "$here" ] && [ -x "$here/../bin/heme" ] && [ -f "$here/../SHA256SUMS" ]; then
  tree=$(CDPATH= cd -- "$here/.." && pwd)
  name=$(basename "$tree")
  version=$(printf '%s' "$name" | sed -n 's/^heme-\([0-9.]*\)-preview-.*/\1/p')
  [ -n "$version" ] || version=local
  cp -R "$tree" "$work/$name"
  archive=""
  sums=""
elif [ -n "$from" ]; then
  [ -f "$from" ] || die "cannot read $from"
  archive="$from"
  name=$(basename "$from" .tar.gz)
  if [ -f "$from.sha256" ]; then sums="$from.sha256"; else sums=""; fi
else
  command -v curl >/dev/null 2>&1 || die "need curl to download Heme"
  say "Downloading $name for $target"
  archive="$work/$name.tar.gz"
  sums="$work/$name.tar.gz.sha256"
  curl -fsSL "$base/$name.tar.gz" -o "$archive" || die "download failed from $base"
  curl -fsSL "$base/$name.tar.gz.sha256" -o "$sums" || die "checksum download failed"
fi

if [ -z "$archive" ]; then
  say "Installing the extracted package in $tree"
elif [ -n "$sums" ]; then
  expected=$(cut -d' ' -f1 "$sums")
  actual=$(sha256 "$archive")
  [ "$expected" = "$actual" ] || die "checksum mismatch for $(basename "$archive")"
  say "Checksum verified"
else
  say "No .sha256 file next to the package; skipping verification"
fi

[ -z "$archive" ] || tar -xzf "$archive" -C "$work"
[ -x "$work/$name/bin/heme" ] || die "package does not contain bin/heme"

dest="$prefix/$version"
rm -rf "$dest"
mkdir -p "$dest" "$prefix/bin"
cp -R "$work/$name/." "$dest/"
for exe in "$dest"/bin/*; do ln -sf "$exe" "$prefix/bin/$(basename "$exe")"; done

"$prefix/bin/heme" --version >/dev/null || die "the installed compiler did not start"
say "Installed $("$prefix/bin/heme" --version) to $dest"

case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *) say ""; say "Add Heme to your PATH:"; say "  export PATH=\"$prefix/bin:\$PATH\"" ;;
esac
if [ "$target" != linux-x86_64 ] && ! command -v clang >/dev/null 2>&1; then
  say ""
  say "Native builds on macOS use Clang. Install it with: xcode-select --install"
fi
say ""
say "Next: heme new hello && heme run hello/main.heme"
