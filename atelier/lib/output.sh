# shellcheck shell=bash
# Console output in Ansible's form: TASK headers, one outcome per line, PLAY RECAP.
# Counters are globals: never call these helpers inside $(...).

RECAP_OK=0
RECAP_CHANGED=0
RECAP_SKIPPED=0
RECAP_FAILED=0

setup_colors() {
    if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
        C_GREEN=$'\e[32m'
        C_YELLOW=$'\e[33m'
        C_CYAN=$'\e[36m'
        C_RED=$'\e[31m'
        C_RESET=$'\e[0m'
    else
        C_GREEN="" C_YELLOW="" C_CYAN="" C_RED="" C_RESET=""
    fi
}

task() {
    local title="TASK [$1] "
    local stars="**********************************************************************"
    printf '\n%s%s\n' "${title}" "${stars:${#title}}"
}

out_ok() {
    RECAP_OK=$((RECAP_OK + 1))
    printf '%sok:        [%s] %s%s\n' "${C_GREEN}" "$1" "$2" "${C_RESET}"
}

out_changed() {
    RECAP_CHANGED=$((RECAP_CHANGED + 1))
    printf '%schanged:   [%s] %s%s\n' "${C_YELLOW}" "$1" "$2" "${C_RESET}"
}

out_skipping() {
    RECAP_SKIPPED=$((RECAP_SKIPPED + 1))
    printf '%sskipping:  [%s] %s%s\n' "${C_CYAN}" "$1" "$2" "${C_RESET}"
}

out_fatal() {
    RECAP_FAILED=$((RECAP_FAILED + 1))
    printf '%sfatal:     [%s] %s%s\n' "${C_RED}" "$1" "$2" "${C_RESET}" >&2
}

die() {
    printf '%sERROR: %s%s\n' "${C_RED:-}" "$1" "${C_RESET:-}" >&2
    exit 2
}

# Runs the command, or only shows it in dry-run mode.
run() {
    if [[ "${DRY_RUN}" == true ]]; then
        printf '           would run: %s\n' "$*"
        return 0
    fi
    "$@"
}

play_recap() {
    local stars="**********************************************************************"
    printf '\nPLAY RECAP %s\n' "${stars:11}"
    printf 'atelier    : ok=%-3s changed=%-3s skipped=%-3s failed=%s\n' \
        "${RECAP_OK}" "${RECAP_CHANGED}" "${RECAP_SKIPPED}" "${RECAP_FAILED}"
}
