# Toolcrab

Toolcrab is a small macOS menu-bar utility written in Rust with GPUI. It keeps a clipboard
history you can search and paste from, shows which apps are playing sound, and offers every
action as a command for the terminal (`toolcrab …`) and for AI agents (`toolcrab mcp`). It
runs without a Dock icon; features can be turned on and off in its settings window.

## Build and run

Needs macOS 14.4 or later and Rust (the version is pinned in `rust-toolchain.toml`).

```sh
cargo run                      # start the app from the build directory
cargo test --workspace         # run the tests

scripts/create-dev-cert.sh     # once per machine: a self-signed "Toolcrab Dev" signing identity
scripts/bundle.sh              # build target/debug/Toolcrab.app (add --release for a release build)
open target/debug/Toolcrab.app # start the app from the bundle
```

The signing identity exists because macOS remembers privacy permissions (such as audio
capture) per app signature; without it every rebuild looks like a new app and asks again.
With the app running, `toolcrab --help` (or `target/debug/Toolcrab.app/Contents/MacOS/toolcrab
--help`) lists the commands.
