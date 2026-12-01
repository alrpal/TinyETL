#!/bin/bash
# Example 33: lineage columns
#
#   1. --row-number and --add-column: each row's position in the file and constant columns
#      (a file ID, a load time) land next to the data; a multi-line CSV record counts once
#   2. Two files into one table, each with its own file ID: every row traces back to a file
#      and a line of it
#   3. A Lua filter keeps the source positions (rows are numbered as read)
#   4. The same from a YAML job, with the values from environment variables
#   5. A column name the source already has is a settings error (exit 2)

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 33: lineage columns"

fail() {
    echo "❌ $1"
    exit 1
}

printf 'sku,note\nA-1,plain\nA-2,"two\nlines"\nA-3,last\n' >"$WORK/monday.csv"
printf 'sku,note\nB-1,tuesday\nB-2,again\n' >"$WORK/tuesday.csv"

echo "1. --row-number and --add-column"
"$TINYETL" "$WORK/monday.csv" "$WORK/db.duckdb#orders" --all-text \
    --row-number _row_num --add-column _file_id=monday --add-column _loaded_at=2026-11-30T08:00:00Z \
    --quiet
"$TINYETL" "$WORK/db.duckdb#orders" "$WORK/orders.csv" --quiet
cat "$WORK/orders.csv"
grep -q '^A-3,last,3,monday,2026-11-30T08:00:00Z$' "$WORK/orders.csv" || fail "A-3 is record 3"

echo "2. A second file into the same table"
"$TINYETL" "$WORK/tuesday.csv" "$WORK/db.duckdb#orders" --all-text \
    --row-number _row_num --add-column _file_id=tuesday --add-column _loaded_at=2026-11-30T09:00:00Z \
    --quiet
"$TINYETL" "$WORK/db.duckdb#orders" "$WORK/orders.csv" --quiet
[ "$(grep -c ',tuesday,' "$WORK/orders.csv")" -eq 2 ] || fail "2 rows from tuesday"
grep -q '^B-2,again,2,tuesday,' "$WORK/orders.csv" || fail "B-2 is record 2 of tuesday"
echo "   5 rows; each knows its file and position"

echo "3. A Lua filter keeps the source positions"
printf 'function transform(row)\n  if row.sku == "A-2" then return nil end\n  return row\nend\n' >"$WORK/drop.lua"
"$TINYETL" "$WORK/monday.csv" "$WORK/filtered.json" --row-number _row_num \
    --transform-file "$WORK/drop.lua" --quiet
grep -q '"_row_num": 3' "$WORK/filtered.json" || fail "A-3 keeps number 3"
grep -q '"_row_num": 2' "$WORK/filtered.json" && fail "row 2 was dropped"
echo "   rows 1 and 3"

echo "4. From a YAML job"
cat >"$WORK/job.yaml" <<YAML
source: $WORK/tuesday.csv
target: $WORK/job.csv
all_text: true
quiet: true
row_number: _row_num
add_columns:
  _file_id: \${FILE_ID}
  _loaded_at: \${LOADED_AT}
YAML
FILE_ID=f-0042 LOADED_AT=2026-11-30T10:00:00Z "$TINYETL" run "$WORK/job.yaml"
cat "$WORK/job.csv"
grep -q '^B-1,tuesday,1,f-0042,2026-11-30T10:00:00Z$' "$WORK/job.csv" || fail "job columns"

echo "5. A clashing name"
set +e
"$TINYETL" "$WORK/monday.csv" "$WORK/x.csv" --add-column sku=1 --quiet 2>/dev/null
CODE=$?
set -e
[ "$CODE" -eq 2 ] || fail "exit code $CODE, expected 2"
echo "   exit 2"

echo "✅ Example 33 passed"
