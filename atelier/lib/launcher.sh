# shellcheck shell=bash
# The `dev` command: `dev <project>` opens it in Zed.

ensure_launcher() {
    task "dev : launcher command"
    local src="${REPO_DIR}/bin/dev"
    local dest="${BIN_DIR}/dev"
    if [[ -f "${dest}" ]] && cmp -s "${src}" "${dest}"; then
        out_ok "dev" "${dest} already up to date"
    elif [[ -e "${dest}" ]] && ! grep -qE 'open a project in (Zed|Atelier)' "${dest}"; then
        out_skipping "dev" "${dest} exists and is not ours, left alone"
        return
    else
        run mkdir -p "${BIN_DIR}"
        run install -m 755 "${src}" "${dest}"
        out_changed "dev" "installed to ${dest}"
    fi
    if [[ ":${PATH}:" != *":${BIN_DIR}:"* ]]; then
        printf '           add %s to your PATH to use it\n' "${BIN_DIR}" >&2
    fi
}
