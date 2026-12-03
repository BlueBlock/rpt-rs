//! OOXML SpreadsheetML (`.xlsx`) workbook generator implementing [`PageBackend`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rpt_pages::{DrawOp, PageBackend, PagedDocument};

use crate::zip::ZipWriter;

/// Export mode mirroring Crystal Reports' two Excel export options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XlsxMode {
    /// Preserve bold styling, auto-fitted column widths, numeric parsing, and optional frozen
    /// header row.
    #[default]
    Formatted,
    /// Raw unstyled cells (no bold/auto-width/freeze panes) for downstream data ingestion.
    DataOnly,
}

/// Options controlling `.xlsx` output from [`XlsxBackend`] and [`render_document_xlsx`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XlsxOptions {
    /// Worksheet tab name (truncated to Excel's 31-character limit). Default: `"Report"`.
    pub sheet_name: String,
    /// Export mode ([`XlsxMode::Formatted`] or [`XlsxMode::DataOnly`]). Default: `Formatted`.
    pub mode: XlsxMode,
    /// Maximum vertical distance (in twips) between two cells on the same page to be clustered
    /// into one worksheet row. Default: `120` twips (`6 pt`).
    pub row_tolerance_twips: i32,
    /// When `Some(prefixes)`, only include cells whose section starts with one of the listed
    /// prefixes (case-insensitive, e.g. `["Details"]`). Default: `None`.
    pub section_prefixes: Option<Vec<String>>,
    /// Freeze the first row in [`XlsxMode::Formatted`] mode. Default: `true`.
    pub freeze_header_row: bool,
    /// Parse plain numeric cell text (e.g. `"1234.50"`, `"-42"`, `"$1,250.00"`) as numeric Excel
    /// cells (`t="n"`) instead of strings. Default: `true`.
    pub parse_numbers: bool,
}

impl Default for XlsxOptions {
    fn default() -> Self {
        Self {
            sheet_name: "Report".to_string(),
            mode: XlsxMode::Formatted,
            row_tolerance_twips: 120,
            section_prefixes: None,
            freeze_header_row: true,
            parse_numbers: true,
        }
    }
}

/// [`PageBackend`] that renders a [`PagedDocument`] into an `.xlsx` workbook (`Vec<u8>`).
#[derive(Debug, Default, Clone, Copy)]
pub struct XlsxBackend;

impl PageBackend for XlsxBackend {
    type Output = Vec<u8>;
    type Options = XlsxOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        render_document_xlsx(doc, opts)
    }
}

struct Cell {
    top: i32,
    left: i32,
    text: String,
    bold: bool,
}

/// Render `doc` into a complete, deterministic `.xlsx` workbook byte vector.
pub fn render_document_xlsx(doc: &PagedDocument, opts: &XlsxOptions) -> Vec<u8> {
    let rows = extract_grid_rows(doc, opts);
    let sheet_name = sanitize_sheet_name(&opts.sheet_name);
    let sheet_xml = build_sheet_xml(&rows, opts);

    let mut zip = ZipWriter::new();
    zip.add_file("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes());
    zip.add_file("_rels/.rels", ROOT_RELS_XML.as_bytes());
    zip.add_file(
        "xl/workbook.xml",
        build_workbook_xml(&sheet_name).as_bytes(),
    );
    zip.add_file("xl/_rels/workbook.xml.rels", WORKBOOK_RELS_XML.as_bytes());
    zip.add_file("xl/styles.xml", STYLES_XML.as_bytes());
    zip.add_file("xl/worksheets/sheet1.xml", sheet_xml.as_bytes());
    zip.finish()
}

fn extract_grid_rows(doc: &PagedDocument, opts: &XlsxOptions) -> Vec<Vec<Cell>> {
    let mut rows_out: Vec<Vec<Cell>> = Vec::new();
    for page in &doc.pages {
        let mut by_instance: BTreeMap<u32, Cell> = BTreeMap::new();
        let mut standalone: Vec<Cell> = Vec::new();

        for op in &page.ops {
            let DrawOp::Text(run) = op else {
                continue;
            };
            if let Some(prefixes) = &opts.section_prefixes {
                let matched = run.source.as_ref().is_some_and(|src| {
                    let sec_lower = src.section.to_ascii_lowercase();
                    prefixes
                        .iter()
                        .any(|p| sec_lower.starts_with(&p.to_ascii_lowercase()))
                });
                if !matched {
                    continue;
                }
            }
            let instance = run.source.as_ref().and_then(|s| s.instance);
            if let Some(inst) = instance {
                by_instance
                    .entry(inst)
                    .and_modify(|c| {
                        if !c.text.is_empty() && !run.text.is_empty() {
                            c.text.push(' ');
                        }
                        c.text.push_str(&run.text);
                        c.top = c.top.min(run.bounds.top.0);
                        c.left = c.left.min(run.bounds.left.0);
                        c.bold |= run.font.bold;
                    })
                    .or_insert_with(|| Cell {
                        top: run.bounds.top.0,
                        left: run.bounds.left.0,
                        text: run.text.clone(),
                        bold: run.font.bold,
                    });
            } else {
                standalone.push(Cell {
                    top: run.bounds.top.0,
                    left: run.bounds.left.0,
                    text: run.text.clone(),
                    bold: run.font.bold,
                });
            }
        }

        let mut all: Vec<Cell> = by_instance.into_values().collect();
        all.extend(standalone);
        all.sort_by_key(|c| (c.top, c.left));

        let mut page_rows: Vec<(i32, Vec<Cell>)> = Vec::new();
        for cell in all {
            let fits_last = page_rows
                .last()
                .is_some_and(|(top, _)| (cell.top - *top).abs() <= opts.row_tolerance_twips);
            if fits_last {
                if let Some((_, row)) = page_rows.last_mut() {
                    row.push(cell);
                }
            } else {
                let top = cell.top;
                page_rows.push((top, vec![cell]));
            }
        }
        for (_, mut row) in page_rows {
            row.sort_by_key(|c| c.left);
            rows_out.push(row);
        }
    }
    rows_out
}

fn build_sheet_xml(rows: &[Vec<Cell>], opts: &XlsxOptions) -> String {
    let mut xml = String::with_capacity(rows.len() * 128 + 512);
    xml.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
    xml.push_str(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );

    if opts.mode == XlsxMode::Formatted && opts.freeze_header_row && !rows.is_empty() {
        xml.push_str(
            r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>"#,
        );
    }

    if opts.mode == XlsxMode::Formatted {
        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if max_cols > 0 {
            let mut widths = vec![8usize; max_cols];
            for row in rows {
                for (ci, cell) in row.iter().enumerate() {
                    widths[ci] = widths[ci].max(cell.text.chars().count().min(60) + 2);
                }
            }
            xml.push_str("<cols>");
            for (ci, w) in widths.iter().enumerate() {
                let col_idx = ci + 1;
                let _ = write!(
                    xml,
                    r#"<col min="{col_idx}" max="{col_idx}" width="{w}" customWidth="1"/>"#
                );
            }
            xml.push_str("</cols>");
        }
    }

    xml.push_str("<sheetData>");
    for (ri, row) in rows.iter().enumerate() {
        let r_num = ri + 1;
        let _ = write!(xml, r#"<row r="{r_num}">"#);
        for (ci, cell) in row.iter().enumerate() {
            let col_ref = col_name(ci);
            let style = if opts.mode == XlsxMode::Formatted && cell.bold {
                r#" s="1""#
            } else {
                ""
            };
            if opts.parse_numbers {
                if let Some(num) = parse_numeric(&cell.text) {
                    let _ = write!(xml, r#"<c r="{col_ref}{r_num}"{style}><v>{num}</v></c>"#);
                    continue;
                }
            }
            let _ = write!(
                xml,
                r#"<c r="{col_ref}{r_num}"{style} t="inlineStr"><is><t>{}</t></is></c>"#,
                escape_xml(&cell.text),
            );
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData></worksheet>");
    xml
}

fn parse_numeric(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip optional leading currency symbol (`$`, `€`, `£`) and thousands commas.
    let stripped = trimmed
        .strip_prefix('$')
        .or_else(|| trimmed.strip_prefix('€'))
        .or_else(|| trimmed.strip_prefix('£'))
        .unwrap_or(trimmed);
    let cleaned: String = stripped.chars().filter(|&c| c != ',').collect();
    let v = cleaned.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn col_name(mut idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (idx % 26) as u8) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn sanitize_sheet_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
        .take(31)
        .collect();
    if cleaned.is_empty() {
        "Report".to_string()
    } else {
        cleaned
    }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_workbook_xml(sheet_name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{}" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        escape_xml(sheet_name),
    )
}

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;

const WORKBOOK_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#;
