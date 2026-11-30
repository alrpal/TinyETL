#!/bin/bash
# Example 35: several files into one DuckDB table
#
#   1. Files with the same columns in different orders: matched by name
#   2. A file without some of the table's columns: those are NULL
#   3. A file with a column the table lacks: an error, unless --union-by-name adds it
#   4. A failed --union-by-name load doesn't add the column

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
DB="$WORK/lake.duckdb#people"

echo "Running Example 35: several files into one table"

fail() {
    echo "❌ $1"
    exit 1
}

printf 'first,last\nAnn,Lee\n' >"$WORK/a.csv"
printf 'last,first\nKim,Bo\n' >"$WORK/b.csv"
printf 'first\nSol\n' >"$WORK/c.csv"
printf 'first,last,city\nAl,Ray,Rome\n' >"$WORK/d.csv"
printf 'first,last,country\nEd,Fox,IT\n' >"$WORK/e.csv"

echo "1. Columns in another order"
for f in a b; do "$TINYETL" "$WORK/$f.csv" "$DB" --all-text --quiet; done
"$TINYETL" "$DB" "$WORK/out.csv" --quiet
grep -q '^Bo,Kim$' "$WORK/out.csv" || fail "b.csv should load as first=Bo, last=Kim"
echo "   Bo Kim, not Kim Bo"

echo "2. A missing column"
"$TINYETL" "$WORK/c.csv" "$DB" --all-text --quiet
"$TINYETL" "$DB" "$WORK/out.csv" --quiet
grep -q '^Sol,$' "$WORK/out.csv" || fail "last should be NULL for Sol"
echo "   last is NULL"

echo "3. A new column"
set +e
"$TINYETL" "$WORK/d.csv" "$DB" --all-text --quiet 2>"$WORK/err.log"
CODE=$?
set -e
[ "$CODE" -ne 0 ] || fail "a new column needs --union-by-name"
grep -q 'has no column city; add --union-by-name' "$WORK/err.log" || fail "the error names city"
"$TINYETL" "$WORK/d.csv" "$DB" --all-text --union-by-name --quiet
"$TINYETL" "$DB" "$WORK/out.csv" --quiet
cat "$WORK/out.csv"
head -1 "$WORK/out.csv" | grep -q '^first,last,city$' || fail "city added"
grep -q '^Al,Ray,Rome$' "$WORK/out.csv" || fail "Al's row"

echo "4. A failed --union-by-name load"
printf 'columns:\n  - name: country\n    type: string\n    pattern: "^[A-Z]{3}$"\n' >"$WORK/schema.yaml"
set +e
"$TINYETL" "$WORK/e.csv" "$DB" --all-text --union-by-name --schema-file "$WORK/schema.yaml" --quiet 2>/dev/null
CODE=$?
set -e
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
"$TINYETL" "$DB" "$WORK/out.csv" --quiet
head -1 "$WORK/out.csv" | grep -q '^first,last,city$' || fail "country should not be added"
echo "   no country column, still 4 rows: $(($(wc -l <"$WORK/out.csv") - 1))"

echo "✅ Example 35 passed"
