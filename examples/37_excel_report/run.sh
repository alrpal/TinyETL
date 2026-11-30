#!/bin/bash
# Example 37: a report-style Excel sheet
#
# report.xlsx has a sheet Q4 with a title (merged A1:D1), a blank row, the header in row 3,
# and a blank row inside the table; its revenue cells show as $1,299.50. A sheet Totals holds
# formulas.
#
#   1. Without options, the title row is taken as the header
#   2. --source-option header_row=3: the table starts at row 3; the blank row doesn't end it
#   3. With --all-text, every column is text: codes keep their leading zeros, and numbers
#      are their values (1299.5), not the cells' display format
#   4. --source-option mode=grid: one row per non-empty cell of every sheet, with its sheet,
#      row and column numbers, its value as text and its type; formulas give their values

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 37: a report-style Excel sheet"

fail() {
    echo "❌ $1"
    exit 1
}

echo "1. No options"
"$TINYETL" "report.xlsx#Q4" "$WORK/as_is.csv" --quiet
head -1 "$WORK/as_is.csv"
grep -q '^Q4 sales report,' "$WORK/as_is.csv" || fail "the title is the first row"

echo "2. header_row=3"
"$TINYETL" "report.xlsx#Q4" "$WORK/db.duckdb#q4" --source-option header_row=3 \
    --all-text --summary json >"$WORK/out.json" 2>/dev/null
cat "$WORK/out.json"
grep -q '"rows_written":3' "$WORK/out.json" || fail "three rows, across the blank row"
grep -q '{"name":"code","type":"string","nullable":true}' "$WORK/out.json" || fail "code is text"

echo "3. The loaded text"
"$TINYETL" "$WORK/db.duckdb#q4" "$WORK/q4.csv" --quiet
cat "$WORK/q4.csv"
grep -q '^North,01826,12,1299.5$' "$WORK/q4.csv" || fail "North's row as text"
grep -q '^West,07700,8,812.25$' "$WORK/q4.csv" || fail "West, below the blank row"

echo "4. mode=grid"
"$TINYETL" report.xlsx "$WORK/db.duckdb#cells" --source-option mode=grid --quiet
"$TINYETL" "$WORK/db.duckdb" "$WORK/cells.csv" --quiet \
    --source-query "SELECT * FROM cells WHERE row_num = 1 OR sheet = 'Totals' ORDER BY sheet DESC, row_num, col_num"
cat "$WORK/cells.csv"
grep -q '^Q4,1,1,Q4 sales report,string$' "$WORK/cells.csv" || fail "the merged title, once"
[ "$(grep -c '^Q4,1,' "$WORK/cells.csv")" -eq 1 ] || fail "nothing else in row 1"
grep -q '^Totals,2,2,2156.75,number$' "$WORK/cells.csv" || fail "a formula's value"
grep -q '^Totals,3,2,true,boolean$' "$WORK/cells.csv" || fail "a boolean"

echo "✅ Example 37 passed"
