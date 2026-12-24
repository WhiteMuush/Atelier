#!/usr/bin/env bash
# Packs the release build into the archive of a GitHub release, then starts it from that archive.
# Usage: package-release.sh TAG OUTPUT_DIR
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
readonly ARCHIVE="atelier-linux-x86_64.tar.zst"

WORK_DIR=""

pack() {
    local tag="$1" output="$2" app="${WORK_DIR}/atelier.app"
    ATELIER_APP_DIR="${app}" ATELIER_VERSION="${tag}" "${SCRIPT_DIR}/install-editor.sh" --bundle-only
    # The function names stay, for readable crash reports.
    strip --strip-debug "${app}/bin/atelier" "${app}/libexec/atelier-editor"
    mkdir -p "${output}"
    tar -C "${WORK_DIR}" --owner=0 --group=0 --sort=name -I 'zstd -19 -T0' -cf "${output}/${ARCHIVE}" atelier.app
    (cd "${output}" && sha256sum "${ARCHIVE}" > "${ARCHIVE}.sha256")
}

check_archive() {
    local tag="$1" output="$2" app="${WORK_DIR}/check/atelier.app" file
    (cd "${output}" && sha256sum --check "${ARCHIVE}.sha256")
    mkdir -p "${WORK_DIR}/check" "${WORK_DIR}/home"
    tar -C "${WORK_DIR}/check" -I zstd -xf "${output}/${ARCHIVE}"
    if [[ "$(ls "${WORK_DIR}/check")" != atelier.app ]]; then
        printf 'the archive must hold atelier.app and nothing else\n' >&2
        return 1
    fi
    for file in bin/atelier bin/atelier-update libexec/atelier-editor share/atelier/atelier.desktop.in \
        share/atelier/skills share/icons/hicolor/512x512/apps/atelier.png share/icons/hicolor/1024x1024/apps/atelier.png; do
        [[ -e "${app}/${file}" ]] || { printf 'missing in the archive: %s\n' "${file}" >&2; return 1; }
    done
    for file in NOTICE LICENSE-GPL LICENSE-APACHE THIRD-PARTY.md WEBRTC.md fonts/ibm-plex-sans/license.txt fonts/lilex/OFL.txt; do
        [[ -s "${app}/share/atelier/licenses/${file}" ]] || { printf 'missing license in the archive: %s\n' "${file}" >&2; return 1; }
    done
    [[ "$(< "${app}/share/atelier/version")" == "${tag}" ]]
    printf 'Highest glibc needed: %s\n' \
        "$(objdump -T "${app}/bin/atelier" "${app}/libexec/atelier-editor" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -n 1)"
    env -u XDG_CONFIG_HOME -u XDG_DATA_HOME HOME="${WORK_DIR}/home" "${app}/bin/atelier" --version
    env -u XDG_CONFIG_HOME -u XDG_DATA_HOME HOME="${WORK_DIR}/home" "${app}/libexec/atelier-editor" --system-specs
    "${app}/bin/atelier-update" --help > /dev/null
}

main() {
    [[ $# -eq 2 ]] || { printf 'usage: package-release.sh TAG OUTPUT_DIR\n' >&2; exit 2; }
    WORK_DIR="$(mktemp -d)"
    trap 'rm -rf "${WORK_DIR:?}"' EXIT
    pack "$1" "$2"
    check_archive "$1" "$2"
    ls -l "$2"
}

main "$@"
