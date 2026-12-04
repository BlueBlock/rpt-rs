//! Render a cross-tab object as a native Page-IR grid.
//!
//! A cross-tab pivots the data by one or more **row** dimensions (down the left) × **column**
//! dimensions (across the top), with a **measure** (an aggregate — e.g. `Sum of {amount}`) in each
//! cell. The decode exposes `CrossTabObject::{rows, columns}` and the measures are attributed from
//! the report's summary definitions ([`rpt_model::crosstab_measures`]); the layout
//! engine computes the pivot from the dataset and this module draws it as ordinary [`DrawOp`]s
//! (cell rects + grid lines + text), so it renders identically through every backend with no new
//! dependency (the same approach as the chart renderer).
//!
//! Supports arbitrary `N`-level nested row dimensions × `M`-level nested column dimensions with
//! intermediate subtotals (honoring `suppress_subtotal` / `suppress_label`), stacked multi-measure
//! cells, and `% of Sum` percentage measures. Single-level `1 × 1` grids stay byte-identical.

use crate::place::{fill_rect, hairline_stroke};
use rpt_format_value::{FormatSpec, Locale};
use rpt_model::{
    Alignment, Color, CrossTabGridOptions, CrossTabObject, FieldRefKind, FieldValueType, Rect,
    ReportObject, ReportObjectKind, Section, Twips,
};
use rpt_pages::{
    DrawOp, FontSpec, LineOp, ObjectKind, ObjectRef, Point, TextAlign, TextLayout, TextRun,
};

const HEADER_FILL: Color = Color {
    a: 255,
    r: 0xe8,
    g: 0xe8,
    b: 0xe8,
};
const GRID: Color = Color {
    a: 255,
    r: 0x99,
    g: 0x99,
    b: 0x99,
};
const TEXT: Color = Color {
    a: 255,
    r: 0x22,
    g: 0x22,
    b: 0x22,
};
/// Inset from a cell's edge to its text in the no-template fallback, in twips.
const CELL_PAD: i32 = 40;
/// Crystal's per-side cell margin when `show_cell_margins` is enabled, in twips.
const CRYSTAL_CELL_MARGIN: i32 = 100;
/// Cross-tab cell font size in the no-template fallback, in points.
const CELL_FONT_PT: f32 = 8.0;

/// Template cell geometry, grand-total placement, fonts, and per-measure number formats extracted
/// from a cross-tab's decomposed child objects in the section.
///
/// Crystal stores a cross-tab's bounding box as a 3×3 design-time placeholder (`[RowLabel |
/// DataCol | TotalCol]` × `[ColHeader | DataRow | TotalRow]`) alongside its decomposed `Field` and
/// `Text` template objects inside the same section. Reading the template objects gives the exact
/// authored cell widths, row heights, grand-total sides (left vs. right, top vs. bottom), fonts,
/// and currency/number formats so the runtime grid grows to fit its pivoted rows and columns and
/// paginates across pages rather than shrinking every cell into the 3×3 placeholder box.
#[derive(Debug, Clone)]
pub(crate) struct CrossTabTemplate {
    /// Per-side cell padding (`100` twips when `show_cell_margins` is set, else `0`).
    pub margin: i32,
    /// Width of the row-label column (column 0), including cell margins, in twips.
    pub row_label_w: i32,
    /// Width of each pivoted data column, including cell margins, in twips.
    pub data_col_w: i32,
    /// Width of the row-grand-total column, including cell margins, in twips.
    pub total_col_w: i32,
    /// Height of the column-header row (row 0), including cell margins, in twips.
    pub col_header_h: i32,
    /// Height of each pivoted data row, including cell margins, in twips.
    pub data_row_h: i32,
    /// Height of the column-grand-total row, including cell margins, in twips.
    pub total_row_h: i32,
    /// `true` when the row-grand-total column sits on the right of the data columns; `false` when
    /// it sits on the left (right after the row labels).
    pub gt_col_on_right: bool,
    /// `true` when the column-grand-total row sits at the bottom of the data rows; `false` when it
    /// sits at the top (right below the column headers).
    pub gt_row_at_bottom: bool,
    /// Font for row/column header labels.
    pub header_font: FontSpec,
    /// Font for data-cell values.
    pub cell_font: FontSpec,
    /// Font for grand-total cell values.
    pub total_font: FontSpec,
    /// Horizontal alignment for column-header labels (Crystal defaults to left).
    pub col_header_align: TextAlign,
    /// Horizontal alignment for row-header labels (Crystal defaults to left).
    pub row_header_align: TextAlign,
    /// Explicit background fill on column-header cells, or `None` when unshaded (Crystal default).
    pub col_header_fill: Option<Color>,
    /// Explicit background fill on row-header cells, or `None` when unshaded (Crystal default).
    pub row_header_fill: Option<Color>,
    /// Resolved per-measure display formats (from the data-cell `Summary` template fields), in
    /// vertical stack order.
    pub measure_specs: Vec<Option<FormatSpec>>,
    /// Per-level widths for nested row-header columns (`len == N`, outer-to-inner), in twips.
    pub row_label_widths: Vec<i32>,
    /// Per-level heights for nested column-header rows (`len == M`, outer-to-inner), in twips.
    pub col_header_heights: Vec<i32>,
}

/// Map a Crystal [`Alignment`] onto a header cell's [`TextAlign`] (defaulting to left, matching
/// Crystal's unstyled cross-tab headers).
fn header_text_align(a: Alignment) -> TextAlign {
    match a {
        Alignment::HorizontalCenterAlign => TextAlign::Center,
        Alignment::RightAlign => TextAlign::Right,
        _ => TextAlign::Left,
    }
}

/// Clip a single display line to fit within `max_w` twips in `font` so long labels never bleed
/// across adjacent cell borders into neighbouring numbers.
fn clip_text_to_width(
    text: &str,
    max_w: f64,
    font: &FontSpec,
    text_layout: &dyn TextLayout,
) -> String {
    if text.is_empty() || text_layout.width_twips(text, font) <= max_w {
        return text.to_string();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if text_layout.width_twips(&text[..next], font) <= max_w {
            end = next;
        } else {
            break;
        }
    }
    if end == 0 {
        end = text.chars().next().map(char::len_utf8).unwrap_or(0);
    }
    text[..end].trim_end().to_string()
}

impl CrossTabTemplate {
    /// Extract the cross-tab's authored cell template from the decomposed child objects whose
    /// top-left sits inside `ct_obj.bounds`. Returns `None` when the section carries no decomposed
    /// template fields (e.g. a synthetic cross-tab built without child objects in a unit test).
    pub(crate) fn from_section(
        section: &Section,
        ct_obj: &ReportObject,
        ct: &CrossTabObject,
        locale: &Locale,
    ) -> Option<Self> {
        let outer = ct_obj.bounds;
        let margin = if ct.options.show_cell_margins {
            CRYSTAL_CELL_MARGIN
        } else {
            0
        };
        let pad2 = 2 * margin;
        let children: Vec<&ReportObject> = section
            .objects
            .iter()
            .filter(|o| {
                !std::ptr::eq(*o, ct_obj)
                    && o.bounds.left.0 >= outer.left.0
                    && o.bounds.left.0 <= outer.left.0 + outer.width.0
                    && o.bounds.top.0 >= outer.top.0
                    && o.bounds.top.0 <= outer.top.0 + outer.height.0
            })
            .collect();

        let expected_top = outer.top.0 + margin;
        let expected_left = outer.left.0 + margin;
        let tol = 20;

        // Column-header template Field sits on the top row (`top ≈ outer.top + margin`).
        let col_hdr = children.iter().copied().find(|o| {
            o.bounds.width.0 > 0
                && o.bounds.height.0 > 0
                && (o.bounds.top.0 - expected_top).abs() <= tol
                && matches!(
                    &o.kind,
                    ReportObjectKind::Field(f) if f.ref_kind != FieldRefKind::Summary
                )
        })?;
        // Row-header template Field sits in the leftmost column (`left ≈ outer.left + margin`).
        let row_hdr = children.iter().copied().find(|o| {
            !std::ptr::eq(*o, col_hdr)
                && o.bounds.width.0 > 0
                && o.bounds.height.0 > 0
                && (o.bounds.left.0 - expected_left).abs() <= tol
                && matches!(
                    &o.kind,
                    ReportObjectKind::Field(f) if f.ref_kind != FieldRefKind::Summary
                )
        })?;

        let data_col_left = col_hdr.bounds.left.0;
        let data_row_top = row_hdr.bounds.top.0;
        let row_label_w = (row_hdr.bounds.width.0 + pad2).max(1);
        let data_col_w = (col_hdr.bounds.width.0 + pad2).max(1);
        let col_header_h = (col_hdr.bounds.height.0 + pad2).max(1);
        let data_row_h = (row_hdr.bounds.height.0 + pad2).max(1);

        // Total-column header Text shares `top` with the column header Field.
        let gt_col_hdr = children.iter().copied().find(|o| {
            o.bounds.width.0 > 0
                && o.bounds.height.0 > 0
                && (o.bounds.top.0 - col_hdr.bounds.top.0).abs() <= tol
                && matches!(o.kind, ReportObjectKind::Text(_))
        });
        let total_col_w = gt_col_hdr
            .map(|o| (o.bounds.width.0 + pad2).max(1))
            .unwrap_or(data_col_w);
        let gt_col_left = gt_col_hdr.map(|o| o.bounds.left.0);
        let gt_col_on_right = gt_col_left.is_some_and(|l| l > data_col_left);

        // Total-row header Text shares `left` with the row header Field.
        let gt_row_hdr = children.iter().copied().find(|o| {
            o.bounds.width.0 > 0
                && o.bounds.height.0 > 0
                && (o.bounds.left.0 - row_hdr.bounds.left.0).abs() <= tol
                && matches!(o.kind, ReportObjectKind::Text(_))
        });
        let total_row_h = gt_row_hdr
            .map(|o| (o.bounds.height.0 + pad2).max(1))
            .unwrap_or(data_row_h);
        let gt_row_top = gt_row_hdr.map(|o| o.bounds.top.0);
        let gt_row_at_bottom = gt_row_top.is_some_and(|t| t > data_row_top);

        let default_header_font = FontSpec {
            family: "Arial".into(),
            size_pt: CELL_FONT_PT,
            bold: true,
            ..Default::default()
        };
        let header_font = match &col_hdr.kind {
            ReportObjectKind::Field(f) if !f.font_color.font.name.is_empty() => {
                crate::font_of(&f.font_color.font)
            }
            _ => default_header_font,
        };

        // Summary fields at the data intersection `(data_col_left, data_row_top..)` supply the
        // per-measure display formats (Currency vs Number, decimals, symbol) and cell font.
        let mut data_summaries: Vec<(&ReportObject, &rpt_model::FieldObject)> = children
            .iter()
            .copied()
            .filter_map(|o| match &o.kind {
                ReportObjectKind::Field(f)
                    if f.ref_kind == FieldRefKind::Summary
                        && (o.bounds.left.0 - data_col_left).abs() <= tol
                        && o.bounds.top.0 >= data_row_top - tol
                        && o.bounds.top.0 < data_row_top + row_hdr.bounds.height.0 + tol =>
                {
                    Some((o, f.as_ref()))
                }
                _ => None,
            })
            .collect();
        data_summaries.sort_by_key(|(o, _)| o.bounds.top.0);

        let cell_font = data_summaries
            .first()
            .filter(|(_, f)| !f.font_color.font.name.is_empty())
            .map(|(_, f)| crate::font_of(&f.font_color.font))
            .unwrap_or_else(|| FontSpec {
                family: "Arial".into(),
                size_pt: CELL_FONT_PT,
                ..Default::default()
            });

        // Grand-total cell font (from a summary sitting in the grand-total column or row).
        let total_font = children
            .iter()
            .copied()
            .find_map(|o| match &o.kind {
                ReportObjectKind::Field(f)
                    if f.ref_kind == FieldRefKind::Summary
                        && !f.font_color.font.name.is_empty()
                        && (gt_col_left.is_some_and(|l| (o.bounds.left.0 - l).abs() <= tol)
                            || gt_row_top.is_some_and(|t| (o.bounds.top.0 - t).abs() <= tol)) =>
                {
                    Some(crate::font_of(&f.font_color.font))
                }
                _ => None,
            })
            .unwrap_or_else(|| cell_font.clone());

        let measure_specs = data_summaries
            .iter()
            .map(|(_, f)| {
                if f.value_type == FieldValueType::Unknown && f.format.is_none() {
                    return None;
                }
                let vt = if f.value_type == FieldValueType::Unknown {
                    FieldValueType::Number
                } else {
                    f.value_type
                };
                let mut spec = crate::format::field_format_spec(f.format.as_ref(), vt, locale);
                match &mut spec {
                    FormatSpec::Number(nf) => nf.reserve_sign = false,
                    FormatSpec::Currency(cf) => cf.number.reserve_sign = false,
                    _ => {}
                }
                Some(spec)
            })
            .collect();

        let n_row_levels = ct
            .rows
            .iter()
            .filter(|d| !d.field_ref.is_empty())
            .count()
            .max(1);
        let n_col_levels = ct
            .columns
            .iter()
            .filter(|d| !d.field_ref.is_empty())
            .count()
            .max(1);

        // Extract per-level row-label widths and column-header heights when multi-level axes are
        // present, falling back to `row_label_w` / `col_header_h` for any unrecovered level.
        let mut row_label_widths = vec![row_label_w; n_row_levels];
        if n_row_levels > 1 {
            let mut row_hdr_cols: Vec<(i32, i32)> = children
                .iter()
                .copied()
                .filter(|o| {
                    o.bounds.width.0 > 0
                        && o.bounds.height.0 > 0
                        && o.bounds.left.0 < data_col_left - tol
                        && o.bounds.top.0 >= data_row_top - tol
                        && matches!(
                            &o.kind,
                            ReportObjectKind::Field(f) if f.ref_kind != FieldRefKind::Summary
                        )
                })
                .map(|o| (o.bounds.left.0, (o.bounds.width.0 + pad2).max(1)))
                .collect();
            row_hdr_cols.sort_by_key(|(l, _)| *l);
            row_hdr_cols.dedup_by(|a, b| (a.0 - b.0).abs() <= tol);
            for (idx, (_, w)) in row_hdr_cols.into_iter().take(n_row_levels).enumerate() {
                row_label_widths[idx] = w;
            }
        }
        let mut col_header_heights = vec![col_header_h; n_col_levels];
        if n_col_levels > 1 {
            let mut col_hdr_rows: Vec<(i32, i32)> = children
                .iter()
                .copied()
                .filter(|o| {
                    o.bounds.width.0 > 0
                        && o.bounds.height.0 > 0
                        && o.bounds.top.0 < data_row_top - tol
                        && o.bounds.left.0 >= data_col_left - tol
                        && matches!(
                            &o.kind,
                            ReportObjectKind::Field(f) if f.ref_kind != FieldRefKind::Summary
                        )
                })
                .map(|o| (o.bounds.top.0, (o.bounds.height.0 + pad2).max(1)))
                .collect();
            col_hdr_rows.sort_by_key(|(t, _)| *t);
            col_hdr_rows.dedup_by(|a, b| (a.0 - b.0).abs() <= tol);
            for (idx, (_, h)) in col_hdr_rows.into_iter().take(n_col_levels).enumerate() {
                col_header_heights[idx] = h;
            }
        }

        Some(CrossTabTemplate {
            margin,
            row_label_w,
            data_col_w,
            total_col_w,
            col_header_h,
            data_row_h,
            total_row_h,
            gt_col_on_right,
            gt_row_at_bottom,
            header_font,
            cell_font,
            total_font,
            col_header_align: header_text_align(col_hdr.format.horizontal_alignment),
            row_header_align: header_text_align(row_hdr.format.horizontal_alignment),
            col_header_fill: col_hdr.border.background_color,
            row_header_fill: row_hdr.border.background_color,
            measure_specs,
            row_label_widths,
            col_header_heights,
        })
    }
}

/// A pre-computed, template-sized cross-tab ready for vertical pagination and horizontal overflow
/// strip emission. Built once per band during planning so the band grows to fit the rendered grid.
pub(crate) struct CrossTabPlan {
    /// Logical cell matrix (`nrows × ncols`), already ordered with grand totals on their authored
    /// sides (left/right, top/bottom).
    matrix: Vec<Vec<StyledCell>>,
    /// Per-column widths in twips (`len == ncols`).
    col_widths: Vec<i32>,
    /// Per-row heights in twips (`len == nrows`).
    row_heights: Vec<i32>,
    /// Number of leading row-header columns (`>= 1`; `1` for single-level cross-tabs).
    row_header_cols: usize,
    /// Number of leading column-header rows (`>= 1`; `1` for single-level cross-tabs).
    col_header_rows: usize,
    /// Per-side cell padding in twips.
    pad: i32,
    /// Decoded cross-tab grid display options (grid lines, repeat row labels, etc.).
    opts: CrossTabGridOptions,
    /// Section and object names for `ObjectRef` tagging.
    section_name: String,
    obj_name: String,
}

/// One logical cell in a [`CrossTabPlan`]: text, alignment, font, wrapping mode, and fill.
struct StyledCell {
    text: String,
    align: TextAlign,
    font: FontSpec,
    wrap: bool,
    fill: Option<Color>,
}

impl CrossTabPlan {
    /// Build a template-sized plan from a pivoted [`Grid`] and its authored [`CrossTabTemplate`].
    pub(crate) fn build(
        grid: &Grid,
        tpl: &CrossTabTemplate,
        opts: &CrossTabGridOptions,
        section_name: &str,
        obj_name: &str,
    ) -> Option<Self> {
        if grid.col_headers.is_empty() || grid.row_headers.is_empty() {
            return None;
        }
        let row_levels = grid.effective_row_levels();
        let col_levels = grid.effective_col_levels();
        let has_gt_col = !grid.row_totals.is_empty() && !opts.suppress_row_grand_totals;
        let has_gt_row = !grid.col_totals.is_empty() && !opts.suppress_column_grand_totals;
        let ncols = row_levels + grid.col_headers.len() + usize::from(has_gt_col);
        let nrows = col_levels + grid.row_headers.len() + usize::from(has_gt_row);

        let gt_col = if tpl.gt_col_on_right {
            ncols - 1
        } else {
            row_levels
        };
        let gt_row = if tpl.gt_row_at_bottom {
            nrows - 1
        } else {
            col_levels
        };
        let data_c0 = if has_gt_col && !tpl.gt_col_on_right {
            row_levels + 1
        } else {
            row_levels
        };
        let data_r0 = if has_gt_row && !tpl.gt_row_at_bottom {
            col_levels + 1
        } else {
            col_levels
        };

        let mut col_widths = vec![tpl.data_col_w; ncols];
        for (l, w) in col_widths.iter_mut().enumerate().take(row_levels) {
            *w = tpl
                .row_label_widths
                .get(l)
                .copied()
                .unwrap_or(tpl.row_label_w);
        }
        if has_gt_col {
            col_widths[gt_col] = tpl.total_col_w;
        }
        let mut row_heights = vec![tpl.data_row_h; nrows];
        for (l, h) in row_heights.iter_mut().enumerate().take(col_levels) {
            *h = tpl
                .col_header_heights
                .get(l)
                .copied()
                .unwrap_or(tpl.col_header_h);
        }
        if has_gt_row {
            row_heights[gt_row] = tpl.total_row_h;
        }

        let blank = || StyledCell {
            text: String::new(),
            align: TextAlign::Left,
            font: tpl.cell_font.clone(),
            wrap: false,
            fill: None,
        };
        let mut m: Vec<Vec<StyledCell>> = (0..nrows)
            .map(|_| (0..ncols).map(|_| blank()).collect())
            .collect();

        let put = |m: &mut Vec<Vec<StyledCell>>,
                   r: usize,
                   c: usize,
                   text: &str,
                   align: TextAlign,
                   font: &FontSpec,
                   wrap: bool| {
            m[r][c].text = text.to_string();
            m[r][c].align = align;
            m[r][c].font = font.clone();
            m[r][c].wrap = wrap;
        };

        // Header rows: corner, nested column headers, and optional row-grand-total header.
        put(
            &mut m,
            0,
            0,
            &grid.corner,
            TextAlign::Left,
            &tpl.header_font,
            true,
        );
        if has_gt_col {
            put(
                &mut m,
                0,
                gt_col,
                "Total",
                tpl.col_header_align,
                &tpl.header_font,
                true,
            );
        }
        let col_display = axis_display_labels(&grid.col_slots, &grid.col_headers, col_levels);
        for (c, labels) in col_display.iter().enumerate() {
            for (l, label) in labels.iter().enumerate() {
                if !label.is_empty() {
                    put(
                        &mut m,
                        l,
                        data_c0 + c,
                        label,
                        tpl.col_header_align,
                        &tpl.header_font,
                        true,
                    );
                }
            }
        }

        // Column-grand-total row (per-column totals + corner grand total).
        if has_gt_row {
            put(
                &mut m,
                gt_row,
                0,
                "Total",
                tpl.row_header_align,
                &tpl.header_font,
                true,
            );
            if has_gt_col {
                put(
                    &mut m,
                    gt_row,
                    gt_col,
                    &grid.grand_total,
                    TextAlign::Right,
                    &tpl.total_font,
                    false,
                );
            }
            for (c, v) in grid.col_totals.iter().enumerate() {
                put(
                    &mut m,
                    gt_row,
                    data_c0 + c,
                    v,
                    TextAlign::Right,
                    &tpl.total_font,
                    false,
                );
            }
        }

        // Data & subtotal rows: nested row labels, per-row total, and body cells.
        let row_display = axis_display_labels(&grid.row_slots, &grid.row_headers, row_levels);
        for (r, labels) in row_display.iter().enumerate() {
            let rr = data_r0 + r;
            let row_sub = grid.is_row_subtotal(r);
            for (l, label) in labels.iter().enumerate() {
                if !label.is_empty() {
                    put(
                        &mut m,
                        rr,
                        l,
                        label,
                        tpl.row_header_align,
                        &tpl.header_font,
                        true,
                    );
                }
            }
            if has_gt_col {
                let v = grid.row_totals.get(r).map(String::as_str).unwrap_or("");
                put(
                    &mut m,
                    rr,
                    gt_col,
                    v,
                    TextAlign::Right,
                    &tpl.total_font,
                    false,
                );
            }
            for c in 0..grid.col_headers.len() {
                let v = grid
                    .cells
                    .get(r)
                    .and_then(|row| row.get(c))
                    .map(String::as_str)
                    .unwrap_or("");
                let font = if row_sub || grid.is_col_subtotal(c) {
                    &tpl.total_font
                } else {
                    &tpl.cell_font
                };
                put(&mut m, rr, data_c0 + c, v, TextAlign::Right, font, false);
            }
        }

        // Background fills: authored header fills (white/unshaded by default, matching Crystal),
        // overridden by grand-total colors (cross-wired per RAS). The empty top-left corner stays
        // unshaded.
        for (r, row) in m.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                let mut fill = if r < col_levels && c < row_levels {
                    None
                } else if r < col_levels {
                    tpl.col_header_fill
                } else if c < row_levels {
                    tpl.row_header_fill
                } else {
                    None
                };
                if has_gt_col && c == gt_col {
                    fill = opts.row_grand_total_color.or(fill);
                }
                if has_gt_row && r == gt_row {
                    fill = opts.column_grand_total_color.or(fill);
                }
                cell.fill = fill;
            }
        }

        Some(CrossTabPlan {
            matrix: m,
            col_widths,
            row_heights,
            row_header_cols: row_levels,
            col_header_rows: col_levels,
            pad: tpl.margin,
            opts: opts.clone(),
            section_name: section_name.to_string(),
            obj_name: obj_name.to_string(),
        })
    }

    /// Total rendered height of every row in the grid, in twips.
    pub(crate) fn total_height(&self) -> i32 {
        self.row_heights.iter().sum()
    }

    /// Height of the column-header rows (`0..col_header_rows`) plus the first body/total row, in
    /// twips.
    pub(crate) fn min_chunk_height(&self) -> i32 {
        self.row_heights.iter().take(self.col_header_rows + 1).sum()
    }

    /// Total number of logical rows (including headers and optional grand-total row).
    pub(crate) fn row_count(&self) -> usize {
        self.row_heights.len()
    }

    /// Partition columns into horizontal strips fitting within `avail_w` twips.
    ///
    /// Strip 0 starts with the row-label columns (`0..row_header_cols`) followed by as many
    /// columns as fit; each continuation strip repeats those row-label columns only when
    /// [`CrossTabGridOptions::repeat_row_labels`] is set, matching Crystal's horizontal overflow
    /// pages.
    pub(crate) fn col_strips(&self, avail_w: i32) -> Vec<Vec<usize>> {
        let ncols = self.col_widths.len();
        let rcols = self.row_header_cols.min(ncols);
        if ncols <= rcols {
            return vec![(0..ncols).collect()];
        }
        let mut strips: Vec<Vec<usize>> = Vec::new();
        let mut next_c = rcols;
        while next_c < ncols {
            let is_first = strips.is_empty();
            let include_row_labels = is_first || self.opts.repeat_row_labels;
            let mut strip = Vec::new();
            let mut used_w = 0i32;
            if include_row_labels {
                for (rc, &w) in self.col_widths.iter().enumerate().take(rcols) {
                    strip.push(rc);
                    used_w += w;
                }
            }
            let mut added = 0usize;
            while next_c < ncols {
                let cw = self.col_widths[next_c];
                if added > 0 && used_w + cw > avail_w {
                    break;
                }
                strip.push(next_c);
                used_w += cw;
                next_c += 1;
                added += 1;
            }
            strips.push(strip);
        }
        strips
    }

    /// Partition logical rows into vertical page chunks, always repeating the column-header rows
    /// (`0..col_header_rows`) at the top of each chunk. `first_avail_h` is the vertical space left
    /// on the starting page; `page_avail_h` is the full body height of each continuation page.
    pub(crate) fn row_chunks(&self, first_avail_h: i32, page_avail_h: i32) -> Vec<Vec<usize>> {
        let nrows = self.row_heights.len();
        let crows = self.col_header_rows.min(nrows);
        if nrows <= crows {
            return vec![(0..nrows).collect()];
        }
        let hdr_h: i32 = self.row_heights[..crows].iter().sum();
        let mut chunks: Vec<Vec<usize>> = Vec::new();
        let mut next_r = crows;
        while next_r < nrows {
            let avail_h = if chunks.is_empty() {
                first_avail_h
            } else {
                page_avail_h
            };
            let mut chunk: Vec<usize> = (0..crows).collect();
            let mut used_h = hdr_h;
            let mut added = 0usize;
            while next_r < nrows {
                let rh = self.row_heights[next_r];
                if added > 0 && used_h + rh > avail_h {
                    break;
                }
                chunk.push(next_r);
                used_h += rh;
                next_r += 1;
                added += 1;
            }
            chunks.push(chunk);
        }
        chunks
    }

    /// Height in twips of a vertical row chunk returned by [`Self::row_chunks`].
    pub(crate) fn chunk_height(&self, rows: &[usize]) -> i32 {
        rows.iter().map(|&r| self.row_heights[r]).sum()
    }

    /// Emit [`DrawOp`]s for one `(row_indices × col_indices)` slice anchored at `(left, top)`.
    pub(crate) fn emit_slice(
        &self,
        row_indices: &[usize],
        col_indices: &[usize],
        left: i32,
        top: i32,
        text_layout: &dyn TextLayout,
        next_instance: &mut u32,
    ) -> Vec<DrawOp> {
        if row_indices.is_empty() || col_indices.is_empty() {
            return Vec::new();
        }
        let src =
            || Some(ObjectRef::new(&self.section_name, ObjectKind::CrossTab).named(&self.obj_name));

        let mut col_x = Vec::with_capacity(col_indices.len() + 1);
        let mut x = left;
        for &c in col_indices {
            col_x.push(x);
            x += self.col_widths[c];
        }
        col_x.push(x);

        let mut row_y = Vec::with_capacity(row_indices.len() + 1);
        let mut y = top;
        for &r in row_indices {
            row_y.push(y);
            y += self.row_heights[r];
        }
        row_y.push(y);

        let mut ops = Vec::new();
        // Background fills.
        for (ri, &r) in row_indices.iter().enumerate() {
            let rh = self.row_heights[r];
            for (ci, &c) in col_indices.iter().enumerate() {
                if let Some(color) = self.matrix[r][c].fill {
                    ops.push(fill_rect(
                        Rect {
                            left: Twips(col_x[ci]),
                            top: Twips(row_y[ri]),
                            width: Twips(self.col_widths[c]),
                            height: Twips(rh),
                        },
                        color,
                        src(),
                    ));
                }
            }
        }

        // Grid lines. When `(0, 0)` is the empty top-left corner cell, leave its outer top and left
        // edges open (matching Crystal's cross-tab grid outline).
        if self.opts.show_grid {
            let line = |ops: &mut Vec<DrawOp>, x1: i32, y1: i32, x2: i32, y2: i32| {
                ops.push(DrawOp::Line(LineOp {
                    from: Point {
                        x: Twips(x1),
                        y: Twips(y1),
                    },
                    to: Point {
                        x: Twips(x2),
                        y: Twips(y2),
                    },
                    stroke: hairline_stroke(GRID),
                    source: src(),
                }));
            };
            let crows = self.col_header_rows;
            let rcols = self.row_header_cols;
            let open_corner = row_indices.len() > crows
                && col_indices.len() > rcols
                && (0..crows).all(|r| row_indices[r] == r)
                && (0..rcols).all(|c| col_indices[c] == c)
                && (0..crows).all(|r| (0..rcols).all(|c| self.matrix[r][c].text.is_empty()));
            let right = *col_x.last().expect("non-empty col_x");
            let bottom = *row_y.last().expect("non-empty row_y");
            for (ri, &yy) in row_y.iter().enumerate() {
                let x_start = if open_corner && ri < crows {
                    col_x[rcols]
                } else {
                    left
                };
                line(&mut ops, x_start, yy, right, yy);
            }
            for (ci, &xx) in col_x.iter().enumerate() {
                let y_start = if open_corner && ci < rcols {
                    row_y[crows]
                } else {
                    top
                };
                line(&mut ops, xx, y_start, xx, bottom);
            }
        }

        // Cell text.
        let pad = self.pad;
        for (ri, &r) in row_indices.iter().enumerate() {
            let rh = self.row_heights[r];
            let inner_h = (rh - 2 * pad).max(1);
            for (ci, &c) in col_indices.iter().enumerate() {
                let cell = &self.matrix[r][c];
                if cell.text.is_empty() {
                    continue;
                }
                let cw = self.col_widths[c];
                let inner_w = (cw - 2 * pad).max(1);
                if cell.wrap {
                    let lh = (text_layout.line_height_twips(&cell.font).round() as i32).max(1);
                    let max_lines = (inner_h / lh).max(1) as usize;
                    let lines: Vec<String> = if max_lines > 1 {
                        text_layout
                            .wrap(&cell.text, inner_w as f64, &cell.font)
                            .into_iter()
                            .take(max_lines)
                            .map(|l| {
                                clip_text_to_width(&l, inner_w as f64, &cell.font, text_layout)
                            })
                            .collect()
                    } else {
                        vec![clip_text_to_width(
                            &cell.text,
                            inner_w as f64,
                            &cell.font,
                            text_layout,
                        )]
                    };
                    for (li, line) in lines.into_iter().enumerate() {
                        if line.is_empty() {
                            continue;
                        }
                        let source = Some(
                            ObjectRef::new(&self.section_name, ObjectKind::CrossTab)
                                .named(&self.obj_name)
                                .with_instance(*next_instance),
                        );
                        *next_instance += 1;
                        let line_top = row_y[ri] + pad + li as i32 * lh;
                        let line_box_h = if max_lines > 1 {
                            lh.min((row_y[ri] + rh - pad - line_top).max(1))
                        } else {
                            inner_h
                        };
                        ops.push(DrawOp::Text(TextRun {
                            bounds: Rect {
                                left: Twips(col_x[ci] + pad),
                                top: Twips(line_top),
                                width: Twips(inner_w),
                                height: Twips(line_box_h),
                            },
                            text: line,
                            font: cell.font.clone(),
                            color: TEXT,
                            align: cell.align,
                            rotation: 0.0,
                            metrics: None,
                            character_spacing: Twips(0),
                            source,
                        }));
                    }
                } else {
                    let lines: Vec<&str> = cell.text.split('\n').collect();
                    let line_h = (inner_h / lines.len() as i32).max(1);
                    for (li, line) in lines.iter().enumerate() {
                        if line.is_empty() {
                            continue;
                        }
                        let source = Some(
                            ObjectRef::new(&self.section_name, ObjectKind::CrossTab)
                                .named(&self.obj_name)
                                .with_instance(*next_instance),
                        );
                        *next_instance += 1;
                        ops.push(DrawOp::Text(TextRun {
                            bounds: Rect {
                                left: Twips(col_x[ci] + pad),
                                top: Twips(row_y[ri] + pad + li as i32 * line_h),
                                width: Twips(inner_w),
                                height: Twips(line_h),
                            },
                            text: (*line).to_string(),
                            font: cell.font.clone(),
                            color: TEXT,
                            align: cell.align,
                            rotation: 0.0,
                            metrics: None,
                            character_spacing: Twips(0),
                            source,
                        }));
                    }
                }
            }
        }

        ops
    }
}

/// One flattened row or column entry on a multi-level cross-tab axis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AxisSlot {
    /// Formatted label at each axis level (`len == axis_levels`, outer-to-inner).
    pub labels: Vec<String>,
    /// `true` when this slot is an intermediate subtotal rather than a leaf bucket.
    pub is_subtotal: bool,
    /// Zero-based outer axis level being subtotaled (`Some(d)` where `d < levels - 1`), or `None`
    /// for a leaf slot.
    pub subtotal_level: Option<usize>,
}

/// Compute per-slot display labels across `levels` header tracks, suppressing repeated outer-level
/// labels within contiguous parent groups so each outer group prints once at its first entry (and
/// intermediate subtotals display `"Total"` in their `subtotal_level + 1` track).
fn axis_display_labels(
    slots: &[AxisSlot],
    fallback_headers: &[String],
    levels: usize,
) -> Vec<Vec<String>> {
    let levels = levels.max(1);
    if slots.len() != fallback_headers.len() || slots.is_empty() {
        return fallback_headers
            .iter()
            .map(|h| {
                let mut row = vec![String::new(); levels];
                row[levels - 1] = h.clone();
                row
            })
            .collect();
    }
    let mut out = Vec::with_capacity(slots.len());
    for (idx, slot) in slots.iter().enumerate() {
        let mut labels = vec![String::new(); levels];
        for (l, dst) in labels.iter_mut().enumerate() {
            let cur = slot.labels.get(l).map(String::as_str).unwrap_or("");
            if cur.is_empty() {
                continue;
            }
            let suppress_repeat = if idx > 0 {
                let prev = &slots[idx - 1];
                // Suppress repeated outer labels on levels above the leaf (or at/above the
                // subtotaled level on a subtotal slot) whenever the full outer prefix `0..=l`
                // matches the immediately preceding slot.
                let is_outer = match slot.subtotal_level {
                    Some(sub_l) => l <= sub_l,
                    None => l + 1 < levels,
                };
                is_outer
                    && prev.labels.len() > l
                    && slot.labels.len() > l
                    && prev.labels[..=l] == slot.labels[..=l]
            } else {
                false
            };
            if !suppress_repeat {
                *dst = cur.to_string();
            }
        }
        out.push(labels);
    }
    out
}

/// The computed pivot to draw: the corner label, the column headers (across the top), the row
/// headers (down the left), and `cells[r][c]` = the formatted measure for (row r, column c). The
/// grand totals are the measure re-aggregated across a whole axis: [`row_totals`](Self::row_totals)
/// one per row (drawn as the grand-total column), [`col_totals`](Self::col_totals) one per column
/// (drawn as the grand-total row), and [`grand_total`](Self::grand_total) over everything.
///
/// For multi-level cross-tabs (`row_levels > 1` or `col_levels > 1`), [`row_slots`](Self::row_slots)
/// and [`col_slots`](Self::col_slots) carry the per-level header labels and intermediate-subtotal
/// flags alongside the flat summary labels in [`row_headers`](Self::row_headers) /
/// [`col_headers`](Self::col_headers).
#[derive(Default)]
pub(crate) struct Grid {
    pub corner: String,
    pub col_headers: Vec<String>,
    pub row_headers: Vec<String>,
    pub cells: Vec<Vec<String>>,
    /// Per-row totals (the measure across every column), one per row header — the grand-total column.
    pub row_totals: Vec<String>,
    /// Per-column totals (the measure across every row), one per column header — the grand-total row.
    pub col_totals: Vec<String>,
    /// The grand grand-total, over every row and column.
    pub grand_total: String,
    /// Number of nested row dimensions (`0` or `1` means single-level).
    pub row_levels: usize,
    /// Number of nested column dimensions (`0` or `1` means single-level).
    pub col_levels: usize,
    /// Per-row multi-level axis slots (empty when constructed via legacy 1-level literals).
    pub row_slots: Vec<AxisSlot>,
    /// Per-column multi-level axis slots (empty when constructed via legacy 1-level literals).
    pub col_slots: Vec<AxisSlot>,
}

impl Grid {
    pub(crate) fn effective_row_levels(&self) -> usize {
        self.row_levels.max(1)
    }

    pub(crate) fn effective_col_levels(&self) -> usize {
        self.col_levels.max(1)
    }

    pub(crate) fn is_row_subtotal(&self, r: usize) -> bool {
        self.row_slots.get(r).is_some_and(|s| s.is_subtotal)
    }

    pub(crate) fn is_col_subtotal(&self, c: usize) -> bool {
        self.col_slots.get(c).is_some_and(|s| s.is_subtotal)
    }
}

/// One logical grid cell: its text, alignment, weight, and background fill.
struct Cell {
    text: String,
    align: TextAlign,
    bold: bool,
    fill: Option<Color>,
}

/// Draw the cross-tab `grid` inside `rect` (twips) as cell rects, grid lines, and text. The header
/// row/column are shaded; data cells are right-aligned (measures are numeric). The decoded grid
/// [`options`](CrossTabGridOptions) drive the display: grid lines are emitted only when
/// [`show_grid`](CrossTabGridOptions::show_grid) is set.
///
/// The grand totals sit first — the grand-total column right after the row labels, the grand-total
/// row right below the column labels — matching the engine's layout. Their colors are supplied on
/// the axis RAS names them by, which is the opposite axis to where they draw: `RowGrandTotalColor`
/// ([`row_grand_total_color`](CrossTabGridOptions::row_grand_total_color)) fills the grand-total
/// *column* (the per-row totals), `ColumnGrandTotalColor` the grand-total *row*. Each grand total is
/// dropped when its suppress flag is set — `EnableSuppressRowGrandTotals` drops the column,
/// `EnableSuppressColumnGrandTotals` the row (same axis convention as the colors).
pub(crate) fn grid_ops(
    rect: Rect,
    grid: &Grid,
    opts: &CrossTabGridOptions,
    section_name: &str,
    obj_name: &str,
    base_instance: u32,
) -> Vec<DrawOp> {
    if grid.col_headers.is_empty() || grid.row_headers.is_empty() {
        return Vec::new();
    }
    let row_levels = grid.effective_row_levels();
    let col_levels = grid.effective_col_levels();
    // Which grand-total bands are drawn, and the fixed indices they occupy (right after the labels).
    let has_gt_col = !grid.row_totals.is_empty() && !opts.suppress_row_grand_totals;
    let has_gt_row = !grid.col_totals.is_empty() && !opts.suppress_column_grand_totals;
    let gt_col = row_levels;
    let gt_row = col_levels;
    let data_c0 = row_levels + has_gt_col as usize;
    let data_r0 = col_levels + has_gt_row as usize;
    let ncols = data_c0 + grid.col_headers.len();
    let nrows = data_r0 + grid.row_headers.len();

    // Build the logical grid: text/alignment/weight per cell, then the background fills.
    let blank = || Cell {
        text: String::new(),
        align: TextAlign::Left,
        bold: false,
        fill: None,
    };
    let mut m: Vec<Vec<Cell>> = (0..nrows)
        .map(|_| (0..ncols).map(|_| blank()).collect())
        .collect();
    let put =
        |m: &mut Vec<Vec<Cell>>, r: usize, c: usize, s: &str, align: TextAlign, bold: bool| {
            m[r][c].text = s.to_string();
            m[r][c].align = align;
            m[r][c].bold = bold;
        };

    // Header labels: corner, the grand-total column header, and the nested column headers.
    put(&mut m, 0, 0, &grid.corner, TextAlign::Left, true);
    if has_gt_col {
        put(&mut m, 0, gt_col, "Total", TextAlign::Center, true);
    }
    let col_display = axis_display_labels(&grid.col_slots, &grid.col_headers, col_levels);
    for (c, labels) in col_display.iter().enumerate() {
        for (l, label) in labels.iter().enumerate() {
            if !label.is_empty() {
                put(&mut m, l, data_c0 + c, label, TextAlign::Center, true);
            }
        }
    }
    // Grand-total row (per-column totals) and its label + the corner grand total.
    if has_gt_row {
        put(&mut m, gt_row, 0, "Total", TextAlign::Left, true);
        if has_gt_col {
            put(
                &mut m,
                gt_row,
                gt_col,
                &grid.grand_total,
                TextAlign::Right,
                false,
            );
        }
        for (c, v) in grid.col_totals.iter().enumerate() {
            put(&mut m, gt_row, data_c0 + c, v, TextAlign::Right, false);
        }
    }
    // Nested row labels, the grand-total column (per-row totals), and the data/subtotal cells.
    let row_display = axis_display_labels(&grid.row_slots, &grid.row_headers, row_levels);
    for (r, labels) in row_display.iter().enumerate() {
        let rr = data_r0 + r;
        let row_sub = grid.is_row_subtotal(r);
        for (l, label) in labels.iter().enumerate() {
            if !label.is_empty() {
                put(&mut m, rr, l, label, TextAlign::Left, true);
            }
        }
        if has_gt_col {
            let v = grid.row_totals.get(r).map(String::as_str).unwrap_or("");
            put(&mut m, rr, gt_col, v, TextAlign::Right, row_sub);
        }
        for c in 0..grid.col_headers.len() {
            let v = grid
                .cells
                .get(r)
                .and_then(|row| row.get(c))
                .map(String::as_str)
                .unwrap_or("");
            put(
                &mut m,
                rr,
                data_c0 + c,
                v,
                TextAlign::Right,
                row_sub || grid.is_col_subtotal(c),
            );
        }
    }

    // Fills: header shading, then the grand-total colors (which override the header grey on their
    // own band). The grand-total colors are cross-wired to the drawn axis — see the fn doc.
    for (r, row) in m.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let mut fill = (r < col_levels || c < row_levels).then_some(HEADER_FILL);
            if has_gt_col && c == gt_col {
                fill = opts.row_grand_total_color.or(fill);
            }
            if has_gt_row && r == gt_row {
                fill = opts.column_grand_total_color.or(fill);
            }
            cell.fill = fill;
        }
    }

    let src = || Some(ObjectRef::new(section_name, ObjectKind::CrossTab).named(obj_name));
    let (rl, rt, rw, rh) = (rect.left.0, rect.top.0, rect.width.0, rect.height.0);
    let col_w = (rw / ncols as i32).max(1);
    let row_h = (rh / nrows as i32).max(1);
    let cell_x = |c: usize| rl + c as i32 * col_w;
    let cell_y = |r: usize| rt + r as i32 * row_h;
    let mut ops: Vec<DrawOp> = Vec::new();

    // Background fills.
    for (r, row) in m.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if let Some(color) = cell.fill {
                ops.push(fill_rect(
                    Rect {
                        left: Twips(cell_x(c)),
                        top: Twips(cell_y(r)),
                        width: Twips(col_w),
                        height: Twips(row_h),
                    },
                    color,
                    src(),
                ));
            }
        }
    }

    // Grid lines (horizontal + vertical), enclosing the whole grid. Emitted only when the decoded
    // `EnableShowGrid` option is set; a grid-off cross-tab draws its shaded headers and cell text
    // with no interior or bounding rules.
    if opts.show_grid {
        let line = |ops: &mut Vec<DrawOp>, x1: i32, y1: i32, x2: i32, y2: i32| {
            ops.push(DrawOp::Line(LineOp {
                from: Point {
                    x: Twips(x1),
                    y: Twips(y1),
                },
                to: Point {
                    x: Twips(x2),
                    y: Twips(y2),
                },
                stroke: hairline_stroke(GRID),
                source: src(),
            }));
        };
        let right = cell_x(ncols);
        let bottom = cell_y(nrows);
        for r in 0..=nrows {
            line(&mut ops, rl, cell_y(r), right, cell_y(r));
        }
        for c in 0..=ncols {
            line(&mut ops, cell_x(c), rt, cell_x(c), bottom);
        }
    }

    // Text: each cell's content, aligned, clipped to its box (a small inset). A cell may stack
    // several measures (`\n`-joined), each drawn on its own line, splitting the cell height evenly.
    // Each drawn line gets its own per-placement instance id so a backend keeps it a separate
    // positioned element (like the engine) rather than merging a cell's stacked measures into one
    // multi-line paragraph.
    let mut inst = base_instance;
    for (r, row) in m.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.text.is_empty() {
                continue;
            }
            let lines: Vec<&str> = cell.text.split('\n').collect();
            let inner_h = row_h - 2 * CELL_PAD;
            let line_h = (inner_h / lines.len() as i32).max(1);
            for (li, line) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let source = Some(
                    ObjectRef::new(section_name, ObjectKind::CrossTab)
                        .named(obj_name)
                        .with_instance(inst),
                );
                inst += 1;
                ops.push(DrawOp::Text(TextRun {
                    bounds: Rect {
                        left: Twips(cell_x(c) + CELL_PAD),
                        top: Twips(cell_y(r) + CELL_PAD + li as i32 * line_h),
                        width: Twips(col_w - 2 * CELL_PAD),
                        height: Twips(line_h),
                    },
                    text: line.to_string(),
                    font: FontSpec {
                        family: "Arial".into(),
                        size_pt: CELL_FONT_PT,
                        bold: cell.bold,
                        ..Default::default()
                    },
                    color: TEXT,
                    align: cell.align,
                    rotation: 0.0,
                    metrics: None,
                    character_spacing: Twips(0),
                    source,
                }));
            }
        }
    }

    ops
}

impl crate::Formatter<'_> {
    /// Pre-compute template-sized [`CrossTabPlan`]s for every non-suppressed cross-tab object in
    /// `section`, parallel to `section.objects`. A cross-tab with no decomposed template objects
    /// (e.g. a synthetic test object) yields `None` and falls back to the fixed-rect renderer in
    /// [`Self::emit_crosstab`].
    pub(crate) fn prepare_band_crosstabs(
        &self,
        section: &Section,
        ctx: Option<&rpt_data::DataContext>,
    ) -> Vec<Option<CrossTabPlan>> {
        section
            .objects
            .iter()
            .map(|obj| {
                let ReportObjectKind::CrossTab(ct) = &obj.kind else {
                    return None;
                };
                let suppressed = crate::resolve::cond_bool(
                    &obj.format.condition_formulas,
                    crate::resolve::cond::OBJECT_VISIBILITY,
                    ctx,
                )
                .unwrap_or(obj.format.suppress.value);
                if suppressed {
                    return None;
                }
                let tpl = CrossTabTemplate::from_section(section, obj, ct, &self.locale)?;
                let row_dims: Vec<&rpt_model::CrossTabDimension> =
                    ct.rows.iter().filter(|d| !d.field_ref.is_empty()).collect();
                let col_dims: Vec<&rpt_model::CrossTabDimension> = ct
                    .columns
                    .iter()
                    .filter(|d| !d.field_ref.is_empty())
                    .collect();
                if row_dims.is_empty() || col_dims.is_empty() {
                    return None;
                }
                let measures = rpt_model::crosstab_measures(self.report);
                if measures.is_empty() {
                    return None;
                }
                let grid = crate::aggregate::crosstab_pivot_multilevel(
                    self.dataset,
                    self.formulas,
                    &self.locale,
                    &row_dims,
                    &col_dims,
                    &measures,
                    &tpl.measure_specs,
                    Some((&self.diagnostics, &obj.name)),
                );
                CrossTabPlan::build(&grid, &tpl, &ct.options, &section.name, &obj.name)
            })
            .collect()
    }

    /// Extend a band's height to fit any template-sized cross-tab whose rows exceed the section's
    /// design height (mirroring [`Self::grow_for_subreports`]).
    pub(crate) fn grow_for_crosstabs(
        &self,
        section: &Section,
        crosstabs: &[Option<CrossTabPlan>],
        height: i32,
    ) -> i32 {
        section
            .objects
            .iter()
            .zip(crosstabs)
            .filter_map(|(obj, ct)| ct.as_ref().map(|p| obj.bounds.top.0 + p.total_height()))
            .fold(height, i32::max)
    }

    /// Emit all horizontal column strips for one vertical `row_indices` slice of `plan` anchored at
    /// `(left, top)`: strip 0 goes onto `self.cur` (the current vertical page) and each overflow
    /// strip `s >= 1` appends to `self.overflow_pages[s - 1]` at the same `y`, to be flushed right
    /// after the vertical page finishes.
    pub(crate) fn emit_crosstab_strips(
        &mut self,
        plan: &CrossTabPlan,
        row_indices: &[usize],
        left: i32,
        top: i32,
    ) {
        let margins = &self.report.print_options.margins;
        let content_w = self.page_size.width.0 - margins.left.0 - margins.right.0;
        let avail_w = (content_w - left).max(1);
        let strips = plan.col_strips(avail_w);
        for (si, cols) in strips.iter().enumerate() {
            let ops = plan.emit_slice(
                row_indices,
                cols,
                left,
                top,
                self.text_layout,
                &mut self.next_instance_id,
            );
            if si == 0 {
                for op in ops {
                    self.push_op(op);
                }
            } else {
                let ov_idx = si - 1;
                if self.overflow_pages.len() <= ov_idx {
                    self.overflow_pages.resize_with(ov_idx + 1, Vec::new);
                }
                self.overflow_pages[ov_idx].extend(ops);
            }
        }
    }

    /// Flow a template-sized cross-tab vertically across pages when its rows exceed the remaining
    /// body space, emitting each vertical chunk's horizontal overflow strips onto that page's
    /// continuation buffer. Advances `self.cursor_y` past the final chunk.
    pub(crate) fn place_crosstab_flowing(
        &mut self,
        plan: &CrossTabPlan,
        left: i32,
        first_top: i32,
    ) {
        let first_avail_h = (self.body_bottom - first_top).max(1);
        let page_avail_h = self.body_bottom.max(1);
        let chunks = plan.row_chunks(first_avail_h, page_avail_h);
        for (ci, rows) in chunks.iter().enumerate() {
            let top = if ci == 0 {
                first_top
            } else {
                self.finish_page();
                self.begin_page();
                self.cursor_y
            };
            self.emit_crosstab_strips(plan, rows, left, top);
            self.cursor_y = top + plan.chunk_height(rows);
        }
    }

    /// Render a cross-tab object as a native grid: when a pre-computed template-sized
    /// [`CrossTabPlan`] is supplied, emit its authored-size cells (with horizontal overflow strips
    /// for columns exceeding the printable width); otherwise pivot the dataset into the object's
    /// fixed design box. Falls back to a placeholder + diagnostic when the pivot structure or data
    /// is missing.
    pub(crate) fn emit_crosstab(
        &mut self,
        ct: &rpt_model::CrossTabObject,
        rect: Rect,
        section_name: &str,
        obj: &rpt_model::ReportObject,
        plan: Option<&CrossTabPlan>,
    ) {
        if let Some(plan) = plan {
            let all_rows: Vec<usize> = (0..plan.row_count()).collect();
            self.emit_crosstab_strips(plan, &all_rows, rect.left.0, rect.top.0);
            return;
        }
        let row_dims: Vec<&rpt_model::CrossTabDimension> =
            ct.rows.iter().filter(|d| !d.field_ref.is_empty()).collect();
        let col_dims: Vec<&rpt_model::CrossTabDimension> = ct
            .columns
            .iter()
            .filter(|d| !d.field_ref.is_empty())
            .collect();
        if row_dims.is_empty() || col_dims.is_empty() {
            crate::push_diag(
                &self.diagnostics,
                rpt_pages::Diagnostic::warn(
                    rpt_pages::DiagnosticKind::UnsupportedObject,
                    "cross-tab is missing a row/column dimension or measure; rendered as a placeholder",
                )
                .with_source(&obj.name),
            );
            self.placeholder_box(rect, section_name, obj, ObjectKind::CrossTab);
            return;
        }
        // The measures are the report's summary definitions, attributed to the cross-tab: the file
        // records no link from a summary back to the grid that aggregates it.
        let measures = rpt_model::crosstab_measures(self.report);
        if measures.is_empty() {
            crate::push_diag(
                &self.diagnostics,
                rpt_pages::Diagnostic::warn(
                    rpt_pages::DiagnosticKind::UnsupportedObject,
                    "cross-tab is missing a row/column dimension or measure; rendered as a placeholder",
                )
                .with_source(&obj.name),
            );
            self.placeholder_box(rect, section_name, obj, ObjectKind::CrossTab);
            return;
        }
        // Every measure is drawn stacked in each data cell (the engine renders all of them).
        let grid = crate::aggregate::crosstab_pivot_multilevel(
            self.dataset,
            self.formulas,
            &self.locale,
            &row_dims,
            &col_dims,
            &measures,
            &[],
            Some((&self.diagnostics, &obj.name)),
        );
        if grid.col_headers.is_empty() || grid.row_headers.is_empty() {
            crate::push_diag(
                &self.diagnostics,
                rpt_pages::Diagnostic::warn(
                    rpt_pages::DiagnosticKind::UnsupportedObject,
                    "cross-tab has no data to pivot; rendered as a placeholder",
                )
                .with_source(&obj.name),
            );
            self.placeholder_box(rect, section_name, obj, ObjectKind::CrossTab);
            return;
        }
        // Reserve a block of per-placement instance ids for the grid's text lines so each is a
        // separate positioned element downstream (unique across the report, no cross-object merge).
        let base_instance = self.next_instance_id;
        let ops = grid_ops(
            rect,
            &grid,
            &ct.options,
            section_name,
            &obj.name,
            base_instance,
        );
        self.next_instance_id += ops.iter().filter(|o| matches!(o, DrawOp::Text(_))).count() as u32;
        for op in ops {
            self.push_op(op);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grid options with the grid lines enabled (the visible default the render tests exercise).
    fn opts_show_grid() -> CrossTabGridOptions {
        CrossTabGridOptions {
            show_grid: true,
            ..Default::default()
        }
    }

    fn sample_grid() -> Grid {
        Grid {
            corner: "Region".into(),
            col_headers: vec!["Q1".into(), "Q2".into()],
            row_headers: vec!["East".into(), "West".into()],
            cells: vec![
                vec!["10".into(), "20".into()],
                vec!["30".into(), "40".into()],
            ],
            // Unique markers so a total is never confused with a body cell in the text assertions.
            row_totals: vec!["RTa".into(), "RTb".into()],
            col_totals: vec!["CTa".into(), "CTb".into()],
            grand_total: "GG".into(),
            ..Grid::default()
        }
    }

    fn rect() -> Rect {
        Rect {
            left: Twips(0),
            top: Twips(0),
            width: Twips(8000),
            height: Twips(8000),
        }
    }

    const RED: Color = Color {
        a: 255,
        r: 255,
        g: 0,
        b: 0,
    };
    const BLUE: Color = Color {
        a: 255,
        r: 0,
        g: 0,
        b: 255,
    };

    /// The text strings drawn, in op order.
    fn texts(ops: &[DrawOp]) -> Vec<String> {
        ops.iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The solid-fill rects drawn, as `(color, left, top)`.
    fn fills(ops: &[DrawOp]) -> Vec<(Color, i32, i32)> {
        ops.iter()
            .filter_map(|o| match o {
                DrawOp::Rect(r) => match r.fill {
                    Some(rpt_pages::Fill::Solid(c)) => Some((c, r.bounds.left.0, r.bounds.top.0)),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_grid_yields_no_ops() {
        let g = Grid {
            corner: "x".into(),
            ..Grid::default()
        };
        assert!(grid_ops(rect(), &g, &opts_show_grid(), "S", "CT", 0).is_empty());
    }

    #[test]
    fn draws_headers_cells_and_grand_totals() {
        let ops = grid_ops(rect(), &sample_grid(), &opts_show_grid(), "RH", "CT1", 0);
        let t = texts(&ops);
        // 4×4 grid: corner + "Total" col header + 2 col headers; the grand-total row (label + grand
        // + 2 col totals); two data rows (label + row total + 2 cells) = 16 text cells.
        assert_eq!(t.len(), 16);
        // The grand totals are present.
        assert!(t.contains(&"GG".to_string()), "grand grand-total drawn");
        assert!(t.contains(&"CTa".to_string()), "a column total drawn");
        assert!(t.contains(&"RTa".to_string()), "a row total drawn");
        assert_eq!(
            t.iter().filter(|s| *s == "Total").count(),
            2,
            "two Total labels"
        );
        // A 4×4 grid → 5 horizontal + 5 vertical lines.
        let lines = ops.iter().filter(|o| matches!(o, DrawOp::Line(_))).count();
        assert_eq!(lines, 10);
    }

    #[test]
    fn row_grand_total_color_fills_the_grand_total_column() {
        // RAS `RowGrandTotalColor` is cross-wired: it colors the grand-total COLUMN (per-row
        // totals), which sits at grid column index 1 (right after the row labels).
        let opts = CrossTabGridOptions {
            show_grid: true,
            row_grand_total_color: Some(RED),
            ..Default::default()
        };
        let ops = grid_ops(rect(), &sample_grid(), &opts, "RH", "CT1", 0);
        let col_w = 8000 / 4; // ncols == 4
        let red: Vec<_> = fills(&ops)
            .into_iter()
            .filter(|(c, ..)| *c == RED)
            .collect();
        // Every cell of the grand-total column is red — all four rows, none elsewhere.
        assert_eq!(red.len(), 4, "grand-total column fully colored");
        assert!(
            red.iter().all(|(_, left, _)| *left == col_w),
            "red fills land only on the grand-total column (index 1)"
        );
    }

    #[test]
    fn column_grand_total_color_fills_the_grand_total_row() {
        // RAS `ColumnGrandTotalColor` colors the grand-total ROW (per-column totals) at row index 1.
        let opts = CrossTabGridOptions {
            show_grid: true,
            column_grand_total_color: Some(BLUE),
            ..Default::default()
        };
        let ops = grid_ops(rect(), &sample_grid(), &opts, "RH", "CT1", 0);
        let row_h = 8000 / 4; // nrows == 4
        let blue: Vec<_> = fills(&ops)
            .into_iter()
            .filter(|(c, ..)| *c == BLUE)
            .collect();
        assert_eq!(blue.len(), 4, "grand-total row fully colored");
        assert!(
            blue.iter().all(|(_, _, top)| *top == row_h),
            "blue fills land only on the grand-total row (index 1)"
        );
    }

    #[test]
    fn suppress_row_grand_totals_drops_the_column() {
        // `EnableSuppressRowGrandTotals` drops the grand-total COLUMN (the per-row totals).
        let opts = CrossTabGridOptions {
            show_grid: true,
            suppress_row_grand_totals: true,
            ..Default::default()
        };
        let ops = grid_ops(rect(), &sample_grid(), &opts, "RH", "CT1", 0);
        let t = texts(&ops);
        // The per-row totals and the corner grand total are gone; the per-column totals remain.
        assert!(!t.contains(&"RTa".to_string()) && !t.contains(&"RTb".to_string()));
        assert!(!t.contains(&"GG".to_string()), "corner grand total dropped");
        assert!(t.contains(&"CTa".to_string()), "column totals kept");
    }

    #[test]
    fn suppress_column_grand_totals_drops_the_row() {
        // `EnableSuppressColumnGrandTotals` drops the grand-total ROW (the per-column totals).
        let opts = CrossTabGridOptions {
            show_grid: true,
            suppress_column_grand_totals: true,
            ..Default::default()
        };
        let ops = grid_ops(rect(), &sample_grid(), &opts, "RH", "CT1", 0);
        let t = texts(&ops);
        assert!(!t.contains(&"CTa".to_string()) && !t.contains(&"CTb".to_string()));
        assert!(!t.contains(&"GG".to_string()), "corner grand total dropped");
        assert!(t.contains(&"RTa".to_string()), "row totals kept");
    }

    #[test]
    fn show_grid_off_suppresses_grid_lines() {
        let opts = CrossTabGridOptions::default();
        let ops = grid_ops(rect(), &sample_grid(), &opts, "RH", "CT1", 0);
        assert_eq!(
            ops.iter().filter(|o| matches!(o, DrawOp::Line(_))).count(),
            0,
            "grid lines suppressed"
        );
        // The headers, cells, and grand totals are still drawn (grid-off hides only the rules).
        assert_eq!(texts(&ops).len(), 16, "cells still drawn");
    }

    #[test]
    fn show_grid_toggle_only_affects_lines() {
        let on = grid_ops(rect(), &sample_grid(), &opts_show_grid(), "RH", "CT1", 0);
        let off = grid_ops(
            rect(),
            &sample_grid(),
            &CrossTabGridOptions::default(),
            "RH",
            "CT1",
            0,
        );
        let non_line =
            |ops: &[DrawOp]| ops.iter().filter(|o| !matches!(o, DrawOp::Line(_))).count();
        // Toggling the grid changes only the line ops; every other op (shading + text) is identical.
        assert_eq!(non_line(&on), non_line(&off));
    }
}
