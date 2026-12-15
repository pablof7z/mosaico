#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE_DIR="${MOSAICO_FORMAL_CACHE:-$HOME/.cache/mosaico-formal}"
JAR="$CACHE_DIR/tla2tools.jar"
TLA_URL="https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar"

if ! command -v java >/dev/null 2>&1; then
  echo "error: java (JDK 11+) is required to run TLC" >&2
  exit 1
fi

if [ ! -f "$JAR" ]; then
  mkdir -p "$CACHE_DIR"
  echo "Downloading pinned tla2tools.jar v1.8.0 to $JAR..."
  curl -fsSL -o "$JAR" "$TLA_URL"
fi

TMP_META="$(mktemp -d)"
trap 'rm -rf "$TMP_META"' EXIT

CFG="$ROOT/MultiDaemonGroupAuthority.cfg"
if [ "${1:-}" = "--broken" ]; then
  CFG="$ROOT/MultiDaemonGroupAuthorityBroken.cfg"
fi

exec java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC \
  -metadir "$TMP_META" \
  -cleanup \
  -noGenerateSpecTE \
  -deadlock \
  -workers auto \
  -config "$CFG" \
  "$ROOT/MultiDaemonGroupAuthority.tla"
