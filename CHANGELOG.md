# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.1] - 2026-12-08

### Security
- **Column and table names are escaped in SQL.** The SQLite, DuckDB, PostgreSQL, MySQL and SQL Server targets wrapped names in quotes without doubling a quote inside them, so a column name from the input (CSV header, JSON key, Excel header, Parquet/Avro field) could end the identifier and run SQL in the target database: with SQLite and DuckDB, statements such as `DROP TABLE ...; COMMIT;` (past the load's rollback) or DuckDB `COPY ... TO` (writing a file). Every name now goes through one quoting function that doubles the quote character (`"` → `""`, `` ` `` → ` `` `, `]` → `]]`); such a name is loaded as an ordinary column name. Reported by [@kta1kri](https://github.com/kta1kri)
- **HTTP source URLs are redacted in logs and errors.** A password in an `http(s)://user:password@host` source URL (including one injected from `TINYETL_SECRET_<id>` by `--source-secret-id`) was printed in the "Downloading from HTTP URL" log line and in fetch errors; it now shows as `***`, as elsewhere. Reported by [@kta1kri](https://github.com/kta1kri)

## [0.13.0] - 2026-12-01

### Added
- **`--summary json`** (YAML `summary: json`): one line of JSON on stdout when the run ends: status, rows read / written / filtered, the target table, its columns and types, and the duration. A failed run prints `status: "error"` with the stage that failed (`config`, `source_connect`, `read`, `validate`, `write`, ...) and the error. Logs move to stderr, so stdout holds only the result (README, Scripting: Summary and Exit Codes)
- **Exit codes by cause**: 2 for settings (flags, the job file, unknown options, any configuration error found while running), 3 for the source side (reading, schema file checks, transforms), 4 for the target side (writing, committing). Before, every failure exited with 1
- **`--quiet` / `-q`** (YAML `quiet: true`): no progress logs or progress bar; warnings and errors still show
- **`--all-text`** (YAML `all_text: true`): every column as text, with no type detection, for any source. CSV text is kept exactly as written (leading zeros, `+` signs, separators, date layouts, surrounding spaces) and empty fields are NULL; typed values (JSON numbers, Excel cells, database columns) become their text, dates as `2024-01-15`. A schema file still types the columns it lists (README, All-Text Mode)
- **Lineage columns**: `--row-number NAME` adds each record's position in the source (numbered as read, so filters and SQL keep the source positions); `--add-column NAME=VALUE` (repeatable) adds a column with the same text in every row. YAML `row_number:` and `add_columns:` (README, Lineage Columns)
- **`--validate-only`**: read and check the whole source without loading it; no target needed. With `--summary json`, the same result a load reports (README, Checking a File Before Loading)
- **`--require-columns`**, **`--min-rows`**, **`--expect-rows`**: fail unless the source has these columns, at least N rows, or exactly N rows. Row counts are checked before the commit, so a load that fails them loads nothing
- **`--union-by-name`** (YAML `union_by_name: true`): appending to a DuckDB table, add the source's columns the table lacks (`ALTER TABLE ADD COLUMN`, inside the load's transaction) (README, Several Files into One Table)
- **Whole JSON records**: `--source-option mode=record` reads a JSON or JSON Lines source as one JSON column, `record`, holding each record (object, array or value), so new or occasional keys never change the table (README, File Formats)
- **Excel header row**: `--source-option header_row=N` reads the table whose column names are in sheet row N, skipping a title or notes above it (README, Excel)
- **Excel grid mode**: `--source-option mode=grid` reads a sheet as one row per non-empty cell (`sheet`, `row_num`, `col_num`, `value`, `cell_type`), for sheets that aren't one table. Formulas give their calculated values; a merged region is its top-left cell; without `#Sheet`, every sheet is read (README, Excel)
- **Type detection test for every source** (`tests/type_detection`): about 400 column checks of awkward values (codes with leading zeros, thousands separators, dates in many layouts, booleans in mixed case, nested values, every database type's extremes) across CSV, TSV, gzip, JSON, Excel, Parquet, Avro, SQLite, DuckDB, PostgreSQL, MySQL, SQL Server and Snowflake, and ODBC (each database table read again through `odbc://` by `test_env/odbc/run.sh`, with the Linux drivers). The database checks run against `test_env` and are skipped when it isn't running; Snowflake runs when `SNOWFLAKE_*` settings are in the environment or `.env`
- **Detection of more text values** (README, Type Detection): scientific notation (`1.5e3`), US thousands separators (`1,234`, when every group has three digits), padded numbers (` 42 `), `TRUE`/`False`, datetimes with any number of fractional digits or a UTC offset (`2024-01-15 10:30:00.123456`, `2024-01-15 10:30:00+02:00`)
- **CrateDB `OBJECT` and `ARRAY` columns, both ways.** A JSON column loaded into CrateDB becomes `OBJECT(IGNORED)` when its values are objects, and `ARRAY(...)` of their element type when they're arrays (`ARRAY(TEXT)`, `ARRAY(BIGINT)`, `ARRAY(OBJECT(IGNORED))`, `ARRAY(ARRAY(BIGINT))`, ...), chosen from the first batch; values no one type holds stay `TEXT` holding the JSON. Loads into an existing table use its `OBJECT` and `ARRAY` columns. Reading, `OBJECT` and `ARRAY` columns are JSON, so PostgreSQL `jsonb` and arrays, JSON files, and CrateDB tables all load as CrateDB's own types
- A CrateDB container in `test_env` (PostgreSQL protocol on 5433)
- `examples/30_cratedb`, `examples/31_summary_json`, `examples/32_all_text`, `examples/33_lineage_columns`, `examples/34_validate_only`, `examples/35_union_by_name`, `examples/36_json_records`, `examples/37_excel_report`

### Changed
- **Date columns are dates.** A column of dates (`2024-01-15`, `1/15/2024`, Excel date cells, database `DATE` columns) is a Date column, created as `DATE` in PostgreSQL, MySQL, SQL Server, DuckDB and Snowflake, as a date in Parquet and Avro, and written as `2024-01-15` in CSV and JSON. Before, every date became a timestamp (`2024-01-15T00:00:00+00:00`). Dates and datetimes together make a DateTime column
- **Numeric dates are read one way per column**: month first (`03/04/2024` is 4 March) unless a value in the column only reads day first (`13/04/2024`), and then every date in it is day first. A column that needs both is text. Before, each value was read on its own, so one column could mix the two
- SQLite targets declare `BOOLEAN`, `DATE` and `DATETIME` columns and write dates as `YYYY-MM-DD` (were TEXT / INTEGER and RFC 3339 text), so they read back with their types; MySQL datetime columns are `DATETIME(6)` (fractional seconds were dropped); SQL Server decimal columns are `DECIMAL(38,10)` (were `DECIMAL(18,6)`) and decimals are written exactly (they went through a float)
- Binary values (PostgreSQL `bytea`, MySQL `blob`/`binary`, SQL Server `varbinary`, SQLite and DuckDB `BLOB`, Parquet and Avro bytes) are read as `0x` followed by lowercase hex, everywhere (DuckDB used base64, Avro a list of numbers)
- CSV: repeated header names get a suffix (`id`, `id_2`) and an empty one becomes `column_N`; a row with fewer fields than the header gets NULLs (was an error); a file that isn't UTF-8 is read as Windows-1252, with a warning (was an error)
- JSON targets write a decimal as a string when a JSON number would lose digits
- Passwords in connection strings are shown as `***` in logs and in the summary
- Logs are colored only when written to a terminal
- A JSON key that first appears after the records sampled for the columns is reported with a warning (it isn't loaded); before, it was dropped silently
- Endpoint options are checked per role: `infer_types` (CSV) and `mode` (JSON) are refused on targets, where they did nothing
- YAML `infer_schema: false` now means `all_text: true`; it used to be accepted and ignored. The `--infer-schema` flag (which couldn't be turned off) is hidden and has no effect. Library: `Config::infer_schema` is now `Config::all_text`
- Library: `TransferEngine::execute` returns `Result<TransferStats, TransferFailure>` (the error plus the `Stage` it happened in; `TinyEtlError: From<TransferFailure>`, so `?` still works). `TransferStats` has `rows_read`, `rows_filtered`, `nulled_values`, `table`, `columns`, `dry_run` and `estimated_rows`. `Target::abort` undoes a failed load (default: nothing). `Source::day_first_columns`, `schema::coerce_row_with`, `SchemaFile::validate_and_transform_row_with`, and the `detect` module are new

### Fixed
- **Appending to a DuckDB table wrote columns by position**: a file with the table's columns in another order had its values swapped between columns of the same type (`first,last` loaded as `last,first`), and failed on others. Rows are now written by column name; a table column the file lacks is NULL, and a file column the table lacks is an error naming it (or added with `--union-by-name`). A value that doesn't fit an existing column's type fails with the column's name instead of `Append error`
- **A failed load into a new table left an empty table behind**: the rows were rolled back, but the `CREATE TABLE` ran before the transaction began. It now runs inside the load's transaction on SQLite, DuckDB, PostgreSQL and SQL Server; on MySQL, Snowflake, CrateDB and ODBC, where creating a table commits at once, the table is dropped again
- **A failed run into a CSV file left a partial file**, replacing any file that was there. CSV targets now write to a temporary file that replaces the target only when the run succeeds, as the other file targets already did
- **CrateDB as a target failed since 0.11.1.** Every load stopped with `Failed to start a transaction` (CrateDB has no transactions, and since 0.12.0 first with `Subqueries with more than 1 column are not supported`). CrateDB loads now run without a transaction, and the table is refreshed at the end so its rows are visible right away. Also on CrateDB: decimals below 1 (`0.2`) failed to insert, JSON columns failed to create (`Cannot find data type: jsonb`; see CrateDB `OBJECT` and `ARRAY` under Added), and `GEO_POINT` read as bytes (it's `(longitude,latitude)` now, as is PostgreSQL's `point`).
- **Database columns read as NULL in every row**: PostgreSQL `money`, `time`, `interval`, `uuid`, `bytea`, arrays, `inet`/`cidr`, `macaddr`, enums, `bit`/`varbit` and numerics too wide for a decimal; MySQL `time`, `blob` and `binary`; SQL Server **`date`**, `datetimeoffset`, `time`, `uniqueidentifier`, `varbinary` and `xml`. Every column is now read by its declared type, and the source schema comes from the declared types, so an empty table or a column of NULLs gets its real type
- **Wrong numbers**: MySQL `bigint unsigned` above the signed range read as negative (18446744073709551615 as -1); SQL Server `money` lost digits through a float; JSON integers past 64 bits and CSV decimals past 28 digits were rounded; Parquet `uint64`, DuckDB `HUGEINT`/`UBIGINT` were typed as integers and came out as text. Large values are exact decimals now, and a value too wide for one is kept as text
- **A CSV file with a repeated header name lost a column**: the later `id` overwrote the earlier one
- MySQL `tinyint(1)`, `bool` and `bit(1)`, and SQLite `BOOLEAN`, read as 0/1 integers; they're booleans. MySQL `JSON` read as text; it's JSON
- Nested values read as text: Parquet lists and structs, Avro arrays, maps and records, PostgreSQL arrays are JSON now
- Avro decimals read as Rust debug text (`Decimal { value: 12345, len: 2 }`), bytes as `[222, 173]` and times as `37800123ms`
- SQLite columns with no declared type were always text; they're typed from their values
- **ODBC: reading a MySQL `BLOB` column stopped the transfer** (MariaDB's driver failed converting the bytes to text). Binary columns are read as bytes, as `0x` hex. Other ODBC values now match the native connectors: PostgreSQL `json`/`jsonb` and arrays are JSON (from the catalog's declared types, since psqlODBC reports them as "unknown"), booleans are booleans (psqlODBC sends `1`/`0` text; MySQL's `tinyint(1)` and `bit(1)`), `money` is an exact decimal without a currency sign, floats are their shortest decimal (`0.1`, not `0.10000000000000001`), SQL Server `datetimeoffset` is a UTC datetime, times lose trailing zeros, UUIDs are lowercase and MySQL `bigint unsigned` is a decimal

## [0.12.1] - 2026-11-27

### Added
- **`on_mismatch` in schema files**, for the whole file or per column: `fail` (the default) stops at a value that doesn't parse as its column's type, `null` writes NULL and reports how many values it replaced, `raw` keeps the source text where the target allows it (files, SQLite)
- **`infer_types=false`** for CSV sources (`--source-option infer_types=false`) reads every column as text, with no schema file
- Example `29_text_as_written`

### Changed
- **A schema file only types the columns it lists**; the others are inferred and kept, in the source's column order. Before, columns it didn't list were dropped
- Schema-file patterns are checked against the source text, so a pattern on a Date or DateTime column now applies
- CSV and JSON sources hand rows over as the text in the file; values get their column's type in one step before writing (and before a Lua or SQL transform, which still see numbers). Copying a CSV file is about 20% faster. JSON documents in text keep their key order
- Library: `SchemaFile::validate_and_transform_row` returns the number of values set to NULL

### Fixed
- **Codes with leading zeros lost them.** `01826`, `012345` and `0012.50` were read as numbers, so a CSV → CSV copy wrote `1826`, and a zip code column became an integer column. Values with a leading zero before another digit, or a leading `+`, now count as text, in inference and when converting
- **A schema file's String columns rejected text that looked like a number or a date** ("Column 'ZipCode' expected type String, got Integer"), and JSON strings like `"2024-01-01"` failed in String columns. String columns now keep the source text exactly, and other types parse it as the declared type

## [0.12.0] - 2026-11-24

### Added
- **SQL transforms** (#2): `--sql "SELECT … FROM source"` (YAML `sql:`) runs DuckDB SQL over all the source rows, as a table named `source`: filters, aggregates, joins, window functions, `QUALIFY`, JSON functions. The rows are loaded into a temporary DuckDB database first, so the query sees the whole dataset and memory stays bounded (DuckDB spills to disk); the temp directory needs room for a copy of the data. A job uses SQL or Lua, not both
- **Source queries**: `--source-query "SELECT …"` (YAML `source_query`) reads the result of a SQL query instead of a whole table, from PostgreSQL, MySQL, SQL Server, SQLite, DuckDB, ODBC and Snowflake. The query runs on the source database as written, including `WITH` and `ORDER BY`; SQL Server, DuckDB, ODBC and Snowflake take the column types from the database's description of the result
- **Examples 25 to 28**, which check SQL transforms (28), source queries on every database (27), delimited and compressed files (#21, #12) and JSON documents (#16, #3, #13), including the CrateDB and GH Archive files from those issues when the network is available
- **Simpler YAML job files.** `source:` and `target:` can be plain strings, `version:` is optional, and every setting is a top-level key with the name of its command-line flag (`batch_size`, `truncate`, `transform`, `transform_file`, ...). `transform: |` takes Lua assignments directly. `${VAR:-default}` gives an environment variable a default. Job files in the older layout (`uri:`, settings under `options:`, `transform: { type, value }`) still load. `generate-config` prints only the settings that differ from the defaults, in the new layout
- **Tab, semicolon and pipe delimited files** (#21). CSV sources detect the delimiter from the first lines (comma, tab, semicolon or pipe), `.tsv` files are read and written tab-separated, and the `delimiter` option sets it explicitly for sources and targets, including over HTTP, SSH and S3
- **Gzip and Zstandard compressed files** (#12). Add `.gz` or `.zst` to any file format (`data.csv.gz`, `events.jsonl.gz`, `trips.parquet.zst`): sources are decompressed to a temporary file with flat memory, targets are compressed when the transfer finishes. Works locally and over HTTP, SSH and S3. Multi-member gzip files (`cat a.gz b.gz`) are read whole
- **`.json` files that hold JSON Lines** (#16), such as GH Archive and the CrateDB example datasets. A `.json` file that starts with `{` is read as objects one after another, which also covers pretty-printed objects back to back and a single object
- `--source-option KEY=VALUE` and `--target-option KEY=VALUE` set endpoint options from the command line (HTTP headers and auth, S3 credentials, Snowflake keys, the CSV delimiter), which before could only be set in a YAML config. `generate-config` writes them into the YAML
- Example `24_database_correctness`: for SQLite, DuckDB, PostgreSQL, MySQL and SQL Server, checks that reads return every row exactly once and that a failed load (with or without `--truncate`) leaves the table unchanged. Run against v0.11.0, it reproduces all three database bugs fixed in 0.11.1
- Tests for the transfer engine's contract with targets (when tables are created, truncated, appended to and finalized; value conversion; transforms; schema-file rejection; preview and dry run), and a shared database test that SQLite and DuckDB run against temp files (typed round trip, streaming reads, rollback of unfinished loads, deferred truncate)

### Changed
- **DuckDB targets create decimal columns as `DECIMAL(38,10)`** instead of `DOUBLE`, so decimals are stored exactly (sums of money no longer pick up float noise). Values read back from such columns drop the trailing zeros. Existing `DOUBLE` columns keep working
- **`--skip-existing` is hidden from `--help`** and the README, since it has never done anything. It's still accepted, so existing commands keep working
- **Unknown keys in YAML job files are an error** (with the line and the valid keys) instead of being ignored. A misspelled `batchsize:` or `transform_file:` placed where it isn't read used to run the job without it
- **Unknown endpoint options are an error** instead of being ignored, with a suggestion for a misspelled key: `--source-option auth.baerer=…` used to send the request without authentication. Each source and target accepts its protocol's and its file format's options (README, Endpoint Options); databases other than Snowflake take none
- **Nested JSON objects and arrays stay JSON** (#3) instead of becoming strings: they load into `jsonb` in PostgreSQL (`JSON` in DuckDB, `VARIANT` in Snowflake) and stay nested when written to JSON. CSV, Parquet and other text targets get the same compact JSON text as before
- Errors print as plain text (`Error: Can't read config file job.yaml: No such file or directory`) instead of Rust's debug form (`Error: Configuration("…")`, `Error: Os { code: 2, … }`), and the config-file and schema-file errors name the file. Failed transfers end with the same `Error:` line instead of a timestamped log entry

### Removed
- `examples/my_job.yaml` and `examples/postgres_config.yaml`, which didn't work (S3 credentials in URL parameters, and a `transform_file:` key that was ignored)
- Example `16_csv_to_mssql_odbc`, which needed Microsoft's ODBC driver installed locally. `test_env/odbc/run.sh` covers SQL Server through ODBC (Driver 18) in Docker, along with PostgreSQL, MySQL and SQLite

### Fixed
- **DuckDB sources read lists, structs, maps and unions as NULL**; they're now JSON values. `INTERVAL` columns were typed as integers and `TIME` and `INTERVAL` values read as NULL; they're now text
- **ODBC logins failing with "Access denied" now and then** with MariaDB Connector/ODBC when the password came last in the connection string: the driver read past the end of the string. TinyETL now ends the connection string with `;`
- **Inline transforms can use earlier assignments**: `--transform "total=row.qty * row.price; profit=total * 0.3"` (the README's own example) failed with "attempt to perform arithmetic on a nil value (global 'total')". Inline and YAML transforms now work the same way, and `;` inside a quoted string no longer splits an assignment
- **Lua transforms ran twice when loaded**, so top-level code in a `--transform-file` ran twice
- **SQL Server connections are encrypted.** The native connector switched encryption off (TLS now uses rustls, since macOS's TLS stack hung in the handshake), so the login, password included, crossed the network unencrypted, and servers that require encryption (Azure SQL) refused it. Connections are now encrypted by default, like ODBC Driver 18. `?encrypt=false` encrypts only the login, and `?trust_server_certificate=false` verifies the server's certificate (it's trusted by default, since most servers have a self-signed one)
- **SQL Server passwords with special characters.** The user name and password weren't URL-decoded, so a password containing `@`, `:` or `/` (which must be percent-encoded in the URL) failed to log in
- **PostgreSQL `schema.table` targets** created a table literally named `"schema.table"` in the default schema; they now write to `table` in `schema`. Checking whether the target table exists now looks only in that schema (or the default one), not in every schema
- **`duckdb://` targets** failed with "Unsupported protocol: duckdb" (`file.duckdb#table` worked)
- **CrateDB `--truncate` right after a load** left the newest rows behind, since CrateDB's `DELETE` only sees rows after its periodic refresh. The table is refreshed first
- **SQLite and MySQL targets dropped values when rows had different keys.** They took the columns to insert from the first row of each batch, so with JSON sources whose objects have optional fields, a field missing from that first row was lost for the whole batch: loading a GH Archive hour into SQLite kept 0 of 3,245 `org` values. MySQL also wrote a missing value as an empty string instead of NULL, and SQL Server rejected such rows ("Row has 7 values but schema expects 8"). Every row is now written with the table's columns, and a missing key is NULL

## [0.11.1] - 2026-11-22

### Fixed
- **Reading from a database could silently return duplicated and missing rows.** PostgreSQL, MySQL, SQLite, DuckDB and SQL Server sources paged through tables with `LIMIT … OFFSET` and no `ORDER BY`, and the database is free to return rows in a different order for each page. Reading a 1M-row PostgreSQL table returned 1,000,000 rows but only 689,360 distinct ones (310,640 missing, 249,200 duplicated). Each source now runs one `SELECT` and streams the result, which also makes reads faster on large tables (1M rows: MySQL 10.4 s → 3.5 s, SQL Server 10.5 s → 2.8 s, PostgreSQL 3.4 s → 2.1 s) with flat memory
- **A failed load into a database left a partial table, and a failed `--truncate` load left it empty.** PostgreSQL, MySQL, SQLite, DuckDB and SQL Server targets now load in one transaction, with `--truncate`'s delete inside it, committed only when the transfer succeeds; on failure the table keeps its previous rows. (CrateDB has no transactions, so this doesn't apply there.) MySQL now empties the table with `DELETE` instead of `TRUNCATE`, which would commit implicitly
- **`--truncate` never worked on the native SQL Server target.** The check for an existing table always reported that it didn't exist, so rows were appended instead
- Reading DuckDB now keeps decimals, timestamps and dates as their types (they were read as text)
- SQLite `BLOB` values holding text (such as JSON written as bytes) were read as NULL; they are now read as text, and other binary values as hex ([#13](https://github.com/alrpal/TinyETL/issues/13))
- SQLite and DuckDB columns declared `JSON` are read as JSON, so they become `JSONB` in PostgreSQL, `VARIANT` in Snowflake, `JSON` in DuckDB and MySQL, and nested values in JSON output ([#13](https://github.com/alrpal/TinyETL/issues/13)). A SQLite `json` column is read as text if a sampled value isn't valid JSON (SQLite doesn't enforce it)
- SQLite declared types are matched the way SQLite does (by substring), so `VARCHAR(255)`, `DECIMAL(10,2)`, `BIGINT` and similar are recognised; they were all read as text
- A CSV with a header and no rows produced a schema with no columns, so loading it into a database failed (MySQL) or created an empty table; its columns are now kept as text columns

## [0.11.0] - 2026-11-21

### Added
- **Snowflake source and target** (`snowflake://user@account/database/schema?warehouse=WH#table`), replacing the mock `snowflake://` protocol
  - Writes rows as Zstandard-compressed CSV files to the table's own stage and loads them with one `COPY INTO`, in a transaction together with `--truncate`'s `DELETE`, so a failed load leaves the table unchanged
  - Key-pair authentication (`SNOWFLAKE_PRIVATE_KEY_PATH` or the `private_key_path` option, optionally passphrase-protected), or a password / programmatic access token
  - Reads stream `SELECT * FROM <table>` and keep NUMBER, FLOAT, BOOLEAN, DATE, TIMESTAMP and VARIANT/OBJECT/ARRAY types
  - Accounts on Azure or Google Cloud load with batched INSERTs (stage uploads are AWS-only so far); `load_method` forces either path
  - Built on the `firn` client crate, kept behind an internal interface so the client can be swapped later
- **Excel source and target** ([#11](https://github.com/alrpal/TinyETL/issues/11), [#23](https://github.com/alrpal/TinyETL/pull/23), contributed by Michael Descy)
  - Reads `.xlsx`, `.xlsm`, `.xlsb`, `.xls` and `.ods`; writes `.xlsx`. `file.xlsx#Sheet` picks the sheet to read or names the sheet to write
  - Keeps Excel's types: dates, booleans, whole numbers as integers, text cells as text (leading zeros survive)
  - Writes stream rows to a temporary file, with a bold header and date formats; exports over Excel's 1,048,576-row limit fail with a message
  - Works over S3 (`s3://bucket/file.xlsx`) and HTTP(S)
  - Both libraries (`calamine`, `rust_xlsxwriter`) are pure Rust, so the build still needs only a C/C++ compiler
- **JSON Lines** (`.jsonl`, `.ndjson`) as a source and target, including over S3
- Example `23_excel`: CSV → Excel → CSV round trip, named sheets, transforms, Excel → SQLite
- **CrateDB** as a source and target through `postgresql://` URLs ([#22](https://github.com/alrpal/TinyETL/pull/22), contributed by Andreas Motl)
- Example `22_snowflake`: load and read against a real account (skipped unless `SNOWFLAKE_*` variables are set)
- Example `21_csv_to_postgres_odbc`: a CSV → PostgreSQL → CSV round trip through the PostgreSQL ODBC driver
- Prebuilt **Linux ARM64** binary (`tinyetl-linux-aarch64`), built natively on GitHub's arm64 runner
- `test_env/odbc/run.sh`: tests the `odbc://` connector on Linux against SQL Server, PostgreSQL, MySQL and SQLite with their ODBC drivers
- **S3 Protocol**: `s3://bucket/path/file.ext` as both a source and a target for CSV, JSON, Parquet and Avro files
  - Works with Amazon S3 and S3-compatible stores (e.g. Cloudflare R2) via the `endpoint` option
  - Credentials from `AWS_*` environment variables, IAM roles, or per-endpoint YAML options (`region`, `endpoint`, `access_key_id`, `secret_access_key`, `session_token`, `allow_http`, `path_style`)
  - First remote protocol that supports writing: the output is staged locally and uploaded when the transfer completes
- `examples/19_s3`: round trip against a real bucket (skipped unless `TINYETL_S3_BUCKET` and AWS credentials are set)
- Example `20_csv_to_postgres`: a CSV → PostgreSQL → CSV round trip against the `test_env` Postgres container

### Fixed
- **Linux and macOS binaries no longer need unixODBC installed** ([#25](https://github.com/alrpal/TinyETL/issues/25)). The binaries failed to start on machines without `libodbc` (`error while loading shared libraries: libodbc.so.2`). The unixODBC driver manager is now compiled into the binary, so it has no runtime dependencies again
  - On macOS, drivers registered by Homebrew are still found automatically. Set `ODBCSYSINI` to use a different `odbcinst.ini` location
- **The Linux binary no longer needs OpenSSL installed.** It linked the system's `libssl.so.3`, so it failed to start on systems without it (such as `debian:12-slim`). OpenSSL is now compiled into the Linux binary; it still uses the system's CA certificates. macOS and Windows use the operating system's TLS libraries as before
- The Linux binary is now built on Ubuntu 22.04, so it runs on systems with glibc 2.35 or later (Ubuntu 22.04+, Debian 12+, Fedora 36+). Built on Ubuntu 24.04, it required glibc 2.38 and failed on Debian 12 and Ubuntu 22.04
- Reading from PostgreSQL or MySQL now keeps the table's column order. Previously the columns in the output file came out in a random order
- **`odbc://` works with any ODBC driver, not just SQL Server.** The connector used SQL Server-only SQL (`[name]` quoting, `OFFSET … FETCH` paging, `SET IMPLICIT_TRANSACTIONS ON`, multi-row `VALUES`), so it failed on other databases. It now quotes identifiers the way the driver reports, reads with a single streaming `SELECT`, uses standard ODBC transactions and parameter-array inserts, and picks `CREATE TABLE` column types for SQL Server, PostgreSQL, MySQL/MariaDB and SQLite (ANSI SQL types for other databases). Tested with SQL Server (ODBC Driver 18), PostgreSQL (psqlODBC), MySQL (MariaDB Connector/ODBC) and SQLite (SQLite ODBC)
  - Values read through ODBC keep their types (integers, decimals, booleans, dates) instead of all becoming text
  - Text is exchanged as UTF-16, so non-Latin characters survive (SQL Server stored them as `?`)
  - `schema.table` names are quoted part by part, and strings are no longer limited to `VARCHAR(255)` on SQL Server
  - A row was dropped at every batch boundary when reading through ODBC
  - On Debian and Ubuntu, drivers installed with `apt` (registered by file name, such as `Driver={PostgreSQL Unicode}`) can now be loaded; TinyETL resolves them to `/usr/lib/<arch>/odbc/`
  - TinyETL switches to a UTF-8 character locale when the environment has none (common in containers), which some drivers need to convert text
- Reading Parquet files with decimal, date, 8/16-bit integer, float32 or non-nanosecond timestamp columns replaced each value with the text `unsupported_type_row_N`. They now keep their values (types without a TinyETL equivalent are read as text)
- Reading a PostgreSQL table that hadn't been analyzed yet logged `Copying 18446744073709551615 rows`. TinyETL now falls back to an exact row count
- **Loading into PostgreSQL (and CrateDB) failed when a column mixed value types** ([#24](https://github.com/alrpal/TinyETL/issues/24)), with `invalid byte sequence for encoding "UTF8": 0x00` (CrateDB: `readerIndex: …, writerIndex: …`). Each value was sent with its own type; a column holding both `84` and `29.85` (stored as text) got integers and strings, and the prepared statement reused between batches then received binary integers where it expected text. Values are now converted to the column's type before they are written, for every target, and the PostgreSQL target sends every value, NULLs included, with the column's type. A value that can't be converted (`abc` in an integer column) fails with the column name and value
- Loading decimals into a PostgreSQL `NUMERIC` column failed (`column … is of type numeric but expression is of type text`); decimals are now sent as numbers
- Reading `NUMERIC`/`DECIMAL` columns from PostgreSQL, MySQL and SQL Server returned NULL for every value, as did PostgreSQL `JSON`/`JSONB` and SQL Server `INT`, `SMALLINT`, `TINYINT` and `REAL` columns. They now keep their values
- Writing Avro files with timestamp, date or JSON columns failed (`Cannot convert value Date(…) to Avro type String`): the writer took column types from the Avro schema's canonical form, which drops logical types. It now uses TinyETL's column types
- Reading Avro files was quadratic: each batch reopened the file and skipped every record already read (1M rows took 44 s; now 1.8 s). Avro timestamp and date fields are also read as dates instead of integers
- Reading Parquet with `--batch-size` below 1,024 dropped rows: each 1,024-row chunk was cut to the batch size and the rest discarded
- Writing Parquet failed for `Date` columns, and an empty source produced no Parquet file at all (now a valid file with the schema)
- Counting rows in a CSV for the progress bar read the whole file into memory; it now counts lines in chunks
- `--preview` printed values in Rust's debug format (`Integer(0)`, `String("ALGERIA…`), in a random column order, in fixed 15-character columns that broke the table's borders. It now prints plain values in the schema's column order, with columns sized to their contents
- `nullable` in a schema file is optional again and defaults to `true`, as documented (leaving it out was an error)
- Creating a decimal column on CrateDB failed (`NUMERIC storage is only supported if precision and scale are specified`). TinyETL detects CrateDB and creates `NUMERIC(38,10)` there

### Changed
- **Parquet, JSON and Avro now stream.** Rows are written a batch at a time instead of being held until the end, and files are read a batch at a time instead of being loaded whole. Converting a 10M-row (843 MB) CSV peaks at 32–70 MB for every file format; before, a 1M-row CSV took 1.3–2.3 GB to write as Parquet, JSON or Avro, and reading JSON loaded the whole file
- File targets write to a temporary file next to the destination and rename it into place when the transfer finishes, so a failed run leaves an existing file untouched (it used to leave a half-written file)
- Parquet files are written with Snappy compression (previously uncompressed; the 1M-row test file went from 55 MB to 19 MB)
- JSON output keys follow the column order instead of alphabetical order, and reading JSON keeps the file's key order for the columns
- JSON, JSON Lines and Avro sources count their rows with a quick scan before copying, so the progress bar shows for them as for CSV (Avro reads only block headers: 0.2 s for 10M rows; JSON about 1.5 s per 2 GB)
- **Schema inference: a column of whole and fractional numbers (`84`, `29.85`) is now a decimal column**; it used to become text. Blank values (`" "`) no longer decide a column's type, and are loaded as NULL in non-text columns (previously a single blank made the whole column text)
- Values are converted to their column's inferred type before writing. A column inferred as text now receives `84` as the string `"84"` (JSON output quotes it), and text that parses as the column's type is converted (`"12"` in an integer column becomes `12`)
- `--skip-existing` is documented as not implemented yet (it never had an effect); `tinyetl generate-default-config` now matches the README example
- CI also runs on pushes to `master`, and the README shows its real status instead of fixed "build passing" and "coverage" badges
- PostgreSQL decimal columns are created as `NUMERIC` (previously `DECIMAL`, the same type)
- Upgraded `arrow`/`parquet` from 57 to 58 and `object_store` from 0.12 to 0.13
- Upgraded `odbc-api` from 8.x to 30.x (required for the bundled unixODBC)
- Upgraded `duckdb` from 1.4.1 to 1.4.5, which builds with Visual Studio 2026 (MSVC 14.5x). 1.4.1's bundled `fmt` library used `stdext::checked_array_iterator`, which that compiler removed, so Windows builds failed
- **Building from source now requires Rust 1.94 or later** (`rust-version` was previously listed as 1.70, which the dependencies had already outgrown). TinyETL builds on current stable Rust again: `sqlx` 0.6 and `mlua` 0.8 no longer compiled on Rust 1.100, so they are upgraded to `sqlx` 0.9 and `mlua` 0.12
- Building from source on Linux no longer needs `libssl-dev`: sqlx's unused query macros are disabled, which built a second, non-vendored OpenSSL for the build host
- Release workflow checks that binaries link no third-party shared libraries and run in clean `ubuntu:22.04`, `debian:12-slim` and `ubuntu:24.04` containers
- Building from source no longer needs unixODBC installed (`unixodbc-dev` / `brew install unixodbc`): it is compiled from the vendored sources. A C/C++ compiler (plus `perl` on Linux, for OpenSSL) is all that's required

### Removed
- The mock `snowflake://` protocol and its examples (`03_snowflake_mock_source`, `04_snowflake_mock_target`); `snowflake://` now connects to Snowflake

### Licensing
- The Linux and macOS binaries include unixODBC 2.3.14 under the GNU LGPL. The Linux binary also includes OpenSSL (Apache License 2.0). License texts ship with each download; see `THIRD_PARTY_LICENSES.md`. `LICENSE` now states that its additional commercial terms do not apply to these bundled libraries

## [0.10.0] - 2024-12-03

### Added
- **Source and Target Options in YAML Configuration**: YAML configs can now specify connector-specific options under `source.options` and `target.options` sections
  - Allows passing protocol-specific configuration without cluttering the main options section
  - Options are passed to the respective protocol handlers for specialized processing
  - Particularly useful for HTTP sources with custom headers and authentication
  
- **HTTP Protocol Options Support**: HTTP/HTTPS sources now support comprehensive options
  - **Custom Headers**: Add custom HTTP headers with `header.HeaderName` syntax
    - Example: `header.User-Agent: "TinyETL/0.10.0"`
    - Example: `header.Accept: "text/csv"`
    - Example: `header.X-API-Version: "v2"`
  - **Basic Authentication**: Configure using `auth.basic.username` and `auth.basic.password` options
  - **Bearer Token Authentication**: Configure using `auth.bearer` option
  - Supports environment variable substitution for sensitive values (e.g., `auth.bearer: "${BEARER_TOKEN}"`)
  - Headers and authentication automatically logged (credentials masked) for debugging

### Enhanced
- **Protocol Abstraction**: All protocols now support the options parameter throughout the API
  - `Protocol::create_source()` accepts options HashMap
  - `Protocol::create_target()` accepts options HashMap  
  - File protocol: Options parameter available for future extensions
  - SSH protocol: Options parameter available for future extensions
  - Snowflake protocol: Options parameter available for future extensions
  
- **Default Configuration Template**: Updated `generate-default-config` output to include examples of source and target options
  - Shows commented examples of HTTP authentication methods
  - Demonstrates custom header configuration
  - Includes environment variable usage examples

### Examples
- Added Example 18: HTTP with Authentication demonstrating various authentication methods
  - `config.yaml` - Basic authentication example
  - `bearer_config.yaml` - Bearer token authentication
  - `custom_headers_config.yaml` - Custom HTTP headers
  - `public_config.yaml` - Public endpoint with optional headers
  - Includes test HTTP server setup via Docker Compose

### Documentation
- Updated YAML configuration format to show source/target options structure
- Added inline documentation for HTTP authentication options
- Enhanced default config template with practical examples

## [0.9.0] - 2024-11-24

### BREAKING CHANGES
- **Transform Configuration Format**: YAML transform configuration now requires explicit `type` and `value` fields
  - Old format: `transform: "expression"` or `transform_file: "file.lua"`
  - New format: `transform: { type: inline, value: "expression" }` or `transform: { type: file, value: "file.lua" }`
  - **Migration required** for existing YAML config files using transformations
  - CLI arguments (`--transform`, `--transform-file`) remain unchanged and fully compatible

### Added
- **Config Generation Commands**: New `generate-config` and `generate-default-config` CLI subcommands for easier YAML configuration creation
  - `tinyetl generate-config [OPTIONS] <SOURCE> <TARGET>` - Generate YAML config from CLI arguments
  - `tinyetl generate-default-config` - Output example configuration with comments
- **GitHub Actions PR Workflow**: Automated CI pipeline for pull requests with formatting, linting, and testing
- **Enhanced Transform Config**: Improved YAML serialization for transformation configurations with tagged union format
  - Supports `type: file`, `type: inline`, `type: script`, and `type: none` formats
  - Better type safety and clarity in YAML configuration
  - Explicit configuration prevents ambiguity

### Changed
- **Refactored Config Module**: Split YAML-specific configuration into separate `yaml_config.rs` module for better code organization
- **Transform Config Structure**: Updated from string-based to enum-based with proper serde support for type-safe YAML serialization
- **README Updates**: 
  - Updated version badge to 0.9.0
  - Updated binary size to 15MB
  - Enhanced configuration documentation with inline comments and new transform format examples
- **Code Quality**: Fixed numerous clippy warnings across the codebase for better maintainability
  - Replaced `.last()` with `.next_back()` for iterator optimizations
  - Added missing `#[allow(dead_code)]` attributes for test utilities
  - Improved error handling and type conversions

### Fixed
- Compiler warnings and clippy lints throughout the codebase
- Inconsistent formatting in various modules
- Missing or incomplete error messages in configuration parsing

### Documentation
- Added comprehensive inline comments to default configuration example
- Improved YAML configuration format documentation with all options explained
- Added examples for environment variable usage in configurations
- Updated command-line help text with new subcommands
- Enhanced README with new transform configuration format

### Internal
- Extracted YAML configuration logic into dedicated module for better separation of concerns
- Improved test coverage for configuration serialization/deserialization
- Enhanced type safety in transform configuration handling

## [0.8.0] - 2025-11-18

### Added
- **JSON as a Tier-1 Datatype**: Full support for JSON columns across all connectors
  - Added `Json` variant to `DataType` and `Value` enums in schema system
  - JSON values stored as `serde_json::Value` internally
  - Schema files now accept `type: json` for column definitions
  - JSON default values supported in schema files
  - Type inference automatically detects JSON values
  - Comprehensive test coverage for JSON operations

### Connector Support
- **PostgreSQL**: Maps JSON to native `JSONB` type for optimal performance
- **MySQL**: Maps JSON to native `JSON` type
- **SQLite**: Stores JSON as `TEXT` (SQLite's standard approach)
- **DuckDB**: Maps JSON to native `JSON` type
- **MSSQL**: Stores JSON as `NVARCHAR(MAX)`
- **Snowflake**: Maps JSON to `VARIANT` (Snowflake's semi-structured data type)
- **CSV**: Serializes JSON to compact string representation
- **JSON**: Preserves JSON objects natively
- **Parquet**: Stores JSON as UTF8 strings via Arrow
- **Avro**: Stores JSON as string type
- **ODBC**: Stores JSON as `NVARCHAR(MAX)`

### Enhanced
- Transformer (Lua): JSON values converted to strings for Lua script processing
- Arrow integration: JSON mapped to `ArrowDataType::Utf8` for compatibility
- Schema validation: JSON type fully integrated with validation pipeline

### Examples
- Added Example 17: SQLite JSON to Parquet demonstrating JSON column handling
- Includes preview mode demonstration and round-trip validation

### Fixed
- Fixed JSON serialization in Parquet writer to output proper JSON strings instead of Rust debug format
- Fixed `RUST_LOG=debug` environment variable now properly enables debug logging

## [0.7.0] - 2025-11-15

### Added
- ODBC connector support for broader database compatibility

### Fixed
- Fixed MySQL JSON columns being read as NULL values - now properly extracted as strings
- Resolved cargo install issues
- Various minor bug fixes

## [0.5.0] - 2025-11-12

### Changed
- **BREAKING**: Schema inference now defaults all columns to `nullable: true` for safety
  - Previous behavior could incorrectly infer `NOT NULL` constraints based on limited sample data
  - This prevents constraint violations when appending data with different null patterns
  - Users requiring strict `NOT NULL` constraints must now use explicit schema files
  - Affects all database connectors (DuckDB, SQLite, MySQL, PostgreSQL, MSSQL)

### Fixed
- Fixed NOT NULL constraint violations when appending to existing DuckDB tables
- Resolved issue where schema inferred from first batch caused failures on subsequent batches with NULL values

### Documentation
- Added prominent notes about nullable default behavior in README
- Clarified that explicit schema files are required for strict validation

## [0.4.0] - 2025-11-11

### Added
- DuckDB connector (source and destination)

### Changed
- Internal schema types migrated to Arrow datatypes

## [0.3.1] - 2025-11-11

### Added
- MySQL source support - can now read data from MySQL databases
- Additional test coverage for improved reliability

### Changed

### Fixed

## [0.3.0] - 2025

### Added
- Initial release with CSV, JSON, Parquet, SQLite, MySQL (target), PostgreSQL, MSSQL, and Avro support
- File, HTTP, SSH, and Snowflake protocol support
- YAML configuration files
- Schema validation
- Environment variable support for secrets
- Data transformation capabilities

[Unreleased]: https://github.com/alrpal/TinyETL/compare/v0.13.1...HEAD
[0.13.1]: https://github.com/alrpal/TinyETL/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/alrpal/TinyETL/compare/v0.12.1...v0.13.0
[0.12.1]: https://github.com/alrpal/TinyETL/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/alrpal/TinyETL/compare/v0.11.1...v0.12.0
[0.11.1]: https://github.com/alrpal/TinyETL/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/alrpal/TinyETL/compare/v0.10.0...v0.11.0
[0.5.0]: https://github.com/alrpal/TinyETL/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/alrpal/TinyETL/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/alrpal/TinyETL/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/alrpal/TinyETL/releases/tag/v0.3.0
