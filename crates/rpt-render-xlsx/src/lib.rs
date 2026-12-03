//! # Excel (`.xlsx` / OOXML) Export Backend for `rpt-pages`
//!
//! Pure-Rust, zero-unsafe, `wasm32-unknown-unknown`-portable [`PageBackend`] that turns a
//! [`PagedDocument`] into a standards-compliant `.xlsx` workbook (`Vec<u8>`) using only
//! `miniz_oxide` (already in the workspace) and no external ZIP or XML crates.
//!
//! Supports two export modes mirroring Crystal Reports:
//! - [`XlsxMode::Formatted`]: preserves bold styling, auto-fitted column widths, numeric parsing,
//!   and optional frozen header row.
//! - [`XlsxMode::DataOnly`]: emits raw unstyled cells (optionally restricted to `Details`
//!   sections) for downstream spreadsheet ingestion.

mod ooxml;
mod zip;

pub use ooxml::{render_document_xlsx, XlsxBackend, XlsxMode, XlsxOptions};
