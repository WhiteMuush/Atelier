# shellcheck shell=bash
# Zed itself and its settings file.

readonly ZED_INSTALL_URL="https://zed.dev/install.sh"

find_zed() {
    if command -v zed >/dev/null 2>&1; then
        command -v zed
    elif [[ -x "${HOME}/.local/bin/zed" ]]; then
        printf '%s' "${HOME}/.local/bin/zed"
    fi
}

install_zed() {
    local tmp
    tmp="$(mktemp -d)"
    if ! curl -fsSL "${ZED_INSTALL_URL}" -o "${tmp}/install.sh"; then
        rm -rf "${tmp}"
        return 1
    fi
    TMPDIR="${tmp}" sh "${tmp}/install.sh" >/dev/null 2>&1
    local status=$?
    rm -rf "${tmp}"
    return "${status}"
}

ensure_zed() {
    task "zed : editor installed"
    local zed_bin
    zed_bin="$(find_zed)"
    if [[ -n "${zed_bin}" ]]; then
        out_ok "zed" "$("${zed_bin}" --version 2>/dev/null | cut -d' ' -f1-2)"
    elif [[ "${DRY_RUN}" == true ]]; then
        run sh "${ZED_INSTALL_URL}"
        out_changed "zed" "would install Zed from zed.dev"
    elif install_zed; then
        out_changed "zed" "installed into ~/.local ($("$(find_zed)" --version | cut -d' ' -f1-2))"
    else
        out_fatal "zed" "official installer failed, see https://zed.dev/docs/linux"
    fi
}

ensure_settings() {
    task "zed : DevOps settings in place"
    local src="${REPO_DIR}/zed/settings.json"
    local dest="${ZED_CONFIG_DIR}/settings.json"
    if [[ -f "${dest}" ]] && cmp -s "${src}" "${dest}"; then
        out_ok "settings" "${dest} already up to date"
        return
    fi
    run mkdir -p "${ZED_CONFIG_DIR}"
    if [[ -f "${dest}" ]]; then
        local backup
        backup="${dest}.bak.$(date +%Y%m%d%H%M%S)"
        run cp "${dest}" "${backup}"
        run cp "${src}" "${dest}"
        out_changed "settings" "replaced, previous file kept as ${backup}"
    else
        run cp "${src}" "${dest}"
        out_changed "settings" "written to ${dest}"
    fi
}
