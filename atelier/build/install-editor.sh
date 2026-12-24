#!/usr/bin/env bash
# Installs the release build into ~/.local/atelier.app, with the `atelier`
# command, the app menu entry and the icons. Run after `just build`.
# With --bundle-only, stops once the app folder is filled (package-release.sh needs only that).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly REPO_DIR
readonly APP_DIR="${ATELIER_APP_DIR:-${HOME}/.local/atelier.app}"
readonly BIN_DIR="${HOME}/.local/bin"
readonly DESKTOP_DIR="${HOME}/.local/share/applications"
readonly RELEASE_DIR="${REPO_DIR}/target/release"
VERSION="${ATELIER_VERSION:-local-$(git -C "${REPO_DIR}" rev-parse --short HEAD)}"
readonly VERSION

check_build() {
    local bin
    for bin in atelier cli; do
        [[ -x "${RELEASE_DIR}/${bin}" ]] || { printf 'missing %s, run: just build\n' "${RELEASE_DIR}/${bin}" >&2; exit 1; }
    done
    [[ -s "${REPO_DIR}/assets/licenses.md" ]] || { printf 'missing assets/licenses.md, run: just licenses\n' >&2; exit 1; }
}

# The GPL and the licenses of the libraries ask for their text to come with the program.
install_licenses() {
    local dest="${APP_DIR}/share/atelier/licenses" font webrtc
    # The build of webrtc-sys downloads this file with the library: cargo-about does not know it.
    # Cargo names the folder webrtc-sys-HASH or webrtc-sys/HASH, depending on its version.
    webrtc="$(find "${RELEASE_DIR}/build" -path '*/webrtc-sys*/LICENSE.md' -print -quit)"
    [[ -n "${webrtc}" ]] || { printf 'the license of WebRTC is not in %s/build\n' "${RELEASE_DIR}" >&2; exit 1; }
    rm -rf "${dest}"
    mkdir -p "${dest}"
    install -m 644 "${REPO_DIR}/LICENSE-GPL" "${REPO_DIR}/LICENSE-APACHE" "${REPO_DIR}/atelier/NOTICE" "${dest}/"
    install -m 644 "${REPO_DIR}/assets/licenses.md" "${dest}/THIRD-PARTY.md"
    install -m 644 "${webrtc}" "${dest}/WEBRTC.md"
    for font in ibm-plex-sans/license.txt lilex/OFL.txt; do
        install -D -m 644 "${REPO_DIR}/assets/fonts/${font}" "${dest}/fonts/${font}"
    done
}

install_bundle() {
    mkdir -p "${APP_DIR}/bin" "${APP_DIR}/libexec" "${APP_DIR}/share/icons/hicolor/512x512/apps" "${APP_DIR}/share/icons/hicolor/1024x1024/apps"
    install -m 755 "${RELEASE_DIR}/cli" "${APP_DIR}/bin/atelier"
    install -m 755 "${REPO_DIR}/atelier/bin/atelier-update" "${APP_DIR}/bin/atelier-update"
    install -m 755 "${RELEASE_DIR}/atelier" "${APP_DIR}/libexec/atelier-editor"
    install -m 644 "${REPO_DIR}/atelier/assets/icon-512.png" "${APP_DIR}/share/icons/hicolor/512x512/apps/atelier.png"
    install -m 644 "${REPO_DIR}/atelier/assets/icon-1024.png" "${APP_DIR}/share/icons/hicolor/1024x1024/apps/atelier.png"
    rm -rf "${APP_DIR}/share/atelier/skills"
    mkdir -p "${APP_DIR}/share/atelier"
    cp -R "${REPO_DIR}/atelier/skills" "${APP_DIR}/share/atelier/skills"
    install -m 644 "${REPO_DIR}/atelier/build/atelier.desktop.in" "${APP_DIR}/share/atelier/atelier.desktop.in"
    install_licenses
    printf '%s\n' "${VERSION}" > "${APP_DIR}/share/atelier/version"
}

install_entry_points() {
    mkdir -p "${BIN_DIR}" "${DESKTOP_DIR}"
    ln -sfn "${APP_DIR}/bin/atelier" "${BIN_DIR}/atelier"
    ln -sfn "${APP_DIR}/bin/atelier-update" "${BIN_DIR}/atelier-update"
    sed -e "s|@BIN@|${APP_DIR}/bin/atelier|g" \
        -e "s|@ICON@|${APP_DIR}/share/icons/hicolor/512x512/apps/atelier.png|g" \
        "${REPO_DIR}/atelier/build/atelier.desktop.in" > "${DESKTOP_DIR}/dev.atelier.Atelier.desktop"
}

main() {
    check_build
    install_bundle
    [[ "${1:-}" != --bundle-only ]] || return 0
    install_entry_points
    printf 'Atelier installed in %s, run: atelier\n' "${APP_DIR}"
}

main "$@"
