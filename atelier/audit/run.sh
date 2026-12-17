#!/usr/bin/env bash
# Atelier foundation audits. Run inside the atelier-build distrobox after `just build`:
# no panic, no network connection, no displayed "Zed", Zed's own config untouched.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly REPO_DIR
readonly EDITOR_BIN="${REPO_DIR}/target/release/atelier"
readonly RUN_SECONDS="${RUN_SECONDS:-30}"
# Words allowed to contain "Zed": font families, copyright, Windows files, ids.
readonly BRAND_ALLOWED='Zed (Mono|Sans|Plex|Icons|Industries|Keybind Context|\(Default\))|Zed\.exe|dev\.zed\.Zed'

FAILED=0
WORK_DIR=""

report() {
    local status="$1" name="$2" detail="$3"
    printf '%-8s [%s] %s\n' "${status}:" "${name}" "${detail}"
    [[ "${status}" == "fatal" ]] && FAILED=$((FAILED + 1))
    return 0
}

zed_config_hash() {
    find "${HOME}/.config/zed" -type f -exec sha256sum {} + 2>/dev/null | sort | sha256sum
}

run_editor_under_strace() {
    WORK_DIR="$(mktemp -d)"
    mkdir -p "${WORK_DIR}/home" "${WORK_DIR}/project"
    printf 'print("hello")\n' > "${WORK_DIR}/project/main.py"
    HOME="${WORK_DIR}/home" XDG_CONFIG_HOME="${WORK_DIR}/home/.config" XDG_DATA_HOME="${WORK_DIR}/home/.local/share" \
        timeout --signal=TERM "${RUN_SECONDS}" \
        strace -f -qq -e trace=connect -o "${WORK_DIR}/connect.log" \
        "${EDITOR_BIN}" "${WORK_DIR}/project" >"${WORK_DIR}/stdout.log" 2>&1 || true
}

check_no_panic() {
    if grep -rqs 'panicked' "${WORK_DIR}/stdout.log" "${WORK_DIR}/home/.local/share/atelier/logs"; then
        report fatal "panic" "$(grep -rhs 'panicked' "${WORK_DIR}/stdout.log" "${WORK_DIR}/home/.local/share/atelier/logs" | head -1)"
    else
        report ok "panic" "ran ${RUN_SECONDS}s without panicking"
    fi
}

check_no_network() {
    local remote
    remote="$(grep -E 'sa_family=AF_INET6?' "${WORK_DIR}/connect.log" | grep -vE 'inet_addr\("127\.|inet_pton\(AF_INET6, "::1"' || true)"
    if [[ -z "${remote}" ]]; then
        report ok "network" "no outgoing connection"
    else
        report fatal "network" "$(printf '%s\n' "${remote}" | wc -l) outgoing connection(s), first: $(printf '%s\n' "${remote}" | head -1 | cut -c1-160)"
    fi
}

check_branding() {
    local hits
    hits="$(strings -n 6 "${EDITOR_BIN}" | grep -E '\bZed\b' | grep -vE "${BRAND_ALLOWED}" | grep -vE 'zed\.dev|ZED_|zed_' | sort -u || true)"
    if [[ -z "${hits}" ]]; then
        report ok "branding" "no displayed Zed in the binary"
    else
        report fatal "branding" "$(printf '%s\n' "${hits}" | wc -l) string(s) still say Zed, see ${WORK_DIR}/branding.txt"
        printf '%s\n' "${hits}" > "${WORK_DIR}/branding.txt"
    fi
}

check_zed_config() {
    if [[ "$1" == "$2" ]]; then
        report ok "zed-config" "${HOME}/.config/zed unchanged"
    else
        report fatal "zed-config" "${HOME}/.config/zed changed"
    fi
}

main() {
    [[ -x "${EDITOR_BIN}" ]] || { printf 'missing %s, run: just build\n' "${EDITOR_BIN}" >&2; exit 2; }
    local before after
    before="$(zed_config_hash)"
    run_editor_under_strace
    after="$(zed_config_hash)"
    check_no_panic
    check_no_network
    check_branding
    check_zed_config "${before}" "${after}"
    printf 'audit: failed=%s (logs in %s)\n' "${FAILED}" "${WORK_DIR}"
    [[ "${FAILED}" -eq 0 ]]
}

main "$@"
