#!/bin/bash
# Builds dist/Toolcrab-<version>-linux-<x86_64|aarch64>.AppImage for this machine's
# architecture with appimagetool and the type2 runtime, both pinned and checked by SHA-256.
#
#   packaging/linux/build-appimage.sh
#
# The AppDir holds only the program, the desktop entry, the icon and the third-party licences
# (usr/share/doc/toolcrab); the libraries come from the system, as with the .deb. AppRun is a symlink to the program, so it sees the runtime's
# $APPIMAGE (the AppImage file's own path, for a self-update) and $APPDIR unchanged.
# Needs curl, the build packages (packaging/linux/install-build-deps.sh) and cargo-about
# (packaging/licenses.sh); no FUSE.
set -euo pipefail

cd "$(dirname "$0")/../.."

# shellcheck source=packaging/linux/common.sh
source packaging/linux/common.sh

tool_version=1.9.1
runtime_version=20251108
case "$appimage_arch" in
    x86_64)
        tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64)
        tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
esac

tools=target/packaging/tools
mkdir -p "$tools"
appimagetool="$tools/appimagetool-$tool_version-$appimage_arch.AppImage"
runtime="$tools/runtime-$runtime_version-$appimage_arch"

# Downloads $1 to $2 unless a file with the SHA-256 $3 is already there.
fetch() {
    if [[ -f "$2" ]] && echo "$3  $2" | sha256sum --check --status; then
        return
    fi
    curl -fsSL --retry 3 -o "$2.part" "$1"
    echo "$3  $2.part" | sha256sum --check --quiet
    mv "$2.part" "$2"
}
fetch "https://github.com/AppImage/appimagetool/releases/download/$tool_version/appimagetool-$appimage_arch.AppImage" \
    "$appimagetool" "$tool_sha"
fetch "https://github.com/AppImage/type2-runtime/releases/download/$runtime_version/runtime-$appimage_arch" \
    "$runtime" "$runtime_sha"
chmod +x "$appimagetool"

appdir=target/packaging/Toolcrab.AppDir
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/icons/hicolor/256x256/apps"
install -m 755 "$binary" "$appdir/usr/bin/toolcrab"
install -m 644 "$desktop" "$appdir/usr/share/applications/$app_id.desktop"
install -m 644 "$icon" "$appdir/usr/share/icons/hicolor/256x256/apps/$app_id.png"
install -d "$appdir/usr/share/doc/toolcrab"
install -m 644 target/release/THIRD-PARTY-LICENSES.txt THIRD-PARTY-NOTICES.md THIRD-PARTY-THEMES.md \
    "$appdir/usr/share/doc/toolcrab/"
ln -s usr/bin/toolcrab "$appdir/AppRun"
ln -s "usr/share/applications/$app_id.desktop" "$appdir/$app_id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$app_id.png" "$appdir/$app_id.png"
ln -s "$app_id.png" "$appdir/.DirIcon"

out="dist/Toolcrab-$version-linux-$appimage_arch.AppImage"
rm -f "$out"
# Extract-and-run: appimagetool is itself an AppImage, and CI runners and containers have no FUSE.
ARCH="$appimage_arch" APPIMAGE_EXTRACT_AND_RUN=1 \
    "$appimagetool" --no-appstream --runtime-file "$runtime" "$appdir" "$out"
echo "Built $out"
