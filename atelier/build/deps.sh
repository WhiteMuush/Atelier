#!/usr/bin/env bash
# Installs the packages needed to build Atelier. Run inside the atelier-build
# distrobox (Fedora), never on an atomic host image.
set -euo pipefail

readonly PACKAGES=(
    gcc g++ clang lld cmake perl-FindBin perl-IPC-Cmd perl-File-Compare
    alsa-lib-devel fontconfig-devel glib2-devel libva-devel wayland-devel
    libxcb-devel libxkbcommon-x11-devel openssl-devel libzstd-devel
    sqlite-devel vulkan-loader strace rustup
)

main() {
    if [[ ! -e /run/.containerenv && ! -e /.dockerenv ]]; then
        printf 'deps.sh: run this inside the atelier-build distrobox\n' >&2
        exit 2
    fi
    sudo dnf install -y --setopt=install_weak_deps=False "${PACKAGES[@]}"
    [[ -x "${HOME}/.cargo/bin/cargo" ]] || rustup-init -y --no-modify-path --default-toolchain none
}

main "$@"
