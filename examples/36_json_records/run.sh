#!/bin/bash
# Example 36: whole JSON records in one column
#
#   1. Default mode: a key that first appears late is reported with a warning, not loaded
#   2. --source-option mode=record: every record whole in one JSON column, with lineage;
#      the late key is there, and so are non-object records
#   3. Query the record's fields in DuckDB with --source-query

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 36: whole JSON records"

fail() {
    echo "❌ $1"
    exit 1
}

for i in $(seq 1 1200); do
    if [ "$i" -eq 1100 ]; then
        echo "{\"id\":$i,\"status\":\"ok\",\"coupon\":{\"code\":\"SAVE10\",\"pct\":10}}"
    else
        echo "{\"id\":$i,\"status\":\"ok\"}"
    fi
done >"$WORK/api.jsonl"

echo "1. Default mode"
"$TINYETL" "$WORK/api.jsonl" "$WORK/db.duckdb#flat" 2>&1 | grep "coupon" ||
    fail "a warning should name the late key"

echo "2. mode=record"
"$TINYETL" "$WORK/api.jsonl" "$WORK/db.duckdb#raw" --source-option mode=record \
    --row-number _line --add-column _file=api.jsonl --summary json >"$WORK/out.json" 2>/dev/null
cat "$WORK/out.json"
grep -q '"rows_written":1200' "$WORK/out.json" || fail "1200 records"
grep -q '{"name":"record","type":"json","nullable":true}' "$WORK/out.json" || fail "one JSON column"

echo "3. Query a field of the records"
"$TINYETL" "$WORK/db.duckdb" "$WORK/coupons.csv" --quiet \
    --source-query "SELECT _line, record->>'\$.coupon.code' AS code FROM raw WHERE record->>'\$.coupon.code' IS NOT NULL"
cat "$WORK/coupons.csv"
grep -q '^1100,SAVE10$' "$WORK/coupons.csv" || fail "the coupon of record 1100"

echo "✅ Example 36 passed"
