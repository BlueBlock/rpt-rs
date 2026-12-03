//! Tabular row and cell extraction from a [`PagedDocument`].

use std::collections::BTreeMap;

use rpt_pages::{DrawOp, PagedDocument};
use serde::{Deserialize, Serialize};

/// Options controlling how [`DrawOp::Text`] runs are grouped into tabular rows and cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractOptions {
    /// Maximum vertical distance (in twips) between two cells on the same page to be clustered
    /// into a single row. Default: `120` twips (`6 pt`).
    pub row_tolerance_twips: i32,
    /// When `Some(sections)`, only include cells whose [`rpt_pages::ObjectRef::section`] starts
    /// with one of the listed prefixes (case-insensitive, e.g. `["Details"]`). When `None`,
    /// include all sections. Default: `None`.
    pub section_prefixes: Option<Vec<String>>,
    /// Separator used when stitching multi-line wrapped runs that share an
    /// [`rpt_pages::ObjectRef::instance`] id. Default: `" "`.
    pub wrapped_line_separator: String,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            row_tolerance_twips: 120,
            section_prefixes: None,
            wrapped_line_separator: " ".to_string(),
        }
    }
}

/// A single extracted cell on a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedCell {
    /// The cell's text value (wrapped lines stitched together).
    pub text: String,
    /// The originating report object's name, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    /// Left coordinate in twips (printable-relative) used for column ordering.
    pub left_twips: i32,
}

/// A single extracted visual row of cells from a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedRow {
    /// 1-based page number this row came from.
    pub page: u32,
    /// Section name of the first cell in this row, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Top coordinate in twips (printable-relative) of the row anchor.
    pub top_twips: i32,
    /// Cells ordered left-to-right.
    pub cells: Vec<ExtractedCell>,
}

struct StitchedCell {
    page: u32,
    section: Option<String>,
    object_name: Option<String>,
    top: i32,
    left: i32,
    text: String,
}

/// Extract ordered tabular rows from `doc` according to `opts`.
pub fn extract_rows(doc: &PagedDocument, opts: &ExtractOptions) -> Vec<ExtractedRow> {
    let mut rows_out = Vec::new();

    for page in &doc.pages {
        // Stitch wrapped TextRuns that share an ObjectRef::instance id on this page.
        let mut by_instance: BTreeMap<u32, StitchedCell> = BTreeMap::new();
        let mut standalone: Vec<StitchedCell> = Vec::new();

        for op in &page.ops {
            let DrawOp::Text(run) = op else {
                continue;
            };
            let section = run.source.as_ref().map(|s| s.section.clone());
            if let Some(prefixes) = &opts.section_prefixes {
                let matched = section.as_deref().is_some_and(|sec| {
                    let sec_lower = sec.to_ascii_lowercase();
                    prefixes
                        .iter()
                        .any(|p| sec_lower.starts_with(&p.to_ascii_lowercase()))
                });
                if !matched {
                    continue;
                }
            }
            let object_name = run.source.as_ref().and_then(|s| s.object_name.clone());
            let instance = run.source.as_ref().and_then(|s| s.instance);

            if let Some(inst) = instance {
                by_instance
                    .entry(inst)
                    .and_modify(|cell| {
                        if !cell.text.is_empty() && !run.text.is_empty() {
                            cell.text.push_str(&opts.wrapped_line_separator);
                        }
                        cell.text.push_str(&run.text);
                        cell.top = cell.top.min(run.bounds.top.0);
                        cell.left = cell.left.min(run.bounds.left.0);
                    })
                    .or_insert_with(|| StitchedCell {
                        page: page.number,
                        section,
                        object_name,
                        top: run.bounds.top.0,
                        left: run.bounds.left.0,
                        text: run.text.clone(),
                    });
            } else {
                standalone.push(StitchedCell {
                    page: page.number,
                    section,
                    object_name,
                    top: run.bounds.top.0,
                    left: run.bounds.left.0,
                    text: run.text.clone(),
                });
            }
        }

        let mut all_cells: Vec<StitchedCell> = by_instance.into_values().collect();
        all_cells.extend(standalone);
        all_cells.sort_by_key(|c| (c.top, c.left));

        // Cluster cells into rows within `row_tolerance_twips`.
        let mut page_rows: Vec<ExtractedRow> = Vec::new();
        for cell in all_cells {
            let fits_last = page_rows
                .last()
                .is_some_and(|r| (cell.top - r.top_twips).abs() <= opts.row_tolerance_twips);
            let extracted = ExtractedCell {
                text: cell.text,
                object_name: cell.object_name,
                left_twips: cell.left,
            };
            if fits_last {
                if let Some(last) = page_rows.last_mut() {
                    last.cells.push(extracted);
                }
            } else {
                page_rows.push(ExtractedRow {
                    page: cell.page,
                    section: cell.section,
                    top_twips: cell.top,
                    cells: vec![extracted],
                });
            }
        }

        // Ensure left-to-right column order inside every row.
        for row in &mut page_rows {
            row.cells.sort_by_key(|c| c.left_twips);
        }
        rows_out.extend(page_rows);
    }

    rows_out
}
