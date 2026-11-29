#!/bin/bash
# Builds dist/Toolcrab-<version>-linux-<amd64|arm64>.deb for this machine's architecture with
# cargo-deb; the package metadata (assets, Depends, Recommends) is [package.metadata.deb] in
# crates/toolcrab/Cargo.toml.
#
#   packaging/linux/build-deb.sh
#
# Needs the build packages (packaging/linux/install-build-deps.sh), cargo-deb
# (cargo install cargo-deb) and dpkg-shlibdeps (dpkg-dev) for the automatic Depends.
set -euo pipefail

cd "$(dirname "$0")/../.."

command -v cargo-deb >/dev/null || { echo "no cargo-deb: cargo install cargo-deb" >&2; exit 1; }

# shellcheck source=packaging/linux/common.sh
source packaging/linux/common.sh

deb="dist/Toolcrab-$version-linux-$deb_arch.deb"
cargo deb -p toolcrab --no-build --output "$deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
echo "Built $deb"
