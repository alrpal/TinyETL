//! Lineage columns: `--row-number NAME` and `--add-column NAME=VALUE`.
//!
//! Wraps a source and adds columns after the source's own: the record's position in the
//! source (1 for the first record after a header, counted as rows are read, so a filter or a
//! transform doesn't renumber them) and constant text values such as a file ID or a load time.

use async_trait::async_trait;

use crate::{
    connectors::Source,
    schema::{Column, DataType, Row, Schema, Value},
    Result, TinyEtlError,
};

pub struct LineageSource {
    inner: Box<dyn Source>,
    row_number: Option<String>,
    constants: Vec<(String, String)>,
    /// Records read since the last reset
    read: i64,
}

impl LineageSource {
    pub fn new(
        inner: Box<dyn Source>,
        row_number: Option<String>,
        constants: Vec<(String, String)>,
    ) -> Result<Self> {
        let mut names: Vec<&str> = constants.iter().map(|(name, _)| name.as_str()).collect();
        names.extend(row_number.as_deref());
        for (i, name) in names.iter().enumerate() {
            if name.trim().is_empty() {
                return Err(TinyEtlError::Configuration(
                    "A lineage column needs a name".to_string(),
                ));
            }
            if names[..i].contains(name) {
                return Err(TinyEtlError::Configuration(format!(
                    "Column '{}' is added twice (--row-number / --add-column)",
                    name
                )));
            }
        }
        Ok(Self {
            inner,
            row_number,
            constants,
            read: 0,
        })
    }

    /// Whether there is anything to add
    pub fn is_needed(row_number: &Option<String>, constants: &[(String, String)]) -> bool {
        row_number.is_some() || !constants.is_empty()
    }
}

#[async_trait]
impl Source for LineageSource {
    async fn connect(&mut self) -> Result<()> {
        self.inner.connect().await
    }

    async fn infer_schema(&mut self, sample_size: usize) -> Result<Schema> {
        let mut schema = self.inner.infer_schema(sample_size).await?;
        let added = self
            .row_number
            .iter()
            .map(|name| (name, DataType::Integer, false))
            .chain(
                self.constants
                    .iter()
                    .map(|(name, _)| (name, DataType::String, false)),
            );
        for (name, data_type, nullable) in added {
            if schema.columns.iter().any(|c| &c.name == name) {
                return Err(TinyEtlError::Configuration(format!(
                    "The source already has a column '{}'; choose another name for the added column",
                    name
                )));
            }
            schema.columns.push(Column {
                name: name.clone(),
                data_type,
                nullable,
            });
        }
        Ok(schema)
    }

    async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
        let mut batch = self.inner.read_batch(batch_size).await?;
        for row in &mut batch {
            self.read += 1;
            if let Some(name) = &self.row_number {
                row.insert(name.clone(), Value::Integer(self.read));
            }
            for (name, value) in &self.constants {
                row.insert(name.clone(), Value::String(value.clone()));
            }
        }
        Ok(batch)
    }

    async fn estimated_row_count(&self) -> Result<Option<usize>> {
        self.inner.estimated_row_count().await
    }

    async fn reset(&mut self) -> Result<()> {
        self.read = 0;
        self.inner.reset().await
    }

    fn has_more(&self) -> bool {
        self.inner.has_more()
    }

    fn day_first_columns(&self) -> Vec<String> {
        self.inner.day_first_columns()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rows {
        rows: Vec<Row>,
        position: usize,
    }

    #[async_trait]
    impl Source for Rows {
        async fn connect(&mut self) -> Result<()> {
            Ok(())
        }
        async fn infer_schema(&mut self, _sample_size: usize) -> Result<Schema> {
            Ok(Schema {
                columns: vec![Column {
                    name: "id".to_string(),
                    data_type: DataType::String,
                    nullable: true,
                }],
                estimated_rows: None,
                primary_key_candidate: None,
            })
        }
        async fn read_batch(&mut self, batch_size: usize) -> Result<Vec<Row>> {
            let end = (self.position + batch_size).min(self.rows.len());
            let batch = self.rows[self.position..end].to_vec();
            self.position = end;
            Ok(batch)
        }
        async fn estimated_row_count(&self) -> Result<Option<usize>> {
            Ok(Some(self.rows.len()))
        }
        async fn reset(&mut self) -> Result<()> {
            self.position = 0;
            Ok(())
        }
        fn has_more(&self) -> bool {
            self.position < self.rows.len()
        }
    }

    fn source(n: usize) -> Box<dyn Source> {
        Box::new(Rows {
            rows: (0..n)
                .map(|i| Row::from([("id".to_string(), Value::String(format!("r{}", i)))]))
                .collect(),
            position: 0,
        })
    }

    fn constants() -> Vec<(String, String)> {
        vec![
            ("_file_id".to_string(), "f-42".to_string()),
            ("_loaded_at".to_string(), "2026-11-30T12:00:00Z".to_string()),
        ]
    }

    #[tokio::test]
    async fn test_row_numbers_and_constants() {
        let mut source =
            LineageSource::new(source(5), Some("_row_num".to_string()), constants()).unwrap();
        let schema = source.infer_schema(10).await.unwrap();
        let columns: Vec<(&str, &DataType)> = schema
            .columns
            .iter()
            .map(|c| (c.name.as_str(), &c.data_type))
            .collect();
        assert_eq!(
            columns,
            [
                ("id", &DataType::String),
                ("_row_num", &DataType::Integer),
                ("_file_id", &DataType::String),
                ("_loaded_at", &DataType::String),
            ]
        );

        let first = source.read_batch(3).await.unwrap();
        let second = source.read_batch(3).await.unwrap();
        let numbers: Vec<Value> = first
            .iter()
            .chain(&second)
            .map(|r| r["_row_num"].clone())
            .collect();
        assert_eq!(numbers, (1..=5).map(Value::Integer).collect::<Vec<_>>());
        assert_eq!(second[1]["id"], Value::String("r4".to_string()));
        assert_eq!(second[1]["_file_id"], Value::String("f-42".to_string()));

        // Numbering starts over after a reset
        source.reset().await.unwrap();
        let again = source.read_batch(1).await.unwrap();
        assert_eq!(again[0]["_row_num"], Value::Integer(1));
    }

    #[tokio::test]
    async fn test_name_clashes_are_errors() {
        let err = LineageSource::new(source(1), None, vec![("id".into(), "x".into())])
            .unwrap()
            .infer_schema(10)
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("already has a column 'id'"), "{}", err);

        let twice = LineageSource::new(source(1), Some("_file_id".to_string()), constants());
        assert!(twice.err().unwrap().to_string().contains("added twice"));
    }
}
