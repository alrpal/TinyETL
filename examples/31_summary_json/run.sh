#!/bin/bash
# Example 31: a load result scripts can read, exit codes, and failed loads that leave nothing
#
#   1. --summary json: one JSON object on stdout (row counts, columns, table); logs on stderr
#   2. A missing source file: exit 3 and an error object naming the stage
#   3. A typo in a job file: exit 2 (settings), still as JSON because the job asked for it
#   4. A row fails the schema file halfway through: exit 3, and the new DuckDB table is gone
#   5. The same failure with --truncate on an existing table: its rows are untouched
#   6. --quiet: nothing on stdout or stderr for a successful run

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "Running Example 31: summary JSON, exit codes, failed loads"

fail() {
    echo "❌ $1"
    exit 1
}

# Run tinyetl, keeping stdout, stderr and the exit code
run() {
    set +e
    "$TINYETL" "$@" >"$WORK/out.json" 2>"$WORK/err.log"
    CODE=$?
    set -e
}

printf 'id,code,name\n1,01826,Ann\n2,00042,Bob\n3,12345,Cy\n' >"$WORK/people.csv"
{
    echo "id,code"
    for i in $(seq 1 1000); do
        if [ "$i" -eq 500 ]; then echo "$i,BAD"; else printf '%d,C%04d\n' "$i" "$i"; fi
    done
} >"$WORK/codes.csv"
printf 'columns:\n  - name: code\n    type: string\n    pattern: "^C[0-9]{4}$"\n' >"$WORK/codes_schema.yaml"

echo "1. --summary json"
run "$WORK/people.csv" "$WORK/db.duckdb#people" --summary json
[ "$CODE" -eq 0 ] || fail "exit code $CODE, expected 0"
[ "$(wc -l <"$WORK/out.json")" -eq 1 ] || fail "stdout should be one line of JSON"
cat "$WORK/out.json"
grep -q '"status":"ok"' "$WORK/out.json" || fail "status ok"
grep -q '"rows_written":3' "$WORK/out.json" || fail "rows_written 3"
grep -q '"table":"people"' "$WORK/out.json" || fail "table people"
grep -q '{"name":"code","type":"string","nullable":true}' "$WORK/out.json" || fail "code column"
grep -q "Connecting to source" "$WORK/err.log" || fail "logs belong on stderr"

echo "2. A missing source file"
run "$WORK/missing.csv" "$WORK/db.duckdb#people" --summary json
cat "$WORK/out.json"
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
grep -q '"status":"error"' "$WORK/out.json" || fail "status error"
grep -q '"stage":"source_connect"' "$WORK/out.json" || fail "stage source_connect"

echo "3. A typo in a job file"
printf 'source: %s\ntarget: %s\nsummary: json\nbatchsize: 10\n' \
    "$WORK/people.csv" "$WORK/db.duckdb#people" >"$WORK/job.yaml"
run run "$WORK/job.yaml"
[ "$CODE" -eq 2 ] || fail "exit code $CODE, expected 2"
grep -q '"stage":"config"' "$WORK/out.json" || fail "stage config"
grep -q 'batchsize' "$WORK/out.json" || fail "the error names the bad key"
echo "   exit 2, stage config"

echo "4. A failed load into a new table"
run "$WORK/codes.csv" "$WORK/db.duckdb#codes" --schema-file "$WORK/codes_schema.yaml" \
    --batch-size 100 --summary json
cat "$WORK/out.json"
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
grep -q '"stage":"validate"' "$WORK/out.json" || fail "stage validate"
run "$WORK/db.duckdb#codes" "$WORK/codes_back.csv" --summary json
[ "$CODE" -ne 0 ] || fail "table codes should not exist after the failed load"
echo "   table codes does not exist"

echo "5. A failed --truncate load into an existing table"
head -11 "$WORK/codes.csv" >"$WORK/first10.csv"
run "$WORK/first10.csv" "$WORK/db.duckdb#codes" --quiet
[ "$CODE" -eq 0 ] || fail "loading 10 rows"
run "$WORK/codes.csv" "$WORK/db.duckdb#codes" --schema-file "$WORK/codes_schema.yaml" \
    --batch-size 100 --truncate --quiet
[ "$CODE" -eq 3 ] || fail "exit code $CODE, expected 3"
run "$WORK/db.duckdb#codes" "$WORK/codes_back.csv" --summary json
grep -q '"rows_read":10' "$WORK/out.json" || fail "the table should still have its 10 rows"
echo "   table codes still has its 10 rows"

echo "6. --quiet"
run "$WORK/people.csv" "$WORK/people_copy.csv" --quiet
[ "$CODE" -eq 0 ] || fail "exit code $CODE, expected 0"
[ ! -s "$WORK/out.json" ] && [ ! -s "$WORK/err.log" ] || fail "--quiet should print nothing"
echo "   no output"

echo "✅ Example 31 passed"
