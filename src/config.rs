use crate::transformer::TransformConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub source: String,
    pub target: String,
    /// Every column as text, as written: no type inference (`--all-text`)
    pub all_text: bool,
    pub schema_file: Option<String>,
    pub batch_size: usize,
    pub preview: Option<usize>,
    pub dry_run: bool,
    pub log_level: LogLevel,
    pub skip_existing: bool,
    pub truncate: bool,
    pub transform: TransformConfig,
    /// SQL over the whole source (a DuckDB table named `source`), instead of a Lua transform
    pub sql: Option<String>,
    pub source_type: Option<String>,
    /// SQL to run on a database source instead of reading a whole table
    pub source_query: Option<String>,
    pub source_secret_id: Option<String>,
    pub dest_secret_id: Option<String>,
    pub source_options: HashMap<String, String>,
    pub target_options: HashMap<String, String>,
    /// Print the run's result (or its error) on stdout in this format; logs go to stderr
    pub summary: Option<SummaryFormat>,
    /// Hide progress: info logs and the progress bar (warnings and errors still show)
    pub quiet: bool,
    /// Add a column with each record's position in the source (1, 2, ...), named this
    pub row_number: Option<String>,
    /// Add these columns, in order, with the same text in every row
    pub add_columns: Vec<(String, String)>,
    /// Read and check the whole source, write nothing (the target isn't opened)
    pub validate_only: bool,
    /// Columns the source must have
    pub require_columns: Vec<String>,
    /// Fail unless the source has at least this many rows
    pub min_rows: Option<usize>,
    /// Fail unless the source has exactly this many rows
    pub expect_rows: Option<usize>,
    /// Add the source's columns that an existing table lacks (DuckDB)
    pub union_by_name: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source: String::new(),
            target: String::new(),
            all_text: false,
            schema_file: None,
            batch_size: 1_000, // Reduced from 10k to 1k for better memory usage with transactions
            preview: None,
            dry_run: false,
            log_level: LogLevel::Info,
            skip_existing: false,
            truncate: false,
            transform: TransformConfig::None,
            sql: None,
            source_type: None,
            source_query: None,
            source_secret_id: None,
            dest_secret_id: None,
            source_options: HashMap::new(),
            target_options: HashMap::new(),
            summary: None,
            quiet: false,
            row_number: None,
            add_columns: Vec::new(),
            validate_only: false,
            require_columns: Vec::new(),
            min_rows: None,
            expect_rows: None,
            union_by_name: false,
        }
    }
}

/// The format of `--summary`
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SummaryFormat {
    /// One JSON object on one line
    Json,
}

impl std::fmt::Display for SummaryFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SummaryFormat::Json => write!(f, "json"),
        }
    }
}

impl std::str::FromStr for SummaryFormat {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "json" => Ok(SummaryFormat::Json),
            _ => Err("Invalid summary format. Valid values: json"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogLevel::Info => write!(f, "info"),
            LogLevel::Warn => write!(f, "warn"),
            LogLevel::Error => write!(f, "error"),
        }
    }
}

impl std::str::FromStr for LogLevel {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "info" => Ok(LogLevel::Info),
            "warn" => Ok(LogLevel::Warn),
            "error" => Ok(LogLevel::Error),
            _ => Err("Invalid log level. Valid values: info, warn, error"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = Config::default();
        assert_eq!(config.batch_size, 1_000);
        assert!(!config.all_text);
        assert!(!config.dry_run);
        assert!(!config.skip_existing);
        assert!(!config.truncate);
        assert!(matches!(config.log_level, LogLevel::Info));
    }

    #[test]
    fn test_log_level_parsing() {
        assert!(matches!("info".parse::<LogLevel>(), Ok(LogLevel::Info)));
        assert!(matches!("WARN".parse::<LogLevel>(), Ok(LogLevel::Warn)));
        assert!(matches!("Error".parse::<LogLevel>(), Ok(LogLevel::Error)));
        assert!("invalid".parse::<LogLevel>().is_err());
    }

    #[test]
    fn test_log_level_display() {
        assert_eq!(LogLevel::Info.to_string(), "info");
        assert_eq!(LogLevel::Warn.to_string(), "warn");
        assert_eq!(LogLevel::Error.to_string(), "error");
    }
}
