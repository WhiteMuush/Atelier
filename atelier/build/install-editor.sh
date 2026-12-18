#!/usr/bin/env bash
# Installs the release build into ~/.local/atelier.app, with the `atelier`
# command, the app menu entry and the icons. Run after `just build`.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly REPO_DIR
readonly APP_DIR="${ATELIER_APP_DIR:-${HOME}/.local/atelier.app}"
readonly BIN_DIR="${HOME}/.local/bin"
readonly DESKTOP_DIR="${HOME}/.local/share/applications"
readonly RELEASE_DIR="${REPO_DIR}/target/release"

check_build() {
    local bin
    for bin in atelier cli; do
        [[ -x "${RELEASE_DIR}/${bin}" ]] || { printf 'missing %s, run: just build\n' "${RELEASE_DIR}/${bin}" >&2; exit 1; }
    done
}

install_bundle() {
    mkdir -p "${APP_DIR}/bin" "${APP_DIR}/libexec" "${APP_DIR}/share/icons/hicolor/512x512/apps" "${APP_DIR}/share/icons/hicolor/1024x1024/apps"
    install -m 755 "${RELEASE_DIR}/cli" "${APP_DIR}/bin/atelier"
    install -m 755 "${RELEASE_DIR}/atelier" "${APP_DIR}/libexec/atelier-editor"
    install -m 644 "${REPO_DIR}/atelier/assets/icon-512.png" "${APP_DIR}/share/icons/hicolor/512x512/apps/atelier.png"
    install -m 644 "${REPO_DIR}/atelier/assets/icon-1024.png" "${APP_DIR}/share/icons/hicolor/1024x1024/apps/atelier.png"
    rm -rf "${APP_DIR}/share/atelier/skills"
    mkdir -p "${APP_DIR}/share/atelier"
    cp -r "${REPO_DIR}/atelier/skills" "${APP_DIR}/share/atelier/skills"
}

install_entry_points() {
    mkdir -p "${BIN_DIR}" "${DESKTOP_DIR}"
    ln -sfn "${APP_DIR}/bin/atelier" "${BIN_DIR}/atelier"
    sed -e "s|@BIN@|${APP_DIR}/bin/atelier|g" \
        -e "s|@ICON@|${APP_DIR}/share/icons/hicolor/512x512/apps/atelier.png|g" \
        "${REPO_DIR}/atelier/build/atelier.desktop.in" > "${DESKTOP_DIR}/dev.atelier.Atelier.desktop"
}

main() {
    check_build
    install_bundle
    install_entry_points
    printf 'Atelier installed in %s, run: atelier\n' "${APP_DIR}"
}

main "$@"
