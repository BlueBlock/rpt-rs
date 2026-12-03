//! JSON array and multi-table JSON dataset [`RowSource`] adapters.

use std::collections::BTreeMap;

use rpt_data::{Column, Row, RowSource};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::FieldValueType;
use serde_json::Value as JsonValue;

use crate::SourceError;

/// A parsed multi-table JSON dataset (`{"TableA": [{...}], "TableB": [{...}]}`).
#[derive(Debug, Clone)]
pub struct JsonDataSet {
    tables: BTreeMap<String, JsonRowSource>,
}

impl JsonDataSet {
    /// Parse a JSON object whose top-level keys map to arrays of row objects.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::Json`] if `json` is invalid JSON or is not a JSON object.
    pub fn parse(json: &str) -> Result<Self, SourceError> {
        let root: JsonValue =
            serde_json::from_str(json).map_err(|e| SourceError::Json(e.to_string()))?;
        let obj = root
            .as_object()
            .ok_or_else(|| SourceError::Json("expected a top-level JSON object".into()))?;

        let mut tables = BTreeMap::new();
        for (table_name, val) in obj {
            if let Some(arr) = val.as_array() {
                tables.insert(
                    table_name.clone(),
                    JsonRowSource::from_json_array(table_name, arr)?,
                );
            }
        }
        Ok(Self { tables })
    }

    /// Look up a table by name (case-insensitive).
    pub fn table(&self, name: &str) -> Option<&JsonRowSource> {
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

/// A single table's materialized rows loaded from JSON, implementing [`RowSource`].
#[derive(Debug, Clone)]
pub struct JsonRowSource {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl JsonRowSource {
    /// Parse a JSON array of objects (`[{...}, ...]`) under `table_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::Json`] if `json` is invalid or not an array of objects.
    pub fn from_json_str(table_name: &str, json: &str) -> Result<Self, SourceError> {
        let root: JsonValue =
            serde_json::from_str(json).map_err(|e| SourceError::Json(e.to_string()))?;
        let arr = root
            .as_array()
            .ok_or_else(|| SourceError::Json("expected a top-level JSON array".into()))?;
        Self::from_json_array(table_name, arr)
    }

    fn from_json_array(table_name: &str, arr: &[JsonValue]) -> Result<Self, SourceError> {
        let mut flat_rows: Vec<BTreeMap<String, JsonValue>> = Vec::with_capacity(arr.len());
        let mut col_names: Vec<String> = Vec::new();

        for item in arr {
            let obj = item.as_object().ok_or_else(|| {
                SourceError::Json("expected each array element to be an object".into())
            })?;
            let mut flat = BTreeMap::new();
            flatten_object("", obj, &mut flat);
            for k in flat.keys() {
                if !col_names.contains(k) {
                    col_names.push(k.clone());
                }
            }
            flat_rows.push(flat);
        }

        let mut columns = Vec::with_capacity(col_names.len());
        for col in &col_names {
            let vtype = infer_json_column_type(&flat_rows, col);
            columns.push(Column {
                name: format!("{table_name}.{col}"),
                value_type: vtype,
            });
        }

        let mut rows = Vec::with_capacity(flat_rows.len());
        for flat in &flat_rows {
            let mut row = Row::default();
            for (col_name, col_meta) in col_names.iter().zip(&columns) {
                let val = flat
                    .get(col_name)
                    .map_or(Value::Null, |v| json_to_value(v, col_meta.value_type));
                row.insert(&col_meta.name, val);
            }
            rows.push(row);
        }

        Ok(Self { columns, rows })
    }
}

impl RowSource for JsonRowSource {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn rows(&self) -> Vec<Row> {
        self.rows.clone()
    }
}

fn flatten_object(
    prefix: &str,
    obj: &serde_json::Map<String, JsonValue>,
    out: &mut BTreeMap<String, JsonValue>,
) {
    for (k, v) in obj {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}_{k}")
        };
        if let Some(nested) = v.as_object() {
            flatten_object(&key, nested, out);
        } else {
            out.insert(key, v.clone());
        }
    }
}

fn infer_json_column_type(rows: &[BTreeMap<String, JsonValue>], col: &str) -> FieldValueType {
    let non_null: Vec<&JsonValue> = rows
        .iter()
        .filter_map(|r| r.get(col))
        .filter(|v| !v.is_null())
        .collect();
    if non_null.is_empty() {
        return FieldValueType::String;
    }
    if non_null.iter().all(|v| v.is_boolean()) {
        return FieldValueType::Boolean;
    }
    if non_null.iter().all(|v| v.is_number()) {
        return FieldValueType::Number;
    }
    if non_null
        .iter()
        .all(|v| v.as_str().is_some_and(|s| parse_iso_datetime(s).is_some()))
    {
        return FieldValueType::DateTime;
    }
    if non_null
        .iter()
        .all(|v| v.as_str().is_some_and(|s| parse_iso_date(s).is_some()))
    {
        return FieldValueType::Date;
    }
    FieldValueType::String
}

fn json_to_value(v: &JsonValue, ty: FieldValueType) -> Value {
    match v {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Number(n) => n
            .as_f64()
            .filter(|x| x.is_finite())
            .map_or_else(|| Value::Str(n.to_string()), Value::Number),
        JsonValue::String(s) => match ty {
            FieldValueType::Date => {
                parse_iso_date(s).map_or_else(|| Value::Str(s.clone()), Value::Date)
            }
            FieldValueType::DateTime => parse_iso_datetime(s)
                .map_or_else(|| Value::Str(s.clone()), |(d, t)| Value::DateTime(d, t)),
            _ => Value::Str(s.clone()),
        },
        other => Value::Str(other.to_string()),
    }
}

pub(crate) fn parse_iso_date(s: &str) -> Option<Date> {
    let s = s.trim();
    if s.len() != 10 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' {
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

pub(crate) fn parse_iso_datetime(s: &str) -> Option<(Date, Time)> {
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
    let sec: u8 = sec_str.split('.').next().unwrap_or("0").parse().ok()?;
    if h >= 24 || m >= 60 || sec >= 60 {
        return None;
    }
    Some((date, Time::new(h, m, sec)))
}
