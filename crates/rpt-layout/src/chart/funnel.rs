//! Funnel chart: proportional horizontal bands stacked top-to-bottom within Crystal's fixed
//! funnel silhouette (a tapered trapezoid over the upper 90% and a vertical spout over the bottom
//! 10%). Each positive entry gets a vertical height proportional to `value / total`; zero or negative
//! entries are skipped. No axes.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{fmt_val, title_op, ChartCtx, LABEL_PT, PALETTE, WHITE};
use rpt_model::{Rect, Twips};
use rpt_pages::{DrawOp, FontSpec, Point, PolygonOp, TextAlign, TextRun};

/// Fraction of the funnel height where the tapered cone meets the vertical bottom spout.
const SPOUT_Y_FRAC: f64 = 0.90;
/// Bottom spout width as a fraction of the funnel top width.
const SPOUT_W_FRAC: f64 = 0.11;

/// Build the draw-ops for a funnel chart of `series` (category label → value): stacked bands
/// flowing top-to-bottom within a square funnel silhouette (wider at top, tapering to the bottom
/// spout), each band's vertical span proportional to `value / total`. Values `<= 0` are skipped.
/// The category label always draws; `show_labels` gates the per-band value label. Returns an empty
/// vec if `series` is empty or the positive total is `<= 0`.
pub(crate) fn funnel_chart(cx: &ChartCtx, series: &[(String, f64)]) -> Vec<DrawOp> {
    let total: f64 = series.iter().map(|(_, v)| v.max(0.0)).sum();
    if series.is_empty() || total <= 0.0 || !total.is_finite() {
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

    let cx = rl + rw / 2;
    let plot_top = rt + title_h + pad;
    let plot_h = (rt + rh - pad - plot_top).max(1);
    let plot_w = (rw - 2 * pad).max(1);

    let funnel_size = plot_w.min(plot_h).max(1) as f64;
    let funnel_top = plot_top as f64 + (plot_h as f64 - funnel_size) / 2.0;
    let half_top = funnel_size / 2.0;
    let half_spout = (funnel_size * SPOUT_W_FRAC / 2.0).max(1.0);
    let half_width_at = |t: f64| -> i32 {
        let hw = if t <= SPOUT_Y_FRAC {
            half_top + (half_spout - half_top) * (t / SPOUT_Y_FRAC)
        } else {
            half_spout
        };
        hw.round() as i32
    };

    let mut t0 = 0.0_f64;
    for (i, (label, val)) in series.iter().enumerate() {
        if !val.is_finite() || *val <= 0.0 {
            continue;
        }
        let t1 = (t0 + *val / total).min(1.0);
        let y0 = (funnel_top + t0 * funnel_size).round() as i32;
        let y1 = (funnel_top + t1 * funnel_size).round() as i32;
        let hw0 = half_width_at(t0);
        let hw1 = half_width_at(t1);
        let points = if t0 < SPOUT_Y_FRAC && t1 > SPOUT_Y_FRAC {
            let y_sh = (funnel_top + SPOUT_Y_FRAC * funnel_size).round() as i32;
            let hw_sh = half_spout.round() as i32;
            vec![
                Point {
                    x: Twips(cx - hw0),
                    y: Twips(y0),
                },
                Point {
                    x: Twips(cx + hw0),
                    y: Twips(y0),
                },
                Point {
                    x: Twips(cx + hw_sh),
                    y: Twips(y_sh),
                },
                Point {
                    x: Twips(cx + hw1),
                    y: Twips(y1),
                },
                Point {
                    x: Twips(cx - hw1),
                    y: Twips(y1),
                },
                Point {
                    x: Twips(cx - hw_sh),
                    y: Twips(y_sh),
                },
            ]
        } else {
            vec![
                Point {
                    x: Twips(cx - hw0),
                    y: Twips(y0),
                },
                Point {
                    x: Twips(cx + hw0),
                    y: Twips(y0),
                },
                Point {
                    x: Twips(cx + hw1),
                    y: Twips(y1),
                },
                Point {
                    x: Twips(cx - hw1),
                    y: Twips(y1),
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

        // Category (always) + value (gated) labels, centred in the band.
        let mid_y = (y0 + y1) / 2;
        let text = if show_labels {
            format!("{}  {}", label, fmt_val(*val))
        } else {
            label.clone()
        };
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(cx - 1400),
                top: Twips(mid_y - 100),
                width: Twips(2800),
                height: Twips(200),
            },
            text,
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
        t0 = t1;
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

    /// The band polygons in emit order (4-point trapezoids or 6-point spout transitions).
    /// Returns the top-edge width of each band.
    fn band_top_widths(ops: &[DrawOp]) -> Vec<i32> {
        ops.iter()
            .filter_map(|o| match o {
                DrawOp::Polygon(p) if p.closed && p.points.len() >= 4 => {
                    Some(p.points[1].x.0 - p.points[0].x.0)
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

    /// n values → n trapezoid bands whose top widths decrease monotonically as the values decrease.
    #[test]
    fn bands_taper_with_decreasing_values() {
        let s = vec![
            ("Leads".into(), 100.0),
            ("Qualified".into(), 60.0),
            ("Proposals".into(), 25.0),
            ("Won".into(), 10.0),
        ];
        let ops = funnel_chart(
            &ChartCtx::test(rect(), "Sales", AxisTitles::default(), true),
            &s,
        );
        let widths = band_top_widths(&ops);
        assert_eq!(widths.len(), s.len(), "one trapezoid per value");
        for w in widths.windows(2) {
            assert!(w[0] > w[1], "widths taper: {widths:?}");
        }
    }

    /// With "show value" off, the bands and category labels draw, but the value text is dropped.
    #[test]
    fn show_labels_false_omits_value_labels() {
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
        // Category labels remain in both.
        assert!(has_value(&without, "Leads"), "category label remains");
    }

    #[test]
    fn ascending_values_still_taper_top_to_bottom_with_proportional_heights() {
        let s = vec![("A".into(), 10.0), ("B".into(), 20.0), ("C".into(), 70.0)];
        let ops = funnel_chart(
            &ChartCtx::test(rect(), "Sales", AxisTitles::default(), false),
            &s,
        );
        let polys: Vec<&PolygonOp> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Polygon(p) => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(polys.len(), 3);
        let widths = band_top_widths(&ops);
        assert!(
            widths[0] > widths[1] && widths[1] > widths[2],
            "top widths taper: {widths:?}"
        );
        let heights: Vec<i32> = polys
            .iter()
            .map(|p| {
                let bot_y = p.points.iter().map(|pt| pt.y.0).max().unwrap_or(0);
                bot_y - p.points[0].y.0
            })
            .collect();
        assert!(
            heights[2] > heights[1] && heights[1] > heights[0],
            "heights proportional: {heights:?}"
        );
        assert_eq!(
            polys[2].points.len(),
            6,
            "spout shoulder polygon has 6 vertices"
        );
        let spout_w = polys[2].points[3].x.0 - polys[2].points[4].x.0;
        let ratio = f64::from(spout_w) / f64::from(widths[0]);
        assert!((ratio - SPOUT_W_FRAC).abs() < 0.02, "spout ratio {ratio}");
    }
}
