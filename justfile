build:
    tools/bazelw build -c opt //:mosaico

install:
    tools/bazelw build -c opt //:mosaico
    mkdir -p ~/.local/bin
    cp "$(tools/bazelw info -c opt bazel-bin)/mosaico" ~/.local/bin/mosaico
    xattr -cr ~/.local/bin/mosaico
    codesign --force --sign - ~/.local/bin/mosaico

lint:
    tools/bazelw build --config=clippy //...

# Real product boundary: standalone daemon, disposable home, counted local
# relay, 207 retained profile observations, and a measured idle CPU window.
stress-nostr-check:
    env -u MOSAICO tools/bazelw build --config=clippy //:nostr_runtime_stress
    env -u MOSAICO tools/bazelw test //:nostr_runtime_stress --test_output=streamed

# Install the repo's git hooks (currently: the Bazel rustfmt check,
# matching CI's fmt-check). Symlinked so `git pull` picks up hook updates.
install-hooks:
    ln -sf ../../scripts/git-hooks/pre-commit .git/hooks/pre-commit
    @echo "installed .git/hooks/pre-commit -> scripts/git-hooks/pre-commit"

test: test-all-local

test-all-local: test-dev-scripts test-site test-unit test-hermetic-integration test-local-relay test-local-nip29 test-behavior-contracts

# Test harnesses own exact temporary homes. Do not let the developer's selected
# live instance conflict with those low-level isolation overrides.

test-dev-scripts: test-pi-extension
    env -u MOSAICO bash skills/mosaico-dev/tests/scripts.sh
    env -u MOSAICO bash scripts/tests/install-fleet.sh

test-pi-extension:
    npm --prefix integrations/pi ci
    npm --prefix integrations/pi run check

test-site:
    node site/build.mjs
    node site/test.mjs

# Hermetic unit tests only. This is what CI runs.
test-unit:
    env -u MOSAICO tools/bazelw test //:unit_test

# Hermetic real-binary contracts that need no relay or external executable.
test-hermetic-integration:
    env -u MOSAICO tools/bazelw test //:help //:install_standalone //:state_reset

# Local plain-Nostr relay tests. Requires `nak` on PATH or at `$HOME/go/bin/nak`.
test-local-relay:
    env -u MOSAICO tools/bazelw test //:daemon_mechanics //:e2e_transport

# Local NIP-29 relay tests. Requires an external Croissant executable at
# `$NIP29_RELAY_BIN` or on PATH.
test-local-nip29:
    env -u MOSAICO tools/bazelw test //:daemon_integration

# Narrow deterministic product contracts expressed through Cucumber. Croissant
# is an external fixture supplied by exact path; the runner always uses Bazel's
# exact Mosaico binary.
test-behavior-contracts:
    : "${NIP29_RELAY_BIN:?set NIP29_RELAY_BIN to a Croissant executable}"
    env -u MOSAICO tools/bazelw test //:bdd --test_output=streamed

test-live-nip29-probe:
    : "${MOSAICO_NIP29_RELAY:?set MOSAICO_NIP29_RELAY=wss://nip29.f7z.io}"
    env -u MOSAICO tools/bazelw test //:nip29_probe --nocache_test_results --test_arg=--ignored --test_arg=--nocapture --test_output=streamed

test-live-seed-validation:
    : "${MOSAICO_NIP29_RELAY:?set MOSAICO_NIP29_RELAY=wss://nip29.f7z.io}"
    env -u MOSAICO tools/bazelw test //:seed_validation --nocache_test_results --test_arg=--ignored --test_arg=--nocapture --test_output=streamed

fmt-check:
    tools/bazelw build --config=fmt-check //...

helper-import-check:
    bash scripts/check_integration_helpers.sh

structure-check:
    bash scripts/check_integration_helpers.sh
    bash scripts/check_hosted_open_seam.sh
    bash scripts/check_planning_hygiene.sh
    bash scripts/check_no_cargo_commands.sh
    bash scripts/check_daemon_restart_safety.sh

vocabulary-check:
    bash scripts/check_obsolete_nostr_architecture.sh
