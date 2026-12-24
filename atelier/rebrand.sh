#!/usr/bin/env bash
# Replaces "Zed" with "Atelier" in the text the editor displays.
# Only inside string literals of Rust sources and in the bundled default
# settings, never in identifiers. Idempotent: run it after every upstream merge.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly REPO_DIR

# Literals left alone: bundled font family names, Windows file names,
# reverse-DNS ids, an internal language name, the copyright holder, and Zed's own
# AI service: its account, plans, agent and hosted models are not Atelier's.
export KEEP='Zed (Mono|Sans|Plex|Icons)|Zed\.exe|\.Zed\b|Zed Keybind Context|Zed Industries|^Zed \(Default\)$|Zed (AI|Pro|Business|Student|VIP|[Aa]gent|account|models)\b|Zed'\''s (hosted|complete|agent|edit predictions)|subscribe to Zed'

# shellcheck disable=SC2016 # the single-quoted code is Perl, not shell
rebrand_rust_strings() {
    find "${REPO_DIR}/crates" -name '*.rs' -not -path '*/atelier_*/*' -print0 |
        xargs -0 grep -lZ '\bZed\b' |
        xargs -0 -r perl -0777 -i -pe '
            s{(\#\[[^\n]*)|"((?:[^"\\\n]|\\.)*)"}{
                if (defined $1) { $1 } else {
                    my $s = $2;
                    $s =~ s/\bZed\b/Atelier/g unless $s =~ /$ENV{KEEP}/;
                    "\"$s\""
                }
            }ge'
}

rebrand_default_settings() {
    perl -i -pe 's{(//.*)}{my $c = $1; $c =~ s/\bZed\b(?! Industries| Mono| Sans| Plex| AI| Agent)/Atelier/g; $c}e' \
        "${REPO_DIR}"/assets/settings/*.json
}

main() {
    rebrand_rust_strings
    rebrand_default_settings
    printf 'rebrand: done\n' >&2
}

main "$@"
