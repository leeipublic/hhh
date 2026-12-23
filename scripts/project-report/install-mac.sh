#!/bin/bash
# Run after Tauri assembles the bundle and before signing the outer app.
set -euo pipefail
cd "$(dirname "$0")/../.."
app=${1:?Expected app path}
identity=${2:?Expected signing identity}
[[ -d "$app/Contents/Resources" && "$app" == *.app && "$(uname -sm)" == 'Darwin arm64' ]]
unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PATH TAURI_SIGNING_PRIVATE_KEY_PASSWORD
python3 scripts/project-report/build.py --release
dest="$app/Contents/Resources/project-report"
[[ ! -e "$dest" && ! -L "$dest" ]] || { echo "Build a fresh app first." >&2; exit 1; }
/usr/bin/ditto target/project-report "$dest"
args=(--force --options runtime --sign "$identity")
if [[ "$identity" != '-' ]]; then args+=(--timestamp); fi
while IFS= read -r -d '' component; do
    if /usr/bin/file -b "$component" | grep -q 'Mach-O'; then
        /usr/bin/codesign "${args[@]}" "$component"
    fi
done < <(find "$dest/_internal" -type f -print0)
while IFS= read -r -d '' framework; do
    /usr/bin/codesign "${args[@]}" "$framework"
done < <(find "$dest/_internal" -depth -name '*.framework' -type d -print0)
/usr/bin/codesign "${args[@]}" "$dest/hhh-report"
/usr/bin/codesign --verify --strict "$dest/hhh-report"
python3 scripts/project-report/build.py --check-installed "$dest/hhh-report"
