//! Excel workbooks: read `.xlsx`, `.xlsm`, `.xlsb`, `.xls` and `.ods` (calamine), write `.xlsx`
//! (rust_xlsxwriter). `file.xlsx#Sheet` picks the sheet; both libraries are pure Rust.

use async_trait::async_trait;
use calamine::{open_workbook_auto, Data, Reader};
use chrono::{NaiveTime, TimeZone, Utc};
use rust_decimal::Decimal;
use rust_xlsxwriter::{Format, Workbook};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::{
    connectors::{Source, Target},
    date_parser::DateParser,
    schema::{Column, DataType, Row, Schema, SchemaInferer, Value},
    Result, TinyEtlError,
};

/// Source options (`--source-option`): `header_row`, the 1-based sheet row that holds the
/// column names (rows above it are skipped; by default the first row with a value), and
/// `mode`: `table` (the default) or `grid`, one row per non-empty cell
pub const OPTIONS: &[&str] = &["header_row", "mode"];

/// The columns of grid mode, in order
const GRID_COLUMNS: [&str; 5] = ["sheet", "row_num", "col_num", "value", "cell_type"];

/// File extensions read as spreadsheets.
const READ_EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xlsb", "xls", "ods"];

/// Rows in an Excel sheet, including the header row.
const MAX_ROWS: u32 = 1_048_576;

/// Columns in an Excel sheet.
const MAX_COLUMNS: usize = 16_384;

/// Integers beyond ±2^53 lose digits as Excel numbers (doubles), so they are written as text.
const MAX_EXACT_INTEGER: i64 = 1 << 53;

/// Split `file.xlsx#Sheet` into the path and the sheet name.
fn split_sheet(connection_string: &str) -> (&str, Option<&str>) {
    match connection_string.split_once('#') {
        Some((path, sheet)) if !sheet.is_empty() => (path, Some(sheet)),
        Some((path, _)) => (path, None),
        None => (connection_string, None),
    }
}

fn extension(path: &str) -> Option<String> {
    std::path::Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
}

/// Whether `connection_string` names a spreadsheet this connector reads.
pub fn is_spreadsheet(connection_string: &str) -> bool {
    let (path, _) = split_sheet(connection_string);
    extension(path).is_some_and(|ext| READ_EXTENSIONS.contains(&ext.as_str()))
}

/// Column names from the header row: blank headers become `column_N`, and repeated names get
/// `_2`, `_3`, … so no column overwrites another.
fn header_names(cells: &[Data]) -> Vec<String> {
    let mut seen = HashSet::new();
    cells
        .iter()
        .enumerate()
        .map(|(i, cell)| {
            let text = match cell {
                Data::Empty => String::new(),
                Data::Float(f) if f.fract() == 0.0 => format!("{}", *f as i64),
                other => other.to_string().trim().to_string(),
            };
            let base = if text.is_empty() {
                format!("column_{}", i + 1)
            } else {
                text
            };
            let mut name = base.clone();
            let mut n = 2;
            while !seen.insert(name.clone()) {
                name = format!("{}_{}", base, n);
                n += 1;
            }
            name
        })
        .collect()
}

/// A cell as a TinyETL value. Text cells stay text (Excel already typed them, and text such as
/// `02134` must keep its leading zero); numbers without a fractional part become integers,
/// because Excel stores every number as a double.
fn cell_value(cell: &Data) -> Value {
    match cell {
        Data::Empty | Data::Error(_) => Value::Null,
        Data::Int(i) => Value::Integer(*i),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < MAX_EXACT_INTEGER as f64 {
                Value::Integer(*f as i64)
            } else {
                match Decimal::try_from(*f) {
                    Ok(d) => Value::Decimal(d),
                    Err(_) => Value::String(f.to_string()),
                }
            }
        }
        Data::String(s) => Value::String(s.clone()),
        Data::Bool(b) => Value::Boolean(*b),
        // A time span (e.g. [h]:mm:ss); keep it readable as text
        Data::DateTime(dt) if dt.is_duration() => Value::String(duration_text(dt.as_f64())),
        Data::DateTime(dt) => match dt.as_datetime() {
            Some(naive) => Value::Date(Utc.from_utc_datetime(&naive)),
            None => Value::String(dt.as_f64().to_string()),
        },
        Data::DateTimeIso(s) => {
            DateParser::try_parse(s).unwrap_or_else(|| Value::String(s.clone()))
        }
        Data::DurationIso(s) => Value::String(s.clone()),
    }
}

/// A duration in days as `h:mm:ss`
fn duration_text(days: f64) -> String {
    let secs = (days * 86_400.0).round() as i64;
    format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// A number as text: whole numbers without a decimal point, others in their shortest form
fn number_text(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < MAX_EXACT_INTEGER as f64 {
        format!("{}", f as i64)
    } else {
        format!("{}", f)
    }
}

/// A cell in grid mode: its value as text and its type, or `None` for an empty cell.
/// A formula cell is its value as Excel last calculated it.
fn grid_cell(cell: &Data) -> Option<(String, &'static str)> {
    Some(match cell {
        Data::Empty => return None,
        Data::String(s) if s.is_empty() => return None,
        Data::String(s) => (s.clone(), "string"),
        Data::Int(i) => (i.to_string(), "number"),
        Data::Float(f) => (number_text(*f), "number"),
        Data::Bool(b) => (b.to_string(), "boolean"),
        Data::Error(e) => (e.to_string(), "error"),
        Data::DateTime(dt) if dt.is_duration() => (duration_text(dt.as_f64()), "duration"),
        Data::DateTime(dt) => match dt.as_datetime() {
            Some(at) if at.time() == NaiveTime::MIN => (at.format("%Y-%m-%d").to_string(), "date"),
            Some(at) => (at.format("%Y-%m-%dT%H:%M:%S%.f").to_string(), "date"),
            None => (number_text(dt.as_f64()), "number"),
        },
        Data::DateTimeIso(s) => (s.clone(), "date"),
        Data::DurationIso(s) => (s.clone(), "duration"),
    })
}

/// A sheet's merged regions. Only `.xlsx`/`.xlsm` and `.xls` list them; in the other formats
/// a merged region's covered cells are read as empty.
fn merged_regions<RS: std::io::Read + std::io::Seek>(
    workbook: &mut calamine::Sheets<RS>,
    sheet: &str,
) -> Result<Vec<calamine::Dimensions>> {
    let regions = match workbook {
        calamine::Sheets::Xlsx(xlsx) => xlsx
            .merge_cells_by_sheet_name(sheet)
            .map_err(|e| e.to_string()),
        calamine::Sheets::Xls(xls) => xls
            .merge_cells_by_sheet_name(sheet)
            .map_err(|e| e.to_string()),
        _ => Ok(Vec::new()),
    };
    regions.map_err(|e| {
        TinyEtlError::DataTransfer(format!(
            "Failed to read the merged cells of sheet '{}': {}",
            sheet, e
        ))
    })
}

pub struct ExcelSource {
    file_path: PathBuf,
    sheet_name: Option<String>,
    /// The 1-based row holding the column names, from the `header_row` option
    header_row: Option<u32>,
    /// Grid mode (`mode=grid`): one row per non-empty cell
    grid: bool,
    headers: Vec<String>,
    rows: Vec<Row>,
    position: usize,
}

impl ExcelSource {
    pub fn new(connection_string: &str) -> Result<Self> {
        Self::with_options(connection_string, &HashMap::new())
    }

    pub fn with_options(
        connection_string: &str,
        options: &HashMap<String, String>,
    ) -> Result<Self> {
        let (path, sheet) = split_sheet(connection_string);
        let header_row = match options.get("header_row") {
            None => None,
            Some(text) => match text.trim().parse::<u32>() {
                Ok(n) if (1..=MAX_ROWS).contains(&n) => Some(n),
                _ => {
                    return Err(TinyEtlError::Configuration(format!(
                        "Invalid header_row {:?}: use a sheet row number, 1 to {}",
                        text, MAX_ROWS
                    )))
                }
            },
        };
        let grid = match options
            .get("mode")
            .map(|m| m.to_ascii_lowercase())
            .as_deref()
        {
            None | Some("table") => false,
            Some("grid") => true,
            Some(other) => {
                return Err(TinyEtlError::Configuration(format!(
                    "Invalid Excel mode {:?}: use table or grid",
                    other
                )))
            }
        };
        if grid && header_row.is_some() {
            return Err(TinyEtlError::Configuration(
                "header_row is for mode=table; grid mode has no header".to_string(),
            ));
        }
        Ok(Self {
            file_path: PathBuf::from(path),
            sheet_name: sheet.map(str::to_string),
            header_row,
            grid,
            headers: Vec::new(),
            rows: Vec::new(),
            position: 0,
        })
    }

    /// Read the whole sheet, or in grid mode every sheet read (the spreadsheet libraries load
    /// a sheet at once anyway).
    fn load(&mut self) -> Result<()> {
        let mut workbook = open_workbook_auto(&self.file_path).map_err(|e| {
            TinyEtlError::Connection(format!(
                "Failed to open spreadsheet {}: {}",
                self.file_path.display(),
                e
            ))
        })?;
        let sheets = workbook.sheet_names();
        let sheet = match &self.sheet_name {
            Some(name) if sheets.contains(name) => name.clone(),
            Some(name) => {
                return Err(TinyEtlError::Configuration(format!(
                    "Sheet '{}' not found in {}. Sheets: {}",
                    name,
                    self.file_path.display(),
                    sheets.join(", ")
                )))
            }
            // Grid mode reads every sheet; it has a column for the sheet's name
            None if self.grid => String::new(),
            None => sheets.first().cloned().ok_or_else(|| {
                TinyEtlError::Configuration(format!("{} has no sheets", self.file_path.display()))
            })?,
        };
        let read = |workbook: &mut calamine::Sheets<_>, sheet: &str| {
            workbook.worksheet_range(sheet).map_err(|e| {
                TinyEtlError::DataTransfer(format!("Failed to read sheet '{}': {}", sheet, e))
            })
        };

        if self.grid {
            let chosen = if sheet.is_empty() {
                sheets
            } else {
                vec![sheet]
            };
            self.headers = GRID_COLUMNS.map(str::to_string).to_vec();
            self.rows.clear();
            for sheet in chosen {
                let range = read(&mut workbook, &sheet)?;
                let merged = merged_regions(&mut workbook, &sheet)?;
                let (first_row, first_col) = range.start().unwrap_or((0, 0));
                for (row, col, cell) in range.used_cells() {
                    let at = (first_row + row as u32, first_col + col as u32);
                    // A merged region is its top-left cell, even if the file keeps others
                    if merged
                        .iter()
                        .any(|m| m.contains(at.0, at.1) && m.start != at)
                    {
                        continue;
                    }
                    let Some((value, cell_type)) = grid_cell(cell) else {
                        continue;
                    };
                    let number =
                        |n: u32, offset: usize| Value::Integer(i64::from(n) + offset as i64 + 1);
                    let values = [
                        Value::String(sheet.clone()),
                        number(first_row, row),
                        number(first_col, col),
                        Value::String(value),
                        Value::String(cell_type.to_string()),
                    ];
                    self.rows
                        .push(self.headers.iter().cloned().zip(values).collect());
                }
            }
            self.position = 0;
            return Ok(());
        }

        let range = read(&mut workbook, &sheet)?;

        // The range starts at the sheet's first used cell, not necessarily A1
        let first_row = range.start().map_or(0, |(row, _)| row);
        let skip = match self.header_row {
            Some(n) => match (n - 1).checked_sub(first_row) {
                Some(skip) => skip as usize,
                None => return Err(self.empty_header_row(n, &sheet)),
            },
            None => 0,
        };
        let mut rows = range.rows().skip(skip);
        let header = rows.next();
        if let Some(n) = self.header_row {
            if !header.is_some_and(|cells| cells.iter().any(|cell| !is_blank(cell))) {
                return Err(self.empty_header_row(n, &sheet));
            }
        }
        self.headers = header.map(header_names).unwrap_or_default();
        self.rows = rows
            .filter(|cells| cells.iter().any(|cell| !is_blank(cell)))
            .map(|cells| {
                self.headers
                    .iter()
                    .zip(cells)
                    .map(|(name, cell)| (name.clone(), cell_value(cell)))
                    .collect()
            })
            .collect();
        self.position = 0;
        Ok(())
    }

    fn empty_header_row(&self, n: u32, sheet: &str) -> TinyEtlError {
        TinyEtlError::Configuration(format!(
            "header_row is {}, but row {} of sheet '{}' in {} is empty",
            n,
            n,
            sheet,
            self.file_path.display()
        ))
    }
}

/// An empty cell or empty text
fn is_blank(cell: &Data) -> bool {
    match cell {
        Data::Empty => true,
        Data::String(s) => s.is_empty(),
        _ => false,
    }
}

#[async_trait]
impl Source for ExcelSource {
    async fn connect(&mut self) -> Result<()> {
        self.load()
    }

    async fn infer_schema(&mut self, sample_size: usize) -> Result<Schema> {
        if self.grid {
            let integer = |name: &str| ["row_num", "col_num"].contains(&name);
            return Ok(Schema {
                columns: GRID_COLUMNS
                    .iter()
                    .map(|name| Column {
                        name: name.to_string(),
                        data_type: if integer(name) {
                            DataType::Integer
                        } else {
                            DataType::String
                        },
                        nullable: false,
                    })
                    .collect(),
                estimated_rows: Some(self.rows.len()),
                primary_key_candidate: None,
            });
        }
        let sample = &self.rows[..self.rows.len().min(sample_size)];
        let mut schema = SchemaInferer::infer_from_rows_ordered(sample, &self.headers)?;
        schema.estimated_rows = Some(self.rows.len());
        Ok(schema)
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

/// Writes one sheet of an `.xlsx` workbook. Rows go to a temporary file as they arrive
/// (rust_xlsxwriter's constant-memory mode), and the workbook is assembled in `finalize`.
pub struct ExcelTarget {
    file_path: PathBuf,
    sheet_name: String,
    workbook: Option<Workbook>,
    schema: Option<Schema>,
    next_row: u32,
    date_format: Format,
    datetime_format: Format,
}

impl ExcelTarget {
    pub fn new(connection_string: &str) -> Result<Self> {
        let (path, sheet) = split_sheet(connection_string);
        if extension(path).as_deref() != Some("xlsx") {
            return Err(TinyEtlError::Configuration(format!(
                "TinyETL writes Excel files as .xlsx; {} has a different extension",
                path
            )));
        }
        Ok(Self {
            file_path: PathBuf::from(path),
            sheet_name: sheet.unwrap_or("Sheet1").to_string(),
            workbook: None,
            schema: None,
            next_row: 0,
            date_format: Format::new().set_num_format("yyyy-mm-dd"),
            datetime_format: Format::new().set_num_format("yyyy-mm-dd hh:mm:ss"),
        })
    }

    fn xlsx_error(&self, what: &str, e: rust_xlsxwriter::XlsxError) -> TinyEtlError {
        TinyEtlError::DataTransfer(format!(
            "Excel {} ({}): {}",
            what,
            self.file_path.display(),
            e
        ))
    }

    /// Start the workbook and write the header row.
    fn start(&mut self, schema: &Schema) -> Result<()> {
        if schema.columns.len() > MAX_COLUMNS {
            return Err(TinyEtlError::Configuration(format!(
                "Excel sheets hold at most {} columns; the data has {}",
                MAX_COLUMNS,
                schema.columns.len()
            )));
        }
        let mut workbook = Workbook::new();
        let header = Format::new().set_bold();
        let sheet = workbook
            .add_worksheet_with_constant_memory()
            .map_err(|e| self.xlsx_error("worksheet", e))?;
        sheet
            .set_name(&self.sheet_name)
            .map_err(|e| self.xlsx_error(&format!("sheet name '{}'", self.sheet_name), e))?;
        for (col, column) in schema.columns.iter().enumerate() {
            sheet
                .write_string_with_format(0, col as u16, &column.name, &header)
                .map_err(|e| self.xlsx_error("header", e))?;
        }
        self.workbook = Some(workbook);
        self.next_row = 1;
        Ok(())
    }
}

#[async_trait]
impl Target for ExcelTarget {
    async fn connect(&mut self) -> Result<()> {
        Ok(())
    }

    async fn create_table(&mut self, _table_name: &str, schema: &Schema) -> Result<()> {
        self.schema = Some(schema.clone());
        self.start(schema)
    }

    async fn write_batch(&mut self, rows: &[Row]) -> Result<usize> {
        let schema = self
            .schema
            .as_ref()
            .ok_or_else(|| TinyEtlError::Configuration("Schema not set".to_string()))?;
        let workbook = self
            .workbook
            .as_mut()
            .ok_or_else(|| TinyEtlError::Configuration("Workbook not started".to_string()))?;
        let sheet = workbook
            .worksheet_from_index(0)
            .map_err(|e| TinyEtlError::DataTransfer(format!("Excel worksheet: {}", e)))?;

        for row in rows {
            if self.next_row >= MAX_ROWS {
                return Err(TinyEtlError::DataTransfer(format!(
                    "Excel sheets hold at most {} rows ({} plus the header); write a CSV or \
                     Parquet file instead",
                    MAX_ROWS,
                    MAX_ROWS - 1
                )));
            }
            let r = self.next_row;
            for (c, column) in schema.columns.iter().enumerate() {
                let c = c as u16;
                let value = row.get(&column.name).unwrap_or(&Value::Null);
                if matches!(value, Value::Null) {
                    continue;
                }
                let written = match value {
                    Value::Null => unreachable!("skipped above"),
                    Value::String(s) => sheet.write_string(r, c, s),
                    Value::Integer(i) if i.abs() <= MAX_EXACT_INTEGER => {
                        sheet.write_number(r, c, *i as f64)
                    }
                    Value::Integer(i) => sheet.write_string(r, c, i.to_string()),
                    Value::Decimal(d) => match f64::try_from(*d) {
                        Ok(f) => sheet.write_number(r, c, f),
                        Err(_) => sheet.write_string(r, c, d.to_string()),
                    },
                    Value::Boolean(b) => sheet.write_boolean(r, c, *b),
                    Value::Date(dt) => {
                        let naive = dt.naive_utc();
                        let format = if naive.time() == NaiveTime::MIN {
                            &self.date_format
                        } else {
                            &self.datetime_format
                        };
                        sheet.write_datetime_with_format(r, c, naive, format)
                    }
                    Value::Json(j) => sheet.write_string(r, c, j.to_string()),
                };
                written.map(|_| ()).map_err(|e| {
                    TinyEtlError::DataTransfer(format!(
                        "Excel: failed to write column '{}' of row {}: {}",
                        column.name, r, e
                    ))
                })?;
            }
            self.next_row += 1;
        }
        Ok(rows.len())
    }

    async fn finalize(&mut self) -> Result<()> {
        if self.workbook.is_none() {
            // No create_table call (an empty source): still produce a valid workbook
            let schema = self.schema.clone().unwrap_or(Schema {
                columns: Vec::new(),
                estimated_rows: Some(0),
                primary_key_candidate: None,
            });
            self.start(&schema)?;
        }
        let path = self.file_path.clone();
        let mut workbook = self.workbook.take().expect("started above");
        workbook.save(&path).map_err(|e| self.xlsx_error("save", e))
    }

    async fn exists(&self, _table_name: &str) -> Result<bool> {
        Ok(self.file_path.exists())
    }

    async fn truncate(&mut self, _table_name: &str) -> Result<()> {
        // The file is replaced when the workbook is saved
        Ok(())
    }

    fn supports_append(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::str::FromStr;

    fn column(name: &str, data_type: DataType) -> Column {
        Column {
            name: name.to_string(),
            data_type,
            nullable: true,
        }
    }

    fn schema(columns: Vec<Column>) -> Schema {
        Schema {
            columns,
            estimated_rows: None,
            primary_key_candidate: None,
        }
    }

    async fn write(path: &str, schema: &Schema, rows: &[Row]) {
        let mut target = ExcelTarget::new(path).unwrap();
        target.connect().await.unwrap();
        target.create_table("t", schema).await.unwrap();
        target.write_batch(rows).await.unwrap();
        target.finalize().await.unwrap();
    }

    async fn read(path: &str) -> (Schema, Vec<Row>) {
        let mut source = ExcelSource::new(path).unwrap();
        source.connect().await.unwrap();
        let schema = source.infer_schema(1000).await.unwrap();
        let mut rows = Vec::new();
        while source.has_more() {
            rows.extend(source.read_batch(2).await.unwrap());
        }
        (schema, rows)
    }

    #[test]
    fn test_spreadsheet_detection() {
        assert!(is_spreadsheet("data.xlsx"));
        assert!(is_spreadsheet("data.XLSX"));
        assert!(is_spreadsheet("data.xls#Sales"));
        assert!(is_spreadsheet("data.ods"));
        assert!(!is_spreadsheet("data.csv"));
        assert!(!is_spreadsheet("xlsx.csv"));
        assert_eq!(split_sheet("a.xlsx#Q1 2024"), ("a.xlsx", Some("Q1 2024")));
        assert_eq!(split_sheet("a.xlsx#"), ("a.xlsx", None));
    }

    #[test]
    fn test_target_only_writes_xlsx() {
        assert!(ExcelTarget::new("out.xlsx").is_ok());
        assert!(ExcelTarget::new("out.xls").is_err());
        assert_eq!(
            ExcelTarget::new("out.xlsx#Report").unwrap().sheet_name,
            "Report"
        );
    }

    #[test]
    fn test_header_names() {
        let names = header_names(&[
            Data::String("id".into()),
            Data::Empty,
            Data::String("id".into()),
            Data::Float(2024.0),
        ]);
        assert_eq!(names, ["id", "column_2", "id_2", "2024"]);
    }

    #[test]
    fn test_cell_values() {
        assert_eq!(cell_value(&Data::Float(42.0)), Value::Integer(42));
        assert_eq!(
            cell_value(&Data::Float(29.85)),
            Value::Decimal(Decimal::from_str("29.85").unwrap())
        );
        assert_eq!(
            cell_value(&Data::String("02134".into())),
            Value::String("02134".into())
        );
        assert_eq!(cell_value(&Data::Empty), Value::Null);
    }

    #[tokio::test]
    async fn test_round_trip_keeps_types_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.xlsx");
        let path = path.to_str().unwrap();
        let schema = schema(vec![
            column("name", DataType::String),
            column("qty", DataType::Integer),
            column("price", DataType::Decimal),
            column("active", DataType::Boolean),
            column("day", DataType::Date),
            column("at", DataType::DateTime),
            column("big", DataType::Integer),
        ]);
        let day = Utc.with_ymd_and_hms(2024, 1, 15, 0, 0, 0).unwrap();
        let at = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 5).unwrap();
        let row: Row = HashMap::from([
            ("name".to_string(), Value::String("Zoë 🚀".into())),
            ("qty".to_string(), Value::Integer(3)),
            (
                "price".to_string(),
                Value::Decimal(Decimal::from_str("19.99").unwrap()),
            ),
            ("active".to_string(), Value::Boolean(true)),
            ("day".to_string(), Value::Date(day)),
            ("at".to_string(), Value::Date(at)),
            ("big".to_string(), Value::Integer(9_007_199_254_740_993)),
        ]);
        let blank: Row = HashMap::from([("name".to_string(), Value::Null)]);
        let second: Row = HashMap::from([("name".to_string(), Value::String("b".into()))]);
        write(path, &schema, &[row, blank, second]).await;

        let (read_schema, rows) = read(path).await;
        let names: Vec<&str> = read_schema
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["name", "qty", "price", "active", "day", "at", "big"]
        );
        assert_eq!(rows.len(), 2, "the all-empty row is skipped");
        let r = &rows[0];
        assert_eq!(r["name"], Value::String("Zoë 🚀".into()));
        assert_eq!(r["qty"], Value::Integer(3));
        assert_eq!(
            r["price"],
            Value::Decimal(Decimal::from_str("19.99").unwrap())
        );
        assert_eq!(r["active"], Value::Boolean(true));
        assert_eq!(r["day"], Value::Date(day));
        assert_eq!(r["at"], Value::Date(at));
        // Beyond 2^53: written as text so no digits are lost
        assert_eq!(r["big"], Value::String("9007199254740993".into()));
        assert_eq!(rows[1]["qty"], Value::Null);
    }

    #[tokio::test]
    async fn test_sheet_selection() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("book.xlsx");
        let path = format!("{}#Sales", file.display());
        let row: Row = HashMap::from([("x".to_string(), Value::Integer(1))]);
        write(&path, &schema(vec![column("x", DataType::Integer)]), &[row]).await;

        let (_, rows) = read(&path).await;
        assert_eq!(rows[0]["x"], Value::Integer(1));
        // The first sheet is the default
        let (_, rows) = read(file.to_str().unwrap()).await;
        assert_eq!(rows.len(), 1);

        let mut missing = ExcelSource::new(&format!("{}#Nope", file.display())).unwrap();
        let err = missing.connect().await.unwrap_err().to_string();
        assert!(err.contains("Sheets: Sales"), "{}", err);
    }

    /// A sheet with a title above the table, written cell by cell
    fn titled_sheet(path: &std::path::Path, title: bool) {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        if title {
            sheet.write_string(0, 0, "Sales report").unwrap();
        }
        sheet.write_string(2, 0, "id").unwrap();
        sheet.write_string(2, 1, "amount").unwrap();
        sheet.write_number(3, 0, 1).unwrap();
        sheet.write_number(3, 1, 10.5).unwrap();
        sheet.write_number(4, 0, 2).unwrap();
        // Row 6 is blank; the table goes on below it
        sheet.write_number(6, 0, 3).unwrap();
        sheet.write_number(6, 1, 7).unwrap();
        workbook.save(path).unwrap();
    }

    async fn read_with(path: &str, header_row: &str) -> Result<(Schema, Vec<Row>)> {
        let options = HashMap::from([("header_row".to_string(), header_row.to_string())]);
        let mut source = ExcelSource::with_options(path, &options)?;
        source.connect().await?;
        let schema = source.infer_schema(1000).await?;
        let mut rows = Vec::new();
        while source.has_more() {
            rows.extend(source.read_batch(2).await?);
        }
        Ok((schema, rows))
    }

    #[tokio::test]
    async fn test_header_row() {
        let dir = tempfile::tempdir().unwrap();
        for title in [true, false] {
            let file = dir.path().join(format!("titled_{}.xlsx", title));
            titled_sheet(&file, title);
            let path = file.to_str().unwrap();

            let (schema, rows) = read_with(path, "3").await.unwrap();
            let names: Vec<&str> = schema.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["id", "amount"]);
            let ids: Vec<&Value> = rows.iter().map(|r| &r["id"]).collect();
            assert_eq!(
                ids,
                [&Value::Integer(1), &Value::Integer(2), &Value::Integer(3)],
                "the blank row is skipped, not the end of the table"
            );
            assert_eq!(rows[1]["amount"], Value::Null);

            // Row 2 is empty; row 1 is empty too when there's no title
            let err = read_with(path, "2").await.unwrap_err().to_string();
            assert!(err.contains("row 2 of sheet 'Sheet1'"), "{}", err);
            let first = read_with(path, "1").await;
            assert_eq!(first.is_ok(), title);
        }

        let file = dir.path().join("titled_true.xlsx");
        // Without the option the first row with a value is the header
        let (schema, _) = read(file.to_str().unwrap()).await;
        assert_eq!(schema.columns[0].name, "Sales report");

        for bad in ["0", "-1", "x", "1048577"] {
            let err = ExcelSource::with_options(
                "a.xlsx",
                &HashMap::from([("header_row".to_string(), bad.to_string())]),
            )
            .err()
            .unwrap()
            .to_string();
            assert!(err.contains("Invalid header_row"), "{}", err);
        }
    }

    #[tokio::test]
    async fn test_grid_mode() {
        use rust_xlsxwriter::{ExcelDateTime, Formula};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("grid.xlsx");
        let mut workbook = Workbook::new();
        let report = workbook.add_worksheet();
        report.set_name("Report").unwrap();
        // Nothing in row 1 or column A: numbers are the sheet's, not the range's
        report
            .merge_range(1, 1, 1, 3, "Title", &Format::new().set_bold())
            .unwrap();
        // A value left in a covered cell of the merged region, as some tools write
        report.write_string(1, 2, "hidden").unwrap();
        report.write_string(2, 1, "01826").unwrap();
        report
            .write_number_with_format(2, 2, 1299.5, &Format::new().set_num_format("$#,##0.00"))
            .unwrap();
        report
            .write_formula(2, 3, Formula::new("=C3*2").set_result("2599"))
            .unwrap();
        report.write_boolean(3, 1, false).unwrap();
        report.write_string(3, 2, "").unwrap();
        report
            .write_formula(3, 3, Formula::new("=1/0").set_result("#DIV/0!"))
            .unwrap();
        let day = Format::new().set_num_format("yyyy-mm-dd");
        report
            .write_datetime_with_format(4, 1, ExcelDateTime::from_ymd(2024, 1, 15).unwrap(), &day)
            .unwrap();
        let other = workbook.add_worksheet();
        other.set_name("Other").unwrap();
        other.write_number(0, 0, 7).unwrap();
        workbook.save(&file).unwrap();

        let grid = |sheet: &str| {
            let path = format!("{}{}", file.display(), sheet);
            async move {
                let options = HashMap::from([("mode".to_string(), "grid".to_string())]);
                let mut source = ExcelSource::with_options(&path, &options).unwrap();
                source.connect().await.unwrap();
                let schema = source.infer_schema(10).await.unwrap();
                let rows = source.read_batch(100).await.unwrap();
                let cells: Vec<String> = rows
                    .iter()
                    .map(|r| {
                        let text = |name: &str| match &r[name] {
                            Value::String(s) => s.clone(),
                            Value::Integer(i) => i.to_string(),
                            other => panic!("{:?}", other),
                        };
                        GRID_COLUMNS.map(text).join("|")
                    })
                    .collect();
                (schema, cells)
            }
        };

        let (schema, cells) = grid("").await;
        let columns: Vec<(&str, &DataType, bool)> = schema
            .columns
            .iter()
            .map(|c| (c.name.as_str(), &c.data_type, c.nullable))
            .collect();
        assert_eq!(
            columns,
            [
                ("sheet", &DataType::String, false),
                ("row_num", &DataType::Integer, false),
                ("col_num", &DataType::Integer, false),
                ("value", &DataType::String, false),
                ("cell_type", &DataType::String, false),
            ]
        );
        assert_eq!(
            cells,
            [
                // The merged B2:D2 is only its top-left cell
                "Report|2|2|Title|string",
                "Report|3|2|01826|string",
                // The value, not the $1,299.50 the cell shows
                "Report|3|3|1299.5|number",
                // A formula is the value Excel last calculated
                "Report|3|4|2599|number",
                "Report|4|2|false|boolean",
                // The empty text in C4 is skipped
                "Report|4|4|#DIV/0!|error",
                "Report|5|2|2024-01-15|date",
                "Other|1|1|7|number",
            ]
        );

        // A named sheet: only that sheet
        let (_, cells) = grid("#Other").await;
        assert_eq!(cells, ["Other|1|1|7|number"]);

        let both = HashMap::from([
            ("mode".to_string(), "grid".to_string()),
            ("header_row".to_string(), "2".to_string()),
        ]);
        assert!(ExcelSource::with_options("a.xlsx", &both).is_err());
        let bad = HashMap::from([("mode".to_string(), "cells".to_string())]);
        let err = ExcelSource::with_options("a.xlsx", &bad).err().unwrap();
        assert!(err.to_string().contains("use table or grid"), "{}", err);
    }
}
