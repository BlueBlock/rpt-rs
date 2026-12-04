//! Pure data-aggregation helpers for charts and cross-tabs, computed over the [`Dataset`] rather than
//! hosted on the formatter: the per-group / per-category series a chart plots, and the pivot grid a
//! cross-tab draws. Each takes the dataset (plus the render locale / formula registry) explicitly, so
//! the formatter calls them instead of owning the aggregation.

use crate::crosstab;
use rpt_data::{compare_values, value_key, Dataset, FormulaRegistry, GroupInstance, Row};
use rpt_format_value::Locale;
use rpt_formula::eval::Value;
use rpt_formula::token::{last_segment, strip_braces};
use rpt_model::SummaryOperation;

use crate::resolve::{eval_field_ref, eval_field_ref_reported};
use rpt_model::{self as m};

/// One chart series: its name and one aggregated value per category.
type ChartSeries = (String, Vec<f64>);
/// A chart's category-axis labels paired with its series — `(categories, series)`.
type CategorySeries = (Vec<String>, Vec<ChartSeries>);

/// Compute the cross-tab pivot for a single row × column dimension using default numeric
/// formatting (2 decimals for amounts, whole numbers for counts). See [`crosstab_pivot_multilevel`]
/// for multi-level nested axes and per-measure format overrides.
#[cfg(test)]
pub(crate) fn crosstab_pivot(
    dataset: &Dataset,
    formulas: &FormulaRegistry,
    locale: &Locale,
    row_dim: &m::CrossTabDimension,
    col_dim: &m::CrossTabDimension,
    measures: &[m::CrossTabMeasure],
    diag: Option<(&crate::DiagSink, &str)>,
) -> crosstab::Grid {
    crosstab_pivot_multilevel(
        dataset,
        formulas,
        locale,
        &[row_dim],
        &[col_dim],
        measures,
        &[],
        diag,
    )
}

/// One node in a hierarchical cross-tab axis tree (used to sort siblings ascending at every level
/// and emit depth-first leaf + intermediate-subtotal [`crosstab::AxisSlot`]s).
struct AxisNode {
    key: String,
    value: Value,
    children: Vec<AxisNode>,
}

impl AxisNode {
    fn insert(&mut self, keys: &[String], values: &[Value]) {
        let Some((head_k, rest_k)) = keys.split_first() else {
            return;
        };
        let (head_v, rest_v) = values
            .split_first()
            .expect("axis keys and values have equal length");
        let child = match self.children.iter_mut().find(|c| &c.key == head_k) {
            Some(existing) => existing,
            None => {
                self.children.push(AxisNode {
                    key: head_k.clone(),
                    value: head_v.clone(),
                    children: Vec::new(),
                });
                self.children.last_mut().expect("child just pushed")
            }
        };
        child.insert(rest_k, rest_v);
    }

    fn sort_recursive(&mut self) {
        self.children
            .sort_by(|a, b| compare_values(&a.value, &b.value));
        for child in &mut self.children {
            child.sort_recursive();
        }
    }

    /// Depth-first flatten into `(key_prefix, AxisSlot)` entries: each leaf emits a full-depth
    /// path, and each non-leaf level `d < L - 1` appends a subtotal slot after its children unless
    /// `dims[d].suppress_subtotal` is set.
    fn flatten(
        &self,
        dims: &[&m::CrossTabDimension],
        periods: &[LabelPeriod],
        locale: &Locale,
        key_path: &mut Vec<String>,
        label_path: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, crosstab::AxisSlot)>,
    ) {
        let levels = dims.len();
        let depth = key_path.len();
        for child in &self.children {
            let label = if dims[depth].suppress_label {
                String::new()
            } else {
                format_period_label(&child.value, locale, periods[depth])
            };
            key_path.push(child.key.clone());
            label_path.push(label);
            if depth + 1 == levels {
                out.push((
                    key_path.clone(),
                    crosstab::AxisSlot {
                        labels: label_path.clone(),
                        is_subtotal: false,
                        subtotal_level: None,
                    },
                ));
            } else {
                child.flatten(dims, periods, locale, key_path, label_path, out);
                if !dims[depth].suppress_subtotal {
                    let mut sub_labels = vec![String::new(); levels];
                    sub_labels[..=depth].clone_from_slice(&label_path[..=depth]);
                    sub_labels[depth + 1] = "Total".to_string();
                    out.push((
                        key_path.clone(),
                        crosstab::AxisSlot {
                            labels: sub_labels,
                            is_subtotal: true,
                            subtotal_level: Some(depth),
                        },
                    ));
                }
            }
            key_path.pop();
            label_path.pop();
        }
    }
}

/// Compute an `N`-row × `M`-column nested cross-tab pivot with intermediate subtotals and
/// `% of Sum` percentage measures.
///
/// For each detail row, every row and column dimension is evaluated (and temporally bucketed by
/// its [`period`](m::CrossTabDimension::period)) and folded into every `(row_prefix, col_prefix)`
/// accumulator (`0..=N` × `0..=M`) so every leaf cell, intermediate subtotal, and grand total
/// re-aggregates raw rows (exact for `Average`/`DistinctCount`, not just `Sum`). Sibling groups
/// at every axis level sort ascending by value. For single-level `1 × 1` cross-tabs, no
/// intermediate subtotals are emitted and the resulting [`crosstab::Grid`] is identical to the
/// single-dimension path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn crosstab_pivot_multilevel(
    dataset: &Dataset,
    formulas: &FormulaRegistry,
    locale: &Locale,
    row_dims: &[&m::CrossTabDimension],
    col_dims: &[&m::CrossTabDimension],
    measures: &[m::CrossTabMeasure],
    measure_specs: &[Option<rpt_format_value::FormatSpec>],
    diag: Option<(&crate::DiagSink, &str)>,
) -> crosstab::Grid {
    use std::collections::HashMap;

    let r_levels = row_dims.len();
    let c_levels = col_dims.len();
    if r_levels == 0 || c_levels == 0 {
        return crosstab::Grid::default();
    }

    let nm = measures.len().max(1);
    let new_accs = || vec![rpt_data::SummaryAccumulator::new(); nm];

    let mut row_tree = AxisNode {
        key: String::new(),
        value: Value::Null,
        children: Vec::new(),
    };
    let mut col_tree = AxisNode {
        key: String::new(),
        value: Value::Null,
        children: Vec::new(),
    };
    // Accumulators indexed by `(row_key_prefix, col_key_prefix)`.
    // Prefix length 0 is the grand total on that axis; `1..L` are intermediate subtotals; `L` is a
    // leaf bucket.
    let mut agg: HashMap<(Vec<String>, Vec<String>), Vec<rpt_data::SummaryAccumulator>> =
        HashMap::new();

    let resolve = |reference: &str, ctx: &rpt_data::DataContext| match diag {
        Some((sink, label)) => eval_field_ref_reported(reference, ctx, sink, label),
        None => eval_field_ref(reference, ctx),
    };
    for row in dataset.iter_detail_rows() {
        let ctx = rpt_data::DataContext::new(row, formulas);
        let r_vals: Vec<Value> = row_dims
            .iter()
            .map(|d| rpt_data::date_bucket(resolve(&d.field_ref, &ctx), d.period))
            .collect();
        let c_vals: Vec<Value> = col_dims
            .iter()
            .map(|d| rpt_data::date_bucket(resolve(&d.field_ref, &ctx), d.period))
            .collect();
        let r_keys: Vec<String> = r_vals.iter().map(value_key).collect();
        let c_keys: Vec<String> = c_vals.iter().map(value_key).collect();
        let mvs: Vec<Value> = measures.iter().map(|m| resolve(&m.field, &ctx)).collect();

        row_tree.insert(&r_keys, &r_vals);
        col_tree.insert(&c_keys, &c_vals);

        for rl in 0..=r_levels {
            let rp = r_keys[..rl].to_vec();
            for cl in 0..=c_levels {
                let cp = c_keys[..cl].to_vec();
                let accs = agg.entry((rp.clone(), cp)).or_insert_with(new_accs);
                for (a, mv) in accs.iter_mut().zip(&mvs) {
                    a.fold(mv);
                }
            }
        }
    }

    row_tree.sort_recursive();
    col_tree.sort_recursive();

    let row_periods: Vec<LabelPeriod> = row_dims
        .iter()
        .map(|d| LabelPeriod::from_group(d.period))
        .collect();
    let col_periods: Vec<LabelPeriod> = col_dims
        .iter()
        .map(|d| LabelPeriod::from_group(d.period))
        .collect();

    let mut row_flat: Vec<(Vec<String>, crosstab::AxisSlot)> = Vec::new();
    row_tree.flatten(
        row_dims,
        &row_periods,
        locale,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut row_flat,
    );
    let mut col_flat: Vec<(Vec<String>, crosstab::AxisSlot)> = Vec::new();
    col_tree.flatten(
        col_dims,
        &col_periods,
        locale,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut col_flat,
    );

    let empty = new_accs();
    let grand_accs = agg.get(&(Vec::new(), Vec::new())).unwrap_or(&empty);
    let grand_nums: Vec<f64> = grand_accs
        .iter()
        .zip(measures)
        .map(|(a, meas)| {
            a.value(meas.operation)
                .and_then(|v| v.as_number())
                .unwrap_or(0.0)
        })
        .collect();

    let nf = locale.number_format();
    let fmt = move |accs: &[rpt_data::SummaryAccumulator]| -> String {
        accs.iter()
            .zip(measures)
            .enumerate()
            .map(|(idx, (a, meas))| {
                let raw = a
                    .value(meas.operation)
                    .and_then(|v| v.as_number())
                    .unwrap_or(0.0);
                if meas.is_percentage {
                    let denom = grand_nums.get(idx).copied().unwrap_or(0.0);
                    let pct = if denom.abs() > f64::EPSILON {
                        (raw / denom) * 100.0
                    } else {
                        0.0
                    };
                    if let Some(Some(spec)) = measure_specs.get(idx) {
                        let rendered =
                            crate::format::render_value(&Value::Number(pct), spec, locale);
                        return if rendered.ends_with('%') {
                            rendered
                        } else {
                            format!("{rendered}%")
                        };
                    }
                    return format!("{}%", rpt_format_value::format_number(pct, &nf));
                }
                if let Some(Some(spec)) = measure_specs.get(idx) {
                    return crate::format::render_value(&Value::Number(raw), spec, locale);
                }
                let mut f = nf.clone();
                if matches!(
                    meas.operation,
                    SummaryOperation::Count | SummaryOperation::DistinctCount
                ) {
                    f.decimals = 0;
                }
                rpt_format_value::format_number(raw, &f)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let cell_rows = row_flat
        .iter()
        .map(|(rp, _)| {
            col_flat
                .iter()
                .map(|(cp, _)| fmt(agg.get(&(rp.clone(), cp.clone())).unwrap_or(&empty)))
                .collect()
        })
        .collect();

    let row_totals = row_flat
        .iter()
        .map(|(rp, _)| fmt(agg.get(&(rp.clone(), Vec::new())).unwrap_or(&empty)))
        .collect();
    let col_totals = col_flat
        .iter()
        .map(|(cp, _)| fmt(agg.get(&(Vec::new(), cp.clone())).unwrap_or(&empty)))
        .collect();
    let grand_total = fmt(grand_accs);

    let slot_summary_label = |slot: &crosstab::AxisSlot| -> String {
        if let Some(level) = slot.subtotal_level {
            let prefix = slot.labels[..=level]
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" / ");
            if prefix.is_empty() {
                "Total".to_string()
            } else {
                format!("{prefix} Total")
            }
        } else {
            slot.labels.last().cloned().unwrap_or_default()
        }
    };

    let row_headers = row_flat
        .iter()
        .map(|(_, s)| slot_summary_label(s))
        .collect();
    let col_headers = col_flat
        .iter()
        .map(|(_, s)| slot_summary_label(s))
        .collect();
    let row_slots = row_flat.into_iter().map(|(_, s)| s).collect();
    let col_slots = col_flat.into_iter().map(|(_, s)| s).collect();

    crosstab::Grid {
        corner: String::new(),
        col_headers,
        row_headers,
        cells: cell_rows,
        row_totals,
        col_totals,
        grand_total,
        row_levels: r_levels,
        col_levels: c_levels,
        row_slots,
        col_slots,
    }
}

/// Build the `(category label, value)` series for a group chart. Fast path: one entry per dataset
/// group, the value taken from the group's summary of the charted field (else its first summary).
/// When the report carries no matching group section, fall back to building the chart's own
/// grouping from the detail rows (see [`chart_series_ungrouped`]).
pub(crate) fn chart_series(
    dataset: &Dataset,
    locale: &Locale,
    chart: &m::ChartObject,
) -> Vec<(String, f64)> {
    let field = chart.data_refs.first().map(|r| inner_field(r));
    // The chart's aggregation operation is not surfaced as a declared summary field; it is named
    // in the data-axis title ("Sum of id" / "Count of …") or the data-value label.
    let op = chart_summary_op(&chart.definition.data_axis_title)
        .or_else(|| chart_summary_op(&chart.definition.data_label));
    // Fast path: the chart's category mirrors a report group section, so read one entry per group
    // instance. Kept byte-identical for already-grouped reports.
    let series: Vec<(String, f64)> = dataset
        .groups
        .iter()
        .filter_map(|g| {
            let label = group_category_label(g, locale);
            Some((label, chart_group_value(g, field.as_deref(), op)?))
        })
        .collect();
    if !series.is_empty() {
        return series;
    }
    // Fallback: the chart groups by its own "on change of" field, which need not match any report
    // group (e.g. a chart in the Report Header of an ungrouped report). Build the chart's own
    // category buckets from the detail rows.
    let Some(category_ref) = chart.category_refs.first() else {
        return series;
    };
    let period = chart_label_period(chart);
    chart_series_ungrouped(dataset, locale, category_ref, field.as_deref(), op, period)
}

/// Build the categories and per-series values for a multi-series chart: the categories are the
/// dataset groups, and each data binding is one series carrying its value in every category (the
/// binding's own summary operation over each group's rows). Returns `(categories, series)` where
/// each series is `(name, value-per-category)`.
pub(crate) fn chart_series_multi(
    dataset: &Dataset,
    locale: &Locale,
    chart: &m::ChartObject,
) -> CategorySeries {
    // A chart bound to a SECOND category ("on change of") dimension with a single value field draws
    // one series per distinct secondary value (the series/z axis), each carrying the value per primary
    // category — not one series per value field. Takes precedence over the value-field path below.
    if let Some(res) = chart_series_second_group(dataset, locale, chart) {
        return res;
    }
    let chart_op = chart_summary_op(&chart.definition.data_axis_title)
        .or_else(|| chart_summary_op(&chart.definition.data_label));
    // Fast path: the report groups mirror the chart category. Kept byte-identical when populated.
    if !dataset.groups.is_empty() {
        let categories: Vec<String> = dataset
            .groups
            .iter()
            .map(|g| group_category_label(g, locale))
            .collect();
        let series: Vec<(String, Vec<f64>)> = chart
            .data_refs
            .iter()
            .map(|r| {
                let field = inner_field(r);
                let op = chart_summary_op(r).or(chart_op);
                let vals = dataset
                    .groups
                    .iter()
                    .map(|g| chart_group_value(g, Some(&field), op).unwrap_or(0.0))
                    .collect();
                (field, vals)
            })
            .collect();
        return (categories, series);
    }
    // Fallback: build the chart's own category buckets from the detail rows, one value per data
    // binding (matching the single-series [`chart_series_ungrouped`] path).
    let Some(category_ref) = chart.category_refs.first() else {
        return (Vec::new(), Vec::new());
    };
    let buckets = chart_category_buckets(dataset, locale, category_ref, chart_label_period(chart));
    let categories: Vec<String> = buckets.iter().map(|(label, _)| label.clone()).collect();
    let series: Vec<(String, Vec<f64>)> = chart
        .data_refs
        .iter()
        .map(|r| {
            let field = inner_field(r);
            let op = chart_summary_op(r)
                .or(chart_op)
                .unwrap_or(SummaryOperation::Sum);
            let vals = buckets
                .iter()
                .map(|(_, rows)| {
                    let mut acc = rpt_data::SummaryAccumulator::new();
                    for row in rows {
                        if let Some(v) = row.get(&field) {
                            acc.fold(v);
                        }
                    }
                    acc.value(op)
                        .and_then(|v| v.as_number())
                        .map(finite)
                        .unwrap_or(0.0)
                })
                .collect();
            (field, vals)
        })
        .collect();
    (categories, series)
}

/// Build the categories and per-series values for a chart carrying a **second** category dimension
/// (a primary "on change of" on the category axis and a secondary one on the series/z axis) and a
/// single value field. Returns `None` when the chart has fewer than two category dimensions or more
/// than one value binding — those keep the single-dimension / multiple-value-field paths.
///
/// The primary dimension (`category_refs[0]`) forms the categories (temporal-bucketed like the
/// single-dimension path), the secondary (`category_refs[1]`) forms one series per distinct value,
/// and each cell aggregates the value field over the detail rows matching that (primary, secondary)
/// pair with the chart's summary operation.
fn chart_series_second_group(
    dataset: &Dataset,
    locale: &Locale,
    chart: &m::ChartObject,
) -> Option<CategorySeries> {
    use std::collections::HashMap;
    if chart.category_refs.len() < 2 || chart.data_refs.len() != 1 {
        return None;
    }
    let primary = inner_field(&chart.category_refs[0]);
    let secondary = inner_field(&chart.category_refs[1]);
    let value_field = inner_field(&chart.data_refs[0]);
    let op = chart_summary_op(&chart.data_refs[0])
        .or_else(|| chart_summary_op(&chart.definition.data_axis_title))
        .or_else(|| chart_summary_op(&chart.definition.data_label))
        .unwrap_or(SummaryOperation::Sum);
    let period = chart_label_period(chart);

    // Ordered-distinct primary categories (temporal-bucketed, sorted like `chart_category_buckets`)
    // and ordered-distinct secondary series (first-seen), with a per-(primary, secondary) aggregator.
    let mut prim_order: Vec<String> = Vec::new();
    let mut prim_vals: HashMap<String, Value> = HashMap::new();
    let mut prim_temporal = false;
    let mut sec_order: Vec<String> = Vec::new();
    let mut sec_vals: HashMap<String, Value> = HashMap::new();
    let mut cells: HashMap<(String, String), rpt_data::SummaryAccumulator> = HashMap::new();

    for row in dataset.iter_detail_rows() {
        let (Some(praw), Some(sraw)) = (row.get(&primary), row.get(&secondary)) else {
            continue;
        };
        let pb = rpt_data::date_bucket(praw.clone(), period.group_condition());
        prim_temporal |= matches!(pb, Value::Date(_) | Value::DateTime(..) | Value::Time(_));
        let pk = value_key(&pb);
        if !prim_vals.contains_key(&pk) {
            prim_order.push(pk.clone());
            prim_vals.insert(pk.clone(), pb);
        }
        let sk = value_key(sraw);
        if !sec_vals.contains_key(&sk) {
            sec_order.push(sk.clone());
            sec_vals.insert(sk.clone(), sraw.clone());
        }
        if let Some(v) = row.get(&value_field) {
            cells.entry((pk, sk)).or_default().fold(v);
        }
    }
    if prim_order.is_empty() || sec_order.is_empty() {
        return None;
    }
    if prim_temporal {
        prim_order.sort_by(|a, b| compare_values(&prim_vals[a], &prim_vals[b]));
    }
    let categories: Vec<String> = prim_order
        .iter()
        .map(|k| format_period_label(&prim_vals[k], locale, period))
        .collect();
    let series: Vec<(String, Vec<f64>)> = sec_order
        .iter()
        .map(|sk| {
            // The secondary dimension is not period-bucketed (only the primary axis is), so its
            // series name is the raw value through the locale default.
            let name = crate::format::render_value_default(&sec_vals[sk], locale);
            let vals = prim_order
                .iter()
                .map(|pk| {
                    cells
                        .get(&(pk.clone(), sk.clone()))
                        .and_then(|a| a.value(op))
                        .and_then(|v| v.as_number())
                        .map(finite)
                        .unwrap_or(0.0)
                })
                .collect();
            (name, vals)
        })
        .collect();
    Some((categories, series))
}

/// Build one [`crosstab`]-free [`crate::chart::StockPoint`] per category: high = the category's
/// maximum of the first value binding, low = the minimum of the second (or first). The OHLC subtype
/// (`graph_subtype == 101`, or four value bindings) additionally carries open/close ticks — from the
/// third/fourth bindings when present, else the low/high ends. Uses the report groups when they
/// mirror the chart category, else the chart's own "on change of" buckets.
pub(crate) fn chart_stock_series(
    dataset: &Dataset,
    locale: &Locale,
    chart: &m::ChartObject,
) -> Vec<crate::chart::StockPoint> {
    let ohlc = chart.definition.graph_subtype == 101 || chart.data_refs.len() >= 4;
    let hi_f = chart.data_refs.first().map(|r| inner_field(r));
    let lo_f = chart
        .data_refs
        .get(1)
        .or_else(|| chart.data_refs.first())
        .map(|r| inner_field(r));
    let open_f = chart.data_refs.get(2).map(|r| inner_field(r));
    let close_f = chart.data_refs.get(3).map(|r| inner_field(r));
    let agg = |field: &Option<String>, rows: &[&Row], op: SummaryOperation| -> Option<f64> {
        let f = field.as_ref()?;
        let mut acc = rpt_data::SummaryAccumulator::new();
        for r in rows {
            if let Some(v) = r.get(f) {
                acc.fold(v);
            }
        }
        acc.value(op).and_then(|v| v.as_number()).map(finite)
    };
    let build = |label: String, rows: &[&Row]| -> Option<crate::chart::StockPoint> {
        let high = agg(&hi_f, rows, SummaryOperation::Maximum)?;
        let low = agg(&lo_f, rows, SummaryOperation::Minimum)?;
        let (open, close) = if ohlc {
            let open = agg(&open_f, rows, SummaryOperation::Minimum).or(Some(low));
            let close = agg(&close_f, rows, SummaryOperation::Maximum).or(Some(high));
            (open, close)
        } else {
            (None, None)
        };
        Some(crate::chart::StockPoint {
            label,
            high,
            low,
            open,
            close,
        })
    };
    // Fast path: the report groups mirror the chart category.
    if !dataset.groups.is_empty() {
        return dataset
            .groups
            .iter()
            .filter_map(|g| {
                let rows = group_rows(g);
                build(group_category_label(g, locale), &rows)
            })
            .collect();
    }
    // Fallback: bucket the detail rows on the chart's own "on change of" category.
    let Some(cref) = chart.category_refs.first() else {
        return Vec::new();
    };
    chart_category_buckets(dataset, locale, cref, chart_label_period(chart))
        .into_iter()
        .filter_map(|(label, rows)| build(label, &rows))
        .collect()
}

/// Build one [`crate::chart::GanttBar`] per detail record from the `start`/`end` date fields,
/// normalizing each span so `start <= end`. Records with neither a datable start nor end are
/// skipped. The row label is the chart's "on change of" category value when bound, else the 1-based
/// record number.
pub(crate) fn chart_gantt_series(
    dataset: &Dataset,
    locale: &Locale,
    chart: &m::ChartObject,
    start: &str,
    end: &str,
) -> Vec<crate::chart::GanttBar> {
    let cat_field = chart.category_refs.first().map(|r| inner_field(r));
    dataset
        .iter_detail_rows()
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let s = r.get(start).and_then(value_to_days);
            let e = r.get(end).and_then(value_to_days);
            // Draw a bar whenever at least one endpoint is datable; a missing endpoint collapses to
            // the other (a zero-width marker at the known instant).
            let (s, e) = match (s, e) {
                (Some(s), Some(e)) => (s.min(e), s.max(e)),
                (Some(s), None) => (s, s),
                (None, Some(e)) => (e, e),
                (None, None) => return None,
            };
            let label = match &cat_field {
                Some(f) => r
                    .get(f)
                    .map(|v| crate::format::render_value_default(v, locale))
                    .unwrap_or_else(|| (i + 1).to_string()),
                None => (i + 1).to_string(),
            };
            Some(crate::chart::GanttBar {
                label,
                start: s,
                end: e,
            })
        })
        .collect()
}

/// Extract the bare field reference from a chart data binding: `"Sum of {Table.field}"` /
/// `"{Table.field}"` / `"Table.field"` → `"Table.field"`.
pub(crate) fn inner_field(data_ref: &str) -> String {
    let s = data_ref.trim();
    let s = s.split_once(" of ").map(|(_, r)| r).unwrap_or(s);
    strip_braces(s).to_string()
}

/// Whether a summary's field reference matches the wanted field (exact, or same trailing
/// `.`-segment — `"Orders.Amount"` matches `"Amount"`).
fn field_matches(field: &str, want: &str) -> bool {
    let f = strip_braces(field);
    f == want || last_segment(f).eq_ignore_ascii_case(last_segment(want))
}

/// The chart's value for one group: a declared group summary of the charted field if present (so the
/// chart agrees with the section formatter), else the chart's own operation computed over the group's
/// rows, else the group's first summary (legacy fallback).
fn chart_group_value(
    g: &GroupInstance,
    field: Option<&str>,
    op: Option<SummaryOperation>,
) -> Option<f64> {
    if let Some(f) = field {
        if let Some(s) = g.summaries.iter().find(|s| field_matches(&s.field, f)) {
            return s.value.as_number().map(finite);
        }
    }
    if let (Some(f), Some(op)) = (field, op) {
        let mut acc = rpt_data::SummaryAccumulator::new();
        collect_group_values(g, f, &mut acc);
        if let Some(v) = acc.value(op).and_then(|v| v.as_number()) {
            return Some(finite(v));
        }
    }
    g.summaries
        .first()
        .and_then(|s| s.value.as_number())
        .map(finite)
}

/// Sanitize a plotted value: a non-finite (NaN/±Inf) result — e.g. from a divide-by-zero formula or
/// an empty statistical summary — folds to `0.0` so no chart geometry is ever computed from NaN/Inf.
/// A finite value (including extreme magnitudes) passes through unchanged.
fn finite(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// Every detail row under `g`, recursing into subgroups — the flat row set a per-category chart
/// (e.g. the stock hi-lo range) aggregates its bound fields over.
fn group_rows(g: &GroupInstance) -> Vec<&Row> {
    let mut out: Vec<&Row> = g.details.iter().collect();
    for sub in &g.subgroups {
        out.extend(group_rows(sub));
    }
    out
}

/// Fold every detail row's `field` value under `g` (recursing into subgroups) into `acc`.
fn collect_group_values(g: &GroupInstance, field: &str, acc: &mut rpt_data::SummaryAccumulator) {
    for row in &g.details {
        if let Some(v) = row.get(field) {
            acc.fold(v);
        }
    }
    for sub in &g.subgroups {
        collect_group_values(sub, field, acc);
    }
}

/// Build the `(category label, value)` series for a chart whose own category is independent of the
/// report grouping: bucket the dataset's detail rows on the chart's "on change of" field and
/// aggregate the data field per bucket with the chart's summary operation (defaulting to `Sum`).
pub(crate) fn chart_series_ungrouped(
    dataset: &Dataset,
    locale: &Locale,
    category_ref: &str,
    field: Option<&str>,
    op: Option<SummaryOperation>,
    period: LabelPeriod,
) -> Vec<(String, f64)> {
    let op = op.unwrap_or(SummaryOperation::Sum);
    chart_category_buckets(dataset, locale, category_ref, period)
        .into_iter()
        .map(|(label, rows)| {
            let mut acc = rpt_data::SummaryAccumulator::new();
            for row in rows {
                match field {
                    // Fold the data field per row for the operation's aggregate.
                    Some(f) => {
                        if let Some(v) = row.get(f) {
                            acc.fold(v);
                        }
                    }
                    // No data binding: count the rows falling in the bucket.
                    None => acc.fold(&Value::Number(1.0)),
                }
            }
            let value = acc
                .value(op)
                .and_then(|v| v.as_number())
                .map(finite)
                .unwrap_or(0.0);
            (label, value)
        })
        .collect()
}

/// Partition a dataset's detail rows into ordered category buckets on `category_ref`, for charts whose
/// "on change of" category is independent of the report grouping. A temporal category buckets by the
/// chart's decoded [`LabelPeriod`] (its [`group_condition`](LabelPeriod::group_condition)); every
/// other category buckets by exact value. Ordered temporally-ascending for a date category, else in
/// first-seen order.
fn chart_category_buckets<'a>(
    dataset: &'a Dataset,
    locale: &Locale,
    category_ref: &str,
    period: LabelPeriod,
) -> Vec<(String, Vec<&'a Row>)> {
    use std::collections::HashMap;
    let cat = inner_field(category_ref);
    let mut order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, (Value, Vec<&Row>)> = HashMap::new();
    let mut temporal = false;
    for row in dataset.iter_detail_rows() {
        let Some(raw) = row.get(&cat) else { continue };
        let bucket = rpt_data::date_bucket(raw.clone(), period.group_condition());
        temporal |= matches!(
            bucket,
            Value::Date(_) | Value::DateTime(..) | Value::Time(_)
        );
        let key = value_key(&bucket);
        if !buckets.contains_key(&key) {
            order.push(key.clone());
            buckets.insert(key.clone(), (bucket, Vec::new()));
        }
        buckets
            .get_mut(&key)
            .expect("bucket just inserted")
            .1
            .push(row);
    }
    if temporal {
        order.sort_by(|a, b| compare_values(&buckets[a].0, &buckets[b].0));
    }
    order
        .into_iter()
        .filter_map(|k| buckets.remove(&k))
        .map(|(bucket, rows)| (format_period_label(&bucket, locale, period), rows))
        .collect()
}

/// The engine's compact (no-leading-zero) date style for a temporal bucket label, keyed per period
/// by [`LabelPeriod::date_style`]. Distinct from a field's system short-date default, which
/// zero-pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateLabelStyle {
    /// `YYYY` — a year-granular bucket (annual).
    Year,
    /// `M/YYYY` (e.g. "1/2024") — a month-granular bucket (monthly; quarterly/semi-annually roll to
    /// their start month).
    MonthYear,
    /// `M/d/YYYY` (e.g. "1/7/2024") — a day-granular bucket (daily/weekly; semi-monthly).
    MonthDayYear,
}

impl DateLabelStyle {
    fn render(self, year: i32, month: u8, day: u8) -> String {
        match self {
            Self::Year => format!("{year}"),
            Self::MonthYear => format!("{month}/{year}"),
            Self::MonthDayYear => format!("{month}/{day}/{year}"),
        }
    }
}

/// The period a temporal category axis buckets and labels at — the render-side vocabulary shared by
/// the chart path (from a decoded [`m::ChartCategoryPeriod`]) and the cross-tab path (from a
/// [`m::GroupCondition`]). Matched exhaustively so every period has an explicit, intentional bucket
/// grain and label style rather than a string catch-all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabelPeriod {
    Daily,
    Weekly,
    /// Bucketed on fortnight-aligned two-week boundaries ([`m::GroupCondition::BiWeekly`]) and
    /// labelled by day. A genuinely biweekly category axis is decoded and honoured as such.
    Biweekly,
    Semimonthly,
    Monthly,
    Quarterly,
    SemiAnnually,
    Annually,
    /// A non-date grouping (a boolean/time report group, or a discrete cross-tab dimension) — labelled
    /// through the locale default, never a date style.
    NonDate,
}

impl LabelPeriod {
    /// The chart category period from the decoded [`m::ChartCategoryPeriod`]; an undecoded period
    /// defaults to monthly (the engine's most common date grouping).
    fn from_chart(period: Option<m::ChartCategoryPeriod>) -> Self {
        use m::ChartCategoryPeriod as P;
        match period {
            Some(P::Daily) => Self::Daily,
            Some(P::Weekly) => Self::Weekly,
            Some(P::Biweekly) => Self::Biweekly,
            Some(P::Semimonthly) => Self::Semimonthly,
            Some(P::Monthly) => Self::Monthly,
            Some(P::Quarterly) => Self::Quarterly,
            Some(P::SemiAnnually) => Self::SemiAnnually,
            Some(P::Annually) => Self::Annually,
            None => Self::Monthly,
        }
    }

    /// The label period for a grouping condition — a cross-tab dimension's, or a report group's as
    /// carried on its [`GroupInstance`]. A non-date (boolean/time) condition or a discrete
    /// (unbucketed) group is [`NonDate`](Self::NonDate).
    pub(crate) fn from_group(cond: Option<m::GroupCondition>) -> Self {
        use m::GroupCondition as G;
        match cond {
            Some(G::Daily) => Self::Daily,
            Some(G::Weekly) => Self::Weekly,
            Some(G::BiWeekly) => Self::Biweekly,
            Some(G::SemiMonthly) => Self::Semimonthly,
            Some(G::Monthly) => Self::Monthly,
            Some(G::Quarterly) => Self::Quarterly,
            Some(G::SemiAnnually) => Self::SemiAnnually,
            Some(G::Annually) => Self::Annually,
            _ => Self::NonDate,
        }
    }

    /// The bucketing condition the date bucketer groups rows by. `None` leaves values un-bucketed (a
    /// non-date period).
    fn group_condition(self) -> Option<m::GroupCondition> {
        use m::GroupCondition as G;
        Some(match self {
            Self::Daily => G::Daily,
            Self::Weekly => G::Weekly,
            Self::Biweekly => G::BiWeekly,
            Self::Semimonthly => G::SemiMonthly,
            Self::Monthly => G::Monthly,
            Self::Quarterly => G::Quarterly,
            Self::SemiAnnually => G::SemiAnnually,
            Self::Annually => G::Annually,
            Self::NonDate => return None,
        })
    }

    /// The date label style for this period, or `None` for a non-date period (labelled through the
    /// locale default). Each style is the engine's own, read off its PDF for every period: the four
    /// day-granular periods print the full `M/d/YYYY` (including a bucket that lands on the 1st),
    /// the three month-granular ones drop the day for `M/YYYY`, and an annual bucket prints the bare
    /// year.
    fn date_style(self) -> Option<DateLabelStyle> {
        Some(match self {
            Self::Daily | Self::Weekly | Self::Biweekly | Self::Semimonthly => {
                DateLabelStyle::MonthDayYear
            }
            Self::Monthly | Self::Quarterly | Self::SemiAnnually => DateLabelStyle::MonthYear,
            Self::Annually => DateLabelStyle::Year,
            Self::NonDate => return None,
        })
    }
}

/// The chart's category [`LabelPeriod`], resolved from the decoded [`m::ChartCategoryPeriod`].
fn chart_label_period(chart: &m::ChartObject) -> LabelPeriod {
    LabelPeriod::from_chart(chart.definition.category_period)
}

/// Format a temporal category label for the bucketing `period` in the engine's compact
/// (no-leading-zero) category-axis date style ([`DateLabelStyle`]). Non-temporal values, and a
/// non-date period, format through the locale default.
fn format_period_label(bucket: &Value, locale: &Locale, period: LabelPeriod) -> String {
    let (year, month, day) = match bucket {
        Value::Date(d) => (d.year, d.month, d.day),
        Value::DateTime(d, _) => (d.year, d.month, d.day),
        other => return crate::format::render_value_default(other, locale),
    };
    match period.date_style() {
        Some(style) => style.render(year, month, day),
        None => crate::format::render_value_default(bucket, locale),
    }
}

/// Format a report group's category label: its bucketed key in the engine's compact date style for
/// the group's **own** decoded period, so a monthly group reads "1/2024" and a daily or semi-monthly
/// one "1/1/2024". A discrete (unbucketed) group and every non-temporal key format through the
/// locale default.
pub(crate) fn group_category_label(g: &GroupInstance, locale: &Locale) -> String {
    format_period_label(&g.key, locale, LabelPeriod::from_group(g.date_condition))
}

/// The engine's `GroupName` rendering of a date group's key at `period`: `M/YYYY` for a
/// month-granular period and `YYYY` for an annual one — dropping the day the period-start key still
/// carries. `None` for a day-granular or non-date period, whose group name is the full date the
/// field's own stored format and the locale already render.
pub(crate) fn group_name_period_text(key: &Value, period: LabelPeriod) -> Option<String> {
    let d = match key {
        Value::Date(d) => d,
        Value::DateTime(d, _) => d,
        _ => return None,
    };
    match period.date_style()? {
        DateLabelStyle::MonthDayYear => None,
        style => Some(style.render(d.year, d.month, d.day)),
    }
}

/// A temporal value as a civil day-number (the Gantt date axis's unit): a `Date` is its day count, a
/// `DateTime` adds the time-of-day as a day fraction. `None` for a non-temporal value, so a record
/// with no datable endpoint is skipped.
fn value_to_days(v: &Value) -> Option<f64> {
    match v {
        Value::Date(d) => Some(d.to_days() as f64),
        Value::DateTime(d, t) => Some(d.to_days() as f64 + t.to_seconds() as f64 / 86_400.0),
        _ => None,
    }
}

/// Parse a chart value binding's leading operation ("Sum of id", "Count of {t.f}", "Distinct Count
/// of …") into a [`SummaryOperation`]. `None` when it carries no "<op> of …" prefix.
pub(crate) fn chart_summary_op(binding: &str) -> Option<SummaryOperation> {
    let (op, _) = binding.trim().split_once(" of ")?;
    Some(match op.trim().to_ascii_lowercase().as_str() {
        "sum" => SummaryOperation::Sum,
        "count" => SummaryOperation::Count,
        "distinct count" => SummaryOperation::DistinctCount,
        "average" | "avg" => SummaryOperation::Average,
        "maximum" | "max" => SummaryOperation::Maximum,
        "minimum" | "min" => SummaryOperation::Minimum,
        "median" => SummaryOperation::Median,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpt_data::{Dataset, FormulaRegistry, Row};
    use rpt_format_value::{Date, Locale};

    /// Every [`LabelPeriod`] maps to an explicit date-label style, each read off the engine's own
    /// output for that period: the four day-granular periods print `M/d/YYYY`, the three
    /// month-granular ones `M/YYYY`, and an annual bucket the bare year.
    #[test]
    fn period_label_styles_are_exhaustive_and_intentional() {
        use rpt_model::GroupCondition as G;
        let locale = Locale::default();
        // A mid-month day so the day-granular styles differ visibly from the month-granular ones.
        let d = Value::Date(Date::new(2024, 3, 7));
        let label = |p: LabelPeriod| format_period_label(&d, &locale, p);

        assert_eq!(label(LabelPeriod::Daily), "3/7/2024");
        assert_eq!(label(LabelPeriod::Weekly), "3/7/2024");
        assert_eq!(label(LabelPeriod::Biweekly), "3/7/2024");
        assert_eq!(label(LabelPeriod::Semimonthly), "3/7/2024");
        assert_eq!(label(LabelPeriod::Monthly), "3/2024");
        assert_eq!(label(LabelPeriod::Quarterly), "3/2024");
        assert_eq!(label(LabelPeriod::SemiAnnually), "3/2024");
        assert_eq!(label(LabelPeriod::Annually), "2024");
        // Biweekly is bucketed on fortnight-aligned two-week boundaries, not weekly ones.
        assert_eq!(LabelPeriod::Biweekly.group_condition(), Some(G::BiWeekly));

        // A non-date period (e.g. a boolean cross-tab dimension) falls back to the locale default,
        // never a date style.
        assert!(LabelPeriod::from_group(Some(G::EveryYes))
            .date_style()
            .is_none());
        assert_eq!(LabelPeriod::from_group(None), LabelPeriod::NonDate);

        // An undecoded chart period defaults to monthly.
        assert_eq!(LabelPeriod::from_chart(None), LabelPeriod::Monthly);
        assert_eq!(
            LabelPeriod::from_chart(Some(rpt_model::ChartCategoryPeriod::Annually)),
            LabelPeriod::Annually
        );
    }

    /// A report group's category label is keyed off the group's **own** decoded period, never
    /// inferred from the key. The case that decides it: a period-start key that lands on the 1st of
    /// a month. A daily or semi-monthly group whose bucket is the 1st still prints the full
    /// `M/d/YYYY` (the engine's own rendering), where reading month-granularity off `day == 1` would
    /// mislabel it `M/YYYY`; an annual group's 1-January key prints the bare year, not `1/2024`.
    #[test]
    fn group_category_label_reads_the_period_not_the_key() {
        use rpt_model::GroupCondition as G;
        let locale = Locale::default();
        let first_of_month = Value::Date(Date::new(2024, 1, 1));
        let label = |cond: Option<G>, key: &Value| {
            group_category_label(
                &GroupInstance {
                    level: 0,
                    condition_field: "t.at".to_string(),
                    key: key.clone(),
                    date_condition: cond,
                    summaries: Vec::new(),
                    subgroups: Vec::new(),
                    details: Vec::new(),
                    hierarchy_children: Vec::new(),
                },
                &locale,
            )
        };

        // Day-granular periods keep the day even when the bucket is the 1st.
        assert_eq!(label(Some(G::Daily), &first_of_month), "1/1/2024");
        assert_eq!(label(Some(G::SemiMonthly), &first_of_month), "1/1/2024");
        assert_eq!(label(Some(G::Weekly), &first_of_month), "1/1/2024");
        assert_eq!(label(Some(G::BiWeekly), &first_of_month), "1/1/2024");
        // Month-granular periods drop it.
        assert_eq!(label(Some(G::Monthly), &first_of_month), "1/2024");
        assert_eq!(label(Some(G::Quarterly), &first_of_month), "1/2024");
        assert_eq!(label(Some(G::SemiAnnually), &first_of_month), "1/2024");
        // An annual bucket is the bare year.
        assert_eq!(label(Some(G::Annually), &first_of_month), "2024");

        // A weekly bucket that is not the 1st is unaffected either way.
        let mid = Value::Date(Date::new(2024, 3, 7));
        assert_eq!(label(Some(G::Weekly), &mid), "3/7/2024");
        // A discrete (unbucketed) group and a non-date key format through the locale default.
        assert_eq!(label(None, &first_of_month), "1/1/2024");
        assert_eq!(label(Some(G::Monthly), &Value::Str("East".into())), "East");
    }

    /// Build a flat (ungrouped) dataset from `(cat, "YYYY-MM-DD", amount)` triples.
    fn dataset(rows: &[(&str, (i32, u8, u8), f64)]) -> Dataset {
        let details: Vec<Row> = rows
            .iter()
            .map(|(cat, (y, m, d), amt)| {
                let mut r = Row::default();
                r.insert("cat", Value::Str((*cat).to_string()));
                r.insert("t.d", Value::Date(Date::new(*y, *m, *d)));
                r.insert("amt", Value::Number(*amt));
                r
            })
            .collect();
        Dataset {
            columns: Vec::new(),
            row_count: details.len(),
            groups: Vec::new(),
            details,
            grand_total: Vec::new(),
            params: Default::default(),
        }
    }

    fn dim(field: &str, period: Option<m::GroupCondition>) -> m::CrossTabDimension {
        m::CrossTabDimension {
            field_ref: field.to_string(),
            period,
            ..Default::default()
        }
    }

    /// A monthly-period date column dimension buckets the raw dates into one column per calendar
    /// month (ascending, labelled `M/YYYY`) rather than one per distinct date, and the cells /
    /// totals re-aggregate over the buckets. An empty intersection reads as the formatted zero.
    #[test]
    fn crosstab_pivot_buckets_date_column_by_month() {
        // Dates span two months, fed out of order; category B has no February row.
        let ds = dataset(&[
            ("A", (2024, 2, 5), 100.0),
            ("A", (2024, 1, 10), 5.0),
            ("A", (2024, 1, 20), 15.0),
            ("B", (2024, 1, 15), 50.0),
        ]);
        let measure = m::CrossTabMeasure {
            operation: m::SummaryOperation::Sum,
            field: "amt".to_string(),
            is_percentage: false,
        };
        let grid = crosstab_pivot(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &dim("cat", None),
            &dim("t.d", Some(m::GroupCondition::Monthly)),
            &[measure],
            None,
        );
        // Two monthly columns, ascending, labelled M/YYYY (not one column per distinct date).
        assert_eq!(grid.col_headers, vec!["1/2024", "2/2024"]);
        assert_eq!(grid.row_headers, vec!["A", "B"]);
        // A: Jan 5+15=20, Feb 100. B: Jan 50, Feb empty → 0.00.
        assert_eq!(grid.cells[0], vec!["20.00", "100.00"]);
        assert_eq!(grid.cells[1], vec!["50.00", "0.00"]);
        assert_eq!(grid.row_totals, vec!["120.00", "50.00"]);
        assert_eq!(grid.col_totals, vec!["70.00", "100.00"]);
        assert_eq!(grid.grand_total, "170.00");
    }

    /// Without a decoded period, a date column dimension keys on the raw value, one column per
    /// distinct date. The guard: four distinct dates yield four columns, versus two when bucketed
    /// monthly (the test above).
    #[test]
    fn crosstab_pivot_no_period_keeps_raw_date_columns() {
        let ds = dataset(&[
            ("A", (2024, 2, 5), 100.0),
            ("A", (2024, 1, 10), 5.0),
            ("A", (2024, 1, 20), 15.0),
            ("B", (2024, 1, 15), 50.0),
        ]);
        let measure = m::CrossTabMeasure {
            operation: m::SummaryOperation::Sum,
            field: "amt".to_string(),
            is_percentage: false,
        };
        let grid = crosstab_pivot(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &dim("cat", None),
            &dim("t.d", None),
            &[measure],
            None,
        );
        assert_eq!(grid.col_headers.len(), 4, "raw dates are not bucketed");
    }

    /// A cross-tab with two measures stacks both formatted values (`\n`-joined) in every cell and
    /// total, each with its operation's natural format: `Sum` grouped-2dp, `DistinctCount` a whole
    /// number.
    #[test]
    fn crosstab_pivot_stacks_multiple_measures() {
        // Two categories × one column; ids 1,2 in A (2 distinct), id 3 twice in B (1 distinct).
        let details: Vec<Row> = [
            ("A", 1.0, 10.0),
            ("A", 2.0, 20.0),
            ("B", 3.0, 5.0),
            ("B", 3.0, 15.0),
        ]
        .iter()
        .map(|(cat, id, amt)| {
            let mut r = Row::default();
            r.insert("cat", Value::Str((*cat).to_string()));
            r.insert("col", Value::Str("X".to_string()));
            r.insert("id", Value::Number(*id));
            r.insert("amt", Value::Number(*amt));
            r
        })
        .collect();
        let ds = Dataset {
            columns: Vec::new(),
            row_count: details.len(),
            groups: Vec::new(),
            details,
            grand_total: Vec::new(),
            params: Default::default(),
        };
        let measures = [
            m::CrossTabMeasure {
                operation: m::SummaryOperation::Sum,
                field: "amt".to_string(),
                is_percentage: false,
            },
            m::CrossTabMeasure {
                operation: m::SummaryOperation::DistinctCount,
                field: "id".to_string(),
                is_percentage: false,
            },
        ];
        let grid = crosstab_pivot(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &dim("cat", None),
            &dim("col", None),
            &measures,
            None,
        );
        // Each cell stacks Sum (2dp) over DistinctCount (whole number).
        assert_eq!(grid.cells[0], vec!["30.00\n2"], "A: sum 30, 2 distinct ids");
        assert_eq!(grid.cells[1], vec!["20.00\n1"], "B: sum 20, 1 distinct id");
        // Grand total re-aggregates the raw rows: sum 50, 3 distinct ids (1,2,3).
        assert_eq!(grid.grand_total, "50.00\n3");
    }

    #[test]
    fn crosstab_pivot_multilevel_nested_rows_and_cols_with_subtotals() {
        let details: Vec<Row> = [
            ("East", "Boston", "2024", "Q1", 10.0, 1.0),
            ("East", "Boston", "2024", "Q2", 20.0, 2.0),
            ("East", "New York", "2024", "Q1", 30.0, 1.0),
            ("West", "Seattle", "2025", "Q1", 40.0, 3.0),
        ]
        .iter()
        .map(|(reg, city, yr, q, amt, id)| {
            let mut r = Row::default();
            r.insert("reg", Value::Str((*reg).to_string()));
            r.insert("city", Value::Str((*city).to_string()));
            r.insert("yr", Value::Str((*yr).to_string()));
            r.insert("q", Value::Str((*q).to_string()));
            r.insert("amt", Value::Number(*amt));
            r.insert("id", Value::Number(*id));
            r
        })
        .collect();
        let ds = Dataset {
            columns: Vec::new(),
            row_count: details.len(),
            groups: Vec::new(),
            details,
            grand_total: Vec::new(),
            params: Default::default(),
        };
        let r0 = dim("reg", None);
        let r1 = dim("city", None);
        let c0 = dim("yr", None);
        let c1 = dim("q", None);
        let measures = [
            m::CrossTabMeasure {
                operation: m::SummaryOperation::Sum,
                field: "amt".to_string(),
                is_percentage: false,
            },
            m::CrossTabMeasure {
                operation: m::SummaryOperation::DistinctCount,
                field: "id".to_string(),
                is_percentage: false,
            },
        ];
        let grid = crosstab_pivot_multilevel(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &[&r0, &r1],
            &[&c0, &c1],
            &measures,
            &[],
            None,
        );
        assert_eq!(grid.row_levels, 2);
        assert_eq!(grid.col_levels, 2);
        // Rows: Boston, New York, East Total, Seattle, West Total (5 slots).
        assert_eq!(
            grid.row_headers,
            vec!["Boston", "New York", "East Total", "Seattle", "West Total"]
        );
        assert!(!grid.is_row_subtotal(0));
        assert!(grid.is_row_subtotal(2));
        assert!(grid.is_row_subtotal(4));
        // Cols: Q1(2024), Q2(2024), 2024 Total, Q1(2025), 2025 Total (5 slots).
        assert_eq!(
            grid.col_headers,
            vec!["Q1", "Q2", "2024 Total", "Q1", "2025 Total"]
        );
        // East subtotal × 2024 subtotal: Boston(10, id=1; 20, id=2) + NY(30, id=1) => Sum=60, DistinctCount=2!
        assert_eq!(grid.cells[2][2], "60.00\n2");
        assert_eq!(grid.row_totals[2], "60.00\n2");
        assert_eq!(grid.col_totals[2], "60.00\n2");
        assert_eq!(grid.grand_total, "100.00\n3");
    }

    #[test]
    fn crosstab_pivot_multilevel_honors_suppress_subtotal_and_suppress_label() {
        let details: Vec<Row> = [
            ("East", "Boston", "Q1", 10.0),
            ("East", "New York", "Q1", 20.0),
        ]
        .iter()
        .map(|(reg, city, q, amt)| {
            let mut r = Row::default();
            r.insert("reg", Value::Str((*reg).to_string()));
            r.insert("city", Value::Str((*city).to_string()));
            r.insert("q", Value::Str((*q).to_string()));
            r.insert("amt", Value::Number(*amt));
            r
        })
        .collect();
        let ds = Dataset {
            columns: Vec::new(),
            row_count: details.len(),
            groups: Vec::new(),
            details,
            grand_total: Vec::new(),
            params: Default::default(),
        };
        let mut r0 = dim("reg", None);
        r0.suppress_subtotal = true;
        r0.suppress_label = true;
        let r1 = dim("city", None);
        let c0 = dim("q", None);
        let measures = [m::CrossTabMeasure {
            operation: m::SummaryOperation::Sum,
            field: "amt".to_string(),
            is_percentage: false,
        }];
        let grid = crosstab_pivot_multilevel(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &[&r0, &r1],
            &[&c0],
            &measures,
            &[],
            None,
        );
        // No "East Total" row emitted because suppress_subtotal = true.
        assert_eq!(grid.row_headers, vec!["Boston", "New York"]);
        // Outer label suppressed to "".
        assert_eq!(grid.row_slots[0].labels, vec!["", "Boston"]);
        assert_eq!(grid.row_slots[1].labels, vec!["", "New York"]);
    }

    #[test]
    fn crosstab_pivot_percentage_of_sum_measure() {
        let details: Vec<Row> = [
            ("East", "Q1", 25.0),
            ("East", "Q2", 25.0),
            ("West", "Q1", 50.0),
        ]
        .iter()
        .map(|(reg, q, amt)| {
            let mut r = Row::default();
            r.insert("reg", Value::Str((*reg).to_string()));
            r.insert("q", Value::Str((*q).to_string()));
            r.insert("amt", Value::Number(*amt));
            r
        })
        .collect();
        let ds = Dataset {
            columns: Vec::new(),
            row_count: details.len(),
            groups: Vec::new(),
            details,
            grand_total: Vec::new(),
            params: Default::default(),
        };
        let r0 = dim("reg", None);
        let c0 = dim("q", None);
        let measures = [
            m::CrossTabMeasure {
                operation: m::SummaryOperation::Sum,
                field: "amt".to_string(),
                is_percentage: false,
            },
            m::CrossTabMeasure {
                operation: m::SummaryOperation::Sum,
                field: "amt".to_string(),
                is_percentage: true,
            },
        ];
        let grid = crosstab_pivot_multilevel(
            &ds,
            &FormulaRegistry::new(),
            &Locale::default(),
            &[&r0],
            &[&c0],
            &measures,
            &[],
            None,
        );
        assert_eq!(grid.cells[0], vec!["25.00\n25.00%", "25.00\n25.00%"]);
        assert_eq!(grid.cells[1], vec!["50.00\n50.00%", "0.00\n0.00%"]);
        assert_eq!(grid.row_totals, vec!["50.00\n50.00%", "50.00\n50.00%"]);
        assert_eq!(grid.col_totals, vec!["75.00\n75.00%", "25.00\n25.00%"]);
        assert_eq!(grid.grand_total, "100.00\n100.00%");
    }
}
