#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target_root=${1:-$repo_root}
cd "$target_root"

ALLOW_RE='correct-allow:[[:space:]]+.+\(expires[[:space:]]+[0-9]{4}-[0-9]{2}-[0-9]{2},[[:space:]]+approved[[:space:]]+@[[:alnum:]_-]+\)'
BARE_KILL_RE='(pkill[[:space:]]+(-[a-zA-Z0-9]+[[:space:]]+)*-x[[:space:]]+["'\'']?mosaico["'\'']?|pkill[[:space:]]+["'\'']?mosaico["'\'']?([[:space:]]|$|;|\||&)|killall[[:space:]]+(-[a-zA-Z0-9]+[[:space:]]+)*["'\'']?mosaico["'\'']?)'

fail=0

scan_paths=()
for p in justfile scripts skills docs src tests .github; do
    [[ -e "$p" ]] && scan_paths+=("$p")
done

if [[ ${#scan_paths[@]} -gt 0 ]]; then
    hits=$(
        grep -R -n -E \
            --exclude='check_daemon_restart_safety.sh' \
            --exclude='reset.sh' \
            "$BARE_KILL_RE" "${scan_paths[@]}" \
            | grep -v -E "$ALLOW_RE" || true
    )
    if [[ -n "$hits" ]]; then
        echo "daemon-restart-safety-check failed: killing by bare binary name reaps detached __pty-supervisor sessions." >&2
        printf '%s\n' "$hits" >&2
        echo "Use \`mosaico daemon restart\` or \`pkill -f 'mosaico daemon'\` instead (see \`AGENTS.md\`)." >&2
        fail=1
    fi
fi

# Any checked-in systemd unit running mosaico must set KillMode=process.
while IFS= read -r unit; do
    [[ -n "$unit" ]] || continue
    if grep -q 'mosaico' "$unit" && ! grep -q -E '^[[:space:]]*KillMode=process([[:space:]]|$)' "$unit"; then
        echo "daemon-restart-safety-check failed: systemd unit $unit runs mosaico without \`KillMode=process\`." >&2
        echo "Set \`KillMode=process\` under [Service] so restarting the daemon does not reap detached __pty-supervisor sessions." >&2
        fail=1
    fi
done < <(find . -maxdepth 4 -type f -name '*.service' 2>/dev/null || true)

if [[ $fail -ne 0 ]]; then
    exit 1
fi

echo "daemon-restart-safety-check: ok"
