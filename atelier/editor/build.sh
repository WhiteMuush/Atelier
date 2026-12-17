#!/usr/bin/env bash
# Builds the Atelier editor: Zed at a pinned commit, plus the Atelier dashboard panel.
set -euo pipefail

readonly ZED_REPO="https://github.com/zed-industries/zed.git"
readonly ZED_REV="71f1c50f1c1986e252728e8a2151b97be1a2dd68"

EDITOR_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly EDITOR_DIR
readonly ZED_DIR="${EDITOR_DIR}/zed"

if [[ ! -d "${ZED_DIR}/.git" ]]; then
    git init --quiet "${ZED_DIR}"
    git -C "${ZED_DIR}" remote add origin "${ZED_REPO}"
fi

if [[ "$(git -C "${ZED_DIR}" rev-parse HEAD 2>/dev/null)" != "${ZED_REV}" ]]; then
    git -C "${ZED_DIR}" fetch --depth 1 origin "${ZED_REV}"
    git -C "${ZED_DIR}" checkout --quiet --force FETCH_HEAD
fi

ln -sfn ../../atelier_dashboard "${ZED_DIR}/crates/atelier_dashboard"

# Applying twice would fail, so skip when the reverse patch applies cleanly.
if git -C "${ZED_DIR}" apply --reverse --check "${EDITOR_DIR}/zed.patch" 2>/dev/null; then
    echo "zed.patch already applied"
else
    git -C "${ZED_DIR}" apply "${EDITOR_DIR}/zed.patch"
fi

cd "${ZED_DIR}"
# One rustc per core with thin LTO fills 16 GB of RAM; JOBS caps the parallelism.
nice -n 10 cargo build --release --package zed --jobs "${JOBS:-4}"
echo "Built ${ZED_DIR}/target/release/zed"
