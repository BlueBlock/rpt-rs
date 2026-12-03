//! [`XmlDataSet`] and [`XmlRowSource`] implementing [`rpt_data::RowSource`].

use std::collections::BTreeMap;

use rpt_data::{Column, Row, RowSource};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::FieldValueType;
use thiserror::Error;

use crate::parser::parse_document;

/// Errors produced when parsing XML or selecting a table from an [`XmlDataSet`].
#[derive(Debug, Error)]
pub enum XmlError {
    /// The input XML was malformed or truncated.
    #[error("XML parse error: {0}")]
    Parse(String),
    /// The requested table name was not found in the XML dataset.
    #[error("table '{0}' not found in XML dataset")]
    TableNotFound(String),
    /// The XML document contained no row elements.
    #[error("XML dataset contains no tables")]
    EmptyDataSet,
}

/// A parsed multi-table XML / ADO.NET DataSet.
#[derive(Debug, Clone)]
pub struct XmlDataSet {
    tables: BTreeMap<String, XmlRowSource>,
}

impl XmlDataSet {
    /// Parse an XML or ADO.NET `DataSet.WriteXml` string into named [`XmlRowSource`] tables.
    ///
    /// # Errors
    ///
    /// Returns [`XmlError::Parse`] if the XML is malformed.
    pub fn parse(xml: &str) -> Result<Self, XmlError> {
        let root = parse_document(xml)?;
        let mut raw_tables: BTreeMap<String, Vec<BTreeMap<String, Option<String>>>> =
            BTreeMap::new();

        for child in &root.children {
            let local = child.local_name();
            // Skip embedded ADO.NET XSD schemas (`<xs:schema>` / `<schema>`).
            if local.eq_ignore_ascii_case("schema") {
                continue;
            }
            let mut fields: BTreeMap<String, Option<String>> = BTreeMap::new();
            // Include non-namespace attributes on the row element as columns.
            for (k, v) in &child.attrs {
                if k == "xmlns"
                    || k.starts_with("xmlns:")
                    || k.starts_with("diffgr:")
                    || k.starts_with("msdata:")
                {
                    continue;
                }
                let col_name = k.rsplit(':').next().unwrap_or(k).to_string();
                fields.insert(col_name, Some(v.clone()));
            }
            for col_el in &child.children {
                let col_name = col_el.local_name().to_string();
                if col_el.is_nil() {
                    fields.insert(col_name, None);
                } else {
                    fields.insert(col_name, Some(col_el.text.clone()));
                }
            }
            raw_tables
                .entry(local.to_string())
                .or_default()
                .push(fields);
        }

        let mut tables = BTreeMap::new();
        for (table_name, raw_rows) in raw_tables {
            tables.insert(table_name.clone(), build_row_source(&table_name, &raw_rows));
        }
        Ok(Self { tables })
    }

    /// Look up a table by name (case-insensitive).
    pub fn table(&self, name: &str) -> Option<&XmlRowSource> {
        self.tables.get(name).or_else(|| {
            self.tables
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    }

    /// Names of all tables present in this dataset.
    pub fn table_names(&self) -> Vec<&str> {
        self.tables.keys().map(String::as_str).collect()
    }
}

/// A single table's materialized rows implementing [`RowSource`].
#[derive(Debug, Clone)]
pub struct XmlRowSource {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl XmlRowSource {
    /// Parse `xml` and return either the named `table` or the first table in the document.
    ///
    /// # Errors
    ///
    /// Returns [`XmlError::Parse`] on malformed XML, [`XmlError::TableNotFound`] when `table` is
    /// `Some` and missing, or [`XmlError::EmptyDataSet`] when the XML has no row elements.
    pub fn from_xml(xml: &str, table: Option<&str>) -> Result<Self, XmlError> {
        let ds = XmlDataSet::parse(xml)?;
        if let Some(name) = table {
            ds.table(name)
                .cloned()
                .ok_or_else(|| XmlError::TableNotFound(name.to_string()))
        } else {
            ds.tables.into_values().next().ok_or(XmlError::EmptyDataSet)
        }
    }
}

impl RowSource for XmlRowSource {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn rows(&self) -> Vec<Row> {
        self.rows.clone()
    }
}

fn build_row_source(
    table_name: &str,
    raw_rows: &[BTreeMap<String, Option<String>>],
) -> XmlRowSource {
    // Collect the union of all column names in deterministic order.
    let mut col_names: Vec<String> = Vec::new();
    for r in raw_rows {
        for k in r.keys() {
            if !col_names.contains(k) {
                col_names.push(k.clone());
            }
        }
    }

    // Infer each column's FieldValueType from its non-null values.
    let mut columns = Vec::with_capacity(col_names.len());
    for col in &col_names {
        let vtype = infer_column_type(raw_rows, col);
        columns.push(Column {
            name: format!("{table_name}.{col}"),
            value_type: vtype,
        });
    }

    // Materialize typed rows.
    let mut rows = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let mut row = Row::default();
        for (col_name, col_meta) in col_names.iter().zip(&columns) {
            let val = match raw.get(col_name).and_then(Option::as_deref) {
                None => Value::Null,
                Some(s) => coerce_value(s, col_meta.value_type),
            };
            row.insert(&col_meta.name, val);
        }
        rows.push(row);
    }

    XmlRowSource { columns, rows }
}

fn infer_column_type(raw_rows: &[BTreeMap<String, Option<String>>], col: &str) -> FieldValueType {
    let values: Vec<&str> = raw_rows
        .iter()
        .filter_map(|r| r.get(col).and_then(Option::as_deref))
        .filter(|s| !s.trim().is_empty())
        .collect();
    if values.is_empty() {
        return FieldValueType::String;
    }
    if values
        .iter()
        .all(|s| s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false"))
    {
        return FieldValueType::Boolean;
    }
    if values.iter().all(|s| parse_iso_datetime(s).is_some()) {
        return FieldValueType::DateTime;
    }
    if values.iter().all(|s| parse_iso_date(s).is_some()) {
        return FieldValueType::Date;
    }
    if values
        .iter()
        .all(|s| s.trim().parse::<f64>().is_ok_and(f64::is_finite))
    {
        return FieldValueType::Number;
    }
    FieldValueType::String
}

fn coerce_value(s: &str, ty: FieldValueType) -> Value {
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

fn parse_iso_date(s: &str) -> Option<Date> {
    let s = s.trim();
    if s.len() != 10 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i32 = s[0..4].parse().ok()?;
    let m: u8 = s[5..7].parse().ok()?;
    let d: u8 = s[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(Date::new(y, m, d))
}

fn parse_iso_datetime(s: &str) -> Option<(Date, Time)> {
    let s = s.trim();
    let (date_part, time_part) = s.split_once('T').or_else(|| s.split_once(' '))?;
    let date = parse_iso_date(date_part)?;
    let time_clean = time_part
        .trim_end_matches('Z')
        .split(['+', '-'])
        .next()
        .unwrap_or(time_part);
    let mut parts = time_clean.split(':');
    let h: u8 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let sec_str = parts.next().unwrap_or("0");
    let sec_whole = sec_str.split('.').next().unwrap_or("0");
    let sec: u8 = sec_whole.parse().ok()?;
    if h >= 24 || m >= 60 || sec >= 60 {
        return None;
    }
    Some((date, Time::new(h, m, sec)))
}
