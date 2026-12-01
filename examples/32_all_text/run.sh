#!/bin/bash
# Example 32: --all-text, every column as text, as written
#
#   1. CSV -> DuckDB with --all-text: every column is text; leading zeros, + signs, thousands
#      separators, date layouts and surrounding spaces survive; empty fields are NULL
#   2. The same file without --all-text, for comparison: types are detected
#   3. JSON -> CSV with --all-text: numbers, booleans and nested values become their text
#   4. A schema file still types the columns it lists; the rest stay text

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 32: --all-text"

fail() {
    echo "❌ $1"
    exit 1
}

printf 'id,zip,phone,amount,day,flag,note\n001,01826,+44 20 7946,"1,299.50",01/02/2024,TRUE,  padded  \n002,,+1 555,7,2024-03-04,false,\n' \
    >"$WORK/raw.csv"

echo "1. CSV -> DuckDB with --all-text"
"$TINYETL" "$WORK/raw.csv" "$WORK/db.duckdb#raw" --all-text --summary json >"$WORK/out.json" 2>/dev/null
grep -q '"type":"integer"\|"type":"decimal"\|"type":"date"\|"type":"boolean"' "$WORK/out.json" &&
    fail "every column should be text: $(cat "$WORK/out.json")"
"$TINYETL" "$WORK/db.duckdb#raw" "$WORK/back.csv" --quiet
diff "$WORK/raw.csv" "$WORK/back.csv" >/dev/null || {
    diff "$WORK/raw.csv" "$WORK/back.csv"
    fail "the text should come back exactly as written"
}
"$TINYETL" "$WORK/db.duckdb#raw" "$WORK/back.json" --quiet
grep -q '"zip": null' "$WORK/back.json" || fail "an empty field should be NULL"
grep -q '"note": "  padded  "' "$WORK/back.json" || fail "spaces should be kept"
echo "   all text; the file reads back byte for byte; empty fields are NULL"

echo "2. Without --all-text"
"$TINYETL" "$WORK/raw.csv" "$WORK/db.duckdb#typed" --summary json >"$WORK/out.json" 2>/dev/null
grep -q '"name":"amount","type":"decimal"' "$WORK/out.json" || fail "amount should be decimal"
grep -q '"name":"day","type":"date"' "$WORK/out.json" || fail "day should be a date"
echo "   amount is decimal, day is a date"

echo "3. JSON -> CSV with --all-text"
printf '[{"id":"007","n":42,"ok":true,"doc":{"k":[1,2]},"none":null}]' >"$WORK/raw.json"
"$TINYETL" "$WORK/raw.json" "$WORK/json.csv" --all-text --quiet
cat "$WORK/json.csv"
grep -q '^007,42,true,"{""k"":\[1,2\]}",$' "$WORK/json.csv" || fail "JSON values as text"

echo "4. A schema file with --all-text"
printf 'columns:\n  - name: amount\n    type: decimal\n' >"$WORK/schema.yaml"
"$TINYETL" "$WORK/raw.csv" "$WORK/db.duckdb#mixed" --all-text --schema-file "$WORK/schema.yaml" \
    --summary json >"$WORK/out.json" 2>/dev/null
grep -q '"name":"amount","type":"decimal"' "$WORK/out.json" || fail "amount should be decimal"
grep -q '"name":"day","type":"string"' "$WORK/out.json" || fail "day should stay text"
echo "   amount is decimal, the rest is text"

echo "✅ Example 32 passed"
