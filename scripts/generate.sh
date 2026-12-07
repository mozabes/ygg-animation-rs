#!/usr/bin/env bash
# Regenerate crates/ygg-format/src/animation_generated.rs from the schema in the sibling
# ygg-animation repo (the schema is the source of truth; never edit the generated file).
#   scripts/generate.sh          regenerate and record the schema hash
#   scripts/generate.sh --check  fail if the generated file is not from the current schema
set -euo pipefail
cd "$(dirname "$0")/.."
SCHEMA="${YGG_SCHEMA:-../ygg-animation/schema/animation.fbs}"
OUT=crates/ygg-format/src
HASH_FILE=crates/ygg-format/schema.sha256
want=$(sha256sum "$SCHEMA" | cut -d' ' -f1)
if [[ "${1:-}" == "--check" ]]; then
  have=$(cat "$HASH_FILE" 2>/dev/null || true)
  [[ "$want" == "$have" ]] || { echo "generated code is stale: schema hash $want != recorded ${have:-none}. Run scripts/generate.sh" >&2; exit 1; }
  echo "generated code matches the schema ($want)"; exit 0
fi
tmp=$(mktemp -d)
flatc --rust --gen-object-api --gen-all -o "$tmp" "$SCHEMA"
cp "$tmp/animation_generated.rs" "$OUT/animation_generated.rs"
echo "$want" > "$HASH_FILE"
echo "generated from $SCHEMA ($(flatc --version))"
