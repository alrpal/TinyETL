# Example 30: CrateDB as a target and a source

CrateDB speaks the PostgreSQL protocol, so TinyETL reaches it with `postgresql://` URLs:

```bash
tinyetl products.csv "postgresql://crate:@localhost:5433/doc#products"
tinyetl "postgresql://crate:@localhost:5433/doc#products" products.json
```

Start the container first (PostgreSQL protocol on 5433, HTTP and the admin UI on 4200):

```bash
cd ../../test_env && docker compose up -d cratedb
```

`run.sh` is skipped when the container isn't running. It checks every value through CrateDB's
own HTTP endpoint rather than through TinyETL:

1. **CSV → CrateDB**: column types; `00451` stays text; `1,299.99`, `0.10` and `-3.25` are exact
   decimals; dates and datetimes; blanks are NULL. Rows are visible right after the load
2. **Re-runs**: a plain re-run appends, `--truncate` replaces
3. **CrateDB → CSV and JSON**: every row, columns in table order, values intact
4. **Nested JSON → CrateDB → JSON**: objects become `OBJECT` columns and arrays `ARRAY(...)`
   of their element type (nested too); values that fit no one type are `TEXT`. Everything reads
   back unchanged, values load into a table CrateDB created with `OBJECT` and `ARRAY` columns,
   and a CrateDB-to-CrateDB copy keeps the types
5. **A table CrateDB created** with its own types (`OBJECT`, `ARRAY`, `IP`, `GEO_POINT`,
   `TIMESTAMP`, `BIT`, `CHARACTER`) → JSON
6. **`--source-query`**: an aggregate run on CrateDB comes back exact
7. **2,500 rows mixing `84`, `29.85` and blanks** over several insert statements (#24)
