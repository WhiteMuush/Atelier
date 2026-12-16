#!/usr/bin/env bash
set -euo pipefail

readonly ARCHIVE_URL="${DEVZEDOPS_ARCHIVE_URL:-https://github.com/WhiteMuush/DevZedOps/archive/refs/heads/main.tar.gz}"

# Run through `curl | bash`: only this file arrived, so fetch the whole
# repository into a temporary folder and run the installer from there.
bootstrap_from_archive() {
    local tmp status=0
    tmp="$(mktemp -d)"
    printf 'Downloading DevZedOps from %s\n' "${ARCHIVE_URL}" >&2
    if ! curl -fsSL "${ARCHIVE_URL}" | tar -xz -C "${tmp}" --strip-components=1; then
        rm -rf "${tmp}"
        printf 'ERROR: download failed (is the repository public?)\n' >&2
        exit 2
    fi
    bash "${tmp}/install.sh" "$@" || status=$?
    rm -rf "${tmp}"
    exit "${status}"
}

if [[ -z "${BASH_SOURCE[0]:-}" || ! -f "$(dirname "${BASH_SOURCE[0]}")/lib/output.sh" ]]; then
    bootstrap_from_archive "$@"
fi

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly REPO_DIR

# shellcheck source=lib/output.sh
source "${REPO_DIR}/lib/output.sh"
# shellcheck source=lib/zed.sh
source "${REPO_DIR}/lib/zed.sh"
# shellcheck source=lib/tools.sh
source "${REPO_DIR}/lib/tools.sh"
# shellcheck source=lib/launcher.sh
source "${REPO_DIR}/lib/launcher.sh"

ZED_CONFIG_DIR="${ZED_CONFIG_DIR:-${HOME}/.config/zed}"
BIN_DIR="${BIN_DIR:-${HOME}/.local/bin}"
DRY_RUN=false
WITH_TOOLS=true

usage() {
    cat <<EOF
Usage: bash install.sh [--dry-run] [--no-tools]

Installs Zed, the DevZedOps settings, the \`dev\` command and the tools its language servers need.
Safe to run again: what is already in place is left alone.

  --dry-run   show what would change, change nothing
  --no-tools  skip the Homebrew tools (go, gopls, golangci-lint, ansible, ansible-lint, shellcheck)
  -h, --help  this help

Environment: ZED_CONFIG_DIR (default ~/.config/zed), BIN_DIR (default ~/.local/bin), NO_COLOR.
EOF
}

parse_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --dry-run) DRY_RUN=true ;;
            --no-tools) WITH_TOOLS=false ;;
            -h | --help) usage; exit 0 ;;
            *) usage >&2; die "unknown option: $1" ;;
        esac
        shift
    done
}

check_platform() {
    case "$(uname -s)" in
        Linux | Darwin) ;;
        *) die "unsupported system: $(uname -s), Linux and macOS only" ;;
    esac
    command -v curl >/dev/null 2>&1 || die "curl is required"
}

ensure_tools_if_wanted() {
    if [[ "${WITH_TOOLS}" == true ]]; then
        ensure_tools
    else
        task "tools : linters and toolchains on PATH"
        out_skipping "tools" "--no-tools given"
    fi
}

next_steps() {
    [[ "${RECAP_FAILED}" -eq 0 ]] || return 0
    printf '\nOpen a project with: dev <folder>. Zed installs the extensions on its first start.\n'
}

main() {
    parse_args "$@"
    setup_colors
    check_platform
    ensure_zed
    ensure_settings
    ensure_launcher
    ensure_tools_if_wanted
    play_recap
    next_steps
    [[ "${RECAP_FAILED}" -eq 0 ]]
}

main "$@"
