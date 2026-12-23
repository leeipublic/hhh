#!/bin/bash
# Local Apple Silicon trial of app recording in hhh Offline.
# Ad hoc signature only: no install, notarization or Keychain ACL edits.
# App recording works only on the macOS build the app was made on. Rebuild after updates.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "$*" >&2; exit 1; }
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || fail "Requires an Apple Silicon Mac."

# Cargo cannot detect an OS update by itself. A new value reruns the build script.
HHH_MAC_OS_BUILD=$(/usr/sbin/sysctl -n kern.osversion)
[[ $HHH_MAC_OS_BUILD =~ ^[[:alnum:]]{1,32}$ ]] || fail "Unexpected macOS build: $HHH_MAC_OS_BUILD"
export HHH_MAC_OS_BUILD

manifest=apps/desktop/src-tauri/Cargo.toml
target=$(cargo metadata --locked --no-deps --format-version 1 --manifest-path "$manifest" |
  node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).target_directory))')
[[ -d $target || ! -e $target ]] || fail "Unexpected Cargo target directory: $target"

pnpm --filter @hhh/desktop tauri build --ci --no-sign \
  --features mac-session-recording --bundles app --config '{"bundle":{"active":true}}' -- --locked

# Cargo keeps build script output in build/hhh-desktop-*/output or, in newer
# layouts, build/hhh-desktop/*/run/stdout. Any output with this build qualifies:
# Cargo skips the build script when HHH_MAC_OS_BUILD has not changed.
find "$target/release/build" -path '*hhh-desktop*' \( -name output -o -name stdout \) \
  -exec grep -qx "cargo:rustc-env=HHH_CHECKED_MAC_BUILD=$HHH_MAC_OS_BUILD" {} \; -print | grep -q . ||
  fail "The build did not record macOS $HHH_MAC_OS_BUILD. App recording would stay off."
app="$target/release/bundle/macos/hhh Offline.app"
[[ $(/usr/bin/plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist") == zone.hhh.offline ]] ||
  fail "Unexpected app bundle: $app"
exe="$app/Contents/MacOS/$(/usr/bin/plutil -extract CFBundleExecutable raw "$app/Contents/Info.plist")"
[[ $(/usr/bin/lipo -archs "$exe") == arm64 ]] ||
  fail "Expected an Apple Silicon executable. Check the Rust toolchain's default host."
bash scripts/project-report/install-mac.sh "$app" -
/usr/bin/codesign --force --sign - "$app"
/usr/bin/codesign --verify --strict "$app"
echo "App recording trial for macOS $HHH_MAC_OS_BUILD: $app"
