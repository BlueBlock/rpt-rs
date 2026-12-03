//! Structured JSON export backend implementing [`PageBackend`].

use rpt_pages::{PageBackend, PagedDocument};

use crate::extract::{extract_rows, ExtractOptions};

/// Options controlling JSON output from [`JsonBackend`] and [`render_document_json`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonOptions {
    /// Emit pretty-printed indented JSON (`true`) or compact single-line JSON (`false`).
    /// Default: `true`.
    pub pretty: bool,
    /// Row/cell extraction options.
    pub extract: ExtractOptions,
}

impl Default for JsonOptions {
    fn default() -> Self {
        Self {
            pretty: true,
            extract: ExtractOptions::default(),
        }
    }
}

/// [`PageBackend`] that exports a [`PagedDocument`] as structured JSON rows.
#[derive(Debug, Default, Clone, Copy)]
pub struct JsonBackend;

impl PageBackend for JsonBackend {
    type Output = String;
    type Options = JsonOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        render_document_json(doc, opts)
    }
}

/// Render `doc` to a structured JSON string containing the extracted rows.
///
/// # Panics
///
/// Never in practice: [`crate::ExtractedRow`] is a closed data model with no non-string map keys
/// and no custom `Serialize` impls.
pub fn render_document_json(doc: &PagedDocument, opts: &JsonOptions) -> String {
    let rows = extract_rows(doc, &opts.extract);
    if opts.pretty {
        serde_json::to_string_pretty(&rows).expect("ExtractedRow is always serializable")
    } else {
        serde_json::to_string(&rows).expect("ExtractedRow is always serializable")
    }
}
