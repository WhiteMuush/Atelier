# Atelier: `just` lists the recipes. Builds run inside the atelier-build distrobox.

box := "distrobox enter atelier-build -- env PATH=" + env("HOME") + "/.cargo/bin:/usr/bin:/bin"
crate := "atelier_dashboard"
jobs := env("JOBS", "8")

[private]
default:
    @just --list --unsorted

# Create the build container and install its packages (once)
deps:
    distrobox create --yes --name atelier-build --image registry.fedoraproject.org/fedora-toolbox:44 || true
    distrobox enter atelier-build -- bash atelier/build/deps.sh

# Fast compile check of the dashboard crate
check:
    {{ box }} cargo check --package {{ crate }} --tests --jobs {{ jobs }}

# Compile check of the whole editor
check-all:
    {{ box }} cargo check --package zed --jobs {{ jobs }}

# Unit tests of the Atelier crates
test:
    {{ box }} cargo test --package {{ crate }} --package reqwest_client --jobs {{ jobs }}

# Strict clippy on the dashboard crate, as Zed's CI runs it
clippy:
    {{ box }} nice -n 10 ./script/clippy --package {{ crate }} --jobs {{ jobs }}

# Format the dashboard crate
fmt:
    {{ box }} cargo fmt --package {{ crate }}

# License texts of every library, shown in the editor and shipped with it
licenses:
    if [ ! -s assets/licenses.md ] || [ Cargo.lock -nt assets/licenses.md ]; then {{ box }} ./script/generate-licenses; fi

# Release build of the editor (long: about an hour the first time)
build: licenses
    {{ box }} nice -n 10 cargo build --release --package zed --package cli --jobs {{ jobs }}

# shellcheck every Atelier script
lint:
    shellcheck -x -P SCRIPTDIR atelier/install.sh atelier/bin/* atelier/lib/*.sh atelier/build/*.sh

# Tests of atelier-update, with a temporary HOME and a fake release server
test-update:
    bash atelier/build/test-update.sh

# Install Zed-free settings, extensions and tools (the classic installer)
setup:
    bash atelier/install.sh

# Install the release build: ~/.local/atelier.app, `atelier` command, app menu entry
install: build
    bash atelier/build/install-editor.sh

# Foundation audits on the release build: panic, network, branding, Zed config
audit:
    {{ box }} bash atelier/audit/run.sh
