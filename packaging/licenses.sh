#!/bin/bash
# Writes the licences of the Rust crates in the packages (with the vendored C and C++ code they
# build) to <out>, from the repository root: a copy of $TOOLCRAB_LICENSES when that is set (the
# release workflow generates the file once for all packages), else generated with cargo-about
# from about.toml and packaging/about.hbs, the notices of the vendored CLDR rules and of
# omnivoice.cpp and its ggml after it.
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
# The CLDR rules are data in a crate, which cargo-about does not see: their notice goes last.
# The same heading is written by packaging/windows/build-installer.ps1; keep the two in step.
{
    printf '\n================================================================================\n'
    printf 'Unicode CLDR number spellout rules (crates/toolcrab_tts/data/rbnf)\n\n'
    cat crates/toolcrab_tts/data/rbnf/LICENSE-UNICODE.txt
} >>"$out"
# The macOS speech helper links omnivoice.cpp and its ggml fork, C++ code cargo-about does not see.
# The helper is macOS-only, so packaging/windows/build-installer.ps1 does not write these.
{
    printf '\n================================================================================\n'
    printf 'omnivoice.cpp (vendor/omnivoice.cpp), in the macOS speech helper toolcrab-tts\n\n'
    cat vendor/omnivoice.cpp/LICENSE
    printf '\n================================================================================\n'
    printf 'ggml fork of omnivoice.cpp (vendor/omnivoice.cpp/ggml), in the macOS speech helper toolcrab-tts\n\n'
    cat vendor/omnivoice.cpp/ggml/LICENSE
} >>"$out"
