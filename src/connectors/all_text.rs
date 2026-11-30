//! `--all-text`: every column of any source as text, with no type inference.
//!
//! Wraps a source. Its schema keeps the source's column names and order, with every column a
//! nullable String; each value becomes its text. Text sources (CSV, JSON strings) hand over
//! the text as written, so leading zeros, `+` signs, padding and date layouts survive, and an
//! empty CSV field is NULL. Typed values (JSON numbers, Excel cells, database columns) become
//! their usual text: `42`, `19.90`, `true`, nested JSON as JSON text, a date as `2024-01-15`
//! and a timestamp as RFC 3339.

use async_trait::async_trait;
use std::collections::HashSet;

use crate::{
    connectors::Source,
    schema::{DataType, Row, Schema, Value},
    Result,
};

pub struct AllTextSource {
    inner: Box<dyn Source>,
    /// Columns the source types as dates, whose values are written `YYYY-MM-DD`
    date_columns: HashSet<String>,
}

impl AllTextSource {
    pub fn new(inner: Box<dyn Source>) -> Self {
        Self {
            inner,
            date_columns: HashSet::new(),
        }
    }

    fn text(&self, column: &str, value: Value) -> Value {
        match value {
            Value::Null | Value::String(_) => value,
            Value::Date(dt) if self.date_columns.contains(column) => {
                Value::String(dt.format("%Y-%m-%d").to_string())
            }
            other => match other.to_string_for_arrow() {
                Some(text) => Value::String(text),
                None => Value::Null,
            },
        }
    }
}

#[async_trait]
impl Source for AllTextSource {
    async fn connect(&mut self) -> Result<()> {
        self.inner.connect().await
    }

    async fn infer_schema(&mut self, sample_size: usize) -> Result<Schema> {
        let mut schema = self.inner.infer_schema(sample_size).await?;
        self.date_columns = schema
            .columns
            .iter()
            .filter(|c| c.data_type == DataType::Date)
            .map(|c| c.name.clone())
            .collect();
        for column in &mut schema.columns {
            column.data_type = DataType::String;
            column.nullable = true;
        }
        schema.primary_key_candidate = None;
        Ok(schema)
    }

    async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
        let batch = self.inner.read_batch(batch_size).await?;
        Ok(batch
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|(column, value)| {
                        let text = self.text(&column, value);
                        (column, text)
                    })
                    .collect()
            })
            .collect())
    }

    async fn estimated_row_count(&self) -> Result<Option<usize>> {
        self.inner.estimated_row_count().await
    }

    async fn reset(&mut self) -> Result<()> {
        self.inner.reset().await
    }

    fn has_more(&self) -> bool {
        self.inner.has_more()
    }

    // Text is never read as a date, so no column needs a date order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Column;
    use chrono::{TimeZone, Utc};
    use rust_decimal::Decimal;
    use std::str::FromStr;

    /// A source with typed columns, as a database or Excel would give
    struct Typed {
        rows: Vec<Row>,
        read: bool,
    }

    #[async_trait]
    impl Source for Typed {
        async fn connect(&mut self) -> Result<()> {
            Ok(())
        }
        async fn infer_schema(&mut self, _sample_size: usize) -> Result<Schema> {
            let column = |name: &str, data_type| Column {
                name: name.to_string(),
                data_type,
                nullable: false,
            };
            Ok(Schema {
                columns: vec![
                    column("code", DataType::String),
                    column("n", DataType::Integer),
                    column("price", DataType::Decimal),
                    column("ok", DataType::Boolean),
                    column("day", DataType::Date),
                    column("at", DataType::DateTime),
                    column("doc", DataType::Json),
                ],
                estimated_rows: Some(self.rows.len()),
                primary_key_candidate: Some("n".to_string()),
            })
        }
        async fn read_batch(&mut self, _batch_size: usize) -> Result<Vec<Row>> {
            self.read = true;
            Ok(self.rows.clone())
        }
        async fn estimated_row_count(&self) -> Result<Option<usize>> {
            Ok(Some(self.rows.len()))
        }
        async fn reset(&mut self) -> Result<()> {
            self.read = false;
            Ok(())
        }
        fn has_more(&self) -> bool {
            !self.read
        }
    }

    #[tokio::test]
    async fn test_every_column_is_text() {
        let row = Row::from([
            ("code".to_string(), Value::String("01826".to_string())),
            ("n".to_string(), Value::Integer(42)),
            (
                "price".to_string(),
                Value::Decimal(Decimal::from_str("19.90").unwrap()),
            ),
            ("ok".to_string(), Value::Boolean(true)),
            (
                "day".to_string(),
                Value::Date(Utc.with_ymd_and_hms(2024, 1, 15, 0, 0, 0).unwrap()),
            ),
            (
                "at".to_string(),
                Value::Date(Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap()),
            ),
            (
                "doc".to_string(),
                Value::Json(serde_json::json!({"k": [1, 2]})),
            ),
        ]);
        let mut empty = row.clone();
        for value in empty.values_mut() {
            *value = Value::Null;
        }
        let mut source = AllTextSource::new(Box::new(Typed {
            rows: vec![row, empty],
            read: false,
        }));
        let schema = source.infer_schema(10).await.unwrap();
        let names: Vec<&str> = schema.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["code", "n", "price", "ok", "day", "at", "doc"]);
        assert!(schema
            .columns
            .iter()
            .all(|c| c.data_type == DataType::String && c.nullable));
        assert_eq!(schema.primary_key_candidate, None);

        let rows = source.read_batch(10).await.unwrap();
        let text = |column: &str| rows[0][column].clone();
        assert_eq!(text("code"), Value::String("01826".to_string()));
        assert_eq!(text("n"), Value::String("42".to_string()));
        assert_eq!(text("price"), Value::String("19.90".to_string()));
        assert_eq!(text("ok"), Value::String("true".to_string()));
        assert_eq!(text("day"), Value::String("2024-01-15".to_string()));
        assert_eq!(
            text("at"),
            Value::String("2024-01-15T10:30:00+00:00".to_string())
        );
        assert_eq!(text("doc"), Value::String(r#"{"k":[1,2]}"#.to_string()));
        assert!(rows[1].values().all(|v| *v == Value::Null));
        assert!(!source.has_more());
        source.reset().await.unwrap();
        assert!(source.has_more());
    }
}
