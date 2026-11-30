#!/bin/bash
# Builds the release Toolcrab.app (scripts/bundle.sh --release) and its two macOS packages:
#
#   dist/Toolcrab-<version>-macos-<arch>.dmg   the download: a disk image (volume "Toolcrab") whose
#                                               window shows the app and a link to Applications,
#                                               laid out by packaging/macos/dmg_ds_store.py
#   dist/Toolcrab-<version>-macos-<arch>.zip   the app zipped with ditto; the in-app update uses it
#
#   packaging/macos/build.sh
#
# Signing: without any environment, bundle.sh signs the app with the "Toolcrab Dev" identity
# when present, else ad-hoc, and the disk image stays unsigned. The release
# (.github/workflows/release.yml) sets:
#   TOOLCRAB_SIGN_IDENTITY     a Developer ID Application identity in the keychain; bundle.sh
#                              signs the app with it, the hardened runtime and the entitlements,
#                              and this script signs the disk image with it
#   TOOLCRAB_NOTARIZE=1        notarize and staple the app, then the disk image (needs the
#                              identity and:)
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
    notary=(--key "$TOOLCRAB_NOTARY_KEY_PATH" --key-id "$TOOLCRAB_NOTARY_KEY_ID" --issuer "$TOOLCRAB_NOTARY_ISSUER_ID")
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

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# No resource forks or extended attributes: their ._ entries become plain files under a non-Apple
# unzip and break the signature's seal. The bundle keeps all it needs in plain files.
pack() {
    rm -f "$2"
    ditto -c -k --norsrc --noextattr --noacl --keepParent "$1" "$2"
}

# Submits $1 to Apple's notary service, waits up to 30 minutes for the verdict, then staples
# the ticket to $2.
notarize() {
    local file=$1 target=$2 out id status
    out=$(xcrun notarytool submit "$file" "${notary[@]}" --output-format json) || {
        echo "$out" >&2
        echo "notarytool could not submit $file" >&2
        exit 1
    }
    id=$(plutil -extract id raw -o - - <<<"$out")
    echo "submitted $file for notarization, submission id $id"
    xcrun notarytool wait "$id" "${notary[@]}" --timeout 30m || true
    status=$(xcrun notarytool info "$id" "${notary[@]}" --output-format json |
        plutil -extract status raw -o - -) || status=""
    case "$status" in
        Accepted) ;;
        "In Progress")
            echo "notarization of $file is still in progress at Apple after 30 minutes, submission id $id;" \
                "follow it with: xcrun notarytool info $id" >&2
            exit 1
            ;;
        "")
            echo "could not read the notarization status of $file, submission id $id" >&2
            exit 1
            ;;
        *)
            echo "notarization of $file ended with status \"$status\", submission id $id" >&2
            xcrun notarytool log "$id" "${notary[@]}" || true
            exit 1
            ;;
    esac
    xcrun stapler staple "$target"
    xcrun stapler validate "$target"
}

# Two submissions, one after the other: the app inside both packages carries its own ticket
# (it opens offline once copied out), and the disk image holding that stapled app gets its own.
if [[ "$notarize" == 1 ]]; then
    pack "$app" "$work/notarize.zip"
    notarize "$work/notarize.zip" "$app"
    spctl --assess --type execute -vv "$app"
fi

mkdir -p dist
zip="dist/Toolcrab-$version-macos-$arch.zip"
pack "$app" "$zip"
echo "Built $zip"

stage="$work/dmg"
mkdir "$stage"
ditto --norsrc --noextattr --noacl "$app" "$stage/Toolcrab.app"
ln -s /Applications "$stage/Applications"
python3 packaging/macos/dmg_ds_store.py "$stage/.DS_Store" Toolcrab.app

dmg="dist/Toolcrab-$version-macos-$arch.dmg"
# lzma (ULMO) is the smallest format; it needs macOS 10.15, the app itself 14.4. On CI runners
# hdiutil now and then fails with "Resource busy", so it gets three tries.
for try in 1 2 3; do
    rm -f "$dmg"
    hdiutil create -volname Toolcrab -srcfolder "$stage" -fs HFS+ -format ULMO "$dmg" && break
    [[ "$try" == 3 ]] && { echo "hdiutil could not create $dmg" >&2; exit 1; }
    sleep 5
done

if [[ -n "${TOOLCRAB_SIGN_IDENTITY:-}" ]]; then
    codesign --sign "$TOOLCRAB_SIGN_IDENTITY" --timestamp "$dmg"
    codesign --verify --strict -vv "$dmg"
fi
if [[ "$notarize" == 1 ]]; then
    notarize "$dmg" "$dmg"
    spctl -a -t open --context context:primary-signature -vv "$dmg"
fi
echo "Built $dmg"
