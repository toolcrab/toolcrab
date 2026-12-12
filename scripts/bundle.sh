#!/bin/bash
# Builds Toolcrab and its speech helper (toolcrab-tts, beside it in Contents/MacOS) and assembles
# target/<profile>/Toolcrab.app, then signs it.
#
#   scripts/bundle.sh             debug build, bundle id org.toolcrab.Toolcrab.dev
#   scripts/bundle.sh --release   release build, bundle id org.toolcrab.Toolcrab
#   scripts/bundle.sh --optimized release-profile binaries in the debug bundle (bundle id,
#                                 target/debug/Toolcrab.app, signing, no licences), for checks
#                                 of speed and audio
#   scripts/bundle.sh --out target/diag
#                                 the bundle goes to <dir>/Toolcrab.app instead (same build,
#                                 identity and bundle id), for example a second copy to test
#                                 while the usual one runs
#
# The app icon is the prebuilt bundle/icon/Toolcrab.icns; scripts/make-icon.sh regenerates it
# from bundle/icon/toolcrab.png.
#
# A release bundle carries the third-party licences in Contents/Resources, which needs
# cargo-about (see packaging/licenses.sh); a debug bundle leaves them out.
#
# Signing: with the "Toolcrab Dev" identity when it exists (see scripts/create-dev-cert.sh),
# otherwise ad-hoc. macOS remembers privacy permissions per signing identity, so only the
# first keeps them across rebuilds. With TOOLCRAB_SIGN_IDENTITY set (the release, see
# packaging/macos/build.sh) it signs with that identity instead, with the hardened runtime,
# a secure timestamp and packaging/macos/Toolcrab.entitlements.
set -euo pipefail

cd "$(dirname "$0")/.."

# profile: which kind of bundle (location, licences); bin_profile: where the binaries come from.
profile=debug
bin_profile=debug
bundle_id=org.toolcrab.Toolcrab.dev
out=""
usage="usage: scripts/bundle.sh [--release | --optimized] [--out <dir>]"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release)
            [[ "$profile" == release || "$bin_profile" == debug ]] || { echo "$usage" >&2; exit 2; }
            profile=release
            bin_profile=release
            bundle_id=org.toolcrab.Toolcrab
            shift
            ;;
        --optimized)
            [[ "$profile" == debug ]] || { echo "$usage" >&2; exit 2; }
            bin_profile=release
            shift
            ;;
        --out)
            [[ -n "${2:-}" ]] || { echo "$usage" >&2; exit 2; }
            out="$2"
            shift 2
            ;;
        *)
            echo "$usage" >&2
            exit 2
            ;;
    esac
done

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
# The bundle versions take only numbers: 0.1.0-beta.1 is 0.1.0 there.
numeric_version=${version%%-*}

if [[ "$bin_profile" == release ]]; then
    cargo build --release -p toolcrab -p toolcrab_tts_helper
else
    cargo build -p toolcrab -p toolcrab_tts_helper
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
cp "target/$bin_profile/toolcrab" "$app/Contents/MacOS/toolcrab"
cp "target/$bin_profile/toolcrab-tts" "$app/Contents/MacOS/toolcrab-tts"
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
if [[ "$profile" == release ]]; then
    packaging/licenses.sh "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt"
    cp THIRD-PARTY-NOTICES.md THIRD-PARTY-THEMES.md "$app/Contents/Resources/"
fi

options=()
entitlements=()
if [[ -n "${TOOLCRAB_SIGN_IDENTITY:-}" ]]; then
    sign_with="$TOOLCRAB_SIGN_IDENTITY"
    options=(--options runtime --timestamp)
    entitlements=(--entitlements packaging/macos/Toolcrab.entitlements)
else
    identity="Toolcrab Dev"
    if security find-identity -v -p codesigning | grep -q "\"$identity\""; then
        sign_with="$identity"
    else
        echo "warning: no \"$identity\" signing identity; signing ad-hoc, so privacy grants will not survive rebuilds (run scripts/create-dev-cert.sh once)" >&2
        sign_with="-"
    fi
fi
# Nested code first, deepest path first (no --deep): every Mach-O file except the main
# executable (today the speech helper toolcrab-tts), then nested bundles. The helper gets no
# entitlements: it needs none, and Metal runs under the hardened runtime without any.
nested=$(
    find "$app/Contents" -type f ! -path "$app/Contents/MacOS/toolcrab" -print0 |
        while IFS= read -r -d '' file; do
            if file -b "$file" | grep -q '^Mach-O'; then echo "$file"; fi
        done
    find "$app/Contents" -mindepth 1 -type d \
        \( -name '*.framework' -o -name '*.app' -o -name '*.appex' -o -name '*.xpc' -o -name '*.bundle' \)
)
if [[ -n "$nested" ]]; then
    while IFS= read -r code; do
        codesign --force --sign "$sign_with" ${options[@]+"${options[@]}"} "$code"
    done < <(awk -F/ '{ print NF "\t" $0 }' <<<"$nested" | sort -rn | cut -f2-)
fi
codesign --force --sign "$sign_with" ${options[@]+"${options[@]}"} ${entitlements[@]+"${entitlements[@]}"} --identifier "$bundle_id" "$app"
codesign --verify --strict --deep "$app"

echo "Built $app ($bundle_id $version, signed with: $sign_with)"
