//! # XML & ADO.NET DataSet `RowSource` for `rpt-data`
//!
//! Pure-Rust, zero-unsafe, `wasm32-unknown-unknown`-portable [`rpt_data::RowSource`] that parses
//! XML and ADO.NET `DataSet.WriteXml` documents into typed [`rpt_data::Row`]s for the `rpt-data`
//! pipeline.
//!
//! - Handles XML declarations, comments, `<![CDATA[...]]>`, XML entities (`&amp;`, `&lt;`, `&gt;`,
//!   `&quot;`, `&apos;`, `&#N;`, `&#xH;`), `xsi:nil="true"` nulls, and skips embedded `<xs:schema>`
//!   blocks automatically.
//! - Supports multi-table ADO.NET DataSets via [`XmlDataSet`] and single-table convenience loading
//!   via [`XmlRowSource::from_xml`].
//! - Infers column types (`Boolean`, `Number`, `Date`, `DateTime`, `String`) automatically, or
//!   coerces cells to an explicit schema.

mod parser;
mod source;

pub use source::{XmlDataSet, XmlError, XmlRowSource};
