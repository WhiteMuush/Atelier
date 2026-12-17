# Atelier: `just` lists the recipes.

zed := "editor/zed"
crate := "atelier_dashboard"
editor_bin := zed / "target/release/zed"
jobs := env("JOBS", "4")

# rustup installs cargo in ~/.cargo/bin without always adding it to the shell PATH.
export PATH := env("HOME") / ".cargo/bin" + ":" + env("PATH")

[private]
default:
    @just --list --unsorted

# Install Zed, the settings and the tools (the classic installer)
install:
    bash install.sh

# Show what install would change
dry-run:
    bash install.sh --dry-run

# shellcheck every script
lint:
    shellcheck -x install.sh lib/*.sh editor/build.sh

# System packages needed to build the editor (Fedora, asks for sudo)
deps:
    sudo dnf install -y musl-gcc clang lld cmake alsa-lib-devel fontconfig-devel glib2-devel libva-devel wayland-devel libxcb-devel libxkbcommon-x11-devel openssl-devel libzstd-devel sqlite-devel perl-FindBin perl-IPC-Cmd perl-File-Compare g++

# Fetch Zed at the pinned commit, apply the patch and build the release editor (long)
build:
    JOBS={{ jobs }} bash editor/build.sh

# Fast compile check of the dashboard crate only
check:
    cd {{ zed }} && cargo check --package {{ crate }} --tests --jobs {{ jobs }}

# Unit tests of the dashboard crate
test:
    cd {{ zed }} && cargo test --package {{ crate }} --jobs {{ jobs }}

# Strict clippy, as Zed's CI runs it (release + all features: long)
clippy:
    cd {{ zed }} && nice -n 10 ./script/clippy --package {{ crate }} --jobs {{ jobs }}

# Format the dashboard crate
fmt:
    cd {{ zed }} && cargo fmt --package {{ crate }}

# Open a folder in the built editor (default: the current directory)
run path=".": build
    cd {{ quote(invocation_directory()) }} && {{ quote(justfile_directory() / editor_bin) }} {{ quote(path) }}

# Rewrite editor/zed.patch from the current changes inside the Zed clone
patch:
    cd {{ zed }} && git diff -- . ':(exclude)Cargo.lock' > ../zed.patch
    @echo "editor/zed.patch updated"

# Everything before a commit: lint, format, check, tests, clippy
verify: lint fmt check test clippy

# Delete the Zed build artifacts (tens of GB; the next build starts over)
clean:
    cd {{ zed }} && cargo clean
