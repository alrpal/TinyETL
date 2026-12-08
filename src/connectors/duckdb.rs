use super::ident::double_quoted;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use duckdb::{
    types::{Value as OwnedValue, ValueRef},
    Connection,
};
use rust_decimal::Decimal;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::{
    connectors::{row_stream::RowStream, Source, Target},
    schema::{Column as SchemaColumn, DataType, Row, Schema, Value},
    Result, TinyEtlError,
};

/// Efficient batch insert using DuckDB's Appender API
fn insert_with_appender(
    conn: &Connection,
    table_name: &str,
    rows: &[Row],
    schema: &Schema,
) -> Result<usize> {
    let mut appender = conn
        .appender(table_name)
        .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to create appender: {}", e)))?;

    // Insert each row using the appender
    for row in rows {
        // Collect values in schema order as owned values
        let mut row_values: Vec<duckdb::types::Value> = Vec::new();

        for col in &schema.columns {
            let value = row.get(&col.name).unwrap_or(&Value::Null);
            // The table's own column types: a value is converted when it can be (a number into
            // a text column, text holding a number into a numeric one) and refused otherwise
            let converted;
            let value = if value.fits(&col.data_type) {
                value
            } else {
                converted = value
                    .clone()
                    .coerce_to_ordered(&col.data_type, crate::date_parser::DateOrder::MonthFirst);
                if !converted.fits(&col.data_type) {
                    let text = value.to_string_for_arrow().unwrap_or_default();
                    let text: String = text.chars().take(60).collect();
                    return Err(TinyEtlError::DataValidation(format!(
                        "Column '{}' of table '{}' is {}; the value '{}' doesn't fit",
                        col.name,
                        table_name,
                        format!("{:?}", col.data_type).to_lowercase(),
                        text
                    )));
                }
                &converted
            };

            let duckdb_value = match value {
                Value::String(s) => duckdb::types::Value::Text(s.clone()),
                Value::Integer(i) => duckdb::types::Value::BigInt(*i),
                // As text, which DuckDB converts exactly to the column's type (DECIMAL in
                // tables TinyETL creates, DOUBLE in older ones)
                Value::Decimal(d) => duckdb::types::Value::Text(d.to_string()),
                Value::Boolean(b) => duckdb::types::Value::Boolean(*b),
                Value::Date(dt) => {
                    // Convert datetime to string for DuckDB
                    let timestamp_str = dt.to_rfc3339();
                    duckdb::types::Value::Text(timestamp_str)
                }
                Value::Json(j) => {
                    // DuckDB can store JSON as text or use JSON type
                    let json_str = serde_json::to_string(j).unwrap_or_else(|_| "{}".to_string());
                    duckdb::types::Value::Text(json_str)
                }
                Value::Null => duckdb::types::Value::Null,
            };

            row_values.push(duckdb_value);
        }

        // Convert to refs for appender
        let params_refs: Vec<&dyn duckdb::types::ToSql> = row_values
            .iter()
            .map(|v| v as &dyn duckdb::types::ToSql)
            .collect();

        appender
            .append_row(params_refs.as_slice())
            .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to append row: {}", e)))?;
    }

    // Flush the appender to commit the data
    appender
        .flush()
        .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to flush appender: {}", e)))?;

    Ok(rows.len())
}

/// DuckDB source connector for reading data from DuckDB databases
pub struct DuckdbSource {
    connection_string: String,
    connection: Option<Arc<Mutex<Connection>>>,
    table_name: String,
    /// `--source-query`: read this query's result instead of the table
    query: Option<String>,
    /// One streaming `SELECT` for the whole read (no OFFSET paging), on its own thread
    stream: Option<RowStream>,
    consumed: bool,
}

impl DuckdbSource {
    pub fn new(connection_string: &str) -> Result<Self> {
        // Parse connection string - could be "file.duckdb" or "duckdb:file.duckdb#table" or "file.duckdb#table"
        let (db_path, table) = if connection_string.contains('#') {
            let parts: Vec<&str> = connection_string.split('#').collect();
            if parts.len() != 2 {
                return Err(TinyEtlError::Configuration(
                    "DuckDB connection string format: file.duckdb#table".to_string(),
                ));
            }
            (parts[0].trim_start_matches("duckdb:"), parts[1])
        } else {
            return Err(TinyEtlError::Configuration(
                "DuckDB source requires table specification: file.duckdb#table".to_string(),
            ));
        };

        Ok(Self {
            connection_string: db_path.to_string(),
            connection: None,
            table_name: table.to_string(),
            query: None,
            stream: None,
            consumed: false,
        })
    }

    /// Read the result of `query`; `connection_string` is the database file, without `#table`
    pub fn with_query(connection_string: &str, query: &str) -> Result<Self> {
        let db_path = connection_string
            .trim_start_matches("duckdb://")
            .trim_start_matches("duckdb:");
        Ok(Self {
            connection_string: db_path.to_string(),
            connection: None,
            table_name: String::new(),
            query: Some(query.to_string()),
            stream: None,
            consumed: false,
        })
    }

    /// The statement that reads every row
    fn select_sql(&self) -> String {
        match &self.query {
            Some(query) => query.clone(),
            None => format!("SELECT * FROM {}", double_quoted(&self.table_name)),
        }
    }

    /// Run `SELECT *` once on a cloned connection, on its own thread, and stream the rows.
    fn start_stream(&self) -> Result<RowStream> {
        let conn = self
            .connection
            .as_ref()
            .ok_or_else(|| TinyEtlError::Connection("Not connected".to_string()))?
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_clone()
            .map_err(|e| TinyEtlError::Connection(format!("Failed to open a connection: {}", e)))?;
        let sql = self.select_sql();
        RowStream::spawn_blocking(move |mut sink| {
            let result = (|| -> std::result::Result<(), String> {
                let mut stmt = conn
                    .prepare(&sql)
                    .map_err(|e| format!("Failed to prepare query: {}", e))?;
                let mut rows = stmt
                    .query([])
                    .map_err(|e| format!("Failed to execute query: {}", e))?;
                let mut names: Vec<String> = Vec::new();
                while let Some(row) = rows
                    .next()
                    .map_err(|e| format!("Failed to fetch row: {}", e))?
                {
                    if names.is_empty() {
                        let count = row.as_ref().column_count();
                        names = (0..count)
                            .map(|i| {
                                row.as_ref()
                                    .column_name(i)
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|_| format!("column_{}", i))
                            })
                            .collect();
                    }
                    let values: Row = names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (name.clone(), value_at(row, i)))
                        .collect();
                    if !sink.blocking_push(values) {
                        return Ok(()); // the reader is gone
                    }
                }
                Ok(())
            })();
            match result {
                Ok(()) => sink.blocking_finish(),
                Err(message) => sink.blocking_fail(message),
            }
        })
    }
}

/// A DuckDB value as a TinyETL value, keeping numeric and date/time types.
fn value_at(row: &duckdb::Row, i: usize) -> Value {
    let Ok(value_ref) = row.get_ref(i) else {
        return Value::Null;
    };
    match value_ref {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => Value::Boolean(b),
        ValueRef::TinyInt(n) => Value::Integer(n as i64),
        ValueRef::SmallInt(n) => Value::Integer(n as i64),
        ValueRef::Int(n) => Value::Integer(n as i64),
        ValueRef::BigInt(n) => Value::Integer(n),
        // HUGEINT and UBIGINT are Decimal columns (they go past i64); text if a value is too
        // wide even for a Decimal
        ValueRef::HugeInt(n) => match Decimal::try_from_i128_with_scale(n, 0) {
            Ok(d) => Value::Decimal(d),
            Err(_) => Value::String(n.to_string()),
        },
        ValueRef::UTinyInt(n) => Value::Integer(n as i64),
        ValueRef::USmallInt(n) => Value::Integer(n as i64),
        ValueRef::UInt(n) => Value::Integer(n as i64),
        ValueRef::UBigInt(n) => Value::Decimal(Decimal::from(n)),
        ValueRef::Float(f) => match Decimal::try_from(f) {
            Ok(d) => Value::Decimal(d),
            Err(_) => Value::String(f.to_string()),
        },
        ValueRef::Double(f) => match Decimal::try_from(f) {
            Ok(d) => Value::Decimal(d),
            Err(_) => Value::String(f.to_string()),
        },
        // DECIMAL(38,10), the type TinyETL creates, would print ten decimal places
        ValueRef::Decimal(d) if d.scale() == 10 => Value::Decimal(d.normalize()),
        ValueRef::Decimal(d) => Value::Decimal(d),
        ValueRef::Timestamp(unit, value) => {
            let micros = unit.to_micros(value);
            match DateTime::<Utc>::from_timestamp_micros(micros) {
                Some(dt) => Value::Date(dt),
                None => Value::Null,
            }
        }
        ValueRef::Date32(days) => DateTime::<Utc>::from_timestamp(days as i64 * 86_400, 0)
            .map_or(Value::Null, Value::Date),
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(s) => Value::String(s.to_string()),
            Err(_) => Value::Null,
        },
        // Binary data as `0x` and lowercase hex, as every connector writes it
        ValueRef::Blob(bytes) => Value::String(format!("0x{}", hex::encode(bytes))),
        // Lists, structs, maps and unions become JSON; enums, times and intervals text
        other => match other.to_owned() {
            v @ (OwnedValue::List(_)
            | OwnedValue::Array(_)
            | OwnedValue::Struct(_)
            | OwnedValue::Map(_)
            | OwnedValue::Union(_)) => Value::Json(to_json(v)),
            OwnedValue::Enum(text) => Value::String(text),
            OwnedValue::Time64(unit, value) => {
                let micros = unit.to_micros(value);
                chrono::NaiveTime::from_num_seconds_from_midnight_opt(
                    (micros / 1_000_000) as u32,
                    (micros % 1_000_000) as u32 * 1_000,
                )
                .map_or(Value::Null, |t| Value::String(t.to_string()))
            }
            OwnedValue::Interval {
                months,
                days,
                nanos,
            } => Value::String(interval_text(months, days, nanos)),
            _ => row.get::<_, String>(i).map_or(Value::Null, Value::String),
        },
    }
}

/// An interval as DuckDB prints it: `1 year 2 months 3 days 04:05:06`
fn interval_text(months: i32, days: i32, nanos: i64) -> String {
    let mut parts = Vec::new();
    let plural =
        |n: i64, unit: &str| format!("{} {}{}", n, unit, if n.abs() == 1 { "" } else { "s" });
    let (years, months) = (months / 12, months % 12);
    if years != 0 {
        parts.push(plural(years as i64, "year"));
    }
    if months != 0 {
        parts.push(plural(months as i64, "month"));
    }
    if days != 0 {
        parts.push(plural(days as i64, "day"));
    }
    if nanos != 0 || parts.is_empty() {
        let sign = if nanos < 0 { "-" } else { "" };
        let micros = (nanos / 1_000).abs();
        let (secs, frac) = (micros / 1_000_000, micros % 1_000_000);
        let mut time = format!(
            "{}{:02}:{:02}:{:02}",
            sign,
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        );
        if frac != 0 {
            time.push_str(&format!(".{:06}", frac));
        }
        parts.push(time);
    }
    parts.join(" ")
}

/// A nested DuckDB value as JSON
fn to_json(value: OwnedValue) -> serde_json::Value {
    use serde_json::Value as Json;
    match value {
        OwnedValue::Null => Json::Null,
        OwnedValue::Boolean(b) => Json::Bool(b),
        OwnedValue::TinyInt(n) => n.into(),
        OwnedValue::SmallInt(n) => n.into(),
        OwnedValue::Int(n) => n.into(),
        OwnedValue::BigInt(n) => n.into(),
        OwnedValue::UTinyInt(n) => n.into(),
        OwnedValue::USmallInt(n) => n.into(),
        OwnedValue::UInt(n) => n.into(),
        OwnedValue::UBigInt(n) => n.into(),
        OwnedValue::HugeInt(n) => {
            i64::try_from(n).map_or_else(|_| Json::String(n.to_string()), Json::from)
        }
        OwnedValue::Float(f) => {
            serde_json::Number::from_f64(f as f64).map_or(Json::Null, Json::Number)
        }
        OwnedValue::Double(f) => serde_json::Number::from_f64(f).map_or(Json::Null, Json::Number),
        OwnedValue::Decimal(d) => serde_json::from_str(&d.to_string()).unwrap_or(Json::Null),
        OwnedValue::Text(s) | OwnedValue::Enum(s) => Json::String(s),
        OwnedValue::Blob(bytes) => Json::String(format!("0x{}", hex::encode(bytes))),
        OwnedValue::Timestamp(unit, value) => {
            DateTime::<Utc>::from_timestamp_micros(unit.to_micros(value))
                .map_or(Json::Null, |dt| Json::String(dt.to_rfc3339()))
        }
        OwnedValue::Date32(days) => DateTime::<Utc>::from_timestamp(days as i64 * 86_400, 0)
            .map_or(Json::Null, |dt| {
                Json::String(dt.format("%Y-%m-%d").to_string())
            }),
        OwnedValue::List(items) | OwnedValue::Array(items) => {
            Json::Array(items.into_iter().map(to_json).collect())
        }
        OwnedValue::Struct(fields) => Json::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), to_json(v.clone())))
                .collect(),
        ),
        OwnedValue::Map(entries) => Json::Object(
            entries
                .iter()
                .map(|(k, v)| {
                    let key = match to_json(k.clone()) {
                        Json::String(s) => s,
                        other => other.to_string(),
                    };
                    (key, to_json(v.clone()))
                })
                .collect(),
        ),
        OwnedValue::Union(inner) => to_json(*inner),
        other => Json::String(format!("{:?}", other)),
    }
}

/// TinyETL type for a DuckDB column type name, as `DESCRIBE` reports it
fn column_type(duckdb_type: &str) -> DataType {
    let t = duckdb_type.trim().to_uppercase();
    // Nested types: INTEGER[], VARCHAR[3], STRUCT(...), MAP(...), UNION(...)
    if t.contains('[')
        || t.starts_with("STRUCT")
        || t.starts_with("MAP")
        || t.starts_with("UNION")
        || t == "JSON"
    {
        return DataType::Json;
    }
    match t.split('(').next().unwrap_or("").trim() {
        "TINYINT" | "SMALLINT" | "INTEGER" | "INT" | "BIGINT" | "UTINYINT" | "USMALLINT"
        | "UINTEGER" => DataType::Integer,
        // Past i64: exact decimals
        "HUGEINT" | "UBIGINT" | "UHUGEINT" => DataType::Decimal,
        "FLOAT" | "REAL" | "DOUBLE" | "DECIMAL" | "NUMERIC" => DataType::Decimal,
        "BOOLEAN" | "BOOL" => DataType::Boolean,
        "DATE" => DataType::Date,
        base if base.starts_with("TIMESTAMP") || base == "DATETIME" => DataType::DateTime,
        _ => DataType::String,
    }
}

#[async_trait]
impl Source for DuckdbSource {
    async fn connect(&mut self) -> Result<()> {
        // DuckDB connection is synchronous, but we wrap it for async compatibility
        let conn = Connection::open(&self.connection_string)
            .map_err(|e| TinyEtlError::Connection(format!(
                "Failed to connect to DuckDB database '{}': {}. Make sure the file exists and is readable.",
                self.connection_string,
                e
            )))?;

        self.connection = Some(Arc::new(Mutex::new(conn)));
        Ok(())
    }

    async fn infer_schema(&mut self, _sample_size: usize) -> Result<Schema> {
        if self.connection.is_none() {
            self.connect().await?;
        }

        let conn = self.connection.as_ref().unwrap();
        let conn = conn.lock().unwrap();

        // Column names and types; DESCRIBE works for a query's result too, without running it
        let query = match &self.query {
            Some(query) => format!("DESCRIBE {}", query),
            None => format!("DESCRIBE {}", double_quoted(&self.table_name)),
        };
        let mut stmt = conn.prepare(&query).map_err(|e| match &self.query {
            Some(_) => TinyEtlError::DataTransfer(format!("Failed to run the query: {}", e)),
            None => TinyEtlError::DataTransfer(format!(
                "Failed to describe table '{}': {}",
                self.table_name, e
            )),
        })?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?, // column_name
                    row.get::<_, String>(1)?, // column_type
                    row.get::<_, String>(2)?, // null
                ))
            })
            .map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to query table schema: {}", e))
            })?;

        let mut columns = Vec::new();
        for row_result in rows {
            let (name, duckdb_type, null_str) = row_result.map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to read schema row: {}", e))
            })?;

            let data_type = column_type(&duckdb_type);

            let nullable = null_str.to_uppercase() == "YES";

            columns.push(SchemaColumn {
                name,
                data_type,
                nullable,
            });
        }

        // Row count for the progress bar; not for a query, where counting would run it
        let estimated_rows = if self.query.is_some() {
            None
        } else {
            let count_query = format!("SELECT COUNT(*) FROM {}", double_quoted(&self.table_name));
            let count: i64 = conn
                .query_row(&count_query, [], |row| row.get(0))
                .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to count rows: {}", e)))?;
            Some(count as usize)
        };

        Ok(Schema {
            columns,
            estimated_rows,
            primary_key_candidate: None,
        })
    }

    async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
        if self.connection.is_none() {
            self.connect().await?;
        }
        if self.stream.is_none() {
            self.stream = Some(self.start_stream()?);
        }
        let rows = self
            .stream
            .as_mut()
            .expect("started above")
            .next_batch(batch_size)
            .await?;
        self.consumed |= !rows.is_empty();
        Ok(rows)
    }

    async fn estimated_row_count(&self) -> Result<Option<usize>> {
        if self.query.is_some() {
            return Ok(None); // counting would run the query
        }
        if let Some(conn) = &self.connection {
            let conn = conn.lock().unwrap();
            let count_query = format!("SELECT COUNT(*) FROM {}", double_quoted(&self.table_name));
            let count: i64 = conn
                .query_row(&count_query, [], |row| row.get(0))
                .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to count rows: {}", e)))?;
            Ok(Some(count as usize))
        } else {
            Ok(None)
        }
    }

    async fn reset(&mut self) -> Result<()> {
        // The query runs again on the next read, but only if rows were already read
        if self.consumed {
            self.stream = None;
            self.consumed = false;
        }
        Ok(())
    }

    fn has_more(&self) -> bool {
        self.stream.as_ref().is_none_or(RowStream::has_more)
    }
}

/// DuckDB target connector for writing data to DuckDB databases
pub struct DuckdbTarget {
    connection_string: String,
    connection: Option<Arc<Mutex<Connection>>>,
    table_name: String,
    schema: Option<Schema>, // Cache the schema to avoid re-inference
    /// The load runs in one transaction, begun in create_table (so a new table is part of
    /// it) and committed in finalize; dropping the target without finalize rolls it back
    in_transaction: bool,
    /// truncate() was called: empty the table inside the load's transaction
    truncate_table: Option<String>,
    /// --union-by-name: add the source's columns that an existing table lacks
    union_by_name: bool,
}

impl DuckdbTarget {
    /// Open the load's transaction (once), emptying the table first if --truncate was given.
    fn begin(&mut self) -> Result<()> {
        if self.in_transaction {
            return Ok(());
        }
        let conn = self
            .connection
            .as_ref()
            .ok_or_else(|| TinyEtlError::Connection("Connection not established".to_string()))?
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        conn.execute_batch("BEGIN TRANSACTION").map_err(|e| {
            TinyEtlError::DataTransfer(format!("Failed to start a transaction: {}", e))
        })?;
        if let Some(table) = self.truncate_table.take() {
            conn.execute(&format!("DELETE FROM {}", double_quoted(&table)), [])
                .map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to truncate table: {}", e))
                })?;
        }
        drop(conn);
        self.in_transaction = true;
        Ok(())
    }
}

impl Drop for DuckdbTarget {
    fn drop(&mut self) {
        // The transfer failed before finalize: undo the partial load
        if self.in_transaction {
            if let Some(conn) = &self.connection {
                let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
                let _ = conn.execute_batch("ROLLBACK");
            }
        }
    }
}

impl DuckdbTarget {
    pub fn new(connection_string: &str) -> Result<Self> {
        // Parse connection string - support multiple formats:
        // - "file.duckdb" or "file.duckdb#table" (legacy)
        // - "duckdb:file.duckdb" or "duckdb:file.duckdb#table"
        let normalized = connection_string.trim_start_matches("duckdb:");

        let (db_path, table) = if normalized.contains('#') {
            let parts: Vec<&str> = normalized.split('#').collect();
            if parts.len() != 2 {
                return Err(TinyEtlError::Configuration(
                    "DuckDB connection string format: file.duckdb#table or duckdb:file.duckdb#table".to_string()
                ));
            }
            (parts[0], parts[1])
        } else {
            // Default table name if not specified
            (normalized, "data")
        };

        Ok(Self {
            connection_string: db_path.to_string(),
            connection: None,
            table_name: table.to_string(),
            schema: None,
            in_transaction: false,
            truncate_table: None,
            union_by_name: false,
        })
    }

    fn get_db_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(&self.connection_string))
    }

    fn map_data_type_to_duckdb(&self, data_type: &DataType) -> &'static str {
        match data_type {
            DataType::Integer => "BIGINT",
            // Exact, so sums of money in a SQL transform don't pick up float noise
            DataType::Decimal => "DECIMAL(38,10)",
            DataType::String => "VARCHAR",
            DataType::Boolean => "BOOLEAN",
            DataType::Date => "DATE",
            DataType::DateTime => "TIMESTAMP",
            DataType::Json => "JSON", // DuckDB has native JSON type
            DataType::Null => "VARCHAR",
        }
    }
}

#[async_trait]
impl Target for DuckdbTarget {
    async fn connect(&mut self) -> Result<()> {
        // Ensure parent directory exists for the database file
        let db_path = self.get_db_path()?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // DuckDB will automatically create the database file if it doesn't exist
        let conn = Connection::open(&self.connection_string).map_err(|e| {
            TinyEtlError::Connection(format!(
                "Failed to connect to DuckDB database '{}': {}. Check file path and permissions.",
                db_path.display(),
                e
            ))
        })?;

        self.connection = Some(Arc::new(Mutex::new(conn)));
        Ok(())
    }

    async fn create_table(&mut self, table_name: &str, schema: &Schema) -> Result<()> {
        if self.connection.is_none() {
            self.connect().await?;
        }

        // Determine the actual table name to use
        let actual_table_name = if table_name.is_empty() {
            self.table_name.clone()
        } else {
            table_name.to_string()
        };

        // Update our internal table name to match what we're actually creating
        self.table_name = actual_table_name.clone();

        // Store the schema for efficient Arrow-based writes
        self.schema = Some(schema.clone());

        // The table is created inside the load's transaction, so a failed load leaves no
        // table behind
        self.begin()?;
        let conn = self.connection.as_ref().unwrap();
        let conn = conn.lock().unwrap();

        // Build CREATE TABLE statement with IF NOT EXISTS (append-first philosophy)
        let column_definitions: Vec<String> = schema
            .columns
            .iter()
            .map(|col| {
                let duckdb_type = self.map_data_type_to_duckdb(&col.data_type);
                let nullable = if col.nullable { "" } else { " NOT NULL" };
                format!("{} {}{}", double_quoted(&col.name), duckdb_type, nullable)
            })
            .collect();

        // Use CREATE TABLE IF NOT EXISTS to support append-first philosophy
        let create_sql = format!(
            "CREATE TABLE IF NOT EXISTS {} ({})",
            double_quoted(&actual_table_name),
            column_definitions.join(", ")
        );

        conn.execute(&create_sql, [])
            .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to create table: {}", e)))?;

        // Rows are written by column name, in the table's order: an existing table may have
        // its columns in another order, lack some of the source's, or have more
        let table_columns = |conn: &Connection| -> Result<Vec<(String, String)>> {
            let mut stmt = conn
                .prepare(
                    "SELECT column_name, data_type FROM information_schema.columns \
                     WHERE table_name = ? AND table_schema = current_schema() \
                     ORDER BY ordinal_position",
                )
                .map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to read columns: {}", e))
                })?;
            let rows = stmt
                .query_map([&actual_table_name], |row| Ok((row.get(0)?, row.get(1)?)))
                .and_then(|rows| rows.collect::<std::result::Result<Vec<_>, _>>())
                .map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to read columns: {}", e))
                })?;
            Ok(rows)
        };
        let mut existing = table_columns(&conn)?;
        let missing: Vec<&crate::schema::Column> = schema
            .columns
            .iter()
            .filter(|c| !existing.iter().any(|(name, _)| name == &c.name))
            .collect();
        if !missing.is_empty() {
            let names: Vec<&str> = missing.iter().map(|c| c.name.as_str()).collect();
            if !self.union_by_name {
                return Err(TinyEtlError::DataValidation(format!(
                    "Table '{}' has no column{} {}; add --union-by-name to add {}",
                    actual_table_name,
                    if names.len() == 1 { "" } else { "s" },
                    names.join(", "),
                    if names.len() == 1 { "it" } else { "them" }
                )));
            }
            for column in &missing {
                let sql = format!(
                    "ALTER TABLE {} ADD COLUMN {} {}",
                    double_quoted(&actual_table_name),
                    double_quoted(&column.name),
                    self.map_data_type_to_duckdb(&column.data_type)
                );
                conn.execute(&sql, []).map_err(|e| {
                    TinyEtlError::DataTransfer(format!(
                        "Failed to add column '{}': {}",
                        column.name, e
                    ))
                })?;
            }
            tracing::info!(
                "→ Added column{} {}",
                if names.len() == 1 { "" } else { "s" },
                names.join(", ")
            );
            existing = table_columns(&conn)?;
        }
        drop(conn);
        self.schema = Some(Schema {
            columns: existing
                .into_iter()
                .map(|(name, data_type)| crate::schema::Column {
                    name,
                    data_type: column_type(&data_type),
                    nullable: true,
                })
                .collect(),
            estimated_rows: None,
            primary_key_candidate: None,
        });

        Ok(())
    }

    async fn write_batch(&mut self, rows: &[Row]) -> Result<usize> {
        if self.connection.is_none() {
            return Err(TinyEtlError::Connection(
                "Connection not established".to_string(),
            ));
        }

        if rows.is_empty() {
            return Ok(0);
        }
        self.begin()?;

        let conn = self.connection.as_ref().unwrap();
        let conn = conn.lock().unwrap();

        // Use cached schema if available, otherwise infer from rows
        let schema = match &self.schema {
            Some(s) => s.clone(),
            None => {
                // Fallback: infer schema from rows (less efficient)
                crate::schema::SchemaInferer::infer_from_rows(rows)?
            }
        };

        // Use DuckDB's high-performance Appender API for batch insertion
        let affected = insert_with_appender(&conn, &self.table_name, rows, &schema)?;

        Ok(affected)
    }

    async fn finalize(&mut self) -> Result<()> {
        // A --truncate with no rows to load still has to empty the table
        if self.truncate_table.is_some() {
            self.begin()?;
        }
        if self.in_transaction {
            let conn = self.connection.as_ref().unwrap();
            let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute_batch("COMMIT").map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to commit the load: {}", e))
            })?;
            drop(conn);
            self.in_transaction = false;
        }
        Ok(())
    }

    async fn exists(&self, table_name: &str) -> Result<bool> {
        if let Some(conn) = &self.connection {
            let conn = conn.lock().unwrap();
            let actual_table_name = if table_name.is_empty() {
                &self.table_name
            } else {
                table_name
            };

            let query = "SELECT table_name FROM information_schema.tables WHERE table_name = ?";
            let result = conn.query_row(query, [actual_table_name], |_| Ok(true));

            Ok(result.unwrap_or(false))
        } else {
            Ok(false)
        }
    }

    async fn truncate(&mut self, table_name: &str) -> Result<()> {
        // Deferred into the load's transaction, so a failed load keeps the old rows
        let table = if table_name.is_empty() {
            &self.table_name
        } else {
            table_name
        };
        self.truncate_table = Some(table.to_string());
        Ok(())
    }

    fn supports_append(&self) -> bool {
        // DuckDB databases support appending new rows
        true
    }

    fn set_union_by_name(&mut self) -> Result<()> {
        self.union_by_name = true;
        Ok(())
    }

    async fn abort(&mut self) -> Result<()> {
        if self.in_transaction {
            self.in_transaction = false;
            if let Some(conn) = &self.connection {
                let conn = conn.lock().unwrap_or_else(|e| e.into_inner());
                conn.execute_batch("ROLLBACK").map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to roll back the load: {}", e))
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_column_type() {
        assert_eq!(column_type("INTEGER"), DataType::Integer);
        assert_eq!(column_type("INTEGER[]"), DataType::Json);
        assert_eq!(column_type("STRUCT(n BIGINT)"), DataType::Json);
        assert_eq!(column_type("MAP(VARCHAR, INTEGER)"), DataType::Json);
        assert_eq!(column_type("INTERVAL"), DataType::String);
        assert_eq!(column_type("DECIMAL(18,3)"), DataType::Decimal);
        assert_eq!(column_type("TIMESTAMP WITH TIME ZONE"), DataType::DateTime);
        assert_eq!(column_type("DATE"), DataType::Date);
        assert_eq!(column_type("JSON"), DataType::Json);
        assert_eq!(column_type("VARCHAR"), DataType::String);
    }

    #[test]
    fn test_interval_text() {
        assert_eq!(interval_text(0, 3, 0), "3 days");
        assert_eq!(
            interval_text(14, 1, 3_723_000_000_000),
            "1 year 2 months 1 day 01:02:03"
        );
        assert_eq!(interval_text(0, 0, 1_500_000), "00:00:00.001500");
        assert_eq!(interval_text(0, 0, 0), "00:00:00");
    }

    fn text_schema(names: &[&str]) -> Schema {
        Schema {
            columns: names
                .iter()
                .map(|name| crate::schema::Column {
                    name: name.to_string(),
                    data_type: DataType::String,
                    nullable: true,
                })
                .collect(),
            estimated_rows: None,
            primary_key_candidate: None,
        }
    }

    fn text_row(pairs: &[(&str, &str)]) -> Row {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect()
    }

    async fn append(url: &str, names: &[&str], row: Row, union: bool) -> Result<()> {
        let mut target = DuckdbTarget::new(url).unwrap();
        target.connect().await?;
        if union {
            target.set_union_by_name()?;
        }
        target.create_table("t", &text_schema(names)).await?;
        target.write_batch(&[row]).await?;
        target.finalize().await
    }

    async fn read_table(url: &str) -> (Vec<String>, Vec<Row>) {
        let mut source = DuckdbSource::new(url).unwrap();
        source.connect().await.unwrap();
        let schema = source.infer_schema(10).await.unwrap();
        source.reset().await.unwrap();
        let rows = source.read_batch(100).await.unwrap();
        (schema.columns.into_iter().map(|c| c.name).collect(), rows)
    }

    #[tokio::test]
    async fn test_hostile_column_names_stay_names() {
        // Column names come from the input file: a quote in one must not end the identifier
        // and run the rest as SQL, in CREATE TABLE or in ALTER TABLE ADD COLUMN
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("written.txt");
        let hostile = format!(
            "x\" BIGINT); COPY (SELECT 1 AS m) TO '{}' (FORMAT CSV); COMMIT; --",
            marker.display()
        );
        let url = format!("{}#t", dir.path().join("h.duckdb").display());
        append(
            &url,
            &["id", &hostile],
            text_row(&[("id", "1"), (&hostile, "2")]),
            false,
        )
        .await
        .unwrap();
        let added = format!("{}2", hostile);
        append(
            &url,
            &["id", &added],
            text_row(&[("id", "3"), (&added, "4")]),
            true,
        )
        .await
        .unwrap();
        assert!(!marker.exists(), "SQL from a column name ran");
        let (columns, rows) = read_table(&url).await;
        assert_eq!(columns, ["id".to_string(), hostile.clone(), added.clone()]);
        assert_eq!(rows[0][&hostile], Value::String("2".to_string()));
        assert_eq!(rows[1][&added], Value::String("4".to_string()));
    }

    #[tokio::test]
    async fn test_appends_match_columns_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("{}#t", dir.path().join("u.duckdb").display());
        append(
            &url,
            &["first", "last"],
            text_row(&[("first", "Ann"), ("last", "Lee")]),
            false,
        )
        .await
        .unwrap();
        // Columns in another order, and one missing: matched by name, the gap is NULL
        append(
            &url,
            &["last", "first"],
            text_row(&[("last", "Kim"), ("first", "Bo")]),
            false,
        )
        .await
        .unwrap();
        append(&url, &["first"], text_row(&[("first", "Sol")]), false)
            .await
            .unwrap();
        let (columns, rows) = read_table(&url).await;
        assert_eq!(columns, ["first", "last"]);
        assert_eq!(rows[1]["first"], Value::String("Bo".to_string()));
        assert_eq!(rows[1]["last"], Value::String("Kim".to_string()));
        assert_eq!(rows[2]["last"], Value::Null);

        // A column the table lacks: an error, unless --union-by-name
        let err = append(
            &url,
            &["first", "city"],
            text_row(&[("city", "Rome")]),
            false,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("has no column city; add --union-by-name"),
            "{}",
            err
        );
        append(
            &url,
            &["first", "city"],
            text_row(&[("first", "Al"), ("city", "Rome")]),
            true,
        )
        .await
        .unwrap();
        let (columns, rows) = read_table(&url).await;
        assert_eq!(columns, ["first", "last", "city"]);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["city"], Value::Null);
        assert_eq!(rows[3]["city"], Value::String("Rome".to_string()));
    }

    #[tokio::test]
    async fn test_a_failed_union_load_removes_the_added_column() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("{}#t", dir.path().join("u.duckdb").display());
        append(&url, &["id"], text_row(&[("id", "1")]), false)
            .await
            .unwrap();
        let mut target = DuckdbTarget::new(&url).unwrap();
        target.connect().await.unwrap();
        target.set_union_by_name().unwrap();
        target
            .create_table("t", &text_schema(&["id", "extra"]))
            .await
            .unwrap();
        target
            .write_batch(&[text_row(&[("id", "2"), ("extra", "x")])])
            .await
            .unwrap();
        target.abort().await.unwrap();
        drop(target);
        let (columns, rows) = read_table(&url).await;
        assert_eq!(columns, ["id"]);
        assert_eq!(rows.len(), 1);
    }

    #[tokio::test]
    async fn test_a_value_that_does_not_fit_the_table_names_the_column() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("{}#t", dir.path().join("u.duckdb").display());
        let mut target = DuckdbTarget::new(&url).unwrap();
        target.connect().await.unwrap();
        let schema = Schema {
            columns: vec![crate::schema::Column {
                name: "n".to_string(),
                data_type: DataType::Integer,
                nullable: true,
            }],
            estimated_rows: None,
            primary_key_candidate: None,
        };
        target.create_table("t", &schema).await.unwrap();
        target.finalize().await.unwrap();
        drop(target);
        // Text that holds a number fits; other text doesn't
        append(&url, &["n"], text_row(&[("n", "42")]), false)
            .await
            .unwrap();
        let err = append(&url, &["n"], text_row(&[("n", "abc")]), false)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Column 'n' of table 't' is integer; the value 'abc' doesn't fit"),
            "{}",
            err
        );
        let (_, rows) = read_table(&url).await;
        assert_eq!(rows, [Row::from([("n".to_string(), Value::Integer(42))])]);
    }

    #[tokio::test]
    async fn test_database_contract() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("{}#t", dir.path().join("contract.duckdb").display());
        let source_url = url.clone();
        crate::connectors::db_contract::run_all(
            Box::new(move || Box::new(DuckdbSource::new(&source_url).unwrap())),
            Box::new(move || Box::new(DuckdbTarget::new(&url).unwrap())),
        )
        .await;
    }

    #[test]
    fn test_duckdb_source_new() {
        let source = DuckdbSource::new("test.duckdb#users");
        assert!(source.is_ok());
    }

    #[test]
    fn test_duckdb_source_invalid_format() {
        let source = DuckdbSource::new("test.duckdb");
        assert!(source.is_err());
    }

    #[test]
    fn test_duckdb_target_new() {
        let target = DuckdbTarget::new("test.duckdb#users");
        assert!(target.is_ok());

        let target2 = DuckdbTarget::new("test.duckdb");
        assert!(target2.is_ok());
    }
}
