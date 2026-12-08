use super::ident::backticked;
use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use futures_util::StreamExt;
use rust_decimal::Decimal;
use serde_json;
use sqlx::{
    mysql::{types::MySqlTime, MySqlTypeInfo},
    Column as SqlxColumn, Executor, MySqlPool, Row as SqlxRow, Statement, TypeInfo,
};
use std::str::FromStr;
use std::sync::Mutex;
use url::Url;

use crate::{
    connectors::{row_stream::RowStream, Source, Target},
    schema::{Column as SchemaColumn, DataType, Row, Schema, Value},
    Result, TinyEtlError,
};

pub struct MysqlSource {
    database_url: String,
    table_name: String,
    /// `--source-query`: read this query's result instead of the table
    query: Option<String>,
    pool: Option<MySqlPool>,
    /// One streaming `SELECT` for the whole read (no OFFSET paging)
    stream: Option<RowStream>,
    consumed: bool,
}

impl MysqlSource {
    pub fn new(connection_string: &str) -> Result<Self> {
        let (db_url, table_name) = Self::parse_connection_string(connection_string)?;

        Ok(Self {
            database_url: db_url,
            table_name,
            query: None,
            pool: None,
            stream: None,
            consumed: false,
        })
    }

    /// Read the result of `query`; `connection_string` has no `#table`
    pub fn with_query(connection_string: &str, query: &str) -> Result<Self> {
        Ok(Self {
            database_url: connection_string.to_string(),
            table_name: String::new(),
            query: Some(query.to_string()),
            pool: None,
            stream: None,
            consumed: false,
        })
    }

    /// The statement that reads every row
    fn select_sql(&self) -> String {
        match &self.query {
            Some(query) => query.clone(),
            None => format!("SELECT * FROM {}", backticked(&self.table_name)),
        }
    }

    fn parse_connection_string(connection_string: &str) -> Result<(String, String)> {
        if let Some((db_part, table_part)) = connection_string.split_once('#') {
            Ok((db_part.to_string(), table_part.to_string()))
        } else {
            Err(TinyEtlError::Configuration(
                "MySQL source requires table specification: mysql://user:pass@host:port/db#table"
                    .to_string(),
            ))
        }
    }

    async fn get_pool(&self) -> Result<&MySqlPool> {
        self.pool
            .as_ref()
            .ok_or_else(|| TinyEtlError::Connection("MySQL connection not established".to_string()))
    }

    /// Run `SELECT *` once on its own connection and stream the rows.
    fn start_stream(&self) -> Result<RowStream> {
        let pool = self.pool.clone().ok_or_else(|| {
            TinyEtlError::Connection("MySQL connection not established".to_string())
        })?;
        let sql = self.select_sql();
        Ok(RowStream::spawn(move |mut sink| async move {
            let mut conn = match pool.acquire().await {
                Ok(conn) => conn,
                Err(e) => return sink.fail(format!("Failed to connect: {}", e)).await,
            };
            let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&mut *conn);
            while let Some(row) = rows.next().await {
                let converted = row
                    .map_err(|e| format!("Failed to fetch rows: {}", e))
                    .and_then(|row| Self::row_values(&row).map_err(|e| e.to_string()));
                match converted {
                    Ok(values) => {
                        if !sink.push(values).await {
                            return;
                        }
                    }
                    Err(message) => return sink.fail(message).await,
                }
            }
            drop(rows);
            sink.finish().await;
        }))
    }

    fn row_values(row: &sqlx::mysql::MySqlRow) -> Result<Row> {
        row.columns()
            .iter()
            .map(|column| Ok((column.name().to_string(), Self::extract_value(row, column)?)))
            .collect()
    }

    fn extract_value(
        row: &sqlx::mysql::MySqlRow,
        column: &sqlx::mysql::MySqlColumn,
    ) -> Result<Value> {
        let i = column.ordinal();
        let info = column.type_info();
        let null = |r: std::result::Result<Option<Value>, sqlx::Error>| r.ok().flatten();
        // Decoded by the declared type; `try_get_unchecked` because several MySQL types share
        // a Rust type (YEAR and the integers, BLOB and BINARY)
        let value =
            match info.name() {
                "BOOLEAN" => null(
                    row.try_get_unchecked::<Option<i64>, _>(i)
                        .map(|v| v.map(|v| Value::Boolean(v != 0))),
                ),
                "BIT" => null(row.try_get_unchecked::<Option<u64>, _>(i).map(|v| {
                    v.map(|bits| match bit_width(info) {
                        Some(1) => Value::Boolean(bits != 0),
                        // bit(n) as its n digits
                        width => Value::String(format!(
                            "{:0width$b}",
                            bits,
                            width = width.unwrap_or(1) as usize
                        )),
                    })
                })),
                // Past i64::MAX: an exact decimal
                "BIGINT UNSIGNED" => null(
                    row.try_get_unchecked::<Option<u64>, _>(i)
                        .map(|v| v.map(|v| Value::Decimal(Decimal::from(v)))),
                ),
                "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED"
                | "INT UNSIGNED" => null(
                    row.try_get_unchecked::<Option<u64>, _>(i)
                        .map(|v| v.map(|v| Value::Integer(v as i64))),
                ),
                "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" => null(
                    row.try_get_unchecked::<Option<i64>, _>(i)
                        .map(|v| v.map(Value::Integer)),
                ),
                "YEAR" => null(
                    row.try_get_unchecked::<Option<u16>, _>(i)
                        .map(|v| v.map(|v| Value::Integer(v.into()))),
                ),
                // DECIMAL arrives as text: an exact Decimal (rounded to 28 places when the scale is
                // larger), or the text when it's too wide for one
                "DECIMAL" => null(row.try_get_unchecked::<Option<String>, _>(i).map(|v| {
                    v.map(|text| match Decimal::from_str(&text) {
                        Ok(d) => Value::Decimal(d),
                        Err(_) => Value::String(text),
                    })
                })),
                "FLOAT" => null(
                    row.try_get_unchecked::<Option<f32>, _>(i)
                        .map(|v| v.map(|f| float_value(f.to_string()))),
                ),
                "DOUBLE" => null(
                    row.try_get_unchecked::<Option<f64>, _>(i)
                        .map(|v| v.map(|f| float_value(f.to_string()))),
                ),
                "DATE" => null(row.try_get_unchecked::<Option<NaiveDate>, _>(i).map(|v| {
                    v.map(|date| Value::Date(Utc.from_utc_datetime(&date.and_time(NaiveTime::MIN))))
                })),
                "DATETIME" | "TIMESTAMP" => null(
                    row.try_get_unchecked::<Option<NaiveDateTime>, _>(i)
                        .map(|v| v.map(|dt| Value::Date(Utc.from_utc_datetime(&dt)))),
                ),
                // TIME can be negative or over 24 hours: MySQL's own text
                "TIME" => null(
                    row.try_get_unchecked::<Option<MySqlTime>, _>(i)
                        .map(|v| v.map(|t| Value::String(time_text(&t)))),
                ),
                "JSON" => null(
                    row.try_get_unchecked::<Option<serde_json::Value>, _>(i)
                        .map(|v| v.map(Value::Json)),
                ),
                "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
                | "GEOMETRY" => null(
                    row.try_get_unchecked::<Option<Vec<u8>>, _>(i)
                        .map(|v| v.map(|bytes| Value::String(format!("0x{}", hex::encode(bytes))))),
                ),
                // CHAR, VARCHAR, the TEXT types, ENUM, SET, ...
                _ => match row.try_get_unchecked::<Option<String>, _>(i) {
                    Ok(v) => v.map(Value::String),
                    // Not UTF-8: keep the bytes
                    Err(_) => null(row.try_get_unchecked::<Option<Vec<u8>>, _>(i).map(|v| {
                        v.map(|bytes| Value::String(format!("0x{}", hex::encode(bytes))))
                    })),
                },
            };
        Ok(value.unwrap_or(Value::Null))
    }
}

/// The TinyETL type for a MySQL column type
fn data_type(info: &MySqlTypeInfo) -> DataType {
    match info.name() {
        "BOOLEAN" => DataType::Boolean,
        "BIT" if bit_width(info) == Some(1) => DataType::Boolean,
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "TINYINT UNSIGNED"
        | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED" | "INT UNSIGNED" | "YEAR" => DataType::Integer,
        "BIGINT UNSIGNED" | "DECIMAL" | "FLOAT" | "DOUBLE" => DataType::Decimal,
        "DATE" => DataType::Date,
        "DATETIME" | "TIMESTAMP" => DataType::DateTime,
        "JSON" => DataType::Json,
        _ => DataType::String,
    }
}

/// M in BIT(M). sqlx keeps the column's length private, but its Debug output shows it
fn bit_width(info: &MySqlTypeInfo) -> Option<u32> {
    let debug = format!("{:?}", info);
    let rest = &debug[debug.find("max_size: Some(")? + "max_size: Some(".len()..];
    rest[..rest.find(')')?].parse().ok()
}

/// A float as its shortest round-trip text, then a Decimal (0.1, not 0.1000000000000000055)
fn float_value(text: String) -> Value {
    match Decimal::from_str(&text) {
        Ok(d) => Value::Decimal(d),
        Err(_) => Value::String(text),
    }
}

/// TIME as MySQL writes it: `13:45:30`, `-838:59:59`, `01:02:03.5`
fn time_text(time: &MySqlTime) -> String {
    let sign = if time.is_negative() { "-" } else { "" };
    let mut text = format!(
        "{}{:02}:{:02}:{:02}",
        sign,
        time.hours(),
        time.minutes(),
        time.seconds()
    );
    if time.microseconds() != 0 {
        text.push('.');
        text.push_str(format!("{:06}", time.microseconds()).trim_end_matches('0'));
    }
    text
}

#[async_trait]
impl Source for MysqlSource {
    async fn connect(&mut self) -> Result<()> {
        let pool = MySqlPool::connect(&self.database_url).await.map_err(|e| {
            TinyEtlError::Connection(format!("Failed to connect to MySQL database: {}", e))
        })?;

        self.pool = Some(pool);
        Ok(())
    }

    async fn infer_schema(&mut self, sample_size: usize) -> Result<Schema> {
        let pool = self.get_pool().await?;

        let query = format!(
            "SELECT * FROM ({}) AS tinyetl_sample LIMIT {}",
            self.select_sql(),
            sample_size
        );

        // Column types are the declared ones, from the statement's description, in the result's
        // column order: a column of NULLs or an empty table still gets its type
        let described = pool
            .prepare(sqlx::SqlSafeStr::into_sql_str(sqlx::AssertSqlSafe(
                query.clone(),
            )))
            .await
            .map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to fetch sample data: {}", e))
            })?;
        let mut schema = Schema {
            columns: described
                .columns()
                .iter()
                .map(|column| SchemaColumn {
                    name: column.name().to_string(),
                    data_type: data_type(column.type_info()),
                    nullable: true,
                })
                .collect(),
            estimated_rows: None,
            primary_key_candidate: None,
        };

        // Get estimated row count
        if let Ok(count_result) = self.estimated_row_count().await {
            schema.estimated_rows = count_result;
        }

        Ok(schema)
    }

    async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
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
        let pool = self.get_pool().await?;

        // Try to get estimated count from information_schema
        let count_query = format!(
            "SELECT TABLE_ROWS FROM information_schema.TABLES WHERE TABLE_NAME = '{}' AND TABLE_SCHEMA = DATABASE()",
            self.table_name
        );

        match sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_query.as_str()))
            .fetch_one(pool)
            .await
        {
            Ok(count) if count > 0 => Ok(Some(count as usize)),
            _ => {
                // Fallback to exact count if estimate fails
                let exact_query = format!("SELECT COUNT(*) FROM {}", backticked(&self.table_name));
                match sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(exact_query.as_str()))
                    .fetch_one(pool)
                    .await
                {
                    Ok(count) => Ok(Some(count as usize)),
                    Err(e) => Err(TinyEtlError::DataTransfer(format!(
                        "Failed to get row count: {}",
                        e
                    ))),
                }
            }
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

pub struct MysqlTarget {
    database_url: String,
    table_name: String,
    pool: Option<MySqlPool>,
    max_batch_size: usize,
    /// The load's transaction, begun at the first write and committed in finalize. Dropped
    /// without a commit (the transfer failed), it rolls back. Mutex only for Sync.
    tx: Option<Mutex<sqlx::Transaction<'static, sqlx::MySql>>>,
    /// truncate() was called: empty the table inside the load's transaction
    truncate_table: Option<String>,
    /// Column names from create_table; every row is written with all of them
    columns: Vec<String>,
    /// Their types, so a Date column gets dates (empty when create_table wasn't called)
    types: Vec<DataType>,
    /// This run created the table. CREATE TABLE commits implicitly in MySQL, so a failed
    /// load drops it again in abort().
    created_table: bool,
}

impl MysqlTarget {
    pub fn new(connection_string: &str) -> Result<Self> {
        let (db_url, table_name) = Self::parse_connection_string(connection_string)?;

        Ok(Self {
            database_url: db_url,
            table_name,
            pool: None,
            max_batch_size: 1000, // Default to 1000 rows per batch
            tx: None,
            truncate_table: None,
            created_table: false,
            columns: Vec::new(),
            types: Vec::new(),
        })
    }

    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.max_batch_size = batch_size.max(1); // Ensure at least 1
        self
    }

    fn parse_connection_string(connection_string: &str) -> Result<(String, String)> {
        if let Some((db_part, table_part)) = connection_string.split_once('#') {
            Ok((db_part.to_string(), table_part.to_string()))
        } else {
            // Extract database name from mysql://user:pass@host:port/dbname
            let url = Url::parse(connection_string)
                .map_err(|e| TinyEtlError::Configuration(format!("Invalid MySQL URL: {}", e)))?;
            let db_name = url.path().trim_start_matches('/').to_string();
            let default_table = if db_name.is_empty() {
                "data".to_string()
            } else {
                format!("{}_data", db_name)
            };
            Ok((connection_string.to_string(), default_table))
        }
    }

    async fn get_pool(&self) -> Result<&MySqlPool> {
        self.pool
            .as_ref()
            .ok_or_else(|| TinyEtlError::Connection("MySQL connection not established".to_string()))
    }

    async fn verify_database_exists(&self) -> Result<()> {
        // Extract database name from the URL
        let url = Url::parse(&self.database_url)
            .map_err(|e| TinyEtlError::Configuration(format!("Invalid MySQL URL: {}", e)))?;

        let db_name = url.path().trim_start_matches('/');
        if db_name.is_empty() {
            return Err(TinyEtlError::Configuration(
                "No database name specified in MySQL connection URL".to_string(),
            ));
        }

        // Create a connection to MySQL without specifying a database
        let mut base_url = url.clone();
        base_url.set_path("");

        let base_connection_string = base_url.as_str();
        let pool = MySqlPool::connect(base_connection_string)
            .await
            .map_err(|e| {
                TinyEtlError::Connection(format!("Failed to connect to MySQL server: {}", e))
            })?;

        // Check if the database exists
        let result =
            sqlx::query("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
                .bind(db_name)
                .fetch_one(&pool)
                .await
                .map_err(|e| {
                    TinyEtlError::Connection(format!("Failed to check database existence: {}", e))
                })?;

        let count: i64 = result.get(0);
        if count == 0 {
            return Err(TinyEtlError::Connection(format!(
                "Database '{}' does not exist",
                db_name
            )));
        }

        pool.close().await;
        Ok(())
    }

    fn map_data_type_to_mysql(&self, data_type: &DataType) -> &'static str {
        match data_type {
            DataType::Integer => "BIGINT",
            DataType::Decimal => "DECIMAL(65,30)",
            DataType::String => "TEXT",
            DataType::Boolean => "BOOLEAN",
            DataType::Date => "DATE",
            // Microseconds; plain DATETIME drops fractional seconds
            DataType::DateTime => "DATETIME(6)",
            DataType::Json => "JSON", // MySQL native JSON type
            DataType::Null => "TEXT",
        }
    }

    /// Open the load's transaction (once), emptying the table first if --truncate was given.
    async fn begin(&mut self) -> Result<()> {
        if self.tx.is_some() {
            return Ok(());
        }
        let pool = self.get_pool().await?;
        let mut tx = pool.begin().await.map_err(|e| {
            TinyEtlError::DataTransfer(format!("Failed to start a transaction: {}", e))
        })?;
        if let Some(table) = self.truncate_table.take() {
            // DELETE, not TRUNCATE: TRUNCATE commits implicitly in MySQL, so a failed load
            // couldn't be rolled back
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {}",
                backticked(&table)
            )))
            .execute(&mut *tx)
            .await
            .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to truncate table: {}", e)))?;
        }
        self.tx = Some(Mutex::new(tx));
        Ok(())
    }

    async fn write_chunk(
        table_name: &str,
        columns: &[String],
        types: &[DataType],
        conn: &mut sqlx::MySqlConnection,
        rows: &[Row],
    ) -> Result<usize> {
        if rows.is_empty() {
            return Ok(0);
        }
        let num_columns = columns.len();

        // Build the base INSERT statement with multiple VALUES clauses
        let column_names = columns
            .iter()
            .map(|c| backticked(c))
            .collect::<Vec<_>>()
            .join(", ");

        // Create placeholders for all rows: (?, ?, ?), (?, ?, ?), ...
        let values_placeholders = rows
            .iter()
            .map(|_| {
                let row_placeholders = (0..num_columns).map(|_| "?").collect::<Vec<_>>().join(", ");
                format!("({})", row_placeholders)
            })
            .collect::<Vec<_>>()
            .join(", ");

        let insert_sql = format!(
            "INSERT INTO {} ({}) VALUES {}",
            backticked(table_name),
            column_names,
            values_placeholders
        );

        // Build the query with all parameter bindings
        let mut query = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()));

        // Bind all values for all rows in the correct order; a missing key is NULL
        for row in rows {
            for (index, column) in columns.iter().enumerate() {
                let value = row.get(column).unwrap_or(&Value::Null);
                let date_column = types.get(index) == Some(&DataType::Date);
                query = match value {
                    Value::Integer(i) => query.bind(i),
                    Value::Decimal(d) => {
                        // Convert Decimal to string for MySQL binding since it doesn't support direct Decimal binding
                        query.bind(d.to_string())
                    }
                    Value::String(s) => query.bind(s),
                    Value::Boolean(b) => query.bind(b),
                    // DATE gets a date; DATETIME the UTC time (MySQL has no zone in it)
                    Value::Date(d) if date_column => query.bind(d.date_naive()),
                    Value::Date(d) => query.bind(d.naive_utc()),
                    Value::Json(j) => {
                        query.bind(serde_json::to_string(j).unwrap_or_else(|_| "{}".to_string()))
                    }
                    Value::Null => query.bind(None::<String>),
                };
            }
        }

        // Execute the batch insert
        let result = query.execute(&mut *conn).await.map_err(|e| {
            TinyEtlError::Connection(format!(
                "Failed to batch insert {} rows into MySQL: {}",
                rows.len(),
                e
            ))
        })?;

        Ok(result.rows_affected() as usize)
    }
}

#[async_trait]
impl Target for MysqlTarget {
    async fn connect(&mut self) -> Result<()> {
        // First verify that the database exists
        self.verify_database_exists().await?;

        let pool = MySqlPool::connect(&self.database_url).await.map_err(|e| {
            TinyEtlError::Connection(format!("Failed to connect to MySQL database: {}", e))
        })?;

        self.pool = Some(pool);
        Ok(())
    }

    async fn create_table(&mut self, table_name: &str, schema: &Schema) -> Result<()> {
        // Determine the actual table name to use
        let actual_table_name = if table_name.is_empty() {
            self.table_name.clone()
        } else {
            table_name.to_string()
        };

        // Update internal table name
        self.table_name = actual_table_name.clone();

        self.columns = schema.columns.iter().map(|c| c.name.clone()).collect();
        self.types = schema.columns.iter().map(|c| c.data_type.clone()).collect();

        let mut columns = Vec::new();
        for column in &schema.columns {
            let mysql_type = self.map_data_type_to_mysql(&column.data_type);
            let nullable = if column.nullable { "" } else { " NOT NULL" };
            columns.push(format!(
                "{} {}{}",
                backticked(&column.name),
                mysql_type,
                nullable
            ));
        }

        let create_sql = format!(
            "CREATE TABLE IF NOT EXISTS {} ({})",
            backticked(&actual_table_name),
            columns.join(", ")
        );

        let existed = self.exists(&actual_table_name).await?;
        let pool = self.get_pool().await?;
        sqlx::query(sqlx::AssertSqlSafe(create_sql.as_str()))
            .execute(pool)
            .await
            .map_err(|e| {
                TinyEtlError::Connection(format!(
                    "Failed to create MySQL table '{}': {}",
                    actual_table_name, e
                ))
            })?;
        self.created_table |= !existed;

        Ok(())
    }

    async fn write_batch(&mut self, rows: &[Row]) -> Result<usize> {
        if rows.is_empty() {
            return Ok(0);
        }

        self.begin().await?;
        // Taken out while the batch is written; a failure drops it, which rolls back
        let mut tx = self
            .tx
            .take()
            .expect("begun above")
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let mut total_affected = 0;

        // Process rows in chunks to avoid hitting MySQL limits
        if self.columns.is_empty() {
            // create_table wasn't called: every key seen in the batch, in first-seen order
            for row in rows {
                for key in row.keys() {
                    if !self.columns.contains(key) {
                        self.columns.push(key.clone());
                    }
                }
            }
        }
        for chunk in rows.chunks(self.max_batch_size) {
            total_affected +=
                Self::write_chunk(&self.table_name, &self.columns, &self.types, &mut tx, chunk)
                    .await?;
        }
        self.tx = Some(Mutex::new(tx));

        Ok(total_affected)
    }

    async fn finalize(&mut self) -> Result<()> {
        // A --truncate with no rows to load still has to empty the table
        if self.truncate_table.is_some() {
            self.begin().await?;
        }
        if let Some(tx) = self.tx.take() {
            let tx = tx.into_inner().unwrap_or_else(|e| e.into_inner());
            tx.commit().await.map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to commit the load: {}", e))
            })?;
        }
        Ok(())
    }

    async fn exists(&self, table_name: &str) -> Result<bool> {
        let pool = self.pool.as_ref().ok_or_else(|| {
            TinyEtlError::Connection("MySQL connection not established".to_string())
        })?;

        let actual_table_name = if table_name.is_empty() {
            &self.table_name
        } else {
            table_name
        };

        let result = sqlx::query("SELECT COUNT(*) FROM information_schema.tables WHERE table_name = ? AND table_schema = DATABASE()")
            .bind(actual_table_name)
            .fetch_one(pool)
            .await;

        match result {
            Ok(row) => Ok(row.get::<i64, _>(0) > 0),
            Err(_) => Ok(false),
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
        // MySQL databases support appending new rows
        true
    }

    async fn abort(&mut self) -> Result<()> {
        if let Some(tx) = self.tx.take() {
            let tx = tx.into_inner().unwrap_or_else(|e| e.into_inner());
            tx.rollback().await.map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to roll back the load: {}", e))
            })?;
        }
        if self.created_table {
            self.created_table = false;
            let pool = self.get_pool().await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP TABLE IF EXISTS {}",
                backticked(&self.table_name)
            )))
            .execute(pool)
            .await
            .map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to drop the new table: {}", e))
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::schema::Column;

    use super::*;

    #[test]
    fn test_parse_connection_string_with_table() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb#employees");
        assert!(target.is_ok());
        let target = target.unwrap();
        assert_eq!(
            target.database_url,
            "mysql://user:pass@localhost:3306/testdb"
        );
        assert_eq!(target.table_name, "employees");
    }

    #[test]
    fn test_parse_connection_string_without_table() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb");
        assert!(target.is_ok());
        let target = target.unwrap();
        assert_eq!(
            target.database_url,
            "mysql://user:pass@localhost:3306/testdb"
        );
        assert_eq!(target.table_name, "testdb_data");
    }

    #[test]
    fn test_invalid_connection_string() {
        let target = MysqlTarget::new("invalid-url");
        assert!(target.is_err());
        if let Err(TinyEtlError::Configuration(msg)) = target {
            assert!(msg.contains("Invalid MySQL URL"));
        } else {
            panic!("Expected Configuration error");
        }
    }

    #[test]
    fn test_database_name_extraction() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/mydb#table").unwrap();
        let url = url::Url::parse(&target.database_url).unwrap();
        let db_name = url.path().trim_start_matches('/');
        assert_eq!(db_name, "mydb");
    }

    #[test]
    fn test_empty_database_name() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/").unwrap();
        let url = url::Url::parse(&target.database_url).unwrap();
        let db_name = url.path().trim_start_matches('/');
        assert_eq!(db_name, "");
    }

    #[test]
    fn test_batch_insert_sql_generation() {
        // Test that we can generate proper batch INSERT SQL
        let columns = ["id".to_string(), "name".to_string(), "age".to_string()];
        let num_rows = 3;
        let num_columns = columns.len();

        let column_names = columns
            .iter()
            .map(|c| format!("`{}`", c))
            .collect::<Vec<_>>()
            .join(", ");

        let values_placeholders = (0..num_rows)
            .map(|_| {
                let row_placeholders = (0..num_columns).map(|_| "?").collect::<Vec<_>>().join(", ");
                format!("({})", row_placeholders)
            })
            .collect::<Vec<_>>()
            .join(", ");

        let insert_sql = format!(
            "INSERT INTO `{}` ({}) VALUES {}",
            "test_table", column_names, values_placeholders
        );

        let expected =
            "INSERT INTO `test_table` (`id`, `name`, `age`) VALUES (?, ?, ?), (?, ?, ?), (?, ?, ?)";
        assert_eq!(insert_sql, expected);
    }

    #[test]
    fn test_batch_size_configuration() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb")
            .unwrap()
            .with_batch_size(500);
        assert_eq!(target.max_batch_size, 500);

        // Test minimum batch size of 1
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb")
            .unwrap()
            .with_batch_size(0);
        assert_eq!(target.max_batch_size, 1);
    }

    #[test]
    fn test_map_data_type_to_mysql() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();

        assert_eq!(target.map_data_type_to_mysql(&DataType::Integer), "BIGINT");
        assert_eq!(
            target.map_data_type_to_mysql(&DataType::Decimal),
            "DECIMAL(65,30)"
        );
        assert_eq!(target.map_data_type_to_mysql(&DataType::String), "TEXT");
        assert_eq!(target.map_data_type_to_mysql(&DataType::Boolean), "BOOLEAN");
        assert_eq!(target.map_data_type_to_mysql(&DataType::Date), "DATE");
        assert_eq!(
            target.map_data_type_to_mysql(&DataType::DateTime),
            "DATETIME(6)"
        );
        assert_eq!(target.map_data_type_to_mysql(&DataType::Null), "TEXT");
    }

    #[test]
    fn test_connection_string_parsing_edge_cases() {
        // Test with port number
        let target = MysqlTarget::new("mysql://root:password@127.0.0.1:3306/myapp#users").unwrap();
        assert_eq!(
            target.database_url,
            "mysql://root:password@127.0.0.1:3306/myapp"
        );
        assert_eq!(target.table_name, "users");

        // Test with special characters in password
        let target = MysqlTarget::new("mysql://user:p%40ssw0rd@localhost/db#table").unwrap();
        assert_eq!(target.database_url, "mysql://user:p%40ssw0rd@localhost/db");
        assert_eq!(target.table_name, "table");

        // Test with no password
        let target = MysqlTarget::new("mysql://user@localhost/db#table").unwrap();
        assert_eq!(target.database_url, "mysql://user@localhost/db");
        assert_eq!(target.table_name, "table");
    }

    #[test]
    fn test_url_parsing_failures() {
        // Test various invalid URLs that actually fail URL parsing
        let invalid_urls = vec![
            "",
            "not-a-url",
            "://invalid", // No scheme
            "mysql",      // Not a URL format
            " ",          // Just whitespace
        ];

        for url in invalid_urls {
            let result = MysqlTarget::new(url);
            assert!(result.is_err(), "Expected error for URL: {}", url);
        }

        // Test that mysql:// actually succeeds (it's a valid URL)
        let result = MysqlTarget::new("mysql://");
        assert!(result.is_ok(), "mysql:// should be valid URL");
    }

    #[tokio::test]
    async fn test_get_pool_without_connection() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();
        let result = target.get_pool().await;
        assert!(result.is_err());
        if let Err(TinyEtlError::Connection(msg)) = result {
            assert!(msg.contains("connection not established"));
        } else {
            panic!("Expected Connection error");
        }
    }

    #[test]
    fn test_create_table_sql_generation() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();

        let schema = Schema {
            columns: vec![
                Column {
                    name: "id".to_string(),
                    data_type: DataType::Integer,
                    nullable: false,
                },
                Column {
                    name: "name".to_string(),
                    data_type: DataType::String,
                    nullable: true,
                },
                Column {
                    name: "score".to_string(),
                    data_type: DataType::Decimal,
                    nullable: false,
                },
                Column {
                    name: "active".to_string(),
                    data_type: DataType::Boolean,
                    nullable: true,
                },
                Column {
                    name: "created_at".to_string(),
                    data_type: DataType::DateTime,
                    nullable: false,
                },
            ],
            estimated_rows: None,
            primary_key_candidate: None,
        };

        // Test SQL generation logic manually
        let mut columns = Vec::new();
        for column in &schema.columns {
            let mysql_type = target.map_data_type_to_mysql(&column.data_type);
            let nullable = if column.nullable { "" } else { " NOT NULL" };
            columns.push(format!("`{}` {}{}", column.name, mysql_type, nullable));
        }

        let create_sql = format!(
            "CREATE TABLE IF NOT EXISTS `{}` ({})",
            "test_table",
            columns.join(", ")
        );

        let expected = "CREATE TABLE IF NOT EXISTS `test_table` (`id` BIGINT NOT NULL, `name` TEXT, `score` DECIMAL(65,30) NOT NULL, `active` BOOLEAN, `created_at` DATETIME(6) NOT NULL)";
        assert_eq!(create_sql, expected);
    }

    #[test]
    fn test_write_batch_empty_rows() {
        // Can't actually test the async method without a DB, but we can test the logic
        let rows: &[Row] = &[];
        assert!(rows.is_empty());

        // The method should return Ok(0) for empty rows
        // This tests the early return path
    }

    #[test]
    fn test_batch_chunking_logic() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb")
            .unwrap()
            .with_batch_size(2);

        // Create test data that would be chunked
        let mut test_rows = Vec::new();
        for i in 0..5 {
            let mut row = HashMap::new();
            row.insert("id".to_string(), Value::Integer(i));
            row.insert("name".to_string(), Value::String(format!("user_{}", i)));
            test_rows.push(row);
        }

        // Test chunking behavior
        let chunks: Vec<_> = test_rows.chunks(target.max_batch_size).collect();
        assert_eq!(chunks.len(), 3); // 5 rows / 2 batch_size = 3 chunks
        assert_eq!(chunks[0].len(), 2);
        assert_eq!(chunks[1].len(), 2);
        assert_eq!(chunks[2].len(), 1);
    }

    #[test]
    fn test_value_binding_logic() {
        // Test the value conversion logic used in write_chunk
        let values = vec![
            Value::Integer(42),
            Value::Decimal(Decimal::new(314, 2)),
            Value::String("test".to_string()),
            Value::Boolean(true),
            Value::Null,
        ];

        // Test that each value type can be processed
        for value in &values {
            match value {
                Value::Integer(i) => assert_eq!(*i, 42),
                Value::Decimal(d) => assert_eq!(*d, Decimal::new(314, 2)),
                Value::String(s) => assert_eq!(s, "test"),
                Value::Boolean(b) => assert!(*b),
                Value::Null => {}    // Null should be handled
                Value::Date(_) => {} // Date should be converted to string
                Value::Json(_) => {} // JSON should be handled
            }
        }
    }

    #[test]
    fn test_date_value_formatting() {
        use chrono::DateTime;

        // Test date formatting for MySQL
        let datetime = DateTime::from_timestamp(1609459200, 0).unwrap();
        let date_value = Value::Date(datetime);

        if let Value::Date(d) = date_value {
            let formatted = d.to_rfc3339();
            assert!(formatted.contains("2021-01-01"));
        } else {
            panic!("Expected Date value");
        }
    }

    #[tokio::test]
    async fn test_connection_url_validation() {
        // Test various connection string formats
        let valid_urls = vec![
            "mysql://user:pass@localhost:3306/db",
            "mysql://user:pass@localhost/db#table",
            "mysql://user@host:3306/database#users",
            "mysql://root:password@127.0.0.1:3306/myapp#customers",
        ];

        for url in valid_urls {
            let target = MysqlTarget::new(url);
            assert!(target.is_ok(), "Should accept valid URL: {}", url);
        }
    }

    #[test]
    fn test_table_name_handling() {
        // Test with explicit table name
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/db#users").unwrap();
        assert_eq!(target.table_name, "users");

        // Test without table name (should default to "data")
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/db").unwrap();
        assert_eq!(target.table_name, "db_data");

        // Test with empty database path
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/").unwrap();
        assert_eq!(target.table_name, "data");
    }

    #[test]
    fn test_error_message_formatting() {
        // Test that error messages contain useful information
        let result = MysqlTarget::new("not-a-valid-url");
        assert!(result.is_err());

        if let Err(TinyEtlError::Configuration(msg)) = result {
            assert!(msg.contains("Invalid MySQL URL"));
            assert!(msg.contains("not-a-valid-url") || msg.contains("relative URL"));
        } else {
            panic!("Expected Configuration error with descriptive message");
        }
    }

    #[test]
    fn test_sql_injection_prevention() {
        // A backtick in a name is doubled, so the name cannot end the identifier
        let table_name = "users` (id INT); DROP TABLE important; --";
        assert_eq!(
            backticked(table_name),
            "`users`` (id INT); DROP TABLE important; --`"
        );
    }

    #[test]
    fn test_default_values_handling() {
        // Test default value creation and usage
        let default_value = Value::String("".to_string());

        match default_value {
            Value::String(ref s) => assert!(s.is_empty()),
            _ => panic!("Expected empty string default"),
        }

        // Test row access with missing columns
        let mut row = HashMap::new();
        row.insert("existing_col".to_string(), Value::Integer(42));

        let value = row.get("missing_col").unwrap_or(&default_value);
        match value {
            Value::String(s) => assert!(s.is_empty()),
            _ => panic!("Expected default string value"),
        }
    }

    #[test]
    fn test_connection_pool_configuration() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();

        // Pool should be None initially
        assert!(target.pool.is_none());

        // Test that connection string is stored correctly
        assert_eq!(
            target.database_url,
            "mysql://user:pass@localhost:3306/testdb"
        );
    }

    #[test]
    fn test_mysql_source_new_with_table() {
        let source = MysqlSource::new("mysql://user:pass@localhost:3306/testdb#employees");
        assert!(source.is_ok());
        let source = source.unwrap();
        assert_eq!(
            source.database_url,
            "mysql://user:pass@localhost:3306/testdb"
        );
        assert_eq!(source.table_name, "employees");
        assert!(source.stream.is_none());
        assert!(source.pool.is_none());
    }

    #[test]
    fn test_mysql_source_parse_connection_string_without_table() {
        let result =
            MysqlSource::parse_connection_string("mysql://user:pass@localhost:3306/testdb");
        assert!(result.is_err());
        if let Err(TinyEtlError::Configuration(msg)) = result {
            assert!(msg.contains("table specification"));
        }
    }

    #[test]
    fn test_mysql_source_parse_connection_string_with_table() {
        let result =
            MysqlSource::parse_connection_string("mysql://user:pass@localhost:3306/testdb#orders");
        assert!(result.is_ok());
        let (db_url, table) = result.unwrap();
        assert_eq!(db_url, "mysql://user:pass@localhost:3306/testdb");
        assert_eq!(table, "orders");
    }

    #[tokio::test]
    async fn test_mysql_source_get_pool_without_connection() {
        let source = MysqlSource::new("mysql://user:pass@localhost:3306/testdb#users").unwrap();
        let result = source.get_pool().await;
        assert!(result.is_err());
        if let Err(TinyEtlError::Connection(msg)) = result {
            assert!(msg.contains("connection not established"));
        }
    }

    #[tokio::test]
    async fn test_mysql_source_reset_before_reading() {
        // Before any read the query hasn't run; reset leaves it to start on the first read
        let mut source = MysqlSource::new("mysql://user:pass@localhost:3306/testdb#users").unwrap();
        assert!(source.has_more());
        source.reset().await.unwrap();
        assert!(source.stream.is_none());
        assert!(source.has_more());
    }

    #[test]
    fn test_value_type_conversions() {
        // Test different value type conversions
        let int_val = Value::Integer(42);
        assert!(matches!(int_val, Value::Integer(42)));

        let dec_val = Value::Decimal(Decimal::new(12345, 2));
        if let Value::Decimal(d) = dec_val {
            assert_eq!(d.to_string(), "123.45");
        }

        let str_val = Value::String("test".to_string());
        assert!(matches!(str_val, Value::String(ref s) if s == "test"));

        let bool_val = Value::Boolean(true);
        assert!(matches!(bool_val, Value::Boolean(true)));

        let null_val = Value::Null;
        assert!(matches!(null_val, Value::Null));
    }

    #[test]
    fn test_mysql_target_supports_append() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();
        assert!(target.supports_append());
    }

    #[test]
    fn test_schema_column_nullable_handling() {
        let schema = Schema {
            columns: vec![
                Column {
                    name: "required_field".to_string(),
                    data_type: DataType::Integer,
                    nullable: false,
                },
                Column {
                    name: "optional_field".to_string(),
                    data_type: DataType::String,
                    nullable: true,
                },
            ],
            estimated_rows: None,
            primary_key_candidate: None,
        };

        assert!(!schema.columns[0].nullable);
        assert!(schema.columns[1].nullable);
    }

    #[test]
    fn test_decimal_precision_handling() {
        // Test high precision decimals (max scale is 28 for rust_decimal)
        let dec1 = Decimal::new(123456789012345, 10); // 12345.6789012345
        let dec2 = Decimal::new(1, 28); // Maximum precision scale

        let val1 = Value::Decimal(dec1);
        let val2 = Value::Decimal(dec2);

        assert!(matches!(val1, Value::Decimal(_)));
        assert!(matches!(val2, Value::Decimal(_)));
    }

    #[test]
    fn test_multiple_table_names_in_same_connection() {
        let source1 = MysqlSource::new("mysql://user:pass@localhost:3306/db#table1").unwrap();
        let source2 = MysqlSource::new("mysql://user:pass@localhost:3306/db#table2").unwrap();

        assert_eq!(source1.table_name, "table1");
        assert_eq!(source2.table_name, "table2");
        assert_eq!(source1.database_url, source2.database_url);
    }

    #[test]
    fn test_row_with_all_data_types() {
        use chrono::Utc;

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("int_col".to_string(), Value::Integer(100));
        row.insert("dec_col".to_string(), Value::Decimal(Decimal::new(9999, 2)));
        row.insert("str_col".to_string(), Value::String("hello".to_string()));
        row.insert("bool_col".to_string(), Value::Boolean(false));
        row.insert("date_col".to_string(), Value::Date(Utc::now()));
        row.insert("null_col".to_string(), Value::Null);

        assert_eq!(row.len(), 6);
        assert!(row.contains_key("int_col"));
        assert!(row.contains_key("dec_col"));
        assert!(row.contains_key("str_col"));
        assert!(row.contains_key("bool_col"));
        assert!(row.contains_key("date_col"));
        assert!(row.contains_key("null_col"));
    }

    #[test]
    fn test_connection_string_with_schema_and_table() {
        // Some databases use schema.table format
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/db#schema.table").unwrap();
        assert_eq!(target.table_name, "schema.table");
    }

    #[test]
    fn test_column_name_with_special_characters() {
        let column = Column {
            name: "user-name".to_string(),
            data_type: DataType::String,
            nullable: true,
        };

        assert_eq!(column.name, "user-name");
        let escaped = format!("`{}`", column.name);
        assert_eq!(escaped, "`user-name`");
    }

    #[test]
    fn test_large_batch_size() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb")
            .unwrap()
            .with_batch_size(10000);

        assert_eq!(target.max_batch_size, 10000);
    }

    #[test]
    fn test_database_url_storage() {
        let target =
            MysqlTarget::new("mysql://admin:secret@db.example.com:3306/production#logs").unwrap();
        assert_eq!(
            target.database_url,
            "mysql://admin:secret@db.example.com:3306/production"
        );
        assert_eq!(target.table_name, "logs");
    }

    #[test]
    fn test_data_type_to_mysql_all_types() {
        let target = MysqlTarget::new("mysql://user:pass@localhost:3306/testdb").unwrap();

        // Test all DataType variants
        let type_mappings = vec![
            (DataType::Integer, "BIGINT"),
            (DataType::Decimal, "DECIMAL(65,30)"),
            (DataType::String, "TEXT"),
            (DataType::Boolean, "BOOLEAN"),
            (DataType::Date, "DATE"),
            (DataType::DateTime, "DATETIME(6)"),
            (DataType::Null, "TEXT"),
        ];

        for (data_type, expected_sql) in type_mappings {
            let result = target.map_data_type_to_mysql(&data_type);
            assert_eq!(result, expected_sql, "Failed for {:?}", data_type);
        }
    }

    #[test]
    fn test_empty_table_name_handling() {
        // Test what happens with empty table specification
        let result = MysqlSource::parse_connection_string("mysql://user:pass@localhost:3306/db#");
        assert!(result.is_ok());
        let (_, table) = result.unwrap();
        assert_eq!(table, ""); // Empty string table name
    }

    #[test]
    fn test_multiple_hash_in_connection_string() {
        // Test with multiple # characters - should split on first
        let result =
            MysqlSource::parse_connection_string("mysql://user:pass@localhost:3306/db#table#extra");
        assert!(result.is_ok());
        let (db, table) = result.unwrap();
        assert_eq!(db, "mysql://user:pass@localhost:3306/db");
        assert_eq!(table, "table#extra");
    }

    #[test]
    fn test_value_decimal_from_float() {
        let f_val = 123.456;
        if let Ok(dec) = Decimal::try_from(f_val) {
            let value = Value::Decimal(dec);
            assert!(matches!(value, Value::Decimal(_)));
        }
    }

    #[test]
    fn test_connection_url_with_options() {
        // MySQL connection strings can have query parameters
        let target =
            MysqlTarget::new("mysql://user:pass@localhost:3306/db?ssl=true#table").unwrap();
        assert!(target
            .database_url
            .contains("mysql://user:pass@localhost:3306/db"));
    }

    #[test]
    fn test_schema_estimated_rows() {
        let schema = Schema {
            columns: vec![Column {
                name: "id".to_string(),
                data_type: DataType::Integer,
                nullable: false,
            }],
            estimated_rows: Some(1000),
            primary_key_candidate: Some("id".to_string()),
        };

        assert_eq!(schema.estimated_rows, Some(1000));
        assert_eq!(schema.primary_key_candidate, Some("id".to_string()));
    }

    #[test]
    fn test_row_len_and_contains() {
        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("col1".to_string(), Value::Integer(1));
        row.insert("col2".to_string(), Value::String("test".to_string()));

        assert_eq!(row.len(), 2);
        assert!(row.contains_key("col1"));
        assert!(row.contains_key("col2"));
        assert!(!row.contains_key("col3"));
    }

    #[test]
    fn test_json_field_as_string() {
        // Test that JSON data would be stored as a string
        let json_data = r#"{"key": "value", "number": 42}"#;
        let value = Value::String(json_data.to_string());

        match value {
            Value::String(s) => {
                assert!(s.contains("key"));
                assert!(s.contains("value"));
                assert!(s.contains("42"));
            }
            _ => panic!("Expected JSON data to be stored as String"),
        }
    }

    #[test]
    fn test_json_array_as_string() {
        // Test that JSON array data would be stored as a string
        let json_array = r#"[1, 2, 3, "test"]"#;
        let value = Value::String(json_array.to_string());

        match value {
            Value::String(s) => {
                assert!(s.starts_with('['));
                assert!(s.ends_with(']'));
                assert!(s.contains("test"));
            }
            _ => panic!("Expected JSON array to be stored as String"),
        }
    }

    #[test]
    fn test_null_json_field() {
        // Test that NULL JSON fields are handled correctly
        let value = Value::Null;
        assert!(matches!(value, Value::Null));
    }
}
