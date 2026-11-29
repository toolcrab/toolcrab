#!/bin/bash
# Builds Toolcrab and assembles target/<profile>/Toolcrab.app, then signs it.
#
#   scripts/bundle.sh             debug build, bundle id org.toolcrab.Toolcrab.dev
#   scripts/bundle.sh --release   release build, bundle id org.toolcrab.Toolcrab
#   scripts/bundle.sh --out target/diag
#                                 the bundle goes to <dir>/Toolcrab.app instead (same build,
#                                 identity and bundle id), for example a second copy to test
#                                 while the usual one runs
#
# The app icon is the prebuilt bundle/icon/Toolcrab.icns; scripts/make-icon.sh regenerates it
# from bundle/icon/toolcrab.png.
#
# Signing: with the "Toolcrab Dev" identity when it exists (see scripts/create-dev-cert.sh),
# otherwise ad-hoc. macOS remembers privacy permissions per signing identity, so only the
# first keeps them across rebuilds.
set -euo pipefail

cd "$(dirname "$0")/.."

profile=debug
bundle_id=org.toolcrab.Toolcrab.dev
out=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release)
            profile=release
            bundle_id=org.toolcrab.Toolcrab
            shift
            ;;
        --out)
            [[ -n "${2:-}" ]] || { echo "usage: scripts/bundle.sh [--release] [--out <dir>]" >&2; exit 2; }
            out="$2"
            shift 2
            ;;
        *)
            echo "usage: scripts/bundle.sh [--release] [--out <dir>]" >&2
            exit 2
            ;;
    esac
done

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
# The bundle versions take only numbers: 0.1.0-beta.1 is 0.1.0 there.
numeric_version=${version%%-*}

if [[ "$profile" == release ]]; then
    cargo build --release -p toolcrab
else
    cargo build -p toolcrab
fi

if [[ -z "$out" ]]; then
    app="target/$profile/Toolcrab.app"
    # Start from an empty bundle so no file from an older build stays inside.
    if [[ -d "$app" ]]; then
        rm -rf "target/$profile/Toolcrab.app"
    fi
else
    # Another location is only overwritten file by file, never deleted: a mistyped path
    # must not remove anything.
    app="$out/Toolcrab.app"
fi
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/toolcrab" "$app/Contents/MacOS/toolcrab"
cp bundle/icon/Toolcrab.icns "$app/Contents/Resources/Toolcrab.icns"
sed -e "s/__BUNDLE_ID__/$bundle_id/" -e "s/__NUMERIC_VERSION__/$numeric_version/" bundle/Info.plist \
    > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
# One <lang>.lproj per language: macOS then treats the app as localised and shows the usage
# descriptions (bundle/lproj/*/InfoPlist.strings) in the user's macOS language.
for lproj in bundle/lproj/*.lproj; do
    mkdir -p "$app/Contents/Resources/$(basename "$lproj")"
    cp "$lproj/InfoPlist.strings" "$app/Contents/Resources/$(basename "$lproj")/InfoPlist.strings"
    plutil -lint -s "$app/Contents/Resources/$(basename "$lproj")/InfoPlist.strings"
done

identity="Toolcrab Dev"
if security find-identity -v -p codesigning | grep -q "\"$identity\""; then
    sign_with="$identity"
else
    echo "warning: no \"$identity\" signing identity; signing ad-hoc, so privacy grants will not survive rebuilds (run scripts/create-dev-cert.sh once)" >&2
    sign_with="-"
fi
codesign --force --sign "$sign_with" --identifier "$bundle_id" "$app"
codesign --verify --strict "$app"

echo "Built $app ($bundle_id $version, signed with: $sign_with)"
