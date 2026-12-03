//! # JSON & CSV `RowSource` Adapters for `rpt-data`
//!
//! Pure-Rust, zero-unsafe, `wasm32-unknown-unknown`-portable [`rpt_data::RowSource`] adapters for
//! feeding programmatic JSON API payloads, multi-table JSON datasets, and RFC 4180 CSV/TSV files
//! directly into the `rpt-data` pipeline.
//!
//! - [`JsonDataSet`] / [`JsonRowSource`]: parses JSON arrays of objects (`[{...}, ...]`) or
//!   multi-table JSON objects (`{"Orders": [...], "Customers": [...]}`), with automatic
//!   `Boolean`/`Number`/`Date`/`DateTime`/`String` typing and null handling.
//! - [`CsvRowSource`]: RFC 4180 CSV/TSV parser (quoted fields, `""` escapes, UTF-8 BOM, custom
//!   delimiter) with automatic column type inference.

mod csv;
mod json;

pub use csv::{CsvRowSource, CsvSourceOptions};
pub use json::{JsonDataSet, JsonRowSource};

/// Errors produced when parsing JSON or CSV data into a [`rpt_data::RowSource`].
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// The input JSON was malformed or had an unexpected root shape.
    #[error("JSON parse error: {0}")]
    Json(String),
    /// The requested table name was not found in a multi-table JSON dataset.
    #[error("table '{0}' not found in JSON dataset")]
    TableNotFound(String),
    /// The input CSV had no header row or was malformed.
    #[error("CSV parse error: {0}")]
    Csv(String),
}
