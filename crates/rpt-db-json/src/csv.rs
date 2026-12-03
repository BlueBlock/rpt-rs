//! RFC 4180 CSV/TSV [`RowSource`] adapter.

use rpt_data::{Column, Row, RowSource};
use rpt_formula::eval::Value;
use rpt_model::FieldValueType;

use crate::json::{parse_iso_date, parse_iso_datetime};
use crate::SourceError;

/// Options for parsing CSV/TSV into a [`CsvRowSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvSourceOptions {
    /// Field delimiter (`b','` for CSV, `b'\t'` for TSV). Default: `b','`.
    pub delimiter: u8,
    /// Treat empty fields as [`Value::Null`] instead of empty strings. Default: `true`.
    pub empty_as_null: bool,
}

impl Default for CsvSourceOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            empty_as_null: true,
        }
    }
}

/// A single table's materialized rows loaded from RFC 4180 CSV/TSV, implementing [`RowSource`].
#[derive(Debug, Clone)]
pub struct CsvRowSource {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl CsvRowSource {
    /// Parse an RFC 4180 CSV string (with a header row) under `table_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::Csv`] if the input has no header row.
    pub fn from_csv_str(
        table_name: &str,
        csv: &str,
        opts: &CsvSourceOptions,
    ) -> Result<Self, SourceError> {
        let stripped = csv.strip_prefix('\u{feff}').unwrap_or(csv);
        let records = parse_csv_records(stripped, opts.delimiter as char);
        let Some((header, data_rows)) = records.split_first() else {
            return Err(SourceError::Csv("empty CSV input (no header row)".into()));
        };
        if header.is_empty() {
            return Err(SourceError::Csv("empty CSV header row".into()));
        }

        let mut columns = Vec::with_capacity(header.len());
        for (ci, col_name) in header.iter().enumerate() {
            let vtype = infer_csv_column_type(data_rows, ci);
            columns.push(Column {
                name: format!("{table_name}.{}", col_name.trim()),
                value_type: vtype,
            });
        }

        let mut rows = Vec::with_capacity(data_rows.len());
        for rec in data_rows {
            let mut row = Row::default();
            for (ci, col_meta) in columns.iter().enumerate() {
                let raw = rec.get(ci).map_or("", String::as_str);
                let val = if raw.is_empty() && opts.empty_as_null {
                    Value::Null
                } else {
                    coerce_csv_value(raw, col_meta.value_type)
                };
                row.insert(&col_meta.name, val);
            }
            rows.push(row);
        }

        Ok(Self { columns, rows })
    }
}

impl RowSource for CsvRowSource {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn rows(&self) -> Vec<Row> {
        self.rows.clone()
    }
}

fn parse_csv_records(input: &str, delim: char) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quotes = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == delim {
            record.push(std::mem::take(&mut field));
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            record.push(std::mem::take(&mut field));
            if !(record.len() == 1 && record[0].is_empty()) {
                records.push(std::mem::take(&mut record));
            } else {
                record.clear();
            }
        } else {
            field.push(ch);
        }
    }

    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    records
}

fn infer_csv_column_type(rows: &[Vec<String>], col: usize) -> FieldValueType {
    let vals: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.get(col).map(String::as_str))
        .filter(|s| !s.trim().is_empty())
        .collect();
    if vals.is_empty() {
        return FieldValueType::String;
    }
    if vals
        .iter()
        .all(|s| s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false"))
    {
        return FieldValueType::Boolean;
    }
    if vals.iter().all(|s| parse_iso_datetime(s).is_some()) {
        return FieldValueType::DateTime;
    }
    if vals.iter().all(|s| parse_iso_date(s).is_some()) {
        return FieldValueType::Date;
    }
    if vals
        .iter()
        .all(|s| s.trim().parse::<f64>().is_ok_and(f64::is_finite))
    {
        return FieldValueType::Number;
    }
    FieldValueType::String
}

fn coerce_csv_value(s: &str, ty: FieldValueType) -> Value {
    let trimmed = s.trim();
    match ty {
        FieldValueType::Boolean => Value::Bool(trimmed.eq_ignore_ascii_case("true")),
        FieldValueType::Number => trimmed
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or_else(|| Value::Str(s.to_string()), Value::Number),
        FieldValueType::Date => {
            parse_iso_date(trimmed).map_or_else(|| Value::Str(s.to_string()), Value::Date)
        }
        FieldValueType::DateTime => parse_iso_datetime(trimmed)
            .map_or_else(|| Value::Str(s.to_string()), |(d, t)| Value::DateTime(d, t)),
        _ => Value::Str(s.to_string()),
    }
}
