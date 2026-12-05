//! Funnel chart: an inverted cone tapering to a bottom spout, sliced horizontally so each slice's
//! vertical height is proportional to its share of the series total. No axes.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{fmt_val, title_op, ChartCtx, LABEL_PT, PALETTE, WHITE};
use rpt_model::{Rect, Twips};
use rpt_pages::{DrawOp, FontSpec, Point, PolygonOp, TextAlign, TextRun};

/// Fraction of the funnel's total height occupied by the tapering cone above the vertical spout.
const CONE_FRAC: f64 = 0.88;
/// Width of the vertical spout as a fraction of the funnel's top width.
const NECK_WIDTH_FRAC: f64 = 0.11;

/// Build the draw-ops for a funnel chart of `series` (category label → value): an inverted cone
/// tapering to a narrow bottom spout, sliced horizontally with each slice's vertical height
/// proportional to its share of the series total. `show_labels` gates per-slice value labels.
/// Returns an empty vec if `series` is empty or the sum of non-negative values is ≤ 0.
pub(crate) fn funnel_chart(cx: &ChartCtx, series: &[(String, f64)]) -> Vec<DrawOp> {
    let total: f64 = series.iter().map(|(_, v)| v.max(0.0)).sum();
    if series.is_empty() || total <= 0.0 {
        return Vec::new();
    }
    let &ChartCtx {
        style,
        rect,
        title,
        show_labels,
        ..
    } = cx;
    let src = || cx.src();
    let mut ops: Vec<DrawOp> = Vec::new();
    let (rl, rt, rw, rh) = (rect.left.0, rect.top.0, rect.width.0, rect.height.0);
    let pad = 60;

    let title_h = if title.is_empty() {
        0
    } else {
        (rh / 8).clamp(180, 360)
    };
    if !title.is_empty() {
        ops.push(title_op(style, rl, rt + pad / 2, rw, title_h, title, &src));
    }

    let plot_top = rt + title_h + pad;
    let plot_h = (rt + rh - pad - plot_top).max(1);
    let plot_w = (rw - 2 * pad).max(1);
    let side = plot_w.min(plot_h) as f64;
    let cx = rl + rw / 2;
    let top_y = plot_top + ((plot_h as f64 - side) / 2.0) as i32;
    let cone_h = side * CONE_FRAC;
    let neck_y = top_y + cone_h as i32;
    let neck_hw = (side * NECK_WIDTH_FRAC / 2.0) as i32;

    // Half-width of the funnel silhouette at vertical offset `dy` from `top_y`.
    let half_w_at = |dy: f64| -> i32 {
        if dy >= cone_h {
            neck_hw
        } else {
            let t = (dy / cone_h).clamp(0.0, 1.0);
            let frac = 1.0 - t * (1.0 - NECK_WIDTH_FRAC);
            (side * frac / 2.0) as i32
        }
    };

    let mut acc = 0.0_f64;
    for (i, (_, val)) in series.iter().enumerate() {
        let v = val.max(0.0);
        let dy0 = (acc / total) * side;
        acc += v;
        let dy1 = (acc / total) * side;
        if dy1 <= dy0 {
            continue;
        }
        let ty = top_y + dy0 as i32;
        let by = top_y + dy1 as i32;
        let hw_top = half_w_at(dy0);
        let hw_bot = half_w_at(dy1);

        let points = if ty < neck_y && by > neck_y {
            vec![
                Point {
                    x: Twips(cx - hw_top),
                    y: Twips(ty),
                },
                Point {
                    x: Twips(cx + hw_top),
                    y: Twips(ty),
                },
                Point {
                    x: Twips(cx + neck_hw),
                    y: Twips(neck_y),
                },
                Point {
                    x: Twips(cx + neck_hw),
                    y: Twips(by),
                },
                Point {
                    x: Twips(cx - neck_hw),
                    y: Twips(by),
                },
                Point {
                    x: Twips(cx - neck_hw),
                    y: Twips(neck_y),
                },
            ]
        } else {
            vec![
                Point {
                    x: Twips(cx - hw_top),
                    y: Twips(ty),
                },
                Point {
                    x: Twips(cx + hw_top),
                    y: Twips(ty),
                },
                Point {
                    x: Twips(cx + hw_bot),
                    y: Twips(by),
                },
                Point {
                    x: Twips(cx - hw_bot),
                    y: Twips(by),
                },
            ]
        };

        ops.push(DrawOp::Polygon(PolygonOp {
            points,
            closed: true,
            fill: Some(PALETTE[i % PALETTE.len()].into()),
            stroke: None,
            source: src(),
        }));

        if show_labels {
            let mid_y = (ty + by) / 2;
            ops.push(DrawOp::Text(TextRun {
                bounds: Rect {
                    left: Twips(cx - 1400),
                    top: Twips(mid_y - 100),
                    width: Twips(2800),
                    height: Twips(200),
                },
                text: fmt_val(*val),
                font: FontSpec {
                    family: "Arial".into(),
                    size_pt: style.scaled_pt(LABEL_PT),
                    ..Default::default()
                },
                color: WHITE,
                align: TextAlign::Center,
                rotation: 0.0,
                metrics: None,
                character_spacing: Twips(0),
                source: src(),
            }));
        }
    }

    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> Rect {
        Rect {
            left: Twips(100),
            top: Twips(100),
            width: Twips(6000),
            height: Twips(4000),
        }
    }

    /// The funnel slices in emit order (4-vertex trapezoids or a 6-vertex spout slice). Returns
    /// each slice's `(top_width, height, vertex_count)`.
    fn slices(ops: &[DrawOp]) -> Vec<(i32, i32, usize)> {
        ops.iter()
            .filter_map(|o| match o {
                DrawOp::Polygon(p) if p.closed && p.points.len() >= 4 => {
                    let top_w = p.points[1].x.0 - p.points[0].x.0;
                    let top_y = p.points[0].y.0;
                    let bot_y = p.points.iter().map(|pt| pt.y.0).max().unwrap_or(top_y);
                    Some((top_w, bot_y - top_y, p.points.len()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_series_yields_no_ops() {
        assert!(funnel_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), true),
            &[]
        )
        .is_empty());
    }

    /// Slices always taper monotonically top-to-bottom (even for ascending values), their vertical
    /// heights are proportional to their values, and the slice crossing the neck forms a 6-vertex
    /// spout polygon.
    #[test]
    fn bands_taper_top_to_bottom_with_proportional_heights() {
        let s = vec![
            ("1/2024".into(), 10.0),
            ("2/2024".into(), 30.0),
            ("3/2024".into(), 60.0),
        ];
        let ops = funnel_chart(
            &ChartCtx::test(rect(), "Orders", AxisTitles::default(), false),
            &s,
        );
        let sl = slices(&ops);
        assert_eq!(sl.len(), 3, "one polygon per slice");
        for w in sl.windows(2) {
            assert!(w[0].0 > w[1].0, "top widths taper down: {sl:?}");
            assert!(w[0].1 < w[1].1, "heights grow with value share: {sl:?}");
        }
        assert_eq!(sl[2].2, 6, "bottom slice spanning neck has 6 vertices");
    }

    /// With "show value" off, no inline band text is drawn; with it on, value labels appear.
    #[test]
    fn show_labels_false_omits_inline_labels() {
        let s = vec![("Leads".into(), 100.0), ("Won".into(), 12.0)];
        let with = funnel_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), true),
            &s,
        );
        let without = funnel_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), false),
            &s,
        );
        let has_value = |ops: &[DrawOp], v: &str| {
            ops.iter().any(|o| match o {
                DrawOp::Text(t) => t.text.contains(v),
                _ => false,
            })
        };
        assert!(has_value(&with, "12"), "value shown when enabled");
        assert!(!has_value(&without, "12"), "value omitted when disabled");
        assert!(
            !has_value(&without, "Leads"),
            "no inline text when disabled"
        );
    }
}
