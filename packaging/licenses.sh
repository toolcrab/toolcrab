#!/bin/bash
# Writes the licences of the Rust crates in the packages (with the vendored C and C++ code they
# build) to <out>, from the repository root: a copy of $TOOLCRAB_LICENSES when that is set (the
# release workflow generates the file once for all packages), else generated with cargo-about
# from about.toml and packaging/about.hbs.
#
#   packaging/licenses.sh target/release/THIRD-PARTY-LICENSES.txt
#
# Needs cargo-about (cargo install cargo-about --locked --features cli) unless
# $TOOLCRAB_LICENSES is set.
set -euo pipefail

out=${1:?usage: packaging/licenses.sh <out>}
mkdir -p "$(dirname "$out")"

if [[ -n "${TOOLCRAB_LICENSES:-}" ]]; then
    cp "$TOOLCRAB_LICENSES" "$out"
    exit
fi

command -v cargo-about >/dev/null || {
    echo "no cargo-about, which writes the third-party licences into the package:" \
        "cargo install cargo-about --locked --features cli" >&2
    exit 1
}
cargo about generate --workspace --locked --fail -c about.toml packaging/about.hbs -o "$out"
