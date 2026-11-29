#!/bin/bash
# Builds the release Toolcrab.app (scripts/bundle.sh --release) and packs it into
# dist/Toolcrab-<version>-macos-<arch>.zip with ditto, which keeps the bundle's symlinks and
# modes, so the code signature stays valid.
#
#   packaging/macos/build-zip.sh
#
# Signing: bundle.sh signs with the "Toolcrab Dev" identity when present, else ad-hoc.
# Developer ID signing and notarization are not done yet: TOOLCRAB_NOTARIZE=1 is the place
# they go, and it stops the build until they exist.
set -euo pipefail

cd "$(dirname "$0")/../.."

if [[ "${TOOLCRAB_NOTARIZE:-0}" == 1 ]]; then
    echo "TOOLCRAB_NOTARIZE=1: Developer ID signing and notarization are not set up yet" >&2
    exit 1
fi

version=$(packaging/version.sh)
case "$(uname -m)" in
    arm64) arch=arm64 ;;
    x86_64) arch=x86_64 ;;
    *) echo "unknown machine $(uname -m)" >&2; exit 1 ;;
esac

scripts/bundle.sh --release

mkdir -p dist
zip="dist/Toolcrab-$version-macos-$arch.zip"
rm -f "$zip"
# No resource forks or extended attributes: their ._ entries become plain files under a non-Apple
# unzip and break the signature's seal. The bundle keeps all it needs in plain files.
ditto -c -k --norsrc --noextattr --noacl --keepParent target/release/Toolcrab.app "$zip"
echo "Built $zip"
