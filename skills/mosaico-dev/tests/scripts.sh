#!/usr/bin/env bash
set -euo pipefail
ROOT="$(git rev-parse --show-toplevel)"
SKILL="${ROOT}/skills/mosaico-dev"
TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_eq() {
  local expected="$1" actual="$2" label="$3"
  [[ "${actual}" == "${expected}" ]] \
    || fail "${label}: expected [${expected}], got [${actual}]"
  echo "ok: ${label}"
}

write_profile() {
  local state="$1" agent="$2" preset="$3" transport="$4" harness="$2"
  [[ "${harness}" != "claude" ]] || harness="claude-code"
  mkdir -p "${state}/mosaico/agents"
  printf '{"slug":"%s","harness":"%s","preset":"%s"}\n' \
    "${agent}" "${harness}" "${preset}" \
    >"${state}/mosaico/agents/${agent}.json"
  printf '{"%s":{"%s":{"%s":[]}}}\n' \
    "${preset}" "${harness}" "${transport}" >"${state}/mosaico/presets.json"
}

write_lab_env() {
  local path="$1" state="$2"
  {
    printf 'RUN_ID=%q\n' test-run
    printf 'WORK_DIR=%q\n' "${TMP}/work"
    printf 'RELAY_WS=%q\n' ws://127.0.0.1:29999
    printf 'MOSAICO_CONTAINER_STATE=%q\n' "${state}"
  } >"${path}"
}

assert_json() {
  local filter="$1" path="$2" label="$3"
  jq -e "${filter}" "${path}" >/dev/null || fail "${label}: ${path}"
  echo "ok: ${label}"
}

bash "${SKILL}/tests/named-instance-reset.sh" "${ROOT}"
launch_tail() {
  awk '$0 == "<mosaico>" || $0 == "<mosaico-hosted>" { seen = 1; next } seen'
}

source "${SKILL}/tests/helpers/kimi.sh"
mkdir -p "${TMP}/launcher-bin" "${TMP}/work"
cat >"${TMP}/launcher-bin/env" <<'EOF'
#!/bin/sh
for arg in "$@"; do
  printf '<%s>\n' "$arg"
done
EOF
chmod +x "${TMP}/launcher-bin/env"

ACP_STATE="${TMP}/claude-acp-state"
ACP_ENV="${TMP}/claude-acp.env"
write_profile "${ACP_STATE}" claude claude-acp acp
write_lab_env "${ACP_ENV}" "${ACP_STATE}"
ACP_OUTPUT="$(
  PATH="${TMP}/launcher-bin:${PATH}" \
    MOSAICO_DEV_PROMPT='prompt with spaces' \
    bash "${SKILL}/scripts/launch-agent" "${ACP_ENV}" launch claude-acp
)"
ACP_TAIL="$(printf '%s\n' "${ACP_OUTPUT}" | launch_tail | sed -n '1,2p')"
assert_eq $'<claude>\n<prompt with spaces>' "${ACP_TAIL}" \
  'ACP launch uses the direct fallback prompt contract'

PTY_STATE="${TMP}/claude-state"
PTY_ENV="${TMP}/claude.env"
write_profile "${PTY_STATE}" claude claude pty
write_lab_env "${PTY_ENV}" "${PTY_STATE}"
PTY_OUTPUT="$(
  PATH="${TMP}/launcher-bin:${PATH}" \
    MOSAICO_DEV_PROMPT='inspect identity' \
    bash "${SKILL}/scripts/launch-agent" "${PTY_ENV}" launch claude
)"
PTY_TAIL="$(printf '%s\n' "${PTY_OUTPUT}" | launch_tail | sed -n '1,2p')"
assert_eq $'<claude>\n<inspect identity>' \
  "${PTY_TAIL}" 'PTY launch uses target and positional prompt'

PTY_ARGS_OUTPUT="$(
  PATH="${TMP}/launcher-bin:${PATH}" \
    bash "${SKILL}/scripts/launch-agent" "${PTY_ENV}" launch claude --model haiku 2>&1
)"
PTY_ARGS_TAIL="$(printf '%s\n' "${PTY_ARGS_OUTPUT}" | launch_tail | sed -n '1,4p')"
assert_eq $'<claude>\n<-->\n<--model>\n<haiku>' "${PTY_ARGS_TAIL}" \
  'launch forwards provider arguments after the separator'

DIRECT_OUTPUT="$(
  PATH="${TMP}/launcher-bin:${PATH}" \
    bash "${SKILL}/scripts/launch-agent" "${PTY_ENV}" direct claude --model haiku
)"
DIRECT_TAIL="$(printf '%s\n' "${DIRECT_OUTPUT}" \
  | awk '$0 == "<claude>" { count++ } count == 2 { print }' | sed -n '1,3p')"
assert_eq $'<claude>\n<--model>\n<haiku>' "${DIRECT_TAIL}" \
  'direct mode still forwards provider arguments'

test_kimi_launch
# shellcheck source=profile-writer.sh
source "${SKILL}/tests/profile-writer.sh"
run_profile_writer_tests

GROK_STATE="${TMP}/grok-state"
GROK_ENV="${TMP}/grok.env"
write_profile "${GROK_STATE}" grok grok pty
write_lab_env "${GROK_ENV}" "${GROK_STATE}"
GROK_OUTPUT="$(
  PATH="${TMP}/launcher-bin:${PATH}" \
    MOSAICO_DEV_PROMPT='inspect grok identity' \
    bash "${SKILL}/scripts/launch-agent" "${GROK_ENV}" launch grok
)"
GROK_TAIL="$(printf '%s\n' "${GROK_OUTPUT}" | launch_tail | sed -n '1,2p')"
assert_eq $'<grok>\n<inspect grok identity>' \
  "${GROK_TAIL}" 'Grok uses the current PTY launch contract'

HOST_HOME="${TMP}/host-home"
STATE_DIR="${TMP}/host-auth-state"
mkdir -p "${HOST_HOME}/.codex" "${STATE_DIR}/home/.codex"
printf 'model = "profile-model"\n' >"${HOST_HOME}/.codex/planner.config.toml"
export HOST_AUTH=1
# shellcheck source=/dev/null
source "${ROOT}/containers/mosaico/host-auth.bash"
stage_codex_named_profiles
assert_eq '/host-auth/codex/planner.config.toml' \
  "$(readlink "${STATE_DIR}/home/.codex/planner.config.toml")" \
  'host auth stages named Codex profiles'
rm -f "${HOST_HOME}/.codex/planner.config.toml"
stage_codex_named_profiles
if [[ -e "${STATE_DIR}/home/.codex/planner.config.toml" \
  || -L "${STATE_DIR}/home/.codex/planner.config.toml" ]]; then
  fail 'removed host Codex profile left a stale staged symlink'
fi
echo 'ok: host auth removes stale named Codex profile symlinks'

mkdir -p "${HOST_HOME}/.grok" "${STATE_DIR}/home/.grok"
printf '{"token":"secret-test-value"}\n' >"${HOST_HOME}/.grok/auth.json"
printf 'theme = "dark"\n' >"${HOST_HOME}/.grok/config.toml"
export AGENT=grok
stage_grok_state
build_host_auth_mounts
cmp -s "${HOST_HOME}/.grok/auth.json" "${STATE_DIR}/home/.grok/auth.json" \
  || fail 'Grok auth was not copied into isolated state'
cmp -s "${HOST_HOME}/.grok/config.toml" "${STATE_DIR}/home/.grok/config.toml" \
  || fail 'Grok config was not copied into isolated state'
[[ ! -L "${STATE_DIR}/home/.grok/auth.json" ]] \
  || fail 'Grok auth must be writable isolated state, not a host symlink'
[[ "${#HOST_AUTH_MOUNTS[@]}" -eq 0 ]] \
  || fail 'Grok host auth unexpectedly exposed a host bind mount'
echo 'ok: host auth copies Grok state without sharing the host file'

mkdir -p "${HOST_HOME}/.hermes/profiles/reviewer" "${STATE_DIR}/home/.hermes"
printf 'model:\n  default: anthropic/test\n' >"${HOST_HOME}/.hermes/config.yaml"
printf 'ANTHROPIC_API_KEY=test\n' >"${HOST_HOME}/.hermes/.env"
export AGENT=hermes
stage_hermes_state
build_host_auth_mounts
cmp -s "${HOST_HOME}/.hermes/config.yaml" "${STATE_DIR}/home/.hermes/config.yaml" \
  || fail 'Hermes config was not copied into isolated state'
cmp -s "${HOST_HOME}/.hermes/.env" "${STATE_DIR}/home/.hermes/.env" \
  || fail 'Hermes environment was not copied into isolated state'
[[ ! -L "${STATE_DIR}/home/.hermes/config.yaml" ]] \
  || fail 'Hermes config must be writable isolated state, not a host symlink'
[[ "${#HOST_AUTH_MOUNTS[@]}" -eq 0 ]] \
  || fail 'Hermes host auth unexpectedly exposed a host bind mount'
echo 'ok: host auth copies Hermes state without sharing the host files'

test_kimi_host_auth
mkdir -p "${TMP}/relay-bin"
cat >"${TMP}/relay-bin/curl" <<'EOF'
#!/bin/sh
exit 1
EOF
cat >"${TMP}/relay-bin/lsof" <<'EOF'
#!/bin/sh
exit 1
EOF
cat >"${TMP}/relay-bin/nak" <<'EOF'
#!/bin/sh
if [ "${1:-} ${2:-}" = 'key generate' ]; then
  count=0
  [ ! -f "${NAK_RELAY_COUNTER:-}" ] || count="$(cat "${NAK_RELAY_COUNTER}")"
  count=$((count + 1))
  printf '%s\n' "${count}" >"${NAK_RELAY_COUNTER}"
  echo "nsec-test-${count}"
elif [ "${1:-} ${2:-}" = 'key public' ]; then
  suffix="${3##*-}"
  printf '%064d\n' "${suffix}"
elif [ "${1:-}" = event ]; then
  printf '%s\n' "$*" >>"${NAK_EVENT_LOG}"
  printf '{"id":"event-%s"}\n' "${NOSTR_SECRET_KEY##*-}"
else
  exit 2
fi
EOF
cat >"${TMP}/relay-bin/croissant" <<'EOF'
#!/bin/sh
exec /bin/sleep 60
EOF
chmod +x "${TMP}/relay-bin/curl" "${TMP}/relay-bin/lsof" "${TMP}/relay-bin/nak" "${TMP}/relay-bin/croissant"

set +e
RELAY_OUTPUT="$(
  PATH="${TMP}/relay-bin:${PATH}" \
    MOSAICO_DEV_MOSAICO_BIN=/usr/bin/true \
    MOSAICO_DEV_CROISSANT_BIN="${TMP}/relay-bin/croissant" \
    NAK_RELAY_COUNTER="${TMP}/relay-nak-counter" \
    MOSAICO_DEV_RELAY_HOST=127.0.0.1 \
    MOSAICO_DEV_RELAY_PORT=29999 \
    MOSAICO_DEV_RELAY_READY_TIMEOUT=1 \
    MOSAICO_DEV_WORK="${TMP}/relay-work" \
    bash "${SKILL}/scripts/start-croissant-relay" 2>&1
)"
RELAY_STATUS=$?
set -e
[[ "${RELAY_STATUS}" -ne 0 ]] || fail 'unreachable relay unexpectedly passed readiness'
grep -Fq 'relay did not become ready' <<<"${RELAY_OUTPUT}" \
  || fail 'readiness failure did not report the relay URL'
RELAY_PID="$(cat "${TMP}/relay-work/relay.pid")"
if kill -0 "${RELAY_PID}" 2>/dev/null; then
  kill "${RELAY_PID}" 2>/dev/null || true
  fail "readiness failure leaked relay pid ${RELAY_PID}"
fi
echo 'ok: readiness failure reaps the relay process'

cat >"${TMP}/relay-bin/curl" <<'EOF'
#!/bin/sh
exit 0
EOF
FOREGROUND_WORK="${TMP}/foreground-relay"
PATH="${TMP}/relay-bin:${PATH}" \
  MOSAICO_DEV_MOSAICO_BIN=/usr/bin/true \
  MOSAICO_DEV_CROISSANT_BIN="${TMP}/relay-bin/croissant" \
  NAK_RELAY_COUNTER="${TMP}/relay-nak-counter" \
  MOSAICO_DEV_HUMAN_NAMES_JSON='["Pablo","Alice","Bob"]' \
  MOSAICO_DEV_RELAY_HOST=127.0.0.1 \
  MOSAICO_DEV_RELAY_PORT=29998 \
  MOSAICO_DEV_RELAY_FOREGROUND=1 \
  MOSAICO_DEV_WORK="${FOREGROUND_WORK}" \
  bash "${SKILL}/scripts/start-croissant-relay" \
    >"${TMP}/foreground-relay.out" 2>&1 &
FOREGROUND_HELPER_PID=$!
for _ in 1 2 3 4 5; do
  [[ -s "${FOREGROUND_WORK}/relay.pid" ]] && break
  sleep 1
done
[[ -s "${FOREGROUND_WORK}/relay.pid" ]] \
  || fail 'foreground relay did not write its pid file'
FOREGROUND_RELAY_PID="$(cat "${FOREGROUND_WORK}/relay.pid")"
kill -0 "${FOREGROUND_HELPER_PID}" 2>/dev/null \
  || fail 'foreground relay helper returned instead of remaining yielded'
kill "${FOREGROUND_RELAY_PID}"
wait "${FOREGROUND_HELPER_PID}"
grep -Fq 'relay_foreground=1' "${TMP}/foreground-relay.out" \
  || fail 'foreground relay did not report its persistent mode'
echo 'ok: foreground relay mode remains yielded until cleanup stops the relay'

HUMANS_FILE="$(sed -n 's/^HUMAN_IDENTITIES_FILE=//p' "${FOREGROUND_WORK}/lab.env")"
assert_json 'map(.name) == ["Pablo","Alice","Bob"] and
  ([.[].pubkey] | unique | length) == 3' \
  "${HUMANS_FILE}" 'relay provisions three distinct human identities'
NAK_EVENT_LOG="${TMP}/human-events.log" \
  PATH="${TMP}/relay-bin:${PATH}" \
  bash "${SKILL}/scripts/send-human-kind9" "${FOREGROUND_WORK}/lab.env" \
    Alice test-channel target-pubkey 'hello from Alice' \
    >"${TMP}/human-send.out"
grep -Fq 'human=Alice' "${TMP}/human-send.out" \
  || fail 'human sender did not report the selected public identity'
if grep -Fq -- '--sec' "${TMP}/human-events.log"; then
  fail 'human sender exposed signer material in process arguments'
fi
assert_eq 2 "$(wc -l <"${TMP}/human-events.log" | tr -d ' ')" \
  'human sender publishes one kind:0 and one kind:9 event'
grep -Fq -- '-k 9' "${TMP}/human-events.log" \
  || fail 'human sender did not publish kind:9'
grep -Fq -- '-h test-channel' "${TMP}/human-events.log" \
  || fail 'human sender omitted the channel tag'
grep -Fq -- '-p target-pubkey' "${TMP}/human-events.log" \
  || fail 'human sender omitted the target pubkey tag'
echo 'ok: selected human publishes a named profile and tagged kind:9 without leaking its signer'
if NAK_EVENT_LOG="${TMP}/human-events.log" \
  PATH="${TMP}/relay-bin:${PATH}" \
  bash "${SKILL}/scripts/send-human-kind9" "${FOREGROUND_WORK}/lab.env" \
    0 test-channel target-pubkey invalid >/dev/null 2>&1; then
  fail 'human sender accepted out-of-range identity number 0'
fi
echo 'ok: human sender rejects out-of-range numeric selectors'
bash -n "${SKILL}"/scripts/* "${ROOT}/containers/mosaico/doctor" \
  "${ROOT}/containers/mosaico/host-auth.bash"
echo 'ok: skill and container helper scripts parse as bash'
tools/bazelw test //:unit_test --test_arg=harness::presets::tests
tools/bazelw test //:unit_test --test_arg=identity::tests::creates_and_reloads_canonical_agent_config
tools/bazelw test //:unit_test --test_arg=config::tests::key_accessors_split_when_both_present
echo 'ok: generated config assumptions match current Rust schemas'
