# Sourced by build-deb.sh and build-appimage.sh, from the repository root: builds the release
# binary for this machine's architecture, renders the release desktop entry next to it and writes
# the third-party licences there (packaging/licenses.sh).
# Sets: version, app_id, binary, desktop, icon, deb_arch, appimage_arch.
# shellcheck shell=bash disable=SC2034

version=$(packaging/version.sh)
# The release window class (APP_ID in crates/toolcrab_platform), which the desktop matches to
# <app id>.desktop and the icon name.
app_id=org.toolcrab.Toolcrab

case "$(uname -m)" in
    x86_64) deb_arch=amd64 appimage_arch=x86_64 ;;
    aarch64 | arm64) deb_arch=arm64 appimage_arch=aarch64 ;;
    *) echo "unsupported machine $(uname -m)" >&2; exit 1 ;;
esac

cargo build --release -p toolcrab
packaging/licenses.sh target/release/THIRD-PARTY-LICENSES.txt

binary=target/release/toolcrab
desktop="target/release/$app_id.desktop"
icon=bundle/linux/toolcrab-256.png
sed -e "s|__APP_ID__|$app_id|g" -e "s|__EXEC__|toolcrab|" \
    bundle/linux/org.toolcrab.Toolcrab.desktop > "$desktop"
mkdir -p dist
