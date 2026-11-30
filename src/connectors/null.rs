//! The target of `--validate-only`: accepts every row and keeps none.

use async_trait::async_trait;

use crate::{
    connectors::Target,
    schema::{Row, Schema},
    Result,
};

#[derive(Default)]
pub struct NullTarget;

#[async_trait]
impl Target for NullTarget {
    async fn connect(&mut self) -> Result<()> {
        Ok(())
    }

    async fn create_table(&mut self, _table_name: &str, _schema: &Schema) -> Result<()> {
        Ok(())
    }

    /// Nothing is written
    async fn write_batch(&mut self, _rows: &[Row]) -> Result<usize> {
        Ok(0)
    }

    async fn finalize(&mut self) -> Result<()> {
        Ok(())
    }

    async fn exists(&self, _table_name: &str) -> Result<bool> {
        Ok(false)
    }

    async fn truncate(&mut self, _table_name: &str) -> Result<()> {
        Ok(())
    }

    fn supports_append(&self) -> bool {
        true
    }
}
