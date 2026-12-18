#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target_root=${1:-$repo_root}
cd "$target_root"

# Inline exception marker required by /correct:
#   correct-allow: <reason> (expires YYYY-MM-DD, approved @<human>)
ALLOW_RE='correct-allow:[[:space:]]+.+\(expires[[:space:]]+[0-9]{4}-[0-9]{2}-[0-9]{2},[[:space:]]+approved[[:space:]]+@[[:alnum:]_-]+\)'

fail=0

# 1. Forbid temporal planning files and committed code reviews at root, docs/, or Plans/.
forbidden_files=()
while IFS= read -r path; do
    [[ -n "$path" ]] && forbidden_files+=("$path")
done < <(
    {
        for dir in . docs; do
            [[ -d "$dir" ]] || continue
            find "$dir" -maxdepth 1 -type f \( \
                -iname 'PLAN*.md' -o \
                -iname 'TODO*.md' -o \
                -iname 'ROADMAP*.md' -o \
                -iname 'NEXT.md' -o \
                -iname 'STATUS.md' -o \
                -iname 'NOTES.md' -o \
                -iname '*review*.md' -o \
                -name 'M[0-9]*.md' \
            \)
        done
        if [[ -d Plans ]]; then
            find Plans -type f ! -name '.gitkeep'
        fi
    } | sed 's|^\./||' | sort -u
)

if [[ ${#forbidden_files[@]} -gt 0 ]]; then
    echo "planning-hygiene-check failed: temporal planning files or committed reviews are forbidden." >&2
    printf '  %s\n' "${forbidden_files[@]}" >&2
    echo "Use GitHub Issues (\`gh issue create\`) for tactical tracking and update the owning durable doc under \`docs/\` instead." >&2
    fail=1
fi

# 2. Forbid inline `// TODO:` comments in production Rust sources under src/.
if [[ -d src ]]; then
    todo_hits=$(
        grep -R -n -E --include='*.rs' '//[[:space:]]*TODO([[:space:]:]|$)' src \
            | grep -v -E "$ALLOW_RE" || true
    )
    if [[ -n "$todo_hits" ]]; then
        echo "planning-hygiene-check failed: inline \`// TODO:\` comments are not a backlog." >&2
        printf '%s\n' "$todo_hits" >&2
        echo "File a GitHub issue (\`gh issue create\`) for pending work or document known limitations in the owning doc under \`docs/\`." >&2
        fail=1
    fi
fi

if [[ $fail -ne 0 ]]; then
    exit 1
fi

echo "planning-hygiene-check: ok"
