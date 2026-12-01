#!/usr/bin/env bash
# Build the archivist-render helper (release) and put it where Tauri expects the
# sidecar: app/src-tauri/binaries/archivist-render-<target triple>[.exe] (gitignored).
# Run before `tauri build` with the bundle config of your platform; see
# docs/RELEASING.md.
#
#   scripts/build-render-helper.sh [<target triple> | universal-apple-darwin]
#
# Without an argument: this machine's triple. `universal-apple-darwin` builds both
# Apple targets, keeps each under its own triple and joins them with lipo (both
# rust targets must be installed).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
host="$(rustc -vV | sed -n 's/^host: //p')"
target="${1:-$host}"
out="$root/app/src-tauri/binaries"
mkdir -p "$out"

build() {
  # Prints the built executable's path.
  local triple="$1"
  (cd "$root" && cargo build --locked --release -p archivist-render --target "$triple" >&2)
  local exe="$root/target/$triple/release/archivist-render"
  case "$triple" in *windows*) exe="$exe.exe" ;; esac
  echo "$exe"
}

if [ "$target" = "universal-apple-darwin" ]; then
  arm="$(build aarch64-apple-darwin)"
  intel="$(build x86_64-apple-darwin)"
  # `tauri build --target universal-apple-darwin` builds the app once per architecture,
  # and each build looks for the sidecar of its own triple; the bundle then takes the
  # joined one.
  cp "$arm" "$out/archivist-render-aarch64-apple-darwin"
  cp "$intel" "$out/archivist-render-x86_64-apple-darwin"
  lipo -create -output "$out/archivist-render-universal-apple-darwin" "$arm" "$intel"
  echo "$out/archivist-render-universal-apple-darwin"
else
  exe="$(build "$target")"
  suffix=""
  case "$target" in *windows*) suffix=".exe" ;; esac
  cp "$exe" "$out/archivist-render-$target$suffix"
  echo "$out/archivist-render-$target$suffix"
fi
