#!/bin/bash
# Builds the release Toolcrab.app (scripts/bundle.sh --release) and packs it into
# dist/Toolcrab-<version>-macos-<arch>.zip with ditto, which keeps the bundle's symlinks and
# modes, so the code signature stays valid.
#
#   packaging/macos/build-zip.sh
#
# Signing: without any environment, bundle.sh signs with the "Toolcrab Dev" identity when
# present, else ad-hoc. The release (.github/workflows/release.yml) sets:
#   TOOLCRAB_SIGN_IDENTITY     a Developer ID Application identity in the keychain; bundle.sh
#                              signs with it, the hardened runtime and the entitlements
#   TOOLCRAB_NOTARIZE=1        notarize and staple the signed app (needs the identity and:)
#   TOOLCRAB_NOTARY_KEY_PATH   the App Store Connect API key (.p8)
#   TOOLCRAB_NOTARY_KEY_ID     its key ID
#   TOOLCRAB_NOTARY_ISSUER_ID  its issuer ID
set -euo pipefail

cd "$(dirname "$0")/../.."

notarize=${TOOLCRAB_NOTARIZE:-0}
if [[ "$notarize" == 1 ]]; then
    [[ -n "${TOOLCRAB_SIGN_IDENTITY:-}" ]] || {
        echo "TOOLCRAB_NOTARIZE=1 needs TOOLCRAB_SIGN_IDENTITY (a Developer ID Application identity)" >&2
        exit 1
    }
    for name in TOOLCRAB_NOTARY_KEY_PATH TOOLCRAB_NOTARY_KEY_ID TOOLCRAB_NOTARY_ISSUER_ID; do
        [[ -n "${!name:-}" ]] || { echo "TOOLCRAB_NOTARIZE=1 needs $name" >&2; exit 1; }
    done
    [[ -f "$TOOLCRAB_NOTARY_KEY_PATH" ]] || {
        echo "TOOLCRAB_NOTARY_KEY_PATH names no file" >&2
        exit 1
    }
fi

version=$(packaging/version.sh)
case "$(uname -m)" in
    arm64) arch=arm64 ;;
    x86_64) arch=x86_64 ;;
    *) echo "unknown machine $(uname -m)" >&2; exit 1 ;;
esac

scripts/bundle.sh --release
app=target/release/Toolcrab.app

if [[ -n "${TOOLCRAB_SIGN_IDENTITY:-}" ]]; then
    codesign -dv --verbose=2 "$app" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier|Timestamp|CodeDirectory|Runtime Version)'
    codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -p -
fi

# No resource forks or extended attributes: their ._ entries become plain files under a non-Apple
# unzip and break the signature's seal. The bundle keeps all it needs in plain files.
pack() {
    rm -f "$2"
    ditto -c -k --norsrc --noextattr --noacl --keepParent "$1" "$2"
}

if [[ "$notarize" == 1 ]]; then
    notary=(--key "$TOOLCRAB_NOTARY_KEY_PATH" --key-id "$TOOLCRAB_NOTARY_KEY_ID" --issuer "$TOOLCRAB_NOTARY_ISSUER_ID")
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    # Zipped twice: notarytool takes a zip, but the ticket is stapled to the .app, so the
    # released zip is made again from the stapled app.
    pack "$app" "$work/notarize.zip"
    result=$(xcrun notarytool submit "$work/notarize.zip" "${notary[@]}" --wait --timeout 30m \
        --output-format json) || true
    echo "$result"
    id=$(plutil -extract id raw -o - - <<<"$result" 2>/dev/null) || id=""
    status=$(plutil -extract status raw -o - - <<<"$result" 2>/dev/null) || status=""
    if [[ "$status" != Accepted ]]; then
        echo "notarization ended with status \"$status\"" >&2
        [[ -n "$id" ]] && xcrun notarytool log "$id" "${notary[@]}"
        exit 1
    fi
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    spctl --assess --type execute -vv "$app"
fi

mkdir -p dist
zip="dist/Toolcrab-$version-macos-$arch.zip"
pack "$app" "$zip"
echo "Built $zip"
