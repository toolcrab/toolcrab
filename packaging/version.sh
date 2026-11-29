#!/bin/bash
# Prints the workspace version (root Cargo.toml, [workspace.package]), the version every
# package is named after.
#
#   packaging/version.sh            print it
#   packaging/version.sh v0.1.0-beta.1   also fail unless the tag is v<version>
set -euo pipefail

cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ -n "$version" ]] || { echo "no version = \"...\" line in Cargo.toml" >&2; exit 1; }

if [[ $# -gt 0 && "$1" != "v$version" ]]; then
    echo "the tag $1 does not match the workspace version $version: tag v$version, or change the version in Cargo.toml" >&2
    exit 1
fi
echo "$version"
