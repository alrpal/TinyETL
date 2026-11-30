# TinyETL
**Data from here to there, in one command.**

[![CI](https://github.com/alrpal/TinyETL/actions/workflows/pr.yaml/badge.svg?branch=master)](https://github.com/alrpal/TinyETL/actions/workflows/pr.yaml)
[![Version](https://img.shields.io/badge/version-0.13.0-blue)](https://github.com/alrpal/tinyetl/releases)
[![Rust](https://img.shields.io/badge/rust-1.94%2B-orange)](https://www.rust-lang.org/tools/install)
[![Download size](https://img.shields.io/badge/download-~20MB-green)](https://github.com/alrpal/tinyetl/releases)

![TinyETL Demo](examples/tinyetl_preview2-normal-framerate.gif)

TinyETL replaces the throwaway script. Move any file or database to any other in one command: no Python, no drivers, no setup. It works out formats, column types and tables on its own, and it's fast and predictable enough to be the transfer step in a production pipeline. Think `cp`, for data.

```bash
# MySQL → Parquet with inline transformation 
tinyetl "mysql://user:@host/db#orders" orders.parquet \
  --transform "total_usd=row.amount * row.exchange_rate"

# Load a CSV into Snowflake (staged and loaded with COPY INTO)
tinyetl orders.csv "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders"

# Excel sheet → Parquet on S3
tinyetl "budget.xlsx#Q4" s3://my-bucket/finance/q4.parquet

# Download & convert web data
tinyetl "https://api.data.gov/export.json" analysis.parquet
```

## Why TinyETL?

- ✅ **Single binary** — about a 20 MB download (50 MB unpacked), with no runtime dependencies: no Python, no JVM, no shared libraries to install
- ✅ **Fast and streaming** — 140k–345k rows/sec on a laptop, with memory that stays flat as files grow (see [Performance](#performance))
- ✅ **Zero configuration** — column types are detected and tables created for you; a schema file or YAML job file takes over when you need control
- ✅ **Universal connectivity** — CSV, JSON, Excel, Parquet, Avro, MySQL, PostgreSQL, SQLite, CrateDB, DuckDB, SQL Server, ODBC and Snowflake, over local files, HTTP, SSH and S3
- ✅ **SQL and Lua transforms** — reshape data on the way with SQL (filters, joins, aggregates, window functions, run in the built-in DuckDB) or row by row with Lua
- ✅ **Pipeline-ready** — each database load runs in one transaction, so a failed run leaves the table as it was; errors are plain text with a non-zero exit code; jobs can live in YAML files with environment variables for secrets
- ✅ **Cross-platform** — Linux, macOS and Windows, on x86_64 and ARM64

Most data movement doesn't need a platform. TinyETL keeps it to one command.

## Contents

- [Quick Install](#quick-install) · [Get Started in 30 Seconds](#get-started-in-30-seconds) · [Usage](#usage)
- [Sources and targets](#supported-data-sources-and-targets): [Files and protocols](#file-based-sources-multiple-protocols) · [Endpoint options](#endpoint-options) · [CSV delimiters](#csv-delimiters) · [Type detection](#type-detection) · [Excel](#excel)
- [Databases](#database-connection-strings): [PostgreSQL](#postgresql) · [MySQL](#mysql) · [SQLite](#sqlite) · [SQL Server](#sql-server-native) · [CrateDB](#cratedb) · [DuckDB](#duckdb) · [ODBC](#odbc) · [Snowflake](#snowflake)
- [Source queries](#source-queries) · [Passwords and secrets](#secure-password-management)
- [Transforms](#data-transformations) ([SQL](#sql-transforms), [Lua](#lua-inline-transformations)) · [Schema files](#schema-files) · [YAML job files](#yaml-job-files) ([HTTP options](#http-source-options), [S3 options](#s3-options), [environment variables](#environment-variables))
- [Performance](#performance) · [Roadmap](#roadmap) · [License](#license)

## Quick Install

**Download the binary** (recommended):

Visit the [releases page](https://github.com/alrpal/tinyetl/releases/latest) and download the appropriate binary for your platform:
- Linux x64, Linux ARM64
- macOS Apple Silicon, macOS Intel
- Windows x64, Windows ARM64

The Linux binary needs glibc 2.35 or later (Ubuntu 22.04+, Debian 12+, Fedora 36+). On older systems, such as RHEL/Rocky 9 or Amazon Linux 2023, build from source with Cargo (below).

Each download is a single self-contained binary with nothing else to install. The Linux and macOS binaries include the unixODBC driver manager (LGPL-2.1-or-later); see [License](#license).

**Linux x86_64** (use `tinyetl-linux-aarch64` for ARM64):
```bash
mkdir tinyetl && cd tinyetl
curl -L https://github.com/alrpal/TinyETL/releases/latest/download/tinyetl-linux-x86_64.tar.gz | tar xz
sudo mv tinyetl /usr/local/bin/   # optional: put it on your PATH
```

**macOS Apple Silicon** (use `tinyetl-macos-intel-x86_64` for Intel Macs):
```bash
mkdir tinyetl && cd tinyetl
curl -L https://github.com/alrpal/TinyETL/releases/latest/download/tinyetl-macos-apple-silicon-aarch64.tar.gz | tar xz
sudo mv tinyetl /usr/local/bin/
```
The binary isn't notarized by Apple. If you downloaded it with a browser and macOS blocks it, run `xattr -d com.apple.quarantine tinyetl` (files fetched with `curl` aren't affected).

**Windows x86_64** (use `tinyetl-windows-aarch64` for ARM64):
```powershell
Invoke-WebRequest -Uri "https://github.com/alrpal/TinyETL/releases/latest/download/tinyetl-windows-x86_64.zip" -OutFile "tinyetl.zip"
Expand-Archive -Path "tinyetl.zip" -DestinationPath "tinyetl"
# then add the tinyetl folder to your PATH
```

Each archive also contains `LICENSE`, `THIRD_PARTY_LICENSES.md` and a `licenses/` folder.

**Or install with Cargo** (builds from source):
```bash
cargo install tinyetl
```

Building from source needs Rust 1.94 or later (`rustup update`) and a C/C++ compiler. The bundled C libraries (DuckDB, SQLite, Lua, unixODBC, AWS-LC, and OpenSSL on Linux) are compiled from source, so no system libraries are needed. A clean build takes several minutes, mostly DuckDB:
- Debian/Ubuntu: `sudo apt install build-essential perl` (`perl` is used to build OpenSSL)
- macOS: `xcode-select --install`

**Verify installation**:
```bash
tinyetl --version
```

## Get Started in 30 Seconds

```bash
# File format conversion (auto-detects schemas)
tinyetl data.csv output.parquet
tinyetl data.json analysis.db
tinyetl report.xlsx report.csv

# Database to database 
tinyetl "postgresql://user:@host/db#users" "mysql://user:@host/db#users"

# Only the rows you need, selected on the source database
tinyetl "postgresql://user:@host/db" active_users.csv --source-query "SELECT * FROM users WHERE active"

# Transform while transferring, with SQL or Lua
tinyetl sales.csv totals.parquet --sql "SELECT region, SUM(revenue) AS revenue FROM source GROUP BY region"
tinyetl sales.csv results.db --transform "profit=row.revenue - row.costs; margin=profit / row.revenue"

# Large files stream with flat memory
tinyetl huge_dataset.csv output.parquet

# Download and convert web data
tinyetl "https://example.com/api/export" local_data.json --source-type=csv

# Run complex ETL jobs from configuration files
tinyetl run my_etl_job.yaml
```

## Usage
<div style="overflow-x: auto;">

```
A tiny ETL tool for moving data between sources

Usage: tinyetl [OPTIONS] [SOURCE] [TARGET]
       tinyetl <COMMAND>

Commands:
  run                      Run a job from a YAML configuration file
  generate-default-config  Generate a default YAML configuration example and output to STDOUT
  generate-config          Generate a YAML configuration file from CLI arguments and output to STDOUT
  help                     Print this message or the help of the given subcommand(s)

Arguments:
  [SOURCE]  Source connection string (file path or connection string)
  [TARGET]  Target connection string (file path or connection string)

Options:
      --all-text                   Load every column as text, as written: no type detection (empty CSV fields are NULL)
      --schema-file <FILE>         Path to schema file (YAML) to override auto-detection
      --batch-size <BATCH_SIZE>    Number of rows per batch [default: 10000]
      --preview <N>                Show first N rows and inferred schema without copying
      --dry-run                    Validate source/target without transferring data
      --log-level <LOG_LEVEL>      Log level: info, warn, error [default: info]
      --truncate                   Truncate target before writing (overrides append-first behavior)
      --transform-file <FILE>      Path to Lua file containing a 'transform' function
      --transform <EXPRESSIONS>    Inline transformation expressions (semicolon-separated, e.g., "new_col=row.old_col * 2; name=row.first .. ' ' .. row.last")
      --sql <SQL>                  SQL transform over all source rows, run in DuckDB (the rows are a table named `source`), e.g. "SELECT region, SUM(amount) AS total FROM source GROUP BY region"
      --source-type <TYPE>         Force source file type (csv, json, parquet, avro, xlsx, ...) - useful for URLs without clear extensions
      --source-query <SQL>         SQL query to read from a database source instead of a whole table (the URL then has no #table)
      --source-secret-id <ID>      Secret ID for source password (resolves to TINYETL_SECRET_{id})
      --dest-secret-id <ID>        Secret ID for destination password (resolves to TINYETL_SECRET_{id})
      --source-option <KEY=VALUE>  Source option, repeatable (e.g. delimiter=tab); the same keys as `options:` in YAML
      --target-option <KEY=VALUE>  Target option, repeatable (e.g. delimiter=|); the same keys as `options:` in YAML
      --summary <FORMAT>           Print the result (or the error) as one JSON object on stdout; logs go to stderr
  -q, --quiet                      Show only warnings and errors: no progress logs or progress bar
      --row-number <NAME>          Add a column NAME with each record's position in the source (1, 2, ...)
      --add-column <NAME=VALUE>    Add a column with the same text in every row, repeatable (e.g. _file_id=42)
      --validate-only              Read and check the whole source without loading it (no TARGET needed)
      --require-columns <COLUMNS>  Fail unless the source has these columns (comma-separated or repeated)
      --min-rows <N>               Fail unless the source has at least N rows (nothing is loaded)
      --expect-rows <N>            Fail unless the source has exactly N rows (nothing is loaded)
      --union-by-name              Appending to a DuckDB table: add the source's columns the table lacks
  -h, --help                       Print help
  -V, --version                    Print version
```

</div>

Basic usage examples:

```bash
# Local file operations
tinyetl data.csv output.db
tinyetl data.csv output.parquet
tinyetl data.csv output.avro
tinyetl data.json output.csv
tinyetl data.avro output.json
tinyetl events.jsonl events.parquet
tinyetl events.json.gz "postgresql://user:@localhost/mydb#events"
tinyetl orders.parquet orders.csv.gz
tinyetl "budget.xlsx#Q4" q4.csv
tinyetl "postgresql://user:@localhost/mydb#orders" orders.xlsx

# Download from web
tinyetl "https://example.com/data.csv" output.json
tinyetl "https://api.example.com/export" data.csv --source-type=csv

# Secure file transfer via SSH
tinyetl "ssh://user@server.com/data.csv" output.parquet

# Database operations
tinyetl data.csv "postgresql://user:pass@localhost/mydb#customers"
tinyetl data.csv "mysql://user:pass@localhost:3306/mydb#customers"
tinyetl "sqlite:///source.db#users" output.csv

# Cloud storage and warehouses
tinyetl s3://my-bucket/raw/orders.csv orders.parquet
tinyetl orders.parquet "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders"

# Data inspection and validation
tinyetl data.csv output.db --preview 10     # show rows and the inferred schema
tinyetl data.csv output.db --dry-run        # check connections and schema only

# Replace a table's rows instead of appending
tinyetl data.csv output.db --truncate

# Custom batch size
tinyetl data.csv output.db --batch-size 5000

# Apply inline transformations
tinyetl data.csv output.db --transform "full_name=row.first_name .. ' ' .. row.last_name; age_next_year=row.age + 1"

# Apply transformations from Lua file
tinyetl data.csv output.db --transform-file transform.lua
```

### Supported Data Sources and Targets

TinyETL supports two main categories of data sources and targets:

#### File-Based Sources (Multiple Protocols)

**File Formats:**
- **CSV** - Comma-separated values; tab, semicolon and pipe delimiters are detected, and `.tsv` files are tab-separated (see "CSV Delimiters" below)
- **JSON** - An array of objects. A `.json` file that starts with `{` is read as objects one after another, so JSON Lines saved as `.json`, pretty-printed objects back to back and a single object all work. Nested objects and arrays are kept as JSON: a `jsonb` column in PostgreSQL, nested in JSON output, compact JSON text in CSV and Parquet
- **JSON Lines** - One JSON object per line (`.jsonl`, `.ndjson`)
- **Whole records** - With `--source-option mode=record`, a JSON or JSON Lines source has one JSON column, `record`, holding each record as it is, instead of a column per key. A key that appears in some records only, or that an API adds later, never changes the table or breaks a load; query the fields in the database (`record->>'id'` in PostgreSQL, `record->>'$.id'` in DuckDB). Records can be objects, arrays or plain values. The record is stored as JSON, not as the line's exact text: whitespace goes, and numbers are written in their usual form (`1.10` becomes `1.1`). Add `--row-number` and `--add-column` for lineage beside it. Without `mode=record`, the columns come from the first 1000 records, and a key that first appears later is reported with a warning and not loaded (unless a schema file lists it)
- **Compressed files** - Add `.gz` (gzip) or `.zst` (Zstandard) to any file format: `data.csv.gz`, `events.jsonl.gz`, `trips.parquet.zst`. Sources are decompressed to a temporary file as they're read, targets are compressed when the transfer finishes. Works locally and over HTTP, SSH and S3
- **Parquet** - Columnar storage format (written with Snappy compression)
- **Avro** - Binary serialization format with schema evolution
- **Excel** - Reads `.xlsx`, `.xlsm`, `.xlsb`, `.xls` and OpenDocument `.ods`; writes `.xlsx`. Pick a sheet with `file.xlsx#Sheet` (see "Excel" below)

**Access Protocols:**
- **Local Files** - Direct file system access
  ```bash
  tinyetl data.csv output.json
  tinyetl data.csv output.avro
  tinyetl /path/to/file.parquet data.csv
  tinyetl data.avro output.json
  ```
- **HTTP/HTTPS** - Download from web servers (supports authentication and custom headers via endpoint options)
  ```bash
  tinyetl "https://example.com/data.csv" output.parquet
  tinyetl "https://api.example.com/export" data.csv --source-type=csv
  # For authenticated APIs, use --source-option or a YAML config (see HTTP Source Options section)
  ```
- **SSH/SCP** - Download a remote file with the system's `scp` (sources only; key-based login as configured for `ssh`)
  ```bash
  tinyetl "ssh://user@server.com/data/file.csv" output.json
  tinyetl "ssh://user@server.com:2222/remote/data.parquet" local.csv
  ```

- **Amazon S3** - Read and write single objects (also works with S3-compatible stores such as Cloudflare R2)
  ```bash
  tinyetl s3://my-bucket/raw/orders.csv orders.parquet
  tinyetl "postgres://user@host/db#orders" s3://my-bucket/exports/orders.parquet
  ```

**Protocol Features:**
- **file://** - Local file system (default for simple paths)
- **http://** and **https://** - Web downloads (sources only)
  - Basic and Bearer token authentication, and custom headers, via endpoint options
- **ssh://** - Downloads with the system's `scp` command, which must be installed (sources only)
- **s3://** - Amazon S3 and S3-compatible object storage, as both source and target
  - Credentials from `AWS_*` environment variables, IAM roles, or YAML options (see S3 Options section)
- **--source-type** parameter for format override (useful for URLs without clear extensions)

#### Database Sources

**Supported Databases:**
- **SQLite** - Embedded database
- **PostgreSQL** - Advanced open-source database
- **MySQL** - Popular relational database
- **SQL Server** - Native driver (`mssql://`), no ODBC driver needed
- **CrateDB** - Distributed SQL database, through `postgresql://` URLs
- **DuckDB** - Embedded analytical database optimized for OLAP workloads
- **ODBC** - Any database with an ODBC driver (tested: SQL Server, PostgreSQL, MySQL/MariaDB, SQLite)
- **Snowflake** - Cloud data warehouse; bulk loads through stage + `COPY INTO`

**Connection Examples:**
```bash
# SQLite
tinyetl "sqlite:///path/to/db.sqlite#table" output.csv
tinyetl data.csv "sqlite:///output.db#customers"

# PostgreSQL  
tinyetl "postgresql://user:@localhost/mydb#orders" output.parquet
tinyetl data.csv "postgresql://user:@localhost/mydb#customers"

# MySQL
tinyetl "mysql://user:@localhost:3306/mydb#products" output.json
tinyetl data.csv "mysql://user:@localhost:3306/mydb#sales"

# SQL Server (native)
tinyetl "mssql://sa:pass@localhost:1433/mydb#orders" output.parquet
tinyetl data.csv "mssql://sa:pass@localhost:1433/mydb#customers"

# CrateDB
tinyetl "postgresql://crate:@localhost/doc#orders" output.parquet
tinyetl data.csv "postgresql://crate:@localhost/doc#customers"

# DuckDB
tinyetl "products.duckdb#inventory" output.csv
tinyetl data.csv "analytics.duckdb#sales"

# Snowflake (key-pair auth; see "Snowflake" below)
tinyetl data.csv "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders"
tinyetl "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders" orders.parquet

# ODBC (any database with an ODBC driver; see "ODBC" below)
tinyetl data.csv "odbc://Driver={ODBC Driver 18 for SQL Server};Server=localhost;Database=mydb;UID=sa;PWD=MyPass123;TrustServerCertificate=yes#orders"
tinyetl "odbc://Driver={PostgreSQL Unicode};Server=localhost;Database=mydb;UID=user;PWD=pass#public.orders" output.csv
```

#### Source Type Override

When using HTTP/HTTPS or SSH protocols, URLs may not always indicate the file format clearly (e.g., API endpoints, URLs with query parameters). Use the `--source-type` parameter to explicitly specify the format:

```bash
# API endpoint that returns CSV data
tinyetl "https://api.example.com/export?format=csv&limit=1000" output.json --source-type=csv

# Google Drive download (no file extension in URL)
tinyetl "https://drive.google.com/uc?id=FILE_ID&export=download" data.csv --source-type=csv

# SSH file without clear extension
tinyetl "ssh://user@server.com/data/export_20241107" output.parquet --source-type=json

# Local files usually don't need source-type (auto-detected from extension)
tinyetl data.csv output.json  # No --source-type needed
```

**Supported source types:** `csv`, `tsv`, `json`, `jsonl`, `parquet`, `avro`, `xlsx` (and the other spreadsheet extensions above)

#### Endpoint Options

Some sources and targets take options: HTTP headers and authentication, S3 credentials, Snowflake keys, the CSV delimiter. Set them with `--source-option KEY=VALUE` / `--target-option KEY=VALUE` (repeat the flag for more), or under `options:` for the source or target in a YAML config. The keys are the same either way.

| Endpoint | Options |
|---|---|
| CSV / TSV files (local, HTTP, SSH, S3, compressed) | `delimiter`; sources also `infer_types` |
| JSON / JSON Lines sources (local, HTTP, SSH, S3, compressed) | `mode` (`columns` or `record`) |
| Excel sources (local, HTTP, SSH, S3, compressed) | `header_row` (the sheet row with the column names); `mode` (`table` or `grid`) |
| HTTP / HTTPS sources | `header.<Name>`, `auth.basic.username`, `auth.basic.password`, `auth.bearer` |
| S3 | `region`, `endpoint`, `access_key_id`, `secret_access_key`, `session_token`, `allow_http`, `path_style` |
| Snowflake | `private_key_path`, `private_key_passphrase`, `warehouse`, `role`, `load_method`, `stage_file_rows` |

An option the endpoint doesn't take is an error, so a misspelled key fails instead of being ignored. Other databases take no options; their settings go in the connection URL (for example PostgreSQL `?sslmode=require`).

#### CSV Delimiters

When reading a CSV file, TinyETL looks at its first lines and picks comma, tab, semicolon or pipe: the one that appears the same number of times on every line, outside quotes. Comma is the default when nothing fits. Files ending in `.tsv` are read and written tab-separated. Set the delimiter with the `delimiter` option, either a single character or `tab`. This works for local files, HTTP, SSH and S3:

```bash
tinyetl export.csv data.parquet                                 # pipe-delimited .csv: detected
tinyetl data.tsv out.csv                                        # tab in, comma out
tinyetl export.csv out.json --source-option "delimiter=;"       # skip detection
tinyetl data.parquet out.csv --target-option "delimiter=|"      # write pipes
```

#### Type Detection

CSV values (and JSON strings) are read as the text in the file, and each column's type comes from its first 1,000 values. A value is converted only when that keeps what it says:

| Text | Detected as |
|---|---|
| `42`, `-7`, ` 42 ` | Integer (padding is ignored) |
| `3.14`, `1.50`, `1.5e3`, `12345678901234567890` | Decimal, exactly: `1.50` keeps its scale, and a decimal with more digits than fit exactly (28 places) stays text |
| `1,234`, `12,345.67` | Integer / Decimal, when every group has three digits (US separators); `1.234,5` stays text |
| `01826`, `007`, `+15551234` | Text: codes, not quantities, so `01826` is never loaded as `1826` |
| `true`, `FALSE`, `True` | Boolean |
| `2024-01-15`, `1/15/2024`, `15.01.2024`, `Jan 15, 2024` | Date |
| `2024-01-15 10:30:00.123456`, `2024-01-15T10:30:00+02:00`, `1/15/2024 10:30 AM` | DateTime (in UTC) |
| `$1,234.50`, `45%`, `(123)`, `NaN`, `13:45`, `yes`, `N/A`, `NULL` | Text, as written |
| empty | NULL |

A column of values with one type gets that type; whole and fractional numbers together make a Decimal column, and dates with datetimes a DateTime column; any other mix is text. Numeric dates like `03/04/2024` read month first (4 March) unless a value in the same column only reads day first (`13/04/2024`): then the whole column is day first. A column that needs both orders is text.

Files: repeated header names get a suffix (`id`, `id_2`), an empty one becomes `column_N`; a row with fewer fields than the header gets NULLs, one with more is an error naming the line; a file that isn't UTF-8 is read as Windows-1252 (with a warning). Typed sources (Parquet, Avro, Excel, databases) keep their own types; `tests/type_detection` checks every source against a fixture of awkward values.

#### All-Text Mode

To land every column as text with no detection ("land raw, type later"), use `--all-text` (YAML `all_text: true`):

```bash
tinyetl export.csv "staging.duckdb#raw_orders" --all-text
```

Every column is created as text. Text from CSV and TSV files (and JSON strings) is kept exactly as written: nothing is trimmed or reformatted, so `01826`, `+44 20 7946`, `1,299.50`, `01/02/2024` and `  padded  ` arrive unchanged, and an empty field is NULL. Values that a source already types become their usual text: a JSON number `42` is `"42"` (`1.50` is `"1.5"`: JSON numbers have no trailing zeros once parsed), nested JSON is its JSON text, a database or Excel date is `2024-01-15`, a timestamp is RFC 3339 (`2024-01-15T10:30:00+00:00`), and an Excel number is its value (`1299.5`, not the cell's display format). It works with every source, `--sql` (the query sees text) and `--preview`. A [schema file](#schema-files) still types the columns it lists, and the rest are text.

For CSV only, the source option `infer_types=false` does the same.

To type some columns and keep others as text, list the text ones as `String` in a [schema file](#schema-files); the other columns are still detected.

### Excel

```bash
tinyetl sales.xlsx sales.csv                 # first sheet
tinyetl "sales.xlsx#Q4 2024" q4.parquet      # a named sheet
tinyetl "postgresql://user:@host/db#orders" "orders.xlsx#Orders"   # write; the sheet defaults to Sheet1
```

- **Reading:** the first row with a value is the header; blank header cells become `column_N` and repeated names get `_2`, `_3`, …. Rows with no values are skipped, including blank rows inside the table. The whole sheet is loaded into memory (the spreadsheet libraries read a sheet at once), so use CSV or Parquet for very large data.
- **Header row:** for a sheet with a title or notes above the table, `--source-option header_row=N` names the sheet row (1-based, as Excel numbers it) that holds the column names; the rows above it are skipped. An empty row N is an error. With `--all-text`, every column is text: text cells as written (`01826`), numbers as their value (`1299.5`, not the `$1,299.50` the cell displays), dates as `2024-01-15`:
  ```bash
  tinyetl "report.xlsx#Q4" "warehouse.duckdb#q4_raw" --source-option header_row=3 --all-text
  ```
- **Grid mode:** `--source-option mode=grid` reads a sheet that isn't a table (a form, a report with blocks in several places) as one row per non-empty cell, with the columns `sheet`, `row_num` and `col_num` (1-based, as Excel numbers them: C4 is row 4, column 3), `value` (text) and `cell_type` (`string`, `number`, `boolean`, `date`, `duration` or `error`). Without `#Sheet` it reads every sheet. A formula cell gives the value Excel last calculated (`2156.75`, not `=SUM(D4:D7)`); a number is its value, not its display format; a date is `2024-01-15` (`2024-01-15T10:30:00` with a time); an error cell is its code (`#DIV/0!`). A merged region is one row, for its top-left cell. Empty cells give no row. Query the cells with SQL afterwards, or with `--sql`:
  ```bash
  tinyetl "form.xlsx#Intake" "warehouse.duckdb#intake_cells" --source-option mode=grid --add-column _file_id=f-42
  ```
- **Types:** Excel stores every number as a double: whole numbers are read as integers, others as decimals. Date cells are read as dates, booleans as booleans, and text cells stay text (so `02134` keeps its leading zero). Error cells (`#N/A`, `#DIV/0!`) are read as NULL.
- **Writing:** produces an `.xlsx` with a bold header row; dates get a date format, and integers beyond ±2^53, which a double can't hold exactly, are written as text. Rows are streamed to a temporary file, so memory stays low. A sheet holds at most 1,048,576 rows; larger exports fail with a message. Writing replaces an existing file (it doesn't add a sheet to it).
- **S3 and HTTP:** `s3://bucket/report.xlsx` works as a source and a target; HTTP(S) URLs ending in a spreadsheet extension, or with `--source-type xlsx`, work as sources.

### Database Connection Strings

TinyETL uses standard database connection URLs with an optional table specification using the `#` separator.

#### PostgreSQL
```bash
# Basic format
postgresql://username:password@hostname:port/database#table_name

# Examples
tinyetl data.csv "postgresql://user:@localhost/mydb#customers"
tinyetl data.csv "postgresql://admin:@db.example.com:5432/analytics#sales_data"

# A table in another schema, and a connection parameter
tinyetl data.csv "postgresql://admin:@db.example.com/analytics?sslmode=require#staging.sales"
```
URL parameters such as `sslmode` go to the driver unchanged.

#### MySQL
```bash
# Basic format  
mysql://username:password@hostname:port/database#table_name

# Examples
tinyetl data.csv "mysql://user:@localhost:3306/mydb#customers"
tinyetl data.csv "mysql://admin:@db.example.com:3306/analytics#sales_data"

# Default table name is 'data' if not specified
tinyetl data.csv "mysql://user:@localhost:3306/mydb"  # Creates table named 'data'
```

#### SQLite
```bash
# File path (table name inferred from filename without extension)
tinyetl data.csv output.db              # Creates table named 'output'
tinyetl data.csv /path/to/database.db   # Creates table named 'database'

# Explicit table name using connection string format
tinyetl data.csv "sqlite:///path/to/database.db#custom_table"
```
When reading, column types come from the declared types (`INTEGER`, `VARCHAR(255)`, `DECIMAL(10,2)`, `DATETIME`, …). Columns declared `JSON` are read as JSON, including JSON stored as `BLOB`, unless sampled values aren't valid JSON, in which case they're read as text. Other `BLOB` values are read as text if they're valid UTF-8, and as hex otherwise.

#### SQL Server (native)
```bash
# Basic format (username and password are required)
mssql://username:password@hostname:port/database#table_name

# Examples
tinyetl data.csv "mssql://sa:MyPass123@localhost:1433/mydb#customers"
tinyetl "mssql://sa:MyPass123@localhost:1433/mydb#orders" orders.csv

# Verify the server's certificate (e.g. Azure SQL)
tinyetl data.csv "mssql://user:pass@myserver.database.windows.net/mydb?trust_server_certificate=false#customers"
```
Connections are encrypted, like ODBC Driver 18. Parameters: `encrypt=false` encrypts only the login; `trust_server_certificate=false` checks the server's certificate, which is trusted by default since most servers use a self-signed one. Percent-encode special characters in the password (`@` → `%40`, `:` → `%3A`, `/` → `%2F`).
Tables are in the login's default schema (usually `dbo`); `schema.table` names aren't supported by the native connector yet. For other schemas, Windows authentication or other driver features, use `odbc://` with Microsoft's ODBC driver (below).

#### CrateDB
```bash
# Basic format
postgresql://username:password@hostname:port/schema#table_name

# Examples
tinyetl data.csv "postgresql://user:@localhost/doc#customers"
tinyetl data.csv "postgresql://admin:@db.example.com:5432/analytics#sales_data"
```
TinyETL detects CrateDB and adapts to it:
- Decimal columns are `NUMERIC(38,10)`, since CrateDB needs a precision and scale
- Date columns are `TIMESTAMP WITH TIME ZONE`, since CrateDB can't store `DATE`
- JSON columns get the CrateDB type their values fit, chosen from the first batch of rows:
  - every value an object: `OBJECT(IGNORED)`, so its keys are queryable (`meta['k']`) even when a key holds a number in one row and text in another
  - every value an array of one element type: `ARRAY(TEXT)`, `ARRAY(BIGINT)`, `ARRAY(DOUBLE PRECISION)`, `ARRAY(BOOLEAN)`, `ARRAY(OBJECT(IGNORED))`, or nested (`ARRAY(ARRAY(BIGINT))`)
  - anything else (`[1, "a"]`, objects in some rows and arrays in others, plain values): `TEXT` holding the JSON
  - A later row that doesn't fit its column's type fails the load, with the column's name
- Existing tables keep their types: values load into `OBJECT` and `ARRAY` columns a table already has
- A load isn't a transaction (CrateDB has none), so a failed load can leave some rows behind. The table is refreshed when the load ends, so its rows are visible to the next query
- Reading: `OBJECT` and `ARRAY` columns are JSON (so CrateDB to CrateDB keeps them), `GEO_POINT` is `(longitude,latitude)` text, `IP` is text

`examples/30_cratedb` checks loading and reading against the `test_env` container.

#### DuckDB
```bash
# File path (table name inferred from filename without extension)
tinyetl data.csv output.duckdb              # Creates table named 'output'
tinyetl data.csv /path/to/analytics.duckdb   # Creates table named 'analytics'

# Explicit table name using # separator
tinyetl data.csv "analytics.duckdb#sales_data"

# Reading from DuckDB table
tinyetl "products.duckdb#inventory" output.csv
tinyetl "analytics.duckdb#daily_sales" report.parquet
```

#### ODBC

`odbc://` works with any database that has an ODBC driver. Everything after `odbc://` up to the last `#` is passed to the driver unchanged, and the text after `#` is the table (`table`, or `schema.table`).

```bash
# SQL Server (Microsoft ODBC Driver 18)
tinyetl data.csv "odbc://Driver={ODBC Driver 18 for SQL Server};Server=localhost,1433;Database=mydb;UID=sa;PWD=MyPass123;TrustServerCertificate=yes#customers"

# SQL Server with Windows Authentication
tinyetl data.csv "odbc://Driver={ODBC Driver 18 for SQL Server};Server=localhost\MSSQLSERVER01;Database=master;Trusted_Connection=Yes;TrustServerCertificate=Yes#customers"

# PostgreSQL (psqlODBC)
tinyetl "odbc://Driver={PostgreSQL Unicode};Server=localhost;Port=5432;Database=mydb;UID=user;PWD=pass#public.orders" orders.parquet

# MySQL / MariaDB (MariaDB Connector/ODBC also works with MySQL servers)
tinyetl data.csv "odbc://Driver={MariaDB Unicode};Server=localhost;Port=3306;Database=mydb;UID=user;PWD=pass#sales"

# SQLite (SQLite ODBC driver)
tinyetl data.csv "odbc://Driver={SQLite3};Database=/path/to/file.db#customers"

# A DSN configured in odbc.ini, or a driver library given by path
tinyetl "odbc://DSN=warehouse;UID=user;PWD=pass#facts" facts.csv
tinyetl data.csv "odbc://Driver=/opt/homebrew/lib/psqlodbcw.so;Server=localhost;Database=mydb;UID=user;PWD=pass#customers"
```

How it works:
- **Reading** runs one `SELECT * FROM <table>` and streams the rows. Column types come from the driver, so integers, decimals, booleans and dates keep their types
- **Writing** creates the table if it doesn't exist, using column types for the database the driver reports: SQL Server, PostgreSQL, MySQL/MariaDB and SQLite get the same types as TinyETL's native connectors; other databases get standard ANSI SQL types (`VARCHAR(4000)`, `BIGINT`, `DECIMAL(38,10)`, `BOOLEAN`, `DATE`, `TIMESTAMP`). To control the types, create the table yourself first. Rows are inserted in batches with ODBC parameter arrays inside one transaction, committed at the end
- Identifiers are quoted the way the driver reports (`"name"` for most databases, `` `name` `` for MySQL)
- Text is exchanged with the driver as UTF-16, so any Unicode text works

Tested with SQL Server (ODBC Driver 18), PostgreSQL (psqlODBC), MySQL (MariaDB Connector/ODBC) and SQLite (SQLite ODBC Driver); see `test_env/odbc/`. Other databases (Oracle, DB2, Snowflake, …) should work through the ANSI fallback but haven't been tested.

**ODBC Driver Requirements:**

TinyETL includes the ODBC driver manager, so you only need the driver for your database. You do not need to install unixODBC.
- **Windows**: Drivers are typically pre-installed or available via vendor installers. TinyETL uses the driver manager built into Windows. Non-ASCII text on Windows hasn't been tested yet
- **macOS**: Install drivers via Homebrew (e.g. `brew install microsoft/mssql-release/msodbcsql18`, `brew install psqlodbc`). TinyETL finds drivers registered in Homebrew's `odbcinst.ini` automatically. Oracle's MySQL Connector/ODBC for macOS is built for the iODBC driver manager and needs `libiodbc` installed; the MariaDB driver doesn't
- **Linux**: Install drivers via your package manager (`apt install odbc-postgresql odbc-mariadb libsqliteodbc`, Microsoft's `msodbcsql18`). Drivers registered by file name in `/etc/odbcinst.ini`, as Debian and Ubuntu do, are found in `/usr/lib/<arch>/odbc/` when you name them with `Driver=`. For a DSN in `odbc.ini`, give its `Driver` as a full library path (or set `LD_LIBRARY_PATH=/usr/lib/<arch>/odbc`)
- Drivers and DSNs are read from `odbcinst.ini` / `odbc.ini` in `/etc`, or from the directory in the `ODBCSYSINI` environment variable if set. You can also skip registration and give the driver's library path: `Driver=/path/to/libdriver.so`

**Important ODBC Notes:**
- Always quote ODBC connection strings to prevent shell interpretation
- Put values containing `;` in braces, e.g. `PWD={pa;ss}`
- The database must exist before using TinyETL
- For SQL Server driver names: `ODBC Driver 18 for SQL Server` (latest), `ODBC Driver 17 for SQL Server`, or `SQL Server` (older). Driver 18 encrypts by default; add `TrustServerCertificate=yes` for servers with self-signed certificates

#### Snowflake

```bash
# Format
snowflake://user[:password]@account/database/schema?warehouse=WH[&role=ROLE]#table

# Load a file into a table (created if it doesn't exist)
export SNOWFLAKE_PRIVATE_KEY_PATH=~/.snowflake/rsa_key.p8
tinyetl orders.csv "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders"

# Replace the table's rows instead of appending
tinyetl orders.csv "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders" --truncate

# Export a table (or schema.table / database.schema.table)
tinyetl "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#orders" orders.parquet
```

- **Account:** the account identifier, `ORGNAME-ACCOUNTNAME` (or a legacy locator such as `xy12345.us-east-1`). `SELECT CURRENT_ORGANIZATION_NAME() || '-' || CURRENT_ACCOUNT_NAME()` shows it
- **Authentication:** use key-pair authentication; Snowflake is phasing out password-only sign-in, especially for service users. Point TinyETL at an unencrypted or passphrase-protected PKCS#8 private key with `SNOWFLAKE_PRIVATE_KEY_PATH` (and `SNOWFLAKE_PRIVATE_KEY_PASSPHRASE`), or with the `private_key_path` / `private_key_passphrase` options in a YAML config. Alternatively, put a password or programmatic access token in the URL, or pass it with `--source-secret-id` / `--dest-secret-id`. A key wins over a password
- **Loading:** rows are written to Zstandard-compressed CSV files (several times smaller than gzip, since the upload is usually the slow part), uploaded to the table's own stage (`@%table`, so no `CREATE STAGE` privilege is needed) and loaded with one `COPY INTO` at the end. The load, and the `DELETE` for `--truncate`, run in one transaction: if anything fails, the table keeps its old rows. Memory use stays flat, since each staged file (500,000 rows by default) is uploaded as soon as it's full
- **Azure and Google Cloud accounts:** TinyETL can only upload to stages on AWS-hosted accounts so far. On other clouds it detects this and loads with batched `INSERT` statements instead, which works but is slower and uses more warehouse time. Reading works on every cloud
- **Reading** streams the result of `SELECT * FROM <table>`. NUMBER, FLOAT, BOOLEAN, DATE, TIMESTAMP and VARIANT/OBJECT/ARRAY (as JSON) keep their types; other types are read as text
- **Names:** plain names (letters, digits, `_`, `$`) are left unquoted, so Snowflake stores them upper-case: a CSV column `customer_id` becomes `CUSTOMER_ID`, which you can query as `customer_id`, and reading the table back gives `CUSTOMER_ID`. Names with other characters are quoted and keep their exact case
- **Column types for new tables:** `VARCHAR`, `NUMBER(38,0)`, `NUMBER(38,10)`, `BOOLEAN`, `DATE`, `TIMESTAMP_NTZ` (TinyETL's timestamps are UTC) and `VARIANT` for JSON. To choose your own types, create the table first

Endpoint options for Snowflake (`--source-option` / `--target-option`, or `options:` in a job file):

| Option | Default | Meaning |
|---|---|---|
| `private_key_path` | `SNOWFLAKE_PRIVATE_KEY_PATH` | Private key for key-pair auth |
| `private_key_passphrase` | `SNOWFLAKE_PRIVATE_KEY_PASSPHRASE` | Passphrase of an encrypted key |
| `warehouse`, `role` | from the URL | Override the URL's values |
| `load_method` | `auto` | `auto` (stage on AWS, INSERT elsewhere), `stage` or `insert` |
| `stage_file_rows` | `500000` | Rows per staged file |

See [`examples/22_snowflake`](examples/22_snowflake/) for a complete setup, from creating a key pair to a test run.

**Important Notes:**
- Tables are created if they don't exist; the database (and schema) must already exist
- Existing tables are appended to; `--truncate` replaces their rows
- Each load runs in one transaction (PostgreSQL, MySQL, SQLite, DuckDB, SQL Server, ODBC, Snowflake): if the transfer fails, the table keeps its previous rows, including with `--truncate`. CrateDB has no transactions, so a failed load there can leave a partial table
- Reading runs one `SELECT * FROM <table>` and streams the rows, so memory stays flat for any table size
- DuckDB is optimized for analytical (OLAP) workloads and offers better performance than SQLite for aggregations
- Connection strings should be quoted to prevent shell interpretation
- Default ports: PostgreSQL (5432), CrateDB (5432), MySQL (3306)

### Source Queries

Read the result of a SQL query instead of a whole table with `--source-query` (YAML: `source_query`). The query runs on the source database, so filtering, joins and aggregation happen there and only the result crosses the network. Leave the `#table` off the source:

```bash
# Yesterday's orders from PostgreSQL to Parquet
tinyetl "postgresql://user@host/shop" orders.parquet \
  --source-query "SELECT id, customer_id, total FROM orders WHERE created_at >= now() - interval '1 day'"

# A join and an aggregate from SQL Server into Snowflake
tinyetl "mssql://user:pass@host/erp" "snowflake://LOADER@MYORG-MYACCOUNT/ANALYTICS/RAW?warehouse=LOAD_WH#daily_sales" \
  --source-query "SELECT o.day, c.region, SUM(o.amount) AS amount FROM orders o JOIN customers c ON c.id = o.customer_id GROUP BY o.day, c.region"
```

```yaml
source: postgresql://user:${DB_PASSWORD}@host/shop
source_query: |
  SELECT id, customer_id, total
  FROM orders
  WHERE created_at >= now() - interval '1 day'
target: s3://my-bucket/orders/latest.parquet
```

- Works with PostgreSQL (and CrateDB), MySQL, SQL Server, SQLite, DuckDB, ODBC and Snowflake. Use the database's own SQL dialect; the query runs as written, including `WITH` and `ORDER BY`
- Column types come from the database where it can describe a query (SQL Server, DuckDB, ODBC, Snowflake), and otherwise from the first rows of the result, as for tables
- To get the column types, PostgreSQL and MySQL run the query once with a `LIMIT` before reading it in full, so an expensive query does some of its work twice. The other databases describe the query, or read the sample from the same run
- There's no row count up front, so the progress bar doesn't show a percentage
- For ODBC, the whole text after `odbc://` is the connection string

### Secure Password Management

TinyETL provides secure methods for handling database passwords to avoid exposing sensitive credentials in command-line arguments or shell history.

#### Environment Variables (Recommended)

Instead of including passwords directly in connection strings, use environment variables and use the `--source-secret-id` and `--dest-secret-id` parameters:

```bash
# Set custom environment variables
export TINYETL_SECRET_prod_db="production_password"
export TINYETL_SECRET_dev_db="development_password"

# Use explicit secret IDs
tinyetl "postgres://user@prod.example.com/db#orders" \
        "mysql://user@dev.example.com:3306/testdb#orders" \
        --source-secret-id prod_db \
        --dest-secret-id dev_db
```

**How it works:** `--source-secret-id ID` reads the environment variable `TINYETL_SECRET_ID` and sets it as the password in the source URL (`--dest-secret-id` does the same for the target). The ID is any name you choose, such as `prod_db`. It works for URL-style connection strings (`postgres://`, `mysql://`, `mssql://`, `snowflake://`); for `odbc://`, put the password in the connection string or a DSN, and for S3 use the AWS variables.


#### Security Warnings

TinyETL automatically detects when passwords are included in CLI parameters and warns you:

```bash
# This will show a security warning:
tinyetl data.csv "mysql://user:password123@localhost/db#table"
WARN Warning: Using passwords in CLI parameters for target is insecure. Consider using --source-secret-id / --dest-secret-id.
```

**Security Best Practices:**
- ✅ Use environment variables for passwords
- ✅ Use explicit secret IDs for multiple environments
- ✅ Keep connection strings in CI/CD without embedded passwords
- ❌ Avoid putting passwords directly in connection strings
- ❌ Avoid storing passwords in shell scripts or command history

### Scripting: Summary and Exit Codes

For a script or a pipeline step that runs TinyETL, `--summary json` (YAML `summary: json`) prints one line of JSON on stdout when the run ends, and the logs go to stderr instead, so stdout holds only the result:

```bash
tinyetl orders.csv "warehouse.duckdb#orders" --summary json
```

```json
{"status":"ok","version":"0.14.0","source":"orders.csv","target":"warehouse.duckdb#orders","table":"orders","rows_read":1200,"rows_written":1200,"rows_filtered":0,"nulled_values":0,"columns":[{"name":"id","type":"integer","nullable":true},{"name":"code","type":"string","nullable":true}],"duration_ms":84}
```

- `rows_read`: rows read from the source (with `--sql`, the query's result rows)
- `rows_filtered`: rows a Lua transform file dropped by returning `nil`
- `nulled_values`: values a schema file's `on_mismatch: null` turned into NULL
- `columns`: the columns written, with their types (`string`, `integer`, `decimal`, `boolean`, `date`, `datetime`, `json`)
- With `--dry-run`, the result also has `"dry_run": true` and `estimated_rows`. `--summary` can't be combined with `--preview`, which prints its table on stdout.

A failed run prints the same kind of object, with the stage that failed:

```json
{"status":"error","version":"0.14.0","source":"orders.csv","target":"warehouse.duckdb#orders","stage":"validate","error":"Data validation error: Column 'code' value 'BAD' does not match pattern '^C[0-9]{4}$'","exit_code":3,"rows_written":400,"duration_ms":15}
```

`rows_written` there counts rows written before the failure, which were then rolled back. The error also goes to stderr as `Error: ...`, as without `--summary`.

| Exit code | Meaning | Stages |
|-----------|---------|--------|
| 0 | Success | |
| 1 | Another error | |
| 2 | Settings: flags, the job file, an unknown option, a missing secret, an unknown sheet, an added column whose name the source already has | `config` |
| 3 | The source: opening or reading it, schema inference, schema file checks, a transform | `source_connect`, `schema`, `read`, `validate`, `transform` |
| 4 | The target: opening it, creating or writing the table, committing | `target_connect`, `write`, `commit` |

Command-line usage errors from the argument parser (an unknown flag) also exit with 2, with clap's message on stderr.

**A failed load changes nothing.** Each run loads in one transaction: if it fails, the rows it wrote are rolled back, a table it created is removed, and with `--truncate` the old rows stay. On SQLite, DuckDB, PostgreSQL and SQL Server the `CREATE TABLE` is part of the transaction; on MySQL, Snowflake and ODBC, where creating a table commits at once, TinyETL drops the table it created. CrateDB has no transactions: a table the run created is dropped, but rows written into an existing table before the failure stay. File targets (CSV, JSON, Parquet, Avro, Excel) write to a temporary file that replaces the target only when the run succeeds.

`--quiet` (`-q`) hides the progress logs and the progress bar, with or without `--summary`; warnings and errors still show on stderr. Connection strings in logs and in the summary have their passwords replaced by `***`.

### Checking a File Before Loading

`--validate-only` (YAML `validate_only: true`) reads the whole source and runs every check a load would (the schema file, `--sql` or a Lua transform, and the checks below) without loading anything. It needs no target; one given isn't opened. With `--summary json` it reports the same result as a load, with `"validate_only": true`, `rows_read` and the columns:

```bash
tinyetl incoming/orders.csv --validate-only --require-columns id,email --min-rows 1 --summary json
```

- `--require-columns a,b` (YAML `require_columns: [a, b]`): fail unless the source has these columns. Checked before any row is read; the error names the missing ones and suggests a column that differs only in case or spaces.
- `--min-rows N` (YAML `min_rows: N`): fail unless the source has at least N rows. `--min-rows 1` rejects an empty file (a header alone is empty).
- `--expect-rows N` (YAML `expect_rows: N`): fail unless the source has exactly N rows, for files that arrive with a count.

These checks work on normal loads too. The row counts are checked after the last row and before the commit, so a load that fails them loads nothing. A failed check is stage `validate`, exit code 3. Rows count as read from the source, before a Lua filter or `--sql`.

### Several Files into One Table

A load into an existing table appends (or replaces the rows, with `--truncate`). Columns are matched by name, so the file's columns can come in any order, and a table column the file doesn't have gets NULL. A file column the table doesn't have is an error, unless `--union-by-name` (YAML `union_by_name: true`) adds it to the table (DuckDB targets):

```bash
for f in exports/*.csv; do
  tinyetl "$f" "lake.duckdb#events" --all-text --union-by-name --add-column _file="$f" || exit 1
done
```

The table's existing columns keep their types: a value is converted to the column's type when it can be (a number into a text column, `"42"` into an integer one), and a value that can't be fails the load, naming the column. With `--all-text` every column is text, so files never disagree on types. Added columns are part of the load's transaction, so a failed load doesn't add them.

### Lineage Columns

To record where each row came from, add columns as the rows are loaded:

```bash
tinyetl orders.csv "warehouse.duckdb#orders" \
  --row-number _row_num \
  --add-column _file_id=batch-0042 \
  --add-column _loaded_at=2026-11-30T12:00:00Z
```

- `--row-number NAME` (YAML `row_number: NAME`): an integer column with each record's position in the source, 1 for the first record after the header. A quoted CSV field over several lines is still one record. Rows are numbered as they're read, so a Lua filter or `--sql` keeps the source positions.
- `--add-column NAME=VALUE`, repeatable (YAML `add_columns:`, a map kept in order): a column with the same text in every row. A [schema file](#schema-files) can give it a type, e.g. `_loaded_at` as `datetime`.

The added columns come after the source's columns and are never NULL. A name the source already has is an error (exit 2). With `--all-text` the row number stays an integer.

```yaml
row_number: _row_num
add_columns:
  _file_id: ${FILE_ID}
  _loaded_at: ${LOADED_AT}
```

## Data Transformations

Reshape data on the way from source to target, with SQL or Lua:

- **SQL** (`--sql`) sees the whole dataset: filters, aggregates, joins, window functions, `DISTINCT`, `ORDER BY`. It runs in DuckDB, which is built into TinyETL
- **Lua** (`--transform`, `--transform-file`) works one row at a time, streaming: add or change columns, drop rows

A job uses one or the other. To filter a database table before it leaves the database, use a [source query](#source-queries) instead (or as well).

### SQL Transforms

The source's rows are a table named `source`:

```bash
# Totals per region
tinyetl sales.csv totals.parquet \
  --sql "SELECT region, COUNT(*) AS orders, SUM(amount) AS total FROM source GROUP BY region"

# Running totals with a window function, into PostgreSQL
tinyetl sales.csv "postgresql://user@host/db#sales_running" \
  --sql "SELECT *, SUM(amount) OVER (PARTITION BY region ORDER BY day) AS running_total FROM source"

# Deduplicate, keeping the latest row per id
tinyetl events.jsonl latest.csv \
  --sql "SELECT * FROM source QUALIFY row_number() OVER (PARTITION BY id ORDER BY updated_at DESC) = 1"

# Reach into nested JSON (GH Archive events)
tinyetl 2015-01-01-15.json.gz pushes.csv \
  --sql "SELECT actor->>'login' AS login, SUM(CAST(payload->>'size' AS INT)) AS commits FROM source WHERE type = 'PushEvent' GROUP BY 1 ORDER BY 2 DESC"
```

```yaml
source: sales.csv
target: totals.parquet
sql: |
  SELECT region, COUNT(*) AS orders, SUM(amount) AS total
  FROM source
  GROUP BY region
```

- The query is [DuckDB SQL](https://duckdb.org/docs/sql/introduction), with its functions for text, dates, JSON (`->>`, `json_extract`) and lists. Column types come from the query's result
- **How it runs:** every source row is first loaded into a temporary DuckDB database (in the system temp directory, `TMPDIR`), then the query runs once and its result is written to the target. DuckDB spills to disk, so memory stays bounded, but the temp directory needs free space for a copy of the data. 1M rows grouped into 50 totals take about 1.6 s and 120 MB of memory on a laptop
- Decimals stay exact (`SUM` of money doesn't pick up float noise). Lists, structs and maps in the result become JSON
- A schema file (`--schema-file`) checks the source rows before they're loaded; the query's result isn't checked against it
- `--preview` and `--dry-run` load the source and run the query, so a mistake in the SQL shows up before anything is written

### Lua: Inline Transformations


Use the `--transform` option with semicolon-separated expressions. **All original columns are automatically preserved**, and you can add new columns or override existing ones:

```bash
# Add a new column while keeping all existing columns
tinyetl users.csv output.db --transform "full_name=row.first_name .. ' ' .. row.last_name"

# Multiple transformations (original columns + new calculated columns)
tinyetl sales.csv output.db --transform "total=row.quantity * row.price; profit=total * 0.3; year=2024"

# Override existing columns and add new ones
tinyetl data.csv output.db --transform "email=string.lower(row.email); age_group=row.age < 30 and 'young' or 'mature'"
```

### Lua Files

For complex transformations, create a Lua file with a `transform` function. **Note**: With Lua files, you have full control over which columns to include. Only columns explicitly returned are kept:

**transform.lua:**
```lua
function transform(row)
    -- Create result table
    local result = {}
    
    -- Explicitly copy fields you want to keep
    result.id = row.id
    result.created_at = row.created_at
    
    -- Create new calculated fields
    result.full_name = row.first_name .. ' ' .. row.last_name
    result.total_amount = row.quantity * row.unit_price
    result.discount = result.total_amount > 100 and result.total_amount * 0.1 or 0
    result.final_amount = result.total_amount - result.discount
    
    -- String processing
    if row.email then
        result.email_domain = row.email:match('@(.+)')
        result.is_business_email = result.email_domain:find('%.com$') and true or false
    end
    
    -- Date manipulation (dates come as RFC3339 strings)
    if row.birth_date then
        local year = tonumber(row.birth_date:match('^(%d%d%d%d)'))
        result.age = 2024 - year
        result.generation = year < 1980 and 'Gen X' or year < 1997 and 'Millennial' or 'Gen Z'
    end
    
    return result
end
```

```bash
tinyetl data.csv output.db --transform-file transform.lua
```

### Lua in YAML Job Files

```yaml
# Assignments, one per line (or separated by ";"), like --transform
transform: |
  full_name = row.first_name .. ' ' .. row.last_name
  total_amount = row.quantity * row.unit_price
  profit = total_amount * 0.3

# Or a Lua file, like --transform-file
transform_file: transform.lua
```

Job files from earlier versions, with `transform: { type: script|inline|file, value: ... }` under `options:`, still work.

### Lua Transformation Rules

1. **Schema Inference**: The output schema is determined by the first transformed row
2. **Column Preservation**: For assignments (`--transform`, YAML `transform`), all original columns are preserved, and each assignment can use the ones before it by name (`total=row.qty * row.price; profit=total * 0.3`)
3. **Column Override**: Transformations can override existing columns with new values
4. **New Columns**: New columns returned by transform are added to the target schema  
5. **Column Filtering**: For Lua files, only columns returned by the transform function are kept
6. **Row Filtering**: Return `nil` or empty table `{}` from Lua functions to filter out rows
7. **Type Conversion**: Lua values are converted back to TinyETL types (see below)
8. **Error Handling**: Transformation errors stop the process with clear error messages

### Available Data Types

- **Strings**: `"text"` or `'text'`
- **Numbers**: `42`, `3.14` (Lua integers become integers, other numbers become decimals)
- **Booleans**: `true`, `false`
- **Null**: `nil` (becomes NULL in target)
- **Dates**: Passed to Lua as RFC 3339 strings (`2024-01-15T10:30:00+00:00`), returned as strings
- **JSON**: Passed to Lua as JSON text

### Lua Built-ins Available

- String functions: `string.find()`, `string.match()`, `string.gsub()`, concatenation with `..`
- Math functions: `math.floor()`, `math.ceil()`, `math.abs()`, basic operators
- Logic: `and`, `or`, `not`, conditional expressions
- Pattern matching with string methods

### Row Filtering (Lua Files Only)

You can filter out rows by returning `nil` or an empty table `{}` from your transform function:

```lua
function transform(row)
    -- Filter out rows with missing data
    if not row.email or row.email == "" then
        return nil  -- Remove this row
    end
    
    -- Filter by conditions
    if row.age and row.age < 18 then
        return nil  -- Remove minors
    end
    
    -- Filter out test data
    if row.country ~= "United States" then
        return nil  -- Keep only US records
    end
    
    -- Transform and return the row
    row.full_name = row.first_name .. ' ' .. row.last_name
    return row
end
```

**Note**: Inline expressions (`--transform`) always preserve all rows. Row filtering only works with Lua files (`--transform-file`).

### Transform Examples

```bash
# Clean and standardize phone numbers
tinyetl contacts.csv clean_contacts.db --transform "clean_phone=row.phone:gsub('[^%d]', '')"

# Category mapping
tinyetl products.csv categorized.db --transform "category=row.price < 50 and 'budget' or row.price < 200 and 'standard' or 'premium'"

# Extract year from date and calculate age
tinyetl people.csv processed.db --transform "birth_year=tonumber(row.birth_date:match('^(%d%d%d%d)')); age=2024 - birth_year"

# Filter and transform with Lua file (removes invalid rows)
tinyetl messy_data.csv clean_data.db --transform-file filter.lua

# Preview transformations before applying
tinyetl data.csv output.db --transform "total=row.qty * row.price" --preview 5
```

## Schema Files

A schema file sets column types and validates rows (`--schema-file schema.yaml`). The columns it lists get their declared type; columns it doesn't list are still inferred. A `String` column keeps the source text exactly as written (`01826`, `012345`, `3/4/2021`, `true`), and for the other types the source text is parsed as the declared type.

### Schema File Format

Create a YAML file defining your expected schema. Here's the complete format:

> **📝 Note on Schema Inference:** When TinyETL automatically infers schema from your data, all columns are marked as `nullable: true` by default. This is a safety measure for ETL operations—sample data may not represent all possible values in your dataset. If you need `NOT NULL` constraints or other strict validation, you must provide an explicit schema file.
>
> **How types are inferred:** see [Type Detection](#type-detection). While copying, every value is converted to its column's type: numbers in a text column become text, text that parses in a numeric, boolean, date or JSON column is converted, and blank values in non-text columns become NULL. A later value that can't be converted (`abc` in an integer column) is written unchanged where the target allows it (files, SQLite) and fails with the column name on typed databases such as PostgreSQL. Use a schema file to fix the types up front.

**schema.yaml:**
```yaml
columns:
  - name: "id"
    type: "Integer"
    nullable: false
    
  - name: "email"
    type: "String"
    nullable: false
    pattern: '^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$'
    
  - name: "age"
    type: "Integer" 
    nullable: true
    default: 0
    
  - name: "salary"
    type: "Decimal"
    nullable: true
    
  - name: "is_active"
    type: "Boolean"
    nullable: false
    default: true
    
  - name: "created_at"
    type: "DateTime"
    nullable: true
    pattern: '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}'
```

### Supported Data Types

Type names are case-insensitive:

- **String** - Text values, supports regex pattern validation
- **Integer** - Whole numbers (64-bit signed)
- **Decimal** - Exact decimal numbers (`rust_decimal`, up to 28 significant digits)
- **Boolean** - `true` / `false`
- **Date**, **DateTime** - Dates and timestamps (values are UTC)
- **Json** - JSON values; text in a Json column is parsed as JSON

### Schema Field Properties

| Property | Type | Required | Description |
|----------|------|----------|-------------|
| `name` | String | ✅ | Column name (must match source data) |
| `type` | String | ✅ | Data type: String, Integer, Decimal, Boolean, Date, DateTime, Json |
| `nullable` | Boolean | ❌ | Allow null/empty values (default: true) |
| `pattern` | String | ❌ | Regex pattern for validation (Text/DateTime types) |
| `default` | Any | ❌ | Default value when field is missing or null |
| `on_mismatch` | String | ❌ | For this column, what to do with a value that doesn't parse as its type (overrides the file's `on_mismatch`) |

`on_mismatch` can also be set once for the whole file, next to `columns:`:

```yaml
on_mismatch: fail        # the default: stop the transfer
# on_mismatch: null      # write NULL, and report how many values were replaced
# on_mismatch: raw       # keep the source text where the target allows it (files, SQLite)
columns:
  - name: "amount"
    type: "Decimal"
    on_mismatch: null
```

### Validation Behavior

**Type Checking:**
- Source text is parsed as the column's declared type: `42` in an Integer column, `true`/`false` in a Boolean column, a date in a Date or DateTime column, JSON text in a Json column. Numbers with leading zeros (`007`) don't parse as numbers
- A `String` column keeps the source text as written; values that are already typed (a JSON number, a Parquet integer) become text
- A value that doesn't parse (`yes` in a Boolean column, `abc` in an Integer column) stops the transfer with the column name and the value, unless `on_mismatch` is `null` or `raw`

**Null Handling:**
- Missing fields use `default` value if specified
- Null/empty values use `default` value if specified  
- If `nullable: false`, null values without defaults cause validation errors

**Pattern Validation:**
- Regex patterns are checked against the source text, before it's parsed, so a DateTime column's pattern sees the text as written
- Validation failures stop processing with clear error messages
- Write patterns in single quotes (`pattern: '^\d{4}$'`): in double-quoted YAML strings, `\d` is an invalid escape

**Error Handling:**
- Schema validation errors halt processing immediately
- Clear error messages indicate field name, expected type, and actual value
- Pattern validation failures show the expected regex pattern

### Schema Examples

**Customer Data Schema:**
```yaml
columns:
  - name: "customer_id"
    type: "Integer"
    nullable: false
    
  - name: "full_name"
    type: "String"
    nullable: false
    
  - name: "email"
    type: "String"
    nullable: false
    pattern: '^[\w\.-]+@[\w\.-]+\.[a-zA-Z]{2,}$'
    
  - name: "phone"
    type: "String"
    nullable: true
    pattern: '^\+?[1-9]\d{1,14}$'  # E.164 format
    
  - name: "registration_date"
    type: "DateTime"
    nullable: false
    pattern: '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}'
    
  - name: "is_premium"
    type: "Boolean"
    nullable: false
    default: false
    
  - name: "credit_limit"
    type: "Decimal"
    nullable: true
    default: "0.00"
```

**Sales Data Schema:**
```yaml
columns:
  - name: "order_id"
    type: "String"
    nullable: false
    pattern: '^ORD-\d{8}$'  # Format: ORD-12345678
    
  - name: "quantity"
    type: "Integer"
    nullable: false
    default: 1
    
  - name: "unit_price"
    type: "Decimal" 
    nullable: false
    
  - name: "discount_rate"
    type: "Decimal"
    nullable: true
    default: "0.0"
    
  - name: "total_amount"
    type: "Decimal"
    nullable: false
    
  - name: "order_date"
    type: "DateTime"
    nullable: false
```

### Command Examples

```bash
# Basic schema validation
tinyetl customer_data.csv clean_customers.db --schema-file customer_schema.yaml

# Schema validation with preview
tinyetl large_import.csv target.db --schema-file validation.yaml --preview 5

# Combined schema validation and transformations
tinyetl sales_export.csv analytics.db \
  --schema-file sales_schema.yaml \
  --transform "profit_margin=(row.total_amount - row.cost) / row.total_amount"

# Validate API data before processing
tinyetl "https://api.example.com/export" local_data.db \
  --source-type=csv \
  --schema-file api_schema.yaml
```

### Integration with Transformations

Schema validation occurs **before** transformations, ensuring input data quality:

```bash
# Validate input, then transform 
tinyetl raw_sales.csv processed.db \
  --schema-file sales_schema.yaml \
  --transform "profit=row.total_amount * 0.3; order_year=tonumber(row.order_date:match('^(%d%d%d%d)'))"
```

**Validation Flow:**
1. **Load schema** from YAML file
2. **Validate each row** against schema (type checking, patterns, nullability)
3. **Apply defaults** for missing/null fields
4. **Apply transformations** to validated data
5. **Transfer** to target

### Use Cases

- **Data Quality Assurance**: Ensure incoming data meets quality standards
- **API Integration**: Validate data from external APIs before processing
- **ETL Pipelines**: Enforce consistent schemas across pipeline stages
- **Data Contracts**: Define and enforce data format agreements
- **Migration Validation**: Ensure data integrity during system migrations

## YAML Job Files

For complex ETL jobs, TinyETL supports YAML configuration files that make your data pipelines more maintainable and version-controllable:

```bash
# Run ETL job from configuration file
tinyetl run config.yaml
```

A job file needs only a source and a target:

```yaml
source: sales.csv
target: postgres://etl:${DB_PASSWORD}@localhost/analytics#sales
```

Every other key is optional and has the name of a command-line flag: `batch_size` is `--batch-size`, `transform_file` is `--transform-file`. A key TinyETL doesn't know is an error, so a typo fails instead of being ignored. `tinyetl generate-config <SOURCE> <TARGET> [OPTIONS]` turns a command line into a job file, and `tinyetl generate-default-config` prints this annotated example:

```yaml
# TinyETL job file. Run it with: tinyetl run job.yaml
#
# Only source and target are required. Every other key is optional and has the
# name of a command-line flag (batch_size is --batch-size). Unknown keys are an
# error. ${VAR} inserts an environment variable, ${VAR:-default} a default when
# it isn't set. Generate a job from a command line with:
#   tinyetl generate-config <SOURCE> <TARGET> [OPTIONS] > job.yaml

source: employees.csv                  # a file, URL or database connection string
target: postgres://etl:${DB_PASSWORD:-etl}@localhost/hr#employees

# A source or target with options (see "Endpoint Options" in the README):
# source:
#   uri: https://example.com/export.csv
#   options:
#     auth.bearer: ${API_TOKEN}
#     delimiter: ";"

# source_query: SELECT * FROM orders WHERE paid   # a database source's query, instead of #table
# truncate: true                       # replace the target's rows instead of appending
# union_by_name: true                  # appending to DuckDB: add columns the table lacks
# batch_size: 10000                    # rows per batch
# schema_file: employees_schema.yaml   # column types and validation, instead of inference
# source_type: csv                     # when the source has no file extension
# preview: 10                          # show 10 rows and stop
# dry_run: true                        # check the source and schema, write nothing
# all_text: true                       # every column as text, as written (no type detection)
# log_level: warn                      # info, warn or error
# summary: json                        # print the result or error as JSON on stdout
# quiet: true                          # no progress output, only warnings and errors
# row_number: _row_num                 # add each record's position in the source
# add_columns:                         # add columns with the same text in every row
#   _file_id: ${FILE_ID}
#   _loaded_at: ${LOADED_AT}
# require_columns: [id, email]         # fail unless the source has these columns
# min_rows: 1                          # fail on an empty source (nothing is loaded)
# expect_rows: 1200                    # fail unless the source has exactly 1200 rows
# validate_only: true                  # read and check the source, load nothing (no target)

# Lua transform: one assignment per line (or separated by ";"). Every column
# is kept; each line adds or replaces one, and can use the ones before it.
transform: |
  full_name = row.first_name .. " " .. row.last_name
  annual_salary = row.monthly_salary * 12
  hire_year = tonumber(string.sub(row.hire_date, 1, 4))

# Or a Lua file with a transform(row) function, which can also drop rows:
# transform_file: transform.lua

# Or SQL over all the source rows (a table named source), run in DuckDB:
# sql: SELECT department, COUNT(*) AS people FROM source GROUP BY department
```

Job files from earlier versions, with `version: 1`, `uri:` under `source:` and `target:`, and the settings under `options:`, still work.

### Source and Target Options

TinyETL supports connector-specific options that can be passed to sources and targets. These options are particularly useful for HTTP sources that require authentication or custom headers.

#### HTTP Source Options

When reading from HTTP/HTTPS URLs, you can specify authentication and custom headers:

```yaml
source:
  uri: "http://api.example.com/data.csv"
  options:
    # Custom headers (prefix with "header.")
    header.User-Agent: "TinyETL/0.13.0"
    header.Accept: "text/csv"
    header.X-API-Version: "v2"
    
    # Basic authentication
    auth.basic.username: "myuser"
    auth.basic.password: "${API_PASSWORD}"
    
    # OR Bearer token authentication
    # auth.bearer: "${API_TOKEN}"

target: output.json
```

**Available HTTP Options:**
- `header.{HeaderName}` - Add custom HTTP headers (e.g., `header.User-Agent`, `header.Accept`)
- `auth.basic.username` - Username for HTTP Basic authentication
- `auth.basic.password` - Password for HTTP Basic authentication  
- `auth.bearer` - Bearer token for token-based authentication

**Security Best Practice:** Use environment variables for sensitive values like passwords and tokens:
```yaml
source:
  uri: "https://api.example.com/data"
  options:
    auth.bearer: "${API_TOKEN}"  # Read from environment variable
```

See [Example 18: HTTP with Authentication](examples/18_http_with_auth/) for complete working examples.

#### S3 Options

`s3://bucket/path/file.ext` works as both a source and a target for CSV, TSV, JSON, JSON Lines, Parquet, Avro and Excel (`.xlsx`) files, and their `.gz` / `.zst` compressed forms:

```bash
export AWS_ACCESS_KEY_ID=...
export AWS_SECRET_ACCESS_KEY=...
export AWS_REGION=eu-west-1

tinyetl s3://my-bucket/raw/orders.csv orders.parquet
tinyetl orders.csv s3://my-bucket/exports/orders.parquet
```

Settings are read from the standard AWS environment variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_REGION`, `AWS_ENDPOINT`, `AWS_ALLOW_HTTP`). On AWS infrastructure, IAM roles (EC2 instance profiles, ECS task roles, web identity) are picked up automatically. In a YAML config, each endpoint can override them:

```yaml
source:
  uri: "s3://my-bucket/raw/orders.csv"
  options:
    region: "eu-west-1"
    access_key_id: "${S3_ACCESS_KEY_ID}"
    secret_access_key: "${S3_SECRET_ACCESS_KEY}"

target:
  uri: "s3://other-bucket/exports/orders.parquet"
  options:
    endpoint: "https://<account-id>.r2.cloudflarestorage.com"   # S3-compatible stores
    access_key_id: "${R2_ACCESS_KEY_ID}"
    secret_access_key: "${R2_SECRET_ACCESS_KEY}"
```

**Available S3 Options:**
- `region` - AWS region of the bucket (defaults to `us-east-1`)
- `endpoint` - Custom endpoint URL for S3-compatible stores
- `access_key_id`, `secret_access_key`, `session_token` - Static credentials
- `allow_http` - Allow non-TLS endpoints (`true`/`false`; implied by an `http://` endpoint option)
- `path_style` - `true` for path-style requests (the default), `false` for virtual-hosted-style

**Behavior and limitations:**
- One object per source or target; prefixes and wildcards are not supported
- The file format comes from the object key's extension (sources can override it with `--source-type`)
- Data is staged in a local temporary file, so the machine needs free disk space for the object
- Writing replaces an existing object. The upload happens once the transfer has finished, so a failed run leaves the existing object untouched
- The credentials need `s3:ListBucket` on the bucket and `s3:GetObject` / `s3:PutObject` on its objects (the target checks whether the object exists before writing)
- Profiles in `~/.aws/credentials` / `~/.aws/config` and AWS SSO are not read; use environment variables instead
- `--source-secret-id` / `--dest-secret-id` do not apply to S3 URLs

See [Example 19: S3](examples/19_s3/) for a complete working example.

### Environment Variables

`${VAR}` inserts an environment variable into any text value (connection strings, endpoint options, file paths, transforms); `${VAR:-default}` uses the default when the variable isn't set or is empty. A variable without a default that isn't set is an error.

```yaml
source: postgresql://${DB_USER}:${DB_PASSWORD}@${DB_HOST:-localhost}:5432/mydb#users
target: ${OUTPUT_DIR:-.}/processed_users.parquet
```

```bash
DB_USER=me DB_PASSWORD=secret tinyetl run job.yaml
```

### Examples

**File conversion:**
```yaml
source: sales_data.csv
target: sales_data.parquet
```

**Database load with a transform:**
```yaml
source: postgresql://user:${DB_PASSWORD}@host/db#raw_orders
target: analytics.db#processed_orders
truncate: true
transform: |
  -- Order totals and profit margins
  total_amount = row.quantity * row.unit_price
  profit_margin = (total_amount - row.cost) / total_amount
  order_year = tonumber(string.sub(row.order_date, 1, 4))
```

**Authenticated download to S3:**
```yaml
source:
  uri: https://api.example.com/export.csv
  options:
    auth.bearer: ${API_TOKEN}
target: s3://my-bucket/exports/export.parquet
```

## Sample Output

```
$ tinyetl sales.csv "sales.db#sales" --transform "total=row.amount * row.quantity"
INFO tinyetl::transfer: → Connecting to source: sales.csv
INFO tinyetl::transfer: → Connecting to target: sales.db#sales
INFO tinyetl::transfer: → Inferring schema from source...
INFO tinyetl::transfer: → 8 columns detected
INFO tinyetl::transfer: → Transformation enabled
INFO tinyetl::transfer: → Schema updated by transformations: 9 columns
INFO tinyetl::transfer: → Creating target table: sales
INFO tinyetl::transfer: → Copying 100000 rows
INFO tinyetl::transfer: → Done in 1.0s
INFO tinyetl: Transfer completed successfully!
INFO tinyetl: Processed 100000 rows in 0.98s (101586 rows/sec)
```

(Timestamps trimmed. A progress bar is shown while copying.)

## Performance

An 8-column CSV converted on an Apple M4 Pro with the default batch size. Times are for 1,000,000 rows (83 MB); peak memory is shown for 1M and 10M rows (843 MB):

| Target | Time (1M rows) | Rows/sec | Peak memory, 1M rows | Peak memory, 10M rows |
|---|---|---|---|---|
| CSV | 2.9 s | 345k | 32 MB | 32 MB |
| Parquet | 2.9 s | 345k | 58 MB | 70 MB |
| JSON Lines | 3.4 s | 294k | 32 MB | 32 MB |
| DuckDB | 3.6 s | 278k | 118 MB | 218 MB |
| JSON | 3.8 s | 263k | 32 MB | 32 MB |
| Avro | 4.4 s | 227k | 47 MB | 47 MB |
| SQLite | 7.2 s | 139k | 53 MB | 58 MB |
| Excel (.xlsx) | 7.3 s | 137k | 33 MB | (Excel's limit is 1,048,576 rows) |

Every source and file target streams: rows are read and written a batch at a time, so memory stays flat as files grow. Reading the 10M-row Parquet, JSON or Avro file back to CSV peaks at 31–79 MB. Excel is the exception on the read side: a sheet is loaded whole. Network databases and warehouses depend mostly on the server and the network.

## Roadmap

**Done:**
- Files: CSV/TSV, JSON, JSON Lines, Parquet, Avro, Excel, streamed with flat memory, gzip and zstd compressed ✅
- Databases: SQLite, DuckDB, PostgreSQL, MySQL, SQL Server, CrateDB, any ODBC driver ✅
- Snowflake (staged bulk loads) ✅
- Remote files over HTTP(S), SSH and S3 ✅
- Schema inference, schema files, Lua transforms, YAML jobs ✅
- Source queries: read a SQL query's result instead of a whole table ✅
- SQL transforms in the built-in DuckDB ✅

**Next:**
- Many files at once: globs and partitioned datasets
- Reading from stdin and writing to stdout
- Incremental loads and upserts

## Contributors

Special thanks to:
- Michael Descy @mjdescy (Excel)
- Chris Riccomini @criccomini
- Andreas Motl @amotl (CrateDB)

for contributing to TinyETL!


## License

This project is licensed under a modified Apache License 2.0 - see the [LICENSE](LICENSE) file for details.

Commercial use is explicitly allowed with the exception of reselling TinyETL in a cloud SaaS format, please contact licensing@tinyetl.com for additional commercial licensing terms.

**Bundled third-party libraries:** to keep the binary free of runtime dependencies, the Linux and macOS binaries statically link the [unixODBC](https://www.unixodbc.org/) driver manager (2.3.14), licensed under the GNU LGPL v2.1 or later, the Linux binary also includes OpenSSL (Apache License 2.0), and every binary includes AWS-LC (ISC/Apache-2.0, used for TLS by the Snowflake client). They are not covered by TinyETL's license, and the commercial terms above do not apply to them. Their license texts ship with every download, and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) explains where to get their source and how to rebuild TinyETL against a modified unixODBC.


---

Built with Rust for performance, safety, and reliability.
