#!/usr/bin/env bash
# Deletes the build caches that no longer help, to stay under the 10 GB GitHub gives a repository:
# those of branches whose pull requests are all closed, and all but the newest of each kind.
# Usage: cache-prune.sh [--dry-run]   (needs gh, and GH_REPO outside a clone)
set -euo pipefail

DRY_RUN=false

# id, branch or pull request, kind, size in MB; newest first.
list_caches() {
    gh api --paginate 'repos/{owner}/{repo}/actions/caches?key=atelier-&sort=created_at&direction=desc&per_page=100' \
        --jq '.actions_caches[] | [.id, .ref, (.key | split("-")[0:2] | join("-")), (.size_in_bytes / 1e6 | round)] | @tsv'
}

# A branch without any pull request may still be in progress: GitHub drops its caches after 7 idle days.
is_finished() {
    local ref="$1" states
    case "${ref}" in
        refs/heads/main) return 1 ;;
        refs/pull/*)
            states="$(gh pr view "$(cut -d/ -f3 <<< "${ref}")" --json state --jq .state)"
            ;;
        *)
            states="$(gh pr list --head "${ref#refs/heads/}" --state all --json state --jq '.[].state')"
            ;;
    esac
    [[ -n "${states}" ]] && ! grep -qx OPEN <<< "${states}"
}

main() {
    local caches id ref kind size reason freed=0
    local -A finished=() seen=()
    case "${1:-}" in
        "") ;;
        --dry-run) DRY_RUN=true ;;
        *) printf 'usage: cache-prune.sh [--dry-run]\n' >&2; exit 2 ;;
    esac
    caches="$(list_caches)"
    while IFS=$'\t' read -r id ref kind size; do
        [[ -n "${id}" ]] || continue
        if [[ -z "${finished[${ref}]:-}" ]]; then
            if is_finished "${ref}"; then finished[${ref}]=yes; else finished[${ref}]=no; fi
        fi
        reason=""
        if [[ "${finished[${ref}]}" == yes ]]; then
            reason="pull request closed"
        elif [[ -n "${seen[${ref} ${kind}]:-}" ]]; then
            reason="replaced by a newer one"
        fi
        seen[${ref} ${kind}]=yes
        if [[ -z "${reason}" ]]; then
            printf 'keep    %5s MB  %s  %s\n' "${size}" "${kind}" "${ref}"
            continue
        fi
        printf 'delete  %5s MB  %s  %s (%s)\n' "${size}" "${kind}" "${ref}" "${reason}"
        "${DRY_RUN}" || gh api --method DELETE "repos/{owner}/{repo}/actions/caches/${id}" > /dev/null
        freed=$((freed + size))
    done <<< "${caches}"
    printf 'freed: %s MB, dry run: %s\n' "${freed}" "${DRY_RUN}"
}

main "$@"
