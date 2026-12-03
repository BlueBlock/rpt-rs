//! RFC 4180 CSV and TSV export backend implementing [`PageBackend`].

use rpt_pages::{PageBackend, PagedDocument};

use crate::extract::{extract_rows, ExtractOptions};

/// Options controlling CSV/TSV output from [`CsvBackend`] and [`render_document_csv`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvOptions {
    /// Field delimiter (`b','` for CSV, `b'\t'` for TSV). Default: `b','`.
    pub delimiter: u8,
    /// Line ending (`"\r\n"` per RFC 4180 or `"\n"`). Default: `"\r\n"`.
    pub line_ending: String,
    /// Prefix output with a UTF-8 BOM (`\u{feff}`) for Excel compatibility. Default: `false`.
    pub include_bom: bool,
    /// Row/cell extraction options.
    pub extract: ExtractOptions,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            line_ending: "\r\n".to_string(),
            include_bom: false,
            extract: ExtractOptions::default(),
        }
    }
}

impl CsvOptions {
    /// Convenience preset for tab-separated values (`\t` delimiter, `\n` line ending).
    pub fn tsv() -> Self {
        Self {
            delimiter: b'\t',
            line_ending: "\n".to_string(),
            ..Self::default()
        }
    }
}

/// [`PageBackend`] that exports a [`PagedDocument`] as RFC 4180 CSV (or TSV).
#[derive(Debug, Default, Clone, Copy)]
pub struct CsvBackend;

impl PageBackend for CsvBackend {
    type Output = String;
    type Options = CsvOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        render_document_csv(doc, opts)
    }
}

/// Render `doc` to a CSV/TSV string.
pub fn render_document_csv(doc: &PagedDocument, opts: &CsvOptions) -> String {
    let rows = extract_rows(doc, &opts.extract);
    let delim = opts.delimiter as char;
    let mut out = String::new();
    if opts.include_bom {
        out.push('\u{feff}');
    }
    for row in rows {
        for (i, cell) in row.cells.iter().enumerate() {
            if i > 0 {
                out.push(delim);
            }
            write_csv_field(&mut out, &cell.text, delim);
        }
        out.push_str(&opts.line_ending);
    }
    out
}

fn write_csv_field(out: &mut String, field: &str, delim: char) {
    let needs_quote = field.contains(delim)
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r');
    if !needs_quote {
        out.push_str(field);
        return;
    }
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}
