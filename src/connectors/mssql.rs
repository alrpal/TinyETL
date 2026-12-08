use super::ident::bracketed;
use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone, Utc};
use futures_util::stream::TryStreamExt;
use rust_decimal::Decimal;
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::compat::TokioAsyncWriteCompatExt;
use url::Url;

use crate::{
    connectors::{row_stream::RowStream, Source, Target},
    schema::{Column, DataType, Row, Schema, Value},
    Result, TinyEtlError,
};

type MssqlClient = Client<tokio_util::compat::Compat<TcpStream>>;

pub struct MssqlSource {
    connection_string: String,
    client: Option<MssqlClient>,
    table_name: String,
    query: Option<String>,
    total_rows: Option<usize>,
    schema: Option<Schema>,
    /// Each column's SQL Server type (lowercase, without its size), from infer_schema
    source_types: Vec<(String, String)>,
    /// One streaming `SELECT` for the whole read (no OFFSET paging), on its own connection
    stream: Option<RowStream>,
    consumed: bool,
}

impl MssqlSource {
    pub fn new(connection_string: &str) -> Result<Self> {
        let (_, table) = Self::parse_connection_string(connection_string)?;

        Ok(Self {
            connection_string: connection_string.to_string(),
            client: None,
            table_name: table,
            query: None,
            total_rows: None,
            stream: None,
            consumed: false,
            schema: None,
            source_types: Vec::new(),
        })
    }

    /// Read the result of `query`; `connection_string` has no `#table`
    pub fn with_query(connection_string: &str, query: &str) -> Result<Self> {
        Ok(Self {
            connection_string: connection_string.to_string(),
            client: None,
            table_name: String::new(),
            query: Some(query.to_string()),
            total_rows: None,
            stream: None,
            consumed: false,
            schema: None,
            source_types: Vec::new(),
        })
    }

    fn parse_connection_string(connection_string: &str) -> Result<(String, String)> {
        if let Some((db_part, table_part)) = connection_string.split_once('#') {
            Ok((db_part.to_string(), table_part.to_string()))
        } else {
            Err(TinyEtlError::Configuration(
                "MSSQL connection string must include table name: connection_string#table_name"
                    .to_string(),
            ))
        }
    }

    async fn create_client(connection_string: &str) -> Result<MssqlClient> {
        // Support both natural format (localhost\INSTANCE) and URL-encoded format (localhost%5CINSTANCE)
        // Replace backslashes with URL encoding before parsing
        let sanitized_url = connection_string.replace("\\", "%5C");

        let url = Url::parse(&sanitized_url)
            .map_err(|e| TinyEtlError::Configuration(format!("Invalid MSSQL URL: {}", e)))?;

        let mut config = Config::new();

        // Set server address - decode %5C back to backslash for SQL Server named instances
        if let Some(host) = url.host_str() {
            let decoded_host = host.replace("%5C", "\\").replace("%5c", "\\");
            config.host(&decoded_host);
        }

        // Set port
        if let Some(port) = url.port() {
            config.port(port);
        } else {
            config.port(1433); // Default MSSQL port
        }

        // Set database name
        let database = decode(url.path().trim_start_matches('/'));
        if !database.is_empty() {
            config.database(database);
        }

        // Set authentication
        if !url.username().is_empty() {
            // A password with `@`, `:` or `/` has to be percent-encoded in the URL
            let username = decode(url.username());
            let password = decode(url.password().unwrap_or(""));
            config.authentication(AuthMethod::sql_server(username, password));
        } else {
            // For simplicity, we require username/password authentication
            return Err(TinyEtlError::Configuration(
                "MSSQL connection requires username and password in URL format: mssql://user:pass@host:port/database#table".to_string()
            ));
        }

        // Encrypted by default, like ODBC Driver 18. The server certificate is trusted unless
        // `trust_server_certificate=false`, since most servers have a self-signed one.
        let mut encrypt = true;
        let mut trust_cert = true;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "encrypt" => encrypt = parse_bool(&key, &value)?,
                "trust_server_certificate" => trust_cert = parse_bool(&key, &value)?,
                other => {
                    return Err(TinyEtlError::Configuration(format!(
                        "Unknown SQL Server parameter '{}'. Valid parameters: encrypt, trust_server_certificate",
                        other
                    )))
                }
            }
        }
        // `encrypt=false` still encrypts the login, so the password never crosses in clear text
        config.encryption(if encrypt {
            EncryptionLevel::Required
        } else {
            EncryptionLevel::Off
        });
        if trust_cert {
            config.trust_cert();
        }

        // Add connection timeout (10 seconds)
        let tcp = timeout(
            Duration::from_secs(10),
            TcpStream::connect(config.get_addr()),
        )
        .await
        .map_err(|_| {
            TinyEtlError::Connection(
                "Connection timeout: Failed to connect to MSSQL server within 10 seconds"
                    .to_string(),
            )
        })?
        .map_err(|e| {
            TinyEtlError::Connection(format!("Failed to connect to MSSQL server: {}", e))
        })?;

        // Add authentication timeout (10 seconds)
        let client = timeout(
            Duration::from_secs(10),
            Client::connect(config, tcp.compat_write()),
        )
        .await
        .map_err(|_| {
            TinyEtlError::Connection(
                "Authentication timeout: Failed to authenticate with MSSQL within 10 seconds"
                    .to_string(),
            )
        })?
        .map_err(|e| {
            TinyEtlError::Connection(format!("Failed to authenticate with MSSQL: {}", e))
        })?;

        Ok(client)
    }
}

fn decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s)
        .decode_utf8_lossy()
        .into_owned()
}

fn parse_bool(key: &str, value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(TinyEtlError::Configuration(format!(
            "Invalid SQL Server parameter {}={}: use true or false",
            key, value
        ))),
    }
}

#[async_trait]
impl Source for MssqlSource {
    async fn connect(&mut self) -> Result<()> {
        // A query source has no `#table`
        let db_part = match &self.query {
            Some(_) => self.connection_string.clone(),
            None => Self::parse_connection_string(&self.connection_string)?.0,
        };
        self.client = Some(Self::create_client(&db_part).await?);
        Ok(())
    }

    async fn infer_schema(&mut self, _sample_size: usize) -> Result<Schema> {
        if self.client.is_none() {
            self.connect().await?;
        }

        let client = self.client.as_mut().unwrap();

        // Column names and types: of the table, or of the query's result. SQL Server describes
        // a query without running it (sp_describe_first_result_set), which also works for
        // queries with WITH or ORDER BY that can't be wrapped in a subquery.
        let mut stream = match &self.query {
            Some(sql) => client
                .query(
                    "SELECT name, system_type_name, CASE is_nullable WHEN 1 THEN 'YES' ELSE 'NO' END \
                     FROM sys.dm_exec_describe_first_result_set(@P1, NULL, 0) \
                     WHERE is_hidden = 0 ORDER BY column_ordinal",
                    &[sql],
                )
                .await
                .map_err(|e| {
                    TinyEtlError::SchemaInference(format!("Failed to describe the query: {}", e))
                })?,
            None => client
                .query(
                    format!(
                        "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_NAME = '{}' ORDER BY ORDINAL_POSITION",
                        self.table_name
                    ),
                    &[],
                )
                .await
                .map_err(|e| {
                    TinyEtlError::SchemaInference(format!("Failed to get table schema: {}", e))
                })?,
        };

        let mut columns = Vec::new();
        let mut source_types = Vec::new();

        while let Some(item) = stream.try_next().await.map_err(|e| {
            TinyEtlError::SchemaInference(format!("Failed to fetch schema results: {}", e))
        })? {
            if let tiberius::QueryItem::Row(row) = item {
                let column_name: &str = row.get(0).ok_or_else(|| {
                    TinyEtlError::SchemaInference("Missing column name".to_string())
                })?;
                let data_type: &str = row.get(1).ok_or_else(|| {
                    TinyEtlError::SchemaInference("Missing data type".to_string())
                })?;
                let is_nullable: &str = row.get(2).ok_or_else(|| {
                    TinyEtlError::SchemaInference("Missing nullable info".to_string())
                })?;

                // `decimal(10,2)` / `nvarchar(50)` from a query description: the base name
                let base_type = data_type
                    .split('(')
                    .next()
                    .unwrap_or(data_type)
                    .trim()
                    .to_lowercase();
                // `timestamp` is SQL Server's rowversion (8 bytes), not a date; time, binary,
                // uniqueidentifier and xml are text
                let data_type = match base_type.as_str() {
                    "int" | "smallint" | "tinyint" | "bigint" => DataType::Integer,
                    "float" | "real" | "decimal" | "numeric" | "money" | "smallmoney" => {
                        DataType::Decimal
                    }
                    "bit" => DataType::Boolean,
                    "date" => DataType::Date,
                    "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" => {
                        DataType::DateTime
                    }
                    _ => DataType::String,
                };
                source_types.push((column_name.to_string(), base_type));

                columns.push(Column {
                    name: column_name.to_string(),
                    data_type,
                    nullable: is_nullable.eq_ignore_ascii_case("YES"),
                });
            }
        }

        if columns.is_empty() {
            return Err(TinyEtlError::SchemaInference(match &self.query {
                Some(_) => "The query returns no columns".to_string(),
                None => format!("Table '{}' not found or has no columns", self.table_name),
            }));
        }

        let schema = Schema {
            columns,
            estimated_rows: None,
            primary_key_candidate: None,
        };

        self.schema = Some(schema.clone());
        self.source_types = source_types;
        Ok(schema)
    }

    async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
        if self.client.is_none() {
            return Err(TinyEtlError::Connection(
                "Not connected to MSSQL".to_string(),
            ));
        }
        if self.stream.is_none() {
            self.stream = Some(self.start_stream());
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
        if self.total_rows.is_some() {
            return Ok(self.total_rows);
        }

        Ok(None) // For simplicity, we don't implement this optimization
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

impl MssqlSource {
    /// Run the query once on a new connection and stream the rows.
    fn start_stream(&self) -> RowStream {
        let connection_string = self.connection_string.clone();
        let sql = match &self.query {
            Some(query) => query.clone(),
            // tiberius reads money as a float, so a table's money columns are read as DECIMAL
            None if self.source_types.iter().any(|(_, t)| is_money(t)) => format!(
                "SELECT {} FROM {}",
                self.source_types
                    .iter()
                    .map(|(name, sql_type)| {
                        let quoted = bracketed(name);
                        match sql_type.as_str() {
                            "money" => format!("CAST({} AS DECIMAL(19,4)) AS {}", quoted, quoted),
                            "smallmoney" => {
                                format!("CAST({} AS DECIMAL(10,4)) AS {}", quoted, quoted)
                            }
                            _ => quoted,
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                self.table_name
            ),
            None => format!("SELECT * FROM {}", self.table_name),
        };
        let money: Vec<String> = self
            .source_types
            .iter()
            .filter(|(_, t)| is_money(t))
            .map(|(name, _)| name.clone())
            .collect();
        RowStream::spawn(move |mut sink| async move {
            let client = Self::create_client(&connection_string)
                .await
                .map_err(|e| e.to_string());
            let mut client = match client {
                Ok(client) => client,
                Err(message) => return sink.fail(message).await,
            };
            let mut stream = match client.query(sql, &[]).await {
                Ok(stream) => stream.into_row_stream(),
                Err(e) => return sink.fail(format!("Failed to execute query: {}", e)).await,
            };
            loop {
                match stream.try_next().await {
                    Ok(Some(row)) => {
                        let values: Row = row
                            .cells()
                            .map(|(column, data)| {
                                let is_money = money.iter().any(|m| m == column.name());
                                (column.name().to_string(), cell_value(data, is_money))
                            })
                            .collect();
                        if !sink.push(values).await {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => return sink.fail(format!("Failed to fetch results: {}", e)).await,
                }
            }
            drop(stream);
            sink.finish().await;
        })
    }
}

/// A decimal's digits with `scale` decimal places (tiberius's Display adds `.0` at scale 0)
fn numeric_text(value: i128, scale: u8) -> String {
    let digits = value.unsigned_abs().to_string();
    let scale = scale as usize;
    let sign = if value < 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{}{}", sign, digits);
    }
    let digits = format!("{:0>width$}", digits, width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    format!("{}{}.{}", sign, whole, fraction)
}

fn is_money(sql_type: &str) -> bool {
    sql_type == "money" || sql_type == "smallmoney"
}

/// A float as its shortest round-trip text, then a Decimal (0.1, not 0.1000000000000000055)
fn float_value(text: String) -> Value {
    match text.parse::<Decimal>() {
        Ok(d) => Value::Decimal(d),
        Err(_) => Value::String(text),
    }
}

/// A SQL Server value as a TinyETL value, by the type SQL Server sent. `money` marks a money
/// column: its amounts drop the trailing zeros of the 4 decimal places money keeps.
fn cell_value(data: &ColumnData<'static>, money: bool) -> Value {
    use tiberius::FromSql;
    let value = match data {
        ColumnData::U8(v) => v.map(|v| Value::Integer(v.into())),
        ColumnData::I16(v) => v.map(|v| Value::Integer(v.into())),
        ColumnData::I32(v) => v.map(|v| Value::Integer(v.into())),
        ColumnData::I64(v) => v.map(Value::Integer),
        // Money from a query arrives as a float of a 4-decimal amount
        ColumnData::F64(v) if money => {
            v.map(|f| match Decimal::from_f64_retain((f * 1e4).round()) {
                Some(units) => Value::Decimal((units / Decimal::from(10_000)).normalize()),
                None => float_value(f.to_string()),
            })
        }
        ColumnData::F32(v) => v.map(|f| float_value(f.to_string())),
        ColumnData::F64(v) => v.map(|f| float_value(f.to_string())),
        ColumnData::Bit(v) => v.map(Value::Boolean),
        ColumnData::String(v) => v.as_ref().map(|s| Value::String(s.to_string())),
        ColumnData::Guid(v) => v.map(|g| Value::String(g.to_string())),
        ColumnData::Binary(v) => v
            .as_ref()
            .map(|b| Value::String(format!("0x{}", hex::encode(b)))),
        // An exact Decimal, or the digits as text when they don't fit one (decimal(38) can
        // hold more than a Decimal's 28 digits)
        ColumnData::Numeric(v) => {
            v.map(
                |n| match Decimal::try_from_i128_with_scale(n.value(), n.scale().into()) {
                    Ok(d) if money => Value::Decimal(d.normalize()),
                    Ok(d) => Value::Decimal(d),
                    Err(_) => Value::String(numeric_text(n.value(), n.scale())),
                },
            )
        }
        ColumnData::Xml(v) => v.as_ref().map(|x| Value::String(x.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(data)
                .ok()
                .flatten()
                .map(|dt| Value::Date(Utc.from_utc_datetime(&dt)))
        }
        ColumnData::Date(_) => chrono::NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .map(|d| Value::Date(Utc.from_utc_datetime(&d.and_time(chrono::NaiveTime::MIN)))),
        // No TinyETL time type: text as hh:mm:ss[.fffffff]
        ColumnData::Time(_) => chrono::NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map(|t| Value::String(t.format("%H:%M:%S%.f").to_string())),
        // The instant, in UTC
        ColumnData::DateTimeOffset(_) => chrono::DateTime::<chrono::FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map(|dt| Value::Date(dt.with_timezone(&Utc))),
    };
    value.unwrap_or(Value::Null)
}

/// A date or datetime literal for a column of `expected_type`: `'2024-01-15'` for DATE, else
/// the UTC time with as many fraction digits as it needs: none, milliseconds (all DATETIME
/// takes) or DATETIME2's 100 ns
fn datetime_literal(dt: &chrono::DateTime<Utc>, expected_type: &DataType) -> String {
    use chrono::Timelike;
    if *expected_type == DataType::Date {
        return format!("'{}'", dt.format("%Y-%m-%d"));
    }
    let seconds = dt.format("%Y-%m-%d %H:%M:%S");
    let nanos = dt.nanosecond() % 1_000_000_000;
    if nanos == 0 {
        format!("'{}'", seconds)
    } else if nanos.is_multiple_of(1_000_000) {
        format!("'{}.{:03}'", seconds, nanos / 1_000_000)
    } else {
        format!("'{}.{:07}'", seconds, nanos / 100)
    }
}

pub struct MssqlTarget {
    connection_string: String,
    table_name: String,
    client: Option<MssqlClient>,
    max_batch_size: usize,
    schema: Option<Schema>,
    /// The load runs in one transaction, begun in create_table (so a new table is part of
    /// it) and committed in finalize. If the transfer fails, the connection closes
    /// uncommitted and SQL Server rolls the transaction back.
    in_transaction: bool,
    /// truncate() was called: empty the table inside the load's transaction
    truncate_table: Option<String>,
}

impl MssqlTarget {
    /// Open the load's transaction (once), emptying the table first if --truncate was given.
    async fn begin(&mut self) -> Result<()> {
        if self.in_transaction {
            return Ok(());
        }
        if self.client.is_none() {
            self.connect().await?;
        }
        let table = self.truncate_table.take();
        let client = self.client.as_mut().unwrap();
        let done = {
            let stream = client
                .simple_query("BEGIN TRANSACTION")
                .await
                .map_err(|e| e.to_string());
            match stream {
                Ok(stream) => stream
                    .into_results()
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                Err(message) => Err(message),
            }
        };
        done.map_err(|message| {
            TinyEtlError::DataTransfer(format!("Failed to start a transaction: {}", message))
        })?;
        self.in_transaction = true;
        if let Some(table) = table {
            // DELETE rather than TRUNCATE: it needs only DELETE permission, not ALTER
            client
                .execute(format!("DELETE FROM {}", bracketed(&table)), &[])
                .await
                .map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to truncate table: {}", e))
                })?;
        }
        Ok(())
    }

    pub fn new(connection_string: &str) -> Result<Self> {
        let (_, table_name) = Self::parse_connection_string(connection_string)?;

        Ok(Self {
            connection_string: connection_string.to_string(),
            table_name,
            client: None,
            max_batch_size: 1000,
            schema: None,
            in_transaction: false,
            truncate_table: None,
        })
    }

    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.max_batch_size = batch_size.max(1);
        self
    }

    fn parse_connection_string(connection_string: &str) -> Result<(String, String)> {
        if let Some((db_part, table_part)) = connection_string.split_once('#') {
            Ok((db_part.to_string(), table_part.to_string()))
        } else {
            Err(TinyEtlError::Configuration(
                "MSSQL connection string must include table name: connection_string#table_name"
                    .to_string(),
            ))
        }
    }

    async fn create_client(connection_string: &str) -> Result<MssqlClient> {
        MssqlSource::create_client(connection_string).await
    }

    fn sql_type_from_data_type(data_type: &DataType) -> &'static str {
        match data_type {
            DataType::Integer => "BIGINT",
            // As in DuckDB: 28 integer digits and 10 decimal places
            DataType::Decimal => "DECIMAL(38,10)",
            DataType::String => "NVARCHAR(MAX)",
            DataType::Boolean => "BIT",
            DataType::Date => "DATE",
            DataType::DateTime => "DATETIME2",
            DataType::Json => "NVARCHAR(MAX)", // MSSQL stores JSON as NVARCHAR
            DataType::Null => "NVARCHAR(MAX)", // Default to string for null type
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn format_value_for_insert(value: &Value, expected_type: &DataType) -> String {
        match value {
            Value::Null => "NULL".to_string(),
            Value::String(s) => {
                // Try to coerce string to expected type
                match expected_type {
                    DataType::Integer => {
                        if let Ok(i) = s.parse::<i64>() {
                            i.to_string()
                        } else {
                            "NULL".to_string()
                        }
                    }
                    DataType::Decimal => {
                        if let Ok(d) = s.trim().parse::<Decimal>() {
                            d.to_string()
                        } else {
                            "NULL".to_string()
                        }
                    }
                    DataType::Boolean => match s.to_lowercase().as_str() {
                        "true" | "1" | "yes" => "1".to_string(),
                        "false" | "0" | "no" => "0".to_string(),
                        _ => "NULL".to_string(),
                    },
                    _ => format!("N'{}'", s.replace("'", "''")),
                }
            }
            Value::Integer(i) => match expected_type {
                DataType::String => format!("N'{}'", i),
                _ => i.to_string(),
            },
            Value::Decimal(d) => match expected_type {
                DataType::String => format!("N'{}'", d),
                _ => d.to_string(),
            },
            Value::Boolean(b) => match expected_type {
                DataType::String => format!("N'{}'", if *b { "true" } else { "false" }),
                _ => if *b { "1" } else { "0" }.to_string(),
            },
            Value::Date(dt) => datetime_literal(dt, expected_type),
            Value::Json(j) => {
                let json_str = serde_json::to_string(j).unwrap_or_else(|_| "{}".to_string());
                format!("N'{}'", json_str.replace("'", "''"))
            }
        }
    }

    // Write value directly to a string buffer for better performance
    fn write_value_to_buffer(buffer: &mut String, value: &Value, expected_type: &DataType) {
        match value {
            Value::Null => buffer.push_str("NULL"),
            Value::String(s) => {
                match expected_type {
                    DataType::Integer => {
                        if let Ok(i) = s.parse::<i64>() {
                            buffer.push_str(&i.to_string());
                        } else {
                            buffer.push_str("NULL");
                        }
                    }
                    DataType::Decimal => {
                        if let Ok(d) = s.trim().parse::<Decimal>() {
                            buffer.push_str(&d.to_string());
                        } else {
                            buffer.push_str("NULL");
                        }
                    }
                    DataType::Boolean => {
                        buffer.push_str(match s.to_lowercase().as_str() {
                            "true" | "1" | "yes" => "1",
                            "false" | "0" | "no" => "0",
                            _ => "NULL",
                        });
                    }
                    _ => {
                        buffer.push_str("N'");
                        // Escape single quotes
                        for ch in s.chars() {
                            if ch == '\'' {
                                buffer.push_str("''");
                            } else {
                                buffer.push(ch);
                            }
                        }
                        buffer.push('\'');
                    }
                }
            }
            Value::Integer(i) => {
                if matches!(expected_type, DataType::String) {
                    buffer.push_str("N'");
                    buffer.push_str(&i.to_string());
                    buffer.push('\'');
                } else {
                    buffer.push_str(&i.to_string());
                }
            }
            // The exact digits; a float would round 922337203685477.5808
            Value::Decimal(d) => {
                if matches!(expected_type, DataType::String) {
                    buffer.push_str("N'");
                    buffer.push_str(&d.to_string());
                    buffer.push('\'');
                } else {
                    buffer.push_str(&d.to_string());
                }
            }
            Value::Boolean(b) => {
                if matches!(expected_type, DataType::String) {
                    buffer.push_str(if *b { "N'true'" } else { "N'false'" });
                } else {
                    buffer.push(if *b { '1' } else { '0' });
                }
            }
            Value::Date(dt) => buffer.push_str(&datetime_literal(dt, expected_type)),
            Value::Json(j) => {
                buffer.push_str("N'");
                let json_str = serde_json::to_string(j).unwrap_or_else(|_| "{}".to_string());
                for ch in json_str.chars() {
                    if ch == '\'' {
                        buffer.push_str("''");
                    } else {
                        buffer.push(ch);
                    }
                }
                buffer.push('\'');
            }
        }
    }
}

#[async_trait]
impl Target for MssqlTarget {
    async fn connect(&mut self) -> Result<()> {
        let (db_part, _) = Self::parse_connection_string(&self.connection_string)?;
        self.client = Some(Self::create_client(&db_part).await?);
        Ok(())
    }

    async fn create_table(&mut self, table_name: &str, schema: &Schema) -> Result<()> {
        if self.client.is_none() {
            self.connect().await?;
        }
        // Inside the load's transaction, so a failed load leaves no table behind
        self.begin().await?;

        let client = self.client.as_mut().unwrap();
        self.schema = Some(schema.clone());

        // Build CREATE TABLE statement with IF NOT EXISTS logic
        let mut columns_sql = Vec::new();
        for column in &schema.columns {
            let sql_type = Self::sql_type_from_data_type(&column.data_type);
            let nullable = if column.nullable { "NULL" } else { "NOT NULL" };
            columns_sql.push(format!(
                "{} {} {}",
                bracketed(&column.name),
                sql_type,
                nullable
            ));
        }

        // SQL Server doesn't have CREATE TABLE IF NOT EXISTS, so we use IF NOT EXISTS wrapper
        let create_table_sql = format!(
            "IF NOT EXISTS (SELECT * FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_NAME = '{}') \
             BEGIN CREATE TABLE {} ({}) END",
            table_name.replace("'", "''"), // Escape single quotes
            bracketed(table_name),
            columns_sql.join(", ")
        );

        client
            .execute(&create_table_sql, &[])
            .await
            .map_err(|e| TinyEtlError::DataTransfer(format!("Failed to create table: {}", e)))?;

        Ok(())
    }

    async fn write_batch(&mut self, rows: &[Row]) -> Result<usize> {
        if self.client.is_none() {
            return Err(TinyEtlError::Connection(
                "Not connected to MSSQL".to_string(),
            ));
        }

        if rows.is_empty() {
            return Ok(0);
        }
        self.begin().await?;

        let client = self.client.as_mut().unwrap();
        let schema = self
            .schema
            .as_ref()
            .ok_or_else(|| TinyEtlError::DataTransfer("Schema not set".to_string()))?;

        // Build column names
        let column_names: Vec<String> = schema.columns.iter().map(|c| bracketed(&c.name)).collect();

        let mut total_written = 0;

        // Process rows in larger chunks for better performance
        // SQL Server can handle 1000 rows per INSERT statement efficiently
        let chunk_size = self.max_batch_size.min(1000);

        // Process without explicit transaction management - let tiberius handle it
        // (tiberius uses autocommit by default which is fine for bulk inserts)
        let result = async {
            for chunk in rows.chunks(chunk_size) {
                // Build the INSERT statement directly to avoid intermediate allocations
                // Estimate size: table name + columns + (~100 bytes per row avg)
                let estimated_size = 200 + column_names.len() * 25 + chunk.len() * 150;
                let mut insert_sql = String::with_capacity(estimated_size);

                insert_sql.push_str("INSERT INTO [");
                insert_sql.push_str(&self.table_name);
                insert_sql.push_str("] (");
                insert_sql.push_str(&column_names.join(", "));
                insert_sql.push_str(") VALUES ");

                // A key missing from a row (optional JSON fields) is written as NULL
                for (row_idx, row) in chunk.iter().enumerate() {
                    if row_idx > 0 {
                        insert_sql.push_str(", ");
                    }
                    insert_sql.push('(');

                    // Write VALUES clause directly into the string buffer for maximum performance
                    for (col_idx, col) in schema.columns.iter().enumerate() {
                        if col_idx > 0 {
                            insert_sql.push_str(", ");
                        }

                        let value = row.get(&col.name).unwrap_or(&Value::Null);
                        Self::write_value_to_buffer(&mut insert_sql, value, &col.data_type);
                    }

                    insert_sql.push(')');
                }

                client.execute(&insert_sql, &[]).await.map_err(|e| {
                    TinyEtlError::DataTransfer(format!("Failed to insert batch: {}", e))
                })?;

                total_written += chunk.len();
            }
            Ok::<usize, TinyEtlError>(total_written)
        }
        .await;

        // Return result
        result
    }

    async fn finalize(&mut self) -> Result<()> {
        // A --truncate with no rows to load still has to empty the table
        if self.truncate_table.is_some() {
            self.begin().await?;
        }
        if self.in_transaction {
            let client = self.client.as_mut().unwrap();
            let done = {
                let stream = client
                    .simple_query("COMMIT TRANSACTION")
                    .await
                    .map_err(|e| e.to_string());
                match stream {
                    Ok(stream) => stream
                        .into_results()
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                    Err(message) => Err(message),
                }
            };
            done.map_err(|message| {
                TinyEtlError::DataTransfer(format!("Failed to commit the load: {}", message))
            })?;
            self.in_transaction = false;
        }
        Ok(())
    }

    async fn exists(&self, table_name: &str) -> Result<bool> {
        if self.client.is_none() {
            return Err(TinyEtlError::Connection(
                "Not connected to MSSQL".to_string(),
            ));
        }

        // We need to create a temporary connection since the method is not mutable
        let (db_part, _) = Self::parse_connection_string(&self.connection_string)?;
        let mut client = Self::create_client(&db_part).await?;

        let query = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_NAME = @P1";
        let stream = client.query(query, &[&table_name]).await.map_err(|e| {
            TinyEtlError::Connection(format!("Failed to check table existence: {}", e))
        })?;
        // into_row skips the column metadata that comes before the first row; looking only at
        // the stream's first item always missed the row, so existing tables were never found
        // (and --truncate never ran)
        let row = stream.into_row().await.map_err(|e| {
            TinyEtlError::Connection(format!("Failed to fetch existence result: {}", e))
        })?;
        let count = row.and_then(|r| r.try_get::<i32, usize>(0).ok().flatten());
        Ok(matches!(count, Some(count) if count > 0))
    }

    async fn truncate(&mut self, table_name: &str) -> Result<()> {
        // Deferred into the load's transaction, so a failed load keeps the old rows
        self.truncate_table = Some(table_name.to_string());
        Ok(())
    }

    fn supports_append(&self) -> bool {
        true // MSSQL supports INSERT operations on existing tables
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{DataType, Value};
    use std::collections::HashMap;

    #[test]
    fn test_parse_bool() {
        assert!(parse_bool("encrypt", "TRUE").unwrap());
        assert!(parse_bool("encrypt", "yes").unwrap());
        assert!(!parse_bool("encrypt", "0").unwrap());
        assert!(parse_bool("encrypt", "maybe").is_err());
    }

    #[test]
    fn test_decode_credentials() {
        assert_eq!(decode("p%40ss%3Aw%2Frd%21"), "p@ss:w/rd!");
        assert_eq!(decode("plain"), "plain");
    }

    #[tokio::test]
    async fn test_connection_parameters_are_checked_before_connecting() {
        let err = MssqlSource::create_client("mssql://sa:p@localhost:1/db?encrpyt=true")
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains("Unknown SQL Server parameter 'encrpyt'"),
            "{}",
            err
        );

        let err = MssqlSource::create_client("mssql://sa:p@localhost:1/db?encrypt=maybe")
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("encrypt=maybe"), "{}", err);
    }

    #[test]
    fn test_parse_connection_string_valid() {
        let result = MssqlSource::parse_connection_string(
            "mssql://user:pass@localhost:1433/testdb#testtable",
        );
        assert!(result.is_ok());
        let (db_part, table_name) = result.unwrap();
        assert_eq!(db_part, "mssql://user:pass@localhost:1433/testdb");
        assert_eq!(table_name, "testtable");
    }

    #[test]
    fn test_parse_connection_string_missing_table() {
        let result =
            MssqlSource::parse_connection_string("mssql://user:pass@localhost:1433/testdb");
        assert!(result.is_err());
        match result {
            Err(TinyEtlError::Configuration(msg)) => {
                assert!(msg.contains("must include table name"));
            }
            _ => panic!("Expected Configuration error"),
        }
    }

    #[test]
    fn test_parse_connection_string_with_complex_table() {
        let result = MssqlSource::parse_connection_string(
            "mssql://user:pass@localhost:1433/testdb#schema.table",
        );
        assert!(result.is_ok());
        let (_, table_name) = result.unwrap();
        assert_eq!(table_name, "schema.table");
    }

    #[test]
    fn test_mssql_source_new_valid() {
        let source = MssqlSource::new("mssql://user:pass@localhost:1433/testdb#testtable");
        assert!(source.is_ok());
        let source = source.unwrap();
        assert_eq!(source.table_name, "testtable");
        assert!(source.stream.is_none());
        assert!(source.client.is_none());
        assert!(source.schema.is_none());
    }

    #[test]
    fn test_mssql_source_new_invalid() {
        let source = MssqlSource::new("mssql://user:pass@localhost:1433/testdb");
        assert!(source.is_err());
    }

    #[test]
    fn test_mssql_source_with_query() {
        let source = MssqlSource::with_query(
            "mssql://user:pass@localhost:1433/testdb",
            "SELECT * FROM testtable WHERE id > 100",
        )
        .unwrap();

        assert_eq!(
            source.query,
            Some("SELECT * FROM testtable WHERE id > 100".to_string())
        );
    }

    #[test]
    fn test_mssql_target_new_valid() {
        let target = MssqlTarget::new("mssql://user:pass@localhost:1433/testdb#testtable");
        assert!(target.is_ok());
        let target = target.unwrap();
        assert_eq!(target.table_name, "testtable");
        assert!(target.client.is_none());
        assert_eq!(target.max_batch_size, 1000);
    }

    #[test]
    fn test_mssql_target_new_invalid() {
        let target = MssqlTarget::new("mssql://user:pass@localhost:1433/testdb");
        assert!(target.is_err());
    }

    #[test]
    fn test_mssql_target_with_batch_size() {
        let target = MssqlTarget::new("mssql://user:pass@localhost:1433/testdb#testtable")
            .unwrap()
            .with_batch_size(500);

        assert_eq!(target.max_batch_size, 500);
    }

    #[test]
    fn test_mssql_target_with_batch_size_minimum() {
        let target = MssqlTarget::new("mssql://user:pass@localhost:1433/testdb#testtable")
            .unwrap()
            .with_batch_size(0); // Should be clamped to 1

        assert_eq!(target.max_batch_size, 1);
    }

    #[test]
    fn test_sql_type_from_data_type_integer() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::Integer),
            "BIGINT"
        );
    }

    #[test]
    fn test_sql_type_from_data_type_decimal() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::Decimal),
            "DECIMAL(38,10)"
        );
    }

    #[test]
    fn test_sql_type_from_data_type_string() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::String),
            "NVARCHAR(MAX)"
        );
    }

    #[test]
    fn test_sql_type_from_data_type_boolean() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::Boolean),
            "BIT"
        );
    }

    #[test]
    fn test_sql_type_from_data_type_date() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::Date),
            "DATE"
        );
    }

    #[test]
    fn test_datetime_literal() {
        let at = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .with_timezone(&Utc)
        };
        let day = at("2024-01-15T00:00:00Z");
        assert_eq!(datetime_literal(&day, &DataType::Date), "'2024-01-15'");
        assert_eq!(
            datetime_literal(&day, &DataType::DateTime),
            "'2024-01-15 00:00:00'"
        );
        // Milliseconds stay three digits, which DATETIME columns take too
        assert_eq!(
            datetime_literal(&at("2024-01-15T10:30:00.5Z"), &DataType::DateTime),
            "'2024-01-15 10:30:00.500'"
        );
        // Finer times keep DATETIME2's 100 ns
        assert_eq!(
            datetime_literal(&at("2024-01-15T10:30:00.1234567Z"), &DataType::DateTime),
            "'2024-01-15 10:30:00.1234567'"
        );
    }

    #[test]
    fn test_cell_values() {
        use tiberius::numeric::Numeric;
        // Money read as DECIMAL(19,4) loses the trailing zeros, not digits
        let money =
            ColumnData::Numeric(Some(Numeric::new_with_scale(-9_223_372_036_854_775_808, 4)));
        assert_eq!(
            cell_value(&money, true),
            Value::Decimal("-922337203685477.5808".parse().unwrap())
        );
        assert_eq!(
            cell_value(&ColumnData::F64(Some(12.34)), true),
            Value::Decimal("12.34".parse().unwrap())
        );
        // decimal(38) wider than a Decimal: the digits as text
        let wide = ColumnData::Numeric(Some(Numeric::new_with_scale(
            12_345_678_901_234_567_890_123_456_789_012_345_678,
            0,
        )));
        assert_eq!(
            cell_value(&wide, false),
            Value::String("12345678901234567890123456789012345678".to_string())
        );
        assert_eq!(
            cell_value(
                &ColumnData::Binary(Some(std::borrow::Cow::Owned(vec![0xde, 0xad]))),
                false
            ),
            Value::String("0xdead".to_string())
        );
        assert_eq!(cell_value(&ColumnData::I32(None), false), Value::Null);
        assert_eq!(numeric_text(-5, 3), "-0.005");
        assert_eq!(numeric_text(12345, 2), "123.45");
    }

    #[test]
    fn test_sql_type_from_data_type_datetime() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::DateTime),
            "DATETIME2"
        );
    }

    #[test]
    fn test_sql_type_from_data_type_null() {
        assert_eq!(
            MssqlTarget::sql_type_from_data_type(&DataType::Null),
            "NVARCHAR(MAX)"
        );
    }

    #[test]
    fn test_format_value_for_insert_null() {
        let result = MssqlTarget::format_value_for_insert(&Value::Null, &DataType::String);
        assert_eq!(result, "NULL");
    }

    #[test]
    fn test_format_value_for_insert_string_to_string() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("hello".to_string()),
            &DataType::String,
        );
        assert_eq!(result, "N'hello'");
    }

    #[test]
    fn test_format_value_for_insert_string_with_quotes() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("O'Brien".to_string()),
            &DataType::String,
        );
        assert_eq!(result, "N'O''Brien'");
    }

    #[test]
    fn test_format_value_for_insert_string_to_integer() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("42".to_string()),
            &DataType::Integer,
        );
        assert_eq!(result, "42");
    }

    #[test]
    fn test_format_value_for_insert_string_to_integer_invalid() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("not_a_number".to_string()),
            &DataType::Integer,
        );
        assert_eq!(result, "NULL");
    }

    #[test]
    fn test_format_value_for_insert_string_to_decimal() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("3.14".to_string()),
            &DataType::Decimal,
        );
        assert_eq!(result, "3.14");
    }

    #[test]
    fn test_format_value_for_insert_string_to_boolean_true() {
        let tests = vec!["true", "TRUE", "1", "yes", "YES"];
        for s in tests {
            let result = MssqlTarget::format_value_for_insert(
                &Value::String(s.to_string()),
                &DataType::Boolean,
            );
            assert_eq!(result, "1", "Failed for input: {}", s);
        }
    }

    #[test]
    fn test_format_value_for_insert_string_to_boolean_false() {
        let tests = vec!["false", "FALSE", "0", "no", "NO"];
        for s in tests {
            let result = MssqlTarget::format_value_for_insert(
                &Value::String(s.to_string()),
                &DataType::Boolean,
            );
            assert_eq!(result, "0", "Failed for input: {}", s);
        }
    }

    #[test]
    fn test_format_value_for_insert_integer() {
        let result = MssqlTarget::format_value_for_insert(&Value::Integer(42), &DataType::Integer);
        assert_eq!(result, "42");
    }

    #[test]
    fn test_format_value_for_insert_integer_to_string() {
        let result = MssqlTarget::format_value_for_insert(&Value::Integer(42), &DataType::String);
        assert_eq!(result, "N'42'");
    }

    #[test]
    fn test_format_value_for_insert_boolean_true() {
        let result =
            MssqlTarget::format_value_for_insert(&Value::Boolean(true), &DataType::Boolean);
        assert_eq!(result, "1");
    }

    #[test]
    fn test_format_value_for_insert_boolean_false() {
        let result =
            MssqlTarget::format_value_for_insert(&Value::Boolean(false), &DataType::Boolean);
        assert_eq!(result, "0");
    }

    #[test]
    fn test_format_value_for_insert_boolean_to_string() {
        let result_true =
            MssqlTarget::format_value_for_insert(&Value::Boolean(true), &DataType::String);
        assert_eq!(result_true, "N'true'");

        let result_false =
            MssqlTarget::format_value_for_insert(&Value::Boolean(false), &DataType::String);
        assert_eq!(result_false, "N'false'");
    }

    #[test]
    fn test_format_value_for_insert_decimal() {
        use rust_decimal::Decimal;
        let dec = Decimal::new(12345, 2); // 123.45
        let result = MssqlTarget::format_value_for_insert(&Value::Decimal(dec), &DataType::Decimal);
        assert_eq!(result, "123.45");
    }

    #[test]
    fn test_format_value_for_insert_date() {
        use chrono::{DateTime, Utc};
        let dt = DateTime::parse_from_rfc3339("2024-03-15T14:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let result = MssqlTarget::format_value_for_insert(&Value::Date(dt), &DataType::DateTime);
        assert!(result.starts_with("'2024-03-15"));
        assert!(result.ends_with("'"));
    }

    #[test]
    fn test_supports_append() {
        let target = MssqlTarget::new("mssql://user:pass@localhost:1433/testdb#testtable").unwrap();
        assert!(target.supports_append());
    }

    #[test]
    fn test_parse_target_connection_string() {
        let result = MssqlTarget::parse_connection_string(
            "mssql://user:pass@localhost:1433/testdb#testtable",
        );
        assert!(result.is_ok());
        let (db_part, table_name) = result.unwrap();
        assert_eq!(db_part, "mssql://user:pass@localhost:1433/testdb");
        assert_eq!(table_name, "testtable");
    }

    #[test]
    fn test_parse_target_connection_string_error() {
        let result = MssqlTarget::parse_connection_string("mssql://user:pass@localhost/db");
        assert!(result.is_err());
    }

    #[test]
    fn test_row_with_various_types() {
        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("id".to_string(), Value::Integer(1));
        row.insert("name".to_string(), Value::String("Test".to_string()));
        row.insert("active".to_string(), Value::Boolean(true));
        row.insert(
            "score".to_string(),
            Value::Decimal(rust_decimal::Decimal::new(955, 1)),
        );
        row.insert("deleted".to_string(), Value::Null);

        assert_eq!(row.get("id"), Some(&Value::Integer(1)));
        assert_eq!(row.get("name"), Some(&Value::String("Test".to_string())));
        assert_eq!(row.get("active"), Some(&Value::Boolean(true)));
        assert_eq!(row.get("deleted"), Some(&Value::Null));
    }

    #[test]
    fn test_write_value_to_buffer_null() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Null, &DataType::String);
        assert_eq!(buffer, "NULL");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_string() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("test".to_string()),
            &DataType::String,
        );
        assert_eq!(buffer, "N'test'");
    }

    #[test]
    fn test_write_value_to_buffer_string_with_quotes() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("O'Brien's".to_string()),
            &DataType::String,
        );
        assert_eq!(buffer, "N'O''Brien''s'");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_integer_valid() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("123".to_string()),
            &DataType::Integer,
        );
        assert_eq!(buffer, "123");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_integer_invalid() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("not_a_number".to_string()),
            &DataType::Integer,
        );
        assert_eq!(buffer, "NULL");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_decimal_valid() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("3.14159".to_string()),
            &DataType::Decimal,
        );
        assert_eq!(buffer, "3.14159");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_decimal_invalid() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("not_a_decimal".to_string()),
            &DataType::Decimal,
        );
        assert_eq!(buffer, "NULL");
    }

    #[test]
    fn test_write_value_to_buffer_string_to_boolean_true_values() {
        let true_values = vec!["true", "1", "yes"];
        for val in true_values {
            let mut buffer = String::new();
            MssqlTarget::write_value_to_buffer(
                &mut buffer,
                &Value::String(val.to_string()),
                &DataType::Boolean,
            );
            assert_eq!(buffer, "1", "Failed for: {}", val);
        }
    }

    #[test]
    fn test_write_value_to_buffer_string_to_boolean_false_values() {
        let false_values = vec!["false", "0", "no"];
        for val in false_values {
            let mut buffer = String::new();
            MssqlTarget::write_value_to_buffer(
                &mut buffer,
                &Value::String(val.to_string()),
                &DataType::Boolean,
            );
            assert_eq!(buffer, "0", "Failed for: {}", val);
        }
    }

    #[test]
    fn test_write_value_to_buffer_string_to_boolean_invalid() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("maybe".to_string()),
            &DataType::Boolean,
        );
        assert_eq!(buffer, "NULL");
    }

    #[test]
    fn test_write_value_to_buffer_integer_to_integer() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Integer(42), &DataType::Integer);
        assert_eq!(buffer, "42");
    }

    #[test]
    fn test_write_value_to_buffer_integer_to_string() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Integer(123), &DataType::String);
        assert_eq!(buffer, "N'123'");
    }

    #[test]
    fn test_write_value_to_buffer_decimal_to_decimal() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::Decimal(rust_decimal::Decimal::new(314159, 5)),
            &DataType::Decimal,
        );
        assert_eq!(buffer, "3.14159");
    }

    #[test]
    fn test_write_value_to_buffer_decimal_to_string() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::Decimal(rust_decimal::Decimal::new(271828, 5)),
            &DataType::String,
        );
        assert_eq!(buffer, "N'2.71828'");
    }

    #[test]
    fn test_write_value_to_buffer_boolean_true_to_boolean() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Boolean(true), &DataType::Boolean);
        assert_eq!(buffer, "1");
    }

    #[test]
    fn test_write_value_to_buffer_boolean_false_to_boolean() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Boolean(false), &DataType::Boolean);
        assert_eq!(buffer, "0");
    }

    #[test]
    fn test_write_value_to_buffer_boolean_to_string_true() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Boolean(true), &DataType::String);
        assert_eq!(buffer, "N'true'");
    }

    #[test]
    fn test_write_value_to_buffer_boolean_to_string_false() {
        let mut buffer = String::new();
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Boolean(false), &DataType::String);
        assert_eq!(buffer, "N'false'");
    }

    #[test]
    fn test_write_value_to_buffer_date() {
        use chrono::{DateTime, Utc};
        let mut buffer = String::new();
        let dt = DateTime::parse_from_rfc3339("2024-03-15T14:30:45.123Z")
            .unwrap()
            .with_timezone(&Utc);
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Date(dt), &DataType::DateTime);
        assert!(buffer.starts_with("'2024-03-15"));
        assert!(buffer.ends_with("'"));
    }

    #[test]
    fn test_format_value_decimal_to_string() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::Decimal(rust_decimal::Decimal::new(12345, 2)),
            &DataType::String,
        );
        assert_eq!(result, "N'123.45'");
    }

    #[test]
    fn test_format_value_string_to_boolean_invalid() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("maybe".to_string()),
            &DataType::Boolean,
        );
        assert_eq!(result, "NULL");
    }

    #[test]
    fn test_format_value_string_to_decimal_invalid() {
        let result = MssqlTarget::format_value_for_insert(
            &Value::String("not_a_decimal".to_string()),
            &DataType::Decimal,
        );
        assert_eq!(result, "NULL");
    }

    #[test]
    fn test_multiple_buffer_writes() {
        let mut buffer = String::new();

        buffer.push('(');
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Integer(1), &DataType::Integer);
        buffer.push_str(", ");
        MssqlTarget::write_value_to_buffer(
            &mut buffer,
            &Value::String("test".to_string()),
            &DataType::String,
        );
        buffer.push_str(", ");
        MssqlTarget::write_value_to_buffer(&mut buffer, &Value::Boolean(true), &DataType::Boolean);
        buffer.push(')');

        assert_eq!(buffer, "(1, N'test', 1)");
    }

    #[test]
    fn test_parse_source_connection_string() {
        let result = MssqlSource::parse_connection_string(
            "mssql://user:pass@localhost:1433/testdb#testtable",
        );
        assert!(result.is_ok());
        let (db_part, table_name) = result.unwrap();
        assert_eq!(db_part, "mssql://user:pass@localhost:1433/testdb");
        assert_eq!(table_name, "testtable");
    }

    #[test]
    fn test_parse_source_connection_string_missing_table() {
        let result =
            MssqlSource::parse_connection_string("mssql://user:pass@localhost:1433/testdb");
        assert!(result.is_err());
        if let Err(TinyEtlError::Configuration(msg)) = result {
            assert!(msg.contains("must include table name"));
        }
    }

    #[test]
    fn test_source_with_query() {
        let source = MssqlSource::with_query(
            "mssql://user:pass@localhost/db",
            "SELECT * FROM custom_table WHERE active = 1",
        )
        .unwrap();

        assert!(source.query.is_some());
        assert_eq!(
            source.query.unwrap(),
            "SELECT * FROM custom_table WHERE active = 1"
        );
    }
}
