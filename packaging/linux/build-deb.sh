#!/bin/bash
# Builds dist/Toolcrab-<version>-linux-<amd64|arm64>.deb for this machine's architecture with
# cargo-deb; the package metadata (assets, Depends, Recommends) is [package.metadata.deb] in
# crates/toolcrab/Cargo.toml.
#
#   packaging/linux/build-deb.sh
#
# Needs the build packages (packaging/linux/install-build-deps.sh), cargo-deb
# (cargo install cargo-deb), dpkg-shlibdeps (dpkg-dev) for the automatic Depends and cargo-about
# (packaging/licenses.sh).
set -euo pipefail

cd "$(dirname "$0")/../.."

command -v cargo-deb >/dev/null || { echo "no cargo-deb: cargo install cargo-deb" >&2; exit 1; }

# shellcheck source=packaging/linux/common.sh
source packaging/linux/common.sh

deb="dist/Toolcrab-$version-linux-$deb_arch.deb"
# A pre-release sorts before its final release only with `~`: 0.1.0~beta.1-1 < 0.1.0-1.
deb_version="$(sed 's/-/~/' <<<"$version")-1"
cargo deb -p toolcrab --no-build --deb-version "$deb_version" --output "$deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
echo "Built $deb"
