# shellcheck shell=bash
# Command line tools the language servers call. Zed downloads the servers
# themselves; these linters and toolchains it does not.

# command:brew formula
readonly TOOLS=(
    "go:go"
    "gopls:gopls"
    "golangci-lint:golangci-lint"
    "ansible:ansible"
    "ansible-lint:ansible-lint"
    "shellcheck:shellcheck"
)

ensure_tools() {
    task "tools : linters and toolchains on PATH"
    local entry cmd formula
    for entry in "${TOOLS[@]}"; do
        cmd="${entry%%:*}"
        formula="${entry#*:}"
        ensure_tool "${cmd}" "${formula}"
    done
}

ensure_tool() {
    local cmd="$1" formula="$2"
    if command -v "${cmd}" >/dev/null 2>&1; then
        out_ok "${cmd}" "$(command -v "${cmd}")"
    elif ! command -v brew >/dev/null 2>&1; then
        out_skipping "${cmd}" "Homebrew not found, install ${cmd} yourself"
    elif [[ "${DRY_RUN}" == true ]]; then
        out_changed "${cmd}" "would run: brew install ${formula}"
    elif brew install --quiet "${formula}" >/dev/null 2>&1; then
        out_changed "${cmd}" "installed with brew"
    else
        out_fatal "${cmd}" "brew install ${formula} failed"
    fi
}
