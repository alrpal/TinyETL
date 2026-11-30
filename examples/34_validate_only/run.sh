#!/bin/bash
# Example 34: check a file before loading it
#
#   1. --validate-only: read the whole file, load nothing; the summary has the row count and
#      columns, with no target needed
#   2. --require-columns: a missing column fails (exit 3) and the error names it
#   3. --min-rows 1: an empty file (a header alone) fails
#   4. --expect-rows on a real load: a wrong count loads nothing
#   5. A YAML job with validate_only and no target

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 34: check a file before loading it"

fail() {
    echo "❌ $1"
    exit 1
}

run() {
    set +e
    "$TINYETL" "$@" >"$WORK/out.json" 2>/dev/null
    CODE=$?
    set -e
}

printf 'id,Email,amount\n1,a@example.com,10\n2,b@example.com,20\n3,c@example.com,30\n' >"$WORK/orders.csv"
printf 'id,Email,amount\n' >"$WORK/empty.csv"

echo "1. --validate-only"
run "$WORK/orders.csv" --validate-only --require-columns id,Email --min-rows 1 --summary json
cat "$WORK/out.json"
[ "$CODE" -eq 0 ] || fail "exit code $CODE, expected 0"
grep -q '"rows_read":3' "$WORK/out.json" || fail "3 rows read"
grep -q '"validate_only":true' "$WORK/out.json" || fail "validate_only in the summary"
[ -z "$(ls "$WORK"/*.duckdb "$WORK"/*.db 2>/dev/null)" ] || fail "nothing should be written"

echo "2. A missing column"
run "$WORK/orders.csv" --validate-only --require-columns id,email,phone --summary json
cat "$WORK/out.json"
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
grep -q "'email' (the source has 'Email'), 'phone'" "$WORK/out.json" || fail "the missing columns"

echo "3. An empty file"
run "$WORK/empty.csv" --validate-only --min-rows 1 --summary json
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
grep -q 'has 0 rows; expected at least 1' "$WORK/out.json" || fail "0 rows"
echo "   exit 3: the source has 0 rows"

echo "4. --expect-rows on a load"
run "$WORK/orders.csv" "$WORK/db.duckdb#orders" --expect-rows 4 --summary json
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
run "$WORK/db.duckdb#orders" "$WORK/back.csv"
[ "$CODE" -ne 0 ] || fail "the table should not exist"
run "$WORK/orders.csv" "$WORK/db.duckdb#orders" --expect-rows 3 --summary json
[ "$CODE" -eq 0 ] || fail "the right count loads"
grep -q '"rows_written":3' "$WORK/out.json" || fail "3 rows written"
echo "   4 expected: nothing loaded; 3 expected: 3 rows loaded"

echo "5. A YAML job without a target"
printf 'source: %s\nvalidate_only: true\nrequire_columns: [id, amount]\nmin_rows: 1\nsummary: json\n' \
    "$WORK/orders.csv" >"$WORK/check.yaml"
run run "$WORK/check.yaml"
[ "$CODE" -eq 0 ] || fail "exit code $CODE, expected 0"
grep -q '"status":"ok"' "$WORK/out.json" || fail "status ok"
echo "   ok"

echo "✅ Example 34 passed"
