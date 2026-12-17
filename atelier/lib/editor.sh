# shellcheck shell=bash
# The Atelier editor and its settings file.

find_editor() {
    if command -v atelier >/dev/null 2>&1; then
        command -v atelier
    elif [[ -x "${HOME}/.local/bin/atelier" ]]; then
        printf '%s' "${HOME}/.local/bin/atelier"
    fi
}

ensure_editor() {
    task "atelier : editor installed"
    local editor_bin
    editor_bin="$(find_editor)"
    if [[ -n "${editor_bin}" ]]; then
        out_ok "atelier" "${editor_bin}"
    else
        out_skipping "atelier" "not built yet: run 'just install' at the repository root"
    fi
}

ensure_settings() {
    task "atelier : DevOps settings in place"
    local src="${REPO_DIR}/settings/settings.json"
    local dest="${ATELIER_CONFIG_DIR}/settings.json"
    if [[ -f "${dest}" ]] && cmp -s "${src}" "${dest}"; then
        out_ok "settings" "${dest} already up to date"
        return
    fi
    run mkdir -p "${ATELIER_CONFIG_DIR}"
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
