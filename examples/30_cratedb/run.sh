#!/bin/bash
# Example 30: CrateDB as a target and a source
#
# CrateDB speaks the PostgreSQL protocol, so TinyETL reaches it with postgresql:// URLs.
# Needs the tinyetl-cratedb container (test_env: PostgreSQL protocol on 5433, HTTP on 4200);
# skipped when it isn't running. Values are checked through CrateDB's own HTTP endpoint,
# not through TinyETL.
#
#   1. CSV -> CrateDB: types, leading-zero codes, decimals, dates; rows visible right away
#   2. Re-runs: a plain re-run appends, --truncate replaces
#   3. CrateDB -> CSV and JSON: every row, columns in table order
#   4. Nested JSON -> CrateDB OBJECT and ARRAY columns -> JSON; appends into a table made in
#      CrateDB; a CrateDB-to-CrateDB copy keeps the types
#   5. A table CrateDB created with its own types (OBJECT, ARRAY, IP, GEO_POINT, ...) -> JSON
#   6. --source-query: an aggregate run on CrateDB
#   7. A column that mixes 84, 29.85 and blanks, over several insert statements (#24)

set -e
cd "$(dirname "$0")"

TINYETL=../../target/release/tinyetl
CRATE_URL="postgresql://crate:@localhost:5433/doc"
CRATE_HTTP="http://localhost:4200/_sql"

echo "Running Example 30: CrateDB as a target and a source"

if ! docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "tinyetl-cratedb"; then
    echo "⚠️  SKIPPED: the tinyetl-cratedb container is not running."
    echo "Start it with: cd ../../test_env && docker compose up -d cratedb"
    exit 0
fi

echo "Waiting for CrateDB to accept connections..."
for _ in $(seq 1 60); do
    curl -sf http://localhost:4200/ >/dev/null 2>&1 && break
    sleep 1
done

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# Run SQL on CrateDB's HTTP endpoint; prints the result rows as JSON
crate_sql() {
    python3 -I -c 'import json, sys, urllib.request
req = urllib.request.Request(sys.argv[1], json.dumps({"stmt": sys.argv[2]}).encode(),
                             {"Content-Type": "application/json"})
try:
    body = json.load(urllib.request.urlopen(req))
except urllib.error.HTTPError as e:
    body = json.load(e)
if "error" in body:
    sys.exit("CrateDB: " + body["error"]["message"])
print(json.dumps(body["rows"]))' "$CRATE_HTTP" "$1"
}

fail() { echo "❌ FAIL: $1"; exit 1; }

for table in products nested_docs nested_copy made_in_crate native_types mixed_numbers; do
    crate_sql "DROP TABLE IF EXISTS doc.$table" >/dev/null
done

# 1. Load the CSV. No REFRESH TABLE before the checks: TinyETL refreshes at the end of a load,
#    so the rows are visible to the next query (CrateDB otherwise shows them about a second later)
echo ""
echo "Step 1: Loading products.csv into CrateDB..."
$TINYETL products.csv "$CRATE_URL#products"

TYPES=$(crate_sql "SELECT column_name, data_type FROM information_schema.columns
    WHERE table_schema = 'doc' AND table_name = 'products' ORDER BY ordinal_position")
EXPECTED_TYPES='[["product_id", "bigint"], ["sku", "text"], ["name", "text"], ["price", "numeric"], ["in_stock", "boolean"], ["added_on", "timestamp with time zone"], ["updated_at", "timestamp with time zone"], ["weight_kg", "numeric"]]'
[ "$TYPES" = "$EXPECTED_TYPES" ] || fail "column types: $TYPES"
echo "✅ PASS: column types (sku stays text, prices are numeric, dates are timestamps)"

STORED=$(crate_sql "SELECT sku, name, price::text, in_stock, added_on, updated_at
    FROM doc.products ORDER BY product_id")
python3 -I -c 'import json, sys
from datetime import datetime, timezone
ms = lambda s: int(datetime.fromisoformat(s).replace(tzinfo=timezone.utc).timestamp() * 1000)
expected = [
    ["00451", "Espresso cup", "4.5000000000", True, ms("2024-01-15"), ms("2024-01-15 10:30:00")],
    ["00452", "Mug, large", "12.0000000000", True, ms("2024-02-29"), ms("2024-03-01 08:00:00")],
    ["10077", "Café au lait bowl", "1299.9900000000", False, ms("2024-03-10"), ms("2024-03-10 23:59:59")],
    ["20001", "Teapot \"classic\"", "-3.2500000000", False, None, ms("2024-04-01 00:00:00")],
    ["00007", "Sugar tongs", "0.1000000000", None, ms("2024-05-05"), None],
]
got = json.loads(sys.argv[1])
for g, e in zip(got, expected):
    if g != e:
        sys.exit(f"stored row {g}\n   expected {e}")
if len(got) != len(expected):
    sys.exit(f"{len(got)} rows stored, expected {len(expected)}")' "$STORED" || fail "stored values differ"
echo "✅ PASS: stored values match products.csv (00451 keeps its zeros, 1,299.99 is 1299.99)"

# 2. TinyETL appends to an existing table; --truncate empties it first (after a refresh, since
#    CrateDB's DELETE only sees refreshed rows)
echo ""
echo "Step 2: Re-running the load..."
$TINYETL products.csv "$CRATE_URL#products"
COUNT=$(crate_sql "SELECT count(*) FROM doc.products")
[ "$COUNT" = "[[10]]" ] || fail "a re-run should append: $COUNT rows"
echo "✅ PASS: a plain re-run appends (10 rows)"
$TINYETL products.csv "$CRATE_URL#products" --truncate
COUNT=$(crate_sql "SELECT count(*) FROM doc.products")
[ "$COUNT" = "[[5]]" ] || fail "--truncate should replace the rows: $COUNT rows"
echo "✅ PASS: --truncate replaces them (5 rows)"

# 3. Read the table back out
echo ""
echo "Step 3: Exporting the products table to CSV and JSON..."
$TINYETL "$CRATE_URL#products" "$WORK/products.csv"
[ "$(head -1 "$WORK/products.csv")" = "$(head -1 products.csv)" ] \
    || fail "exported columns: $(head -1 "$WORK/products.csv")"
[ "$(tail -n +2 "$WORK/products.csv" | grep -c .)" = "5" ] || fail "exported rows"
echo "✅ PASS: 5 rows exported to CSV, columns in table order"

$TINYETL "$CRATE_URL#products" "$WORK/products.json"
python3 -I -c 'import json, sys
from decimal import Decimal
rows = {r["product_id"]: r for r in json.load(open(sys.argv[1]))}
checks = [
    (rows[1]["sku"] == "00451", "sku 00451"),
    (Decimal(str(rows[3]["price"])) == Decimal("1299.99"), "price 1299.99"),
    (rows[4]["in_stock"] is False and rows[5]["in_stock"] is None, "in_stock false / null"),
    (rows[1]["updated_at"].startswith("2024-01-15T10:30:00"), "updated_at"),
    (rows[4]["added_on"] is None, "blank added_on is null"),
    (rows[4]["name"] == "Teapot \"classic\"", "quoted name"),
]
bad = [name for ok, name in checks if not ok]
if bad:
    sys.exit("wrong: " + ", ".join(bad))' "$WORK/products.json" || fail "exported JSON values"
echo "✅ PASS: JSON export keeps codes, decimals, booleans, timestamps and NULLs"

# 4. Nested JSON: each JSON column becomes the CrateDB type its values fit (OBJECT, ARRAY of
#    one element type), and TEXT holding the JSON when none does
echo ""
echo "Step 4: Nested JSON into CrateDB OBJECT and ARRAY columns, and back..."
cat > "$WORK/docs.json" <<'EOF'
[
  {"id": 1, "meta": {"k": 1, "nested": {"ok": true}}, "tags": ["a", "b"], "sizes": [1, 2],
   "weights": [0.5, 2], "flags": [true], "parts": [{"n": "x"}], "grid": [[1, 2], [3]],
   "mixed": [1, "a"]},
  {"id": 2, "meta": {"k": "text now"}, "tags": [], "sizes": [null, 3], "weights": null,
   "flags": [], "parts": [], "grid": [], "mixed": {"a": 1}},
  {"id": 3, "meta": null, "tags": null, "sizes": null, "weights": null, "flags": null,
   "parts": null, "grid": null, "mixed": null}
]
EOF
$TINYETL "$WORK/docs.json" "$CRATE_URL#nested_docs"
TYPES=$(crate_sql "SELECT column_name, data_type FROM information_schema.columns
    WHERE table_schema = 'doc' AND table_name = 'nested_docs' AND column_name NOT LIKE '%[%'
    ORDER BY ordinal_position")
EXPECTED_TYPES='[["id", "bigint"], ["meta", "object"], ["tags", "text_array"], ["sizes", "bigint_array"], ["weights", "double precision_array"], ["flags", "boolean_array"], ["parts", "object_array"], ["grid", "bigint_array_array"], ["mixed", "text"]]'
[ "$TYPES" = "$EXPECTED_TYPES" ] || fail "column types: $TYPES"
echo "✅ PASS: OBJECT, ARRAY(TEXT/BIGINT/DOUBLE/BOOLEAN/OBJECT), ARRAY(ARRAY(BIGINT)); mixed values are TEXT"

# The objects' keys are queryable, even with a number in one row and text in another
STORED=$(crate_sql "SELECT meta['k'], tags, sizes, grid, parts[1]['n'], mixed
    FROM doc.nested_docs ORDER BY id")
[ "$STORED" = '[[1, ["a", "b"], [1, 2], [[1, 2], [3]], "x", "[1,\"a\"]"], ["text now", [], [null, 3], [], null, "{\"a\":1}"], [null, null, null, null, null, null]]' ] \
    || fail "stored values: $STORED"
echo "✅ PASS: stored as CrateDB values (meta['k'], parts[1]['n'] are queryable)"

$TINYETL "$CRATE_URL#nested_docs" "$WORK/docs_back.json"
python3 -I -c 'import json, sys
got = sorted(json.load(open(sys.argv[1])), key=lambda r: r["id"])
want = sorted(json.load(open(sys.argv[2])), key=lambda r: r["id"])
want[0]["mixed"] = "[1,\"a\"]"     # TEXT columns read back as their text
want[1]["mixed"] = "{\"a\":1}"
want[0]["weights"] = [0.5, 2.0]
for g, w in zip(got, want):
    if g != w:
        sys.exit(f"read back {g}\n  expected {w}")' "$WORK/docs_back.json" "$WORK/docs.json" \
    || fail "JSON read back"
echo "✅ PASS: the objects and arrays read back unchanged"

# A table made in CrateDB with OBJECT and ARRAY columns: TinyETL appends into its types
crate_sql "CREATE TABLE doc.made_in_crate (id BIGINT, meta OBJECT(DYNAMIC), tags ARRAY(TEXT),
    grid ARRAY(ARRAY(INTEGER)))" >/dev/null
python3 -I -c 'import json, sys
print(json.dumps([{k: r[k] for k in ("id", "meta", "tags", "grid")}
                  for r in json.load(open(sys.argv[1]))][:1]))' "$WORK/docs.json" > "$WORK/made.json"
$TINYETL "$WORK/made.json" "$CRATE_URL#made_in_crate"
STORED=$(crate_sql "SELECT meta['nested']['ok'], tags, grid FROM doc.made_in_crate")
[ "$STORED" = '[[true, ["a", "b"], [[1, 2], [3]]]]' ] || fail "appended values: $STORED"
echo "✅ PASS: appends into a table CrateDB created with OBJECT and ARRAY columns"

# CrateDB to CrateDB keeps the types
$TINYETL "$CRATE_URL#nested_docs" "$CRATE_URL#nested_copy"
COPY_TYPES=$(crate_sql "SELECT column_name, data_type FROM information_schema.columns
    WHERE table_schema = 'doc' AND table_name = 'nested_copy' AND column_name NOT LIKE '%[%'
    ORDER BY ordinal_position")
[ "$COPY_TYPES" = "$EXPECTED_TYPES" ] || fail "copied column types: $COPY_TYPES"
echo "✅ PASS: a CrateDB-to-CrateDB copy keeps OBJECT and ARRAY types"

# 5. A table TinyETL didn't create, with CrateDB's own types
echo ""
echo "Step 5: Exporting a table with CrateDB's own types..."
crate_sql "CREATE TABLE doc.native_types (id INTEGER, small SMALLINT, ratio REAL, score DOUBLE,
    addr IP, attrs OBJECT(DYNAMIC), nums ARRAY(INTEGER), place GEO_POINT,
    seen TIMESTAMP WITHOUT TIME ZONE, flags BIT(4), code CHARACTER(3))" >/dev/null
crate_sql "INSERT INTO doc.native_types VALUES
    (1, 7, 1.5, 0.1, '10.0.0.1', {a = 1, b = 'x'}, [1, 2, 3], [9.74, 47.4],
     '2024-01-15T10:30:00', B'1010', 'ab'),
    (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)" >/dev/null
crate_sql "REFRESH TABLE doc.native_types" >/dev/null
$TINYETL "$CRATE_URL#native_types" "$WORK/native.json"
python3 -I -c 'import json, sys
rows = {r["id"]: r for r in json.load(open(sys.argv[1]))}
one = rows[1]
expected = {"small": 7, "ratio": 1.5, "score": 0.1, "addr": "10.0.0.1",
            "attrs": {"a": 1, "b": "x"}, "nums": [1, 2, 3], "flags": "1010", "code": "ab "}
bad = {k: one[k] for k, v in expected.items() if one[k] != v}
if bad:
    sys.exit(f"wrong values: {bad}")
place, seen = one["place"], one["seen"]
x, y = map(float, place.strip("()").split(","))
if abs(x - 9.74) > 1e-6 or abs(y - 47.4) > 1e-6:
    sys.exit(f"place: {place}")
if not seen.startswith("2024-01-15T10:30:00"):
    sys.exit(f"seen: {seen}")
nulls = [k for k, v in rows[2].items() if k != "id" and v is not None]
if nulls:
    sys.exit(f"row 2 should be NULL in {nulls}")' "$WORK/native.json" || fail "native types"
echo "✅ PASS: OBJECT and ARRAY as JSON, IP, GEO_POINT, timestamps, BIT and CHAR as text; NULLs kept"

# 6. A query run on CrateDB as the source
echo ""
echo "Step 6: --source-query..."
$TINYETL "$CRATE_URL" "$WORK/summary.csv" --source-query \
    "SELECT in_stock, count(*) AS products, sum(price) AS total
     FROM doc.products WHERE in_stock IS NOT NULL GROUP BY in_stock ORDER BY in_stock"
python3 -I -c 'import csv, sys
from decimal import Decimal
rows = list(csv.DictReader(open(sys.argv[1])))
got = [(r["in_stock"], r["products"], Decimal(r["total"])) for r in rows]
expected = [("false", "2", Decimal("1296.74")), ("true", "2", Decimal("16.5"))]
if got != expected:
    sys.exit(f"{got} != {expected}")' "$WORK/summary.csv" || fail "source query result"
echo "✅ PASS: the aggregate came back exact"

# 7. Mixed whole and fractional numbers with blanks, over several insert statements
echo ""
echo "Step 7: A column that mixes 84, 29.85 and blanks..."
awk 'BEGIN {
    print "id,charge";
    for (i = 1; i <= 2500; i++) {
        if (i % 97 == 0) charge = " ";
        else if (i % 3 == 0) charge = i % 100;
        else charge = sprintf("%d.%02d", i % 100, i % 89);
        printf "%d,%s\n", i, charge
    }
}' > "$WORK/mixed.csv"
$TINYETL "$WORK/mixed.csv" "$CRATE_URL#mixed_numbers"
EXPECTED=$(python3 -I -c 'import csv, sys
from decimal import Decimal
rows = list(csv.DictReader(open(sys.argv[1])))
vals = [Decimal(r["charge"]) for r in rows if r["charge"].strip()]
print(f"{len(rows)}|{len(vals)}|{sum(vals)}")' "$WORK/mixed.csv")
STORED=$(crate_sql "SELECT count(*), count(charge), sum(charge)::text FROM doc.mixed_numbers" \
    | python3 -I -c 'import json, sys
from decimal import Decimal
n, c, s = json.load(sys.stdin)[0]
print(f"{n}|{c}|{Decimal(s).normalize():f}")')
[ "$STORED" = "$(python3 -I -c 'import sys
from decimal import Decimal
n, c, s = sys.argv[1].split("|")
print(f"{n}|{c}|{Decimal(s).normalize():f}")' "$EXPECTED")" ] \
    || fail "rows|non-blank|sum: expected $EXPECTED, got $STORED"
echo "✅ PASS: rows|non-blank|sum = $STORED (blanks are NULL)"

echo ""
echo "✅ Example 30 completed successfully"
