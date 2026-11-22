#!/usr/bin/env bash
# Download the pinned PDFium build (https://github.com/bblanchon/pdfium-binaries),
# check its SHA-256 and put the library and its licences in
# app/src-tauri/resources/pdfium/ (gitignored). Used by CI, the release workflow and
# developers alike; see docs/RELEASING.md.
#
#   scripts/fetch-pdfium.sh [win-x64 | mac-arm64 | mac-x64 | mac-univ | linux-x64 | linux-arm64]
#
# Without an argument the target is this machine's. `mac-univ` is the universal
# (arm64 + x86_64) dylib for the universal macOS app. PDFIUM_DIR overrides the
# destination. Prints the library's path on the last line (a Windows path under Git
# Bash, ready for ARCHIVIST_PDFIUM).
#
# To move to a newer PDFium: pick a chromium/NNNN release that pdfium-render supports
# (a `pdfium_NNNN` feature, crates/archivist-render/Cargo.toml), update RELEASE and
# every hash below (`gh api repos/bblanchon/pdfium-binaries/releases/tags/chromium/NNNN
# --jq '.assets[] | "\(.name) \(.digest)"'`), and bump THUMB_VERSION.
set -euo pipefail

RELEASE="chromium/8125"

sha256_of_target() {
  case "$1" in
    win-x64)     echo 9a964261760cff52570aabf038ab346d3a5034dd8b30d0d5fe8861235d356b8b ;;
    mac-arm64)   echo 4939bd935ac83ddc09a3a4f038bc43a19cea1660316a3667f26cb07a070e139d ;;
    mac-x64)     echo 8a5193535b80c7215d8932f6647ae5097465b6dba2811602c21e120c2af112b0 ;;
    mac-univ)    echo 0cf06803b9a4acc489fc967a1b05990622ca1cf41fa027ff9cc89eeab9b19279 ;;
    linux-x64)   echo e1c3ce6e270cb5e0c20816b379ad9f2c1309972697c505f508de92bf5e7d6659 ;;
    linux-arm64) echo 8b8818f2ec57d1b213d952ca6d7f0ffeca9d0110487d0e20ad83ba918bc92efa ;;
    *) return 1 ;;
  esac
}

detect() {
  case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN* | Windows_NT) echo win-x64 ;;
    Darwin)
      case "$(uname -m)" in
        arm64) echo mac-arm64 ;;
        *) echo mac-x64 ;;
      esac ;;
    Linux)
      case "$(uname -m)" in
        aarch64 | arm64) echo linux-arm64 ;;
        *) echo linux-x64 ;;
      esac ;;
    *) echo "unsupported system: $(uname -s)" >&2; return 1 ;;
  esac
}

target="${1:-$(detect)}"
expected="$(sha256_of_target "$target")" || {
  echo "unknown target '$target' (win-x64, mac-arm64, mac-x64, mac-univ, linux-x64, linux-arm64)" >&2
  exit 2
}
case "$target" in
  win-*) lib_in_archive="bin/pdfium.dll"; lib="pdfium.dll" ;;
  mac-*) lib_in_archive="lib/libpdfium.dylib"; lib="libpdfium.dylib" ;;
  *) lib_in_archive="lib/libpdfium.so"; lib="libpdfium.so" ;;
esac

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="${PDFIUM_DIR:-$root/app/src-tauri/resources/pdfium}"
stamp="$RELEASE $target $expected"

# A path the programs we start understand (a C:\ path under Git Bash on Windows).
native() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi
}

if [ -f "$dest/$lib" ] && [ "$(cat "${dest}.fetched" 2>/dev/null)" = "$stamp" ]; then
  echo "PDFium $RELEASE ($target) is already in $dest" >&2
  native "$dest/$lib"
  exit 0
fi

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/download" "$work/unpacked"
archive="$work/download/pdfium-$target.tgz"
url="https://github.com/bblanchon/pdfium-binaries/releases/download/$RELEASE/pdfium-$target.tgz"
echo "Downloading $url" >&2
curl -fsSL --retry 3 -o "$archive" "$url"
actual="$(sha256 "$archive")"
if [ "$actual" != "$expected" ]; then
  echo "SHA-256 mismatch for pdfium-$target.tgz: expected $expected, got $actual" >&2
  exit 1
fi
# Only the files we ship are taken out of the archive.
tar -xzf "$archive" -C "$work/unpacked" "$lib_in_archive" LICENSE licenses

# Never wipe a folder we did not fill: a PDFIUM_DIR that already holds other files and
# was not written by this script is refused, and only our own files are replaced.
if [ -n "${PDFIUM_DIR:-}" ] && [ -d "$dest" ] && [ -n "$(ls -A "$dest")" ] \
  && [ ! -f "${dest}.fetched" ]; then
  echo "PDFIUM_DIR=$dest is not empty and was not filled by this script; not touching it" >&2
  exit 1
fi
rm -f "$dest/$lib" "$dest/LICENSE"
rm -rf "$dest/licenses"
mkdir -p "$dest"
cp "$work/unpacked/$lib_in_archive" "$dest/$lib"
cp "$work/unpacked/LICENSE" "$dest/LICENSE"
cp -R "$work/unpacked/licenses" "$dest/licenses"
echo "$stamp" > "${dest}.fetched"
echo "PDFium $RELEASE ($target) is in $dest" >&2
native "$dest/$lib"
