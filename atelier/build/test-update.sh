#!/usr/bin/env bash
# Tests atelier-update with a temporary HOME and a fake release server on localhost.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly REPO_DIR
readonly UPDATER="${REPO_DIR}/atelier/bin/atelier-update"
readonly ARCHIVE="atelier-linux-x86_64.tar.zst"

WORK_DIR=""
SERVER_PID=""
EDITOR_PID=""
FAILED=0

cleanup() {
    [[ -z "${EDITOR_PID}" ]] || kill "${EDITOR_PID}" 2>/dev/null || true
    [[ -z "${SERVER_PID}" ]] || kill "${SERVER_PID}" 2>/dev/null || true
    rm -rf "${WORK_DIR:?}"
}

check() {
    local name="$1"
    shift
    if "$@"; then
        printf 'ok:     %s\n' "${name}"
    else
        printf 'FAILED: %s\n' "${name}"
        sed 's/^/        /' "${WORK_DIR}/output"
        FAILED=$((FAILED + 1))
    fi
}

# Answers like GitHub: /releases/latest redirects to the tag, and <tag>/<file> is a download.
# A file with a <file>.cut beside it is announced in full but only half sent; with a
# <file>.slow beside it, the second half never comes.
start_server() {
    cat > "${WORK_DIR}/server.py" <<'PYTHON'
import http.server, os, sys, time

root, port_file = sys.argv[1:]

class Handler(http.server.BaseHTTPRequestHandler):
    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        if self.path == "/releases/latest":
            tag = open(os.path.join(root, "latest")).read().strip()
            self.send_response(302)
            self.send_header("Location", "/releases/tag/" + tag)
            self.end_headers()
            return
        if self.path.startswith("/releases/tag/"):
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        path = os.path.join(root, self.path.removeprefix("/releases/download/"))
        if not os.path.isfile(path):
            self.send_error(404)
            return
        data = open(path, "rb").read()
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if os.path.exists(path + ".cut"):
            data = data[: len(data) // 2]
        if os.path.exists(path + ".slow"):
            self.wfile.write(data[: len(data) // 2])
            self.wfile.flush()
            time.sleep(60)
            return
        self.wfile.write(data)

    def log_message(self, *arguments):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(port_file + ".tmp", "w") as file:
    file.write(str(server.server_port))
os.rename(port_file + ".tmp", port_file)
server.serve_forever()
PYTHON
    mkdir -p "${WORK_DIR}/server"
    python3 "${WORK_DIR}/server.py" "${WORK_DIR}/server" "${WORK_DIR}/port" &
    SERVER_PID=$!
    until [[ -s "${WORK_DIR}/port" ]]; do sleep 0.1; done
}

# A bundle whose programs are small scripts that print their version.
make_bundle() {
    local app="$1/atelier.app" tag="$2" program
    mkdir -p "${app}/bin" "${app}/libexec" "${app}/share/atelier"
    for program in bin/atelier libexec/atelier-editor; do
        printf '#!/bin/sh\necho "%s"\n' "${tag}" > "${app}/${program}"
        chmod 755 "${app}/${program}"
    done
    install -m 755 "${UPDATER}" "${app}/bin/atelier-update"
    install -m 644 "${REPO_DIR}/atelier/build/atelier.desktop.in" "${app}/share/atelier/atelier.desktop.in"
    printf '%s\n' "${tag}" > "${app}/share/atelier/version"
    # Random, so it does not compress: curl only writes a download to disk by whole blocks.
    head -c 1000000 /dev/urandom > "${app}/share/atelier/padding"
}

pack() {
    local stage="$1" release="${WORK_DIR}/server/$2"
    mkdir -p "${release}"
    tar -C "${stage}" -I zstd -cf "${release}/${ARCHIVE}" atelier.app
    (cd "${release}" && sha256sum "${ARCHIVE}" > "${ARCHIVE}.sha256")
}

publish() {
    local tag="$1" stage
    stage="$(mktemp -d -p "${WORK_DIR}")"
    make_bundle "${stage}" "${tag}"
    pack "${stage}" "${tag}"
    printf '%s\n' "${tag}" > "${WORK_DIR}/server/latest"
}

# Starts a scenario: an empty HOME, with the version $1 installed when there is one.
new_home() {
    HOME="$(mktemp -d -p "${WORK_DIR}")"
    export HOME
    APP="${HOME}/.local/atelier.app"
    [[ -z "${1:-}" ]] || make_bundle "${HOME}/.local" "$1"
}

update() {
    ATELIER_RELEASES_URL="http://127.0.0.1:$(< "${WORK_DIR}/port")/releases" \
        "${UPDATER}" "$@" > "${WORK_DIR}/output" 2>&1
}

fails() { ! "$@"; }
says() { grep -qF -- "$1" "${WORK_DIR}/output"; }
runs() { [[ "$("$1/bin/atelier")" == "$2" && "$("$1/libexec/atelier-editor")" == "$2" ]]; }
nothing_left() { [[ -z "$(find "${HOME}/.local" -maxdepth 1 -name '.atelier-update.*')" ]]; }
absent() { [[ ! -e "$1" ]]; }

test_update() {
    publish atelier-2.0
    new_home atelier-1.0
    check "check: succeeds" update --check
    check "check: says the installed version" says "atelier-1.0"
    check "check: says the available version" says "atelier-2.0"
    check "check: changes nothing" runs "${APP}" atelier-1.0
    check "update: succeeds" update
    check "update: the new version is active" runs "${APP}" atelier-2.0
    check "update: the previous version is kept" runs "${APP}.previous" atelier-1.0
    check "update: no temporary file left" nothing_left
    check "update: the command is in ~/.local/bin" test -x "${HOME}/.local/bin/atelier-update"
    check "second run: succeeds" update
    check "second run: already up to date" says "up to date"
    check "second run: the previous version is still there" runs "${APP}.previous" atelier-1.0
    publish atelier-3.0
    check "next update: succeeds" update
    check "next update: the new version is active" runs "${APP}" atelier-3.0
    check "next update: keeps only the version before" runs "${APP}.previous" atelier-2.0
}

test_rollback() {
    publish atelier-2.0
    new_home atelier-1.0
    # The versions built before this command existed have neither file.
    rm "${APP:?}/bin/atelier-update" "${APP:?}/share/atelier/version"
    check "rollback: refused without a previous version" fails update --rollback
    check "rollback: the refusal changes nothing" runs "${APP}" atelier-1.0
    check "rollback: the update before it succeeds" update
    check "rollback: succeeds" update --rollback
    check "rollback: the old version is active" runs "${APP}" atelier-1.0
    check "rollback: the newer version is kept" runs "${APP}.previous" atelier-2.0
    check "rollback: the update command is still there" test -x "${HOME}/.local/bin/atelier-update"
    check "rollback twice: succeeds" update --rollback
    check "rollback twice: back to the newer version" runs "${APP}" atelier-2.0
}

test_bad_downloads() {
    publish atelier-2.0
    local download="${WORK_DIR}/server/atelier-2.0/${ARCHIVE}"
    new_home atelier-1.0

    printf '%064d  %s\n' 0 "${ARCHIVE}" > "${download}.sha256"
    check "wrong checksum: refused" fails update
    check "wrong checksum: says why" says "checksum"
    check "wrong checksum: the current version still works" runs "${APP}" atelier-1.0
    check "wrong checksum: no temporary file left" nothing_left

    mv "${download}.sha256" "${download}.hidden"
    check "missing checksum: refused" fails update
    check "missing checksum: the current version still works" runs "${APP}" atelier-1.0

    publish atelier-2.0
    touch "${download}.cut"
    check "cut download: refused" fails update
    check "cut download: the current version still works" runs "${APP}" atelier-1.0
    check "cut download: no temporary file left" nothing_left
    mv "${download}.cut" "${download}.done"
    check "cut download: the next run succeeds" update
    check "cut download: the next run installs" runs "${APP}" atelier-2.0
}

wait_for_download() {
    local deadline=$((SECONDS + 10))
    while [[ "${SECONDS}" -lt "${deadline}" ]]; do
        [[ -z "$(find "${HOME}/.local" -name "${ARCHIVE}" -size +0)" ]] || return 0
        sleep 0.1
    done
    return 1
}

test_killed() {
    local signal pid download="${WORK_DIR}/server/atelier-2.0/${ARCHIVE}"
    publish atelier-2.0
    for signal in INT TERM KILL; do
        new_home atelier-1.0
        touch "${download}.slow"
        # Python starts it in its own process group, so the signal reaches curl too, as Ctrl+C
        # does, and with SIGINT active, which a shell turns off in its background commands.
        ATELIER_RELEASES_URL="http://127.0.0.1:$(< "${WORK_DIR}/port")/releases" python3 -c '
import os, signal, sys
os.setsid()
signal.signal(signal.SIGINT, signal.SIG_DFL)
os.execv(sys.argv[1], sys.argv[1:])' "${UPDATER}" > "${WORK_DIR}/output" 2>&1 &
        pid=$!
        check "SIG${signal} during the download: it had started" wait_for_download
        kill -s "${signal}" -- "-${pid}"
        check "SIG${signal} during the download: it stops" fails wait "${pid}"
        mv "${download}.slow" "${download}.done"
        check "SIG${signal} during the download: the current version still works" runs "${APP}" atelier-1.0
        check "SIG${signal} during the download: the next run succeeds" update
        check "SIG${signal} during the download: the next run installs" runs "${APP}" atelier-2.0
        check "SIG${signal} during the download: no temporary file left" nothing_left
    done
}

test_bad_bundles() {
    local stage
    new_home atelier-1.0
    publish atelier-2.0

    stage="$(mktemp -d -p "${WORK_DIR}")"
    make_bundle "${stage}" atelier-2.0
    printf '#!/bin/sh\nexit 1\n' > "${stage}/atelier.app/bin/atelier"
    pack "${stage}" atelier-2.0
    check "version that does not start: refused" fails update
    check "version that does not start: the current version still works" runs "${APP}" atelier-1.0

    stage="$(mktemp -d -p "${WORK_DIR}")"
    make_bundle "${stage}" atelier-2.0
    chmod 644 "${stage}/atelier.app/bin/atelier-update"
    pack "${stage}" atelier-2.0
    check "incomplete release: refused" fails update
    check "incomplete release: the current version still works" runs "${APP}" atelier-1.0
}

test_running_editor() {
    publish atelier-2.0
    new_home atelier-1.0
    cp "$(command -v sleep)" "${APP}/libexec/atelier-editor"
    "${APP}/libexec/atelier-editor" 300 &
    EDITOR_PID=$!
    until [[ "$(readlink "/proc/${EDITOR_PID}/exe")" == "${APP}/"* ]]; do sleep 0.1; done
    check "running editor: the update succeeds" update
    check "running editor: asks to reopen it" says "reopen"
    check "running editor: it still runs" kill -0 "${EDITOR_PID}"
    check "running editor: its program is still on disk" test -x "$(readlink "/proc/${EDITOR_PID}/exe")"
    publish atelier-3.0
    check "running editor: a second update would delete it, refused" fails update
    check "running editor: its program is still on disk after the refusal" \
        test -x "$(readlink "/proc/${EDITOR_PID}/exe")"
    kill "${EDITOR_PID}"
    wait "${EDITOR_PID}" 2>/dev/null || true
    EDITOR_PID=""
    check "running editor: the update succeeds once it is closed" update
    check "running editor: the new version is active" runs "${APP}" atelier-3.0
}

test_first_install() {
    publish atelier-2.0
    new_home
    check "first install: succeeds" update
    check "first install: the version is active" runs "${APP}" atelier-2.0
    check "first install: atelier is in ~/.local/bin" test -x "${HOME}/.local/bin/atelier"
    check "first install: app menu entry" \
        grep -qF "Exec=${APP}/bin/atelier" "${HOME}/.local/share/applications/dev.atelier.Atelier.desktop"
    check "first install: no previous version" absent "${APP}.previous"
}

test_offline() {
    new_home atelier-1.0
    kill "${SERVER_PID}"
    wait "${SERVER_PID}" 2>/dev/null || true
    SERVER_PID=""
    check "offline: refused" fails update
    check "offline: the current version still works" runs "${APP}" atelier-1.0
}

main() {
    WORK_DIR="$(mktemp -d)"
    trap cleanup EXIT
    start_server
    test_update
    test_rollback
    test_bad_downloads
    test_killed
    test_bad_bundles
    test_running_editor
    test_first_install
    test_offline
    printf 'test-update: failed=%s\n' "${FAILED}"
    [[ "${FAILED}" -eq 0 ]]
}

main "$@"
