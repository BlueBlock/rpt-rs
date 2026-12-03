//! # CSV, TSV & JSON Data-Export Backends for `rpt-pages`
//!
//! Pure-Rust, zero-unsafe, `wasm32-unknown-unknown`-portable [`PageBackend`] implementations that
//! extract structured tabular rows from a [`PagedDocument`] and serialize them as:
//!
//! - **RFC 4180 CSV or TSV** via [`CsvBackend`] / [`render_document_csv`].
//! - **Structured JSON** (rows with page number, section, and ordered cell values) via
//!   [`JsonBackend`] / [`render_document_json`].
//!
//! Multi-line wrapped fields that share an [`rpt_pages::ObjectRef::instance`] id are automatically
//! stitched back into a single cell (joined by a space), and text runs on the same visual line
//! (within a configurable vertical tolerance in twips) are clustered into rows sorted left-to-right.

mod csv;
mod extract;
mod json;

pub use csv::{render_document_csv, CsvBackend, CsvOptions};
pub use extract::{extract_rows, ExtractOptions, ExtractedCell, ExtractedRow};
pub use json::{render_document_json, JsonBackend, JsonOptions};
