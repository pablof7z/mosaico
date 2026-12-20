#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target_root=${1:-$repo_root}
cd "$target_root"

ALLOW_RE='correct-allow:[[:space:]]+.+\(expires[[:space:]]+[0-9]{4}-[0-9]{2}-[0-9]{2},[[:space:]]+approved[[:space:]]+@[[:alnum:]_-]+\)'
CARGO_CMD_RE='(^|[^[:alnum:]_/-])cargo[[:space:]]+(build|test|clippy|fmt|install|check|run|publish)\b'

scan_paths=()
for p in justfile scripts .github/workflows skills/mosaico-dev; do
    [[ -e "$p" ]] && scan_paths+=("$p")
done

if [[ ${#scan_paths[@]} -eq 0 ]]; then
    echo "no-cargo-commands-check: ok"
    exit 0
fi

hits=$(
    grep -R -n -E \
        --exclude='check_no_cargo_commands.sh' \
        "$CARGO_CMD_RE" "${scan_paths[@]}" \
        | grep -v -E "$ALLOW_RE" || true
)

if [[ -n "$hits" ]]; then
    echo "no-cargo-commands-check failed: Cargo build/test/lint/fmt/install commands are forbidden." >&2
    printf '%s\n' "$hits" >&2
    echo "Use \`just <recipe>\` or \`tools/bazelw\` (see \`justfile\` and \`AGENTS.md\`)." >&2
    exit 1
fi

echo "no-cargo-commands-check: ok"
