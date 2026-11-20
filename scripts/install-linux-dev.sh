#!/bin/bash
# Installs the desktop entry and icon of the debug build for the current user, so the dock
# shows the crab for the running app and the app grid can start it. Run after `cargo build`;
# run it again after moving the checkout.
#
#   scripts/install-linux-dev.sh             install
#   scripts/install-linux-dev.sh --remove    remove what it installed
#
# The app id org.toolcrab.Toolcrab.dev is the debug build's window class (APP_ID in
# crates/toolcrab/src/main.rs), which GNOME matches to <app id>.desktop.
set -euo pipefail

cd "$(dirname "$0")/.."

app_id=org.toolcrab.Toolcrab.dev
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/$app_id.desktop"
icon="$data/icons/hicolor/256x256/apps/$app_id.png"

case "${1:-}" in
    "") ;;
    --remove)
        rm -f "$desktop" "$icon"
        echo "Removed $desktop and $icon"
        exit 0
        ;;
    *)
        echo "usage: scripts/install-linux-dev.sh [--remove]" >&2
        exit 2
        ;;
esac

binary="$PWD/target/debug/toolcrab"
[[ -x "$binary" ]] || { echo "no $binary: run cargo build first" >&2; exit 1; }
# Exec= takes the path unquoted and sed below takes it as a replacement, so only plain
# characters may appear in it.
if [[ ! "$binary" =~ ^[A-Za-z0-9_./+-]+$ ]]; then
    echo "the binary path $binary has characters other than A-Z a-z 0-9 _ . / + -;" \
        "move the checkout to a plain path" >&2
    exit 1
fi

mkdir -p "$(dirname "$desktop")" "$(dirname "$icon")"
cp bundle/linux/toolcrab-256.png "$icon"
tmp="$(mktemp "$desktop.XXXXXX")"
trap 'rm -f "$tmp"' EXIT
sed -e "s|__APP_ID__|$app_id|g" -e "s|__EXEC__|$binary|" \
    bundle/linux/org.toolcrab.Toolcrab.desktop > "$tmp"
chmod 644 "$tmp"
mv "$tmp" "$desktop"
# Refresh the caches where the tools exist; GNOME also notices the new files on its own.
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" || true
echo "Installed $desktop and $icon"
