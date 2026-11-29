#!/bin/bash
# Installs the Debian / Ubuntu packages a Linux release build needs: the libraries GPUI, cpal
# (ALSA) and whisper.cpp (cmake, libclang) build against, and dpkg-dev for cargo-deb's
# automatic Depends. The same libraries as .github/workflows/ci.yml.
#
#   packaging/linux/install-build-deps.sh
set -euo pipefail

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
    pkg-config \
    cmake \
    libclang-dev \
    libasound2-dev \
    libfontconfig-dev \
    libfreetype6-dev \
    libwayland-dev \
    libx11-dev \
    libx11-xcb-dev \
    libxcb1-dev \
    libxkbcommon-dev \
    libxkbcommon-x11-dev \
    dpkg-dev \
    desktop-file-utils \
    file
