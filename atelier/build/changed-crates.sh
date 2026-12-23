#!/usr/bin/env bash
# Prints, on one line, the crates the CI must check for the changed files read on stdin:
# the Atelier crates, plus every workspace crate that has a changed file.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly REPO_DIR
readonly ALWAYS=(atelier_dashboard reqwest_client)
# Checked together when the change is too wide to list, or changes the checks themselves.
readonly ATELIER_CHANGES=(acp_thread agent_ui sidebar)
# GitHub's comparison API returns at most 300 files.
readonly MAX_FILES=300

crate_name() {
    local manifest="${REPO_DIR}/$1/Cargo.toml"
    [[ -f "${manifest}" ]] || return 0
    sed -n 's/^name = "\(.*\)"$/\1/p' "${manifest}" | head -n 1
}

main() {
    local -a files crates=("${ALWAYS[@]}")
    local file
    mapfile -t files
    if [[ "${#files[@]}" -ge "${MAX_FILES}" ]]; then
        crates+=("${ATELIER_CHANGES[@]}")
    fi
    for file in "${files[@]}"; do
        case "${file}" in
            crates/*/*) crates+=("$(crate_name "$(cut -d/ -f1-2 <<< "${file}")")") ;;
            .github/workflows/atelier_checks.yml | atelier/build/changed-crates.sh | Cargo.toml | rust-toolchain.toml)
                crates+=("${ATELIER_CHANGES[@]}")
                ;;
        esac
    done
    printf '%s\n' "${crates[@]}" | sed '/^$/d' | sort -u | paste -sd ' '
}

main "$@"
