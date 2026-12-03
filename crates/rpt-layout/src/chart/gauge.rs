//! Gauge chart: a 180° semicircular dial grid — one dial per category (arranged in a grid when
//! multiple categories are present), with a shared 0..nice_max arc scale, tick marks/labels,
//! centre hub, needle(s), and category caption under each dial.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{fmt_val, nice_scale, title_op, ChartCtx, AXIS, LABEL, PALETTE};
use rpt_model::{Color, Rect, Twips};
use rpt_pages::{
    DrawOp, EllipseOp, FontSpec, LineOp, Point, PolygonOp, Stroke, TextAlign, TextRun,
};
use std::f64::consts::PI;

/// The dial sweeps 180° over the top semicircle: from 180° (left, `0`) clockwise through 270°
/// (top, `50%`) to 360° (right, `nice_max`).
const START: f64 = PI;
const SPAN: f64 = PI;

/// Grid dimensions `(cols, rows)` for `n` small-multiple dials (up to 6 dials in a 2-column grid).
pub(super) fn grid_dims(n: usize) -> (usize, usize) {
    let cols = if n <= 1 {
        1
    } else if n <= 6 {
        2
    } else {
        (n as f64).sqrt().ceil() as usize
    };
    let rows = n.div_ceil(cols);
    (cols, rows)
}

/// Build the draw-ops for a gauge chart of `series` (category label → value): one 180° dial per
/// category arranged in a grid, all sharing the same `0..nice_max` scale, each needle colored by its
/// category palette slot. `show_labels` gates the value readout under each dial. Returns an empty vec
/// if `series` is empty.
pub(crate) fn gauge_chart(cx: &ChartCtx, series: &[(String, f64)]) -> Vec<DrawOp> {
    if series.is_empty() {
        return Vec::new();
    }
    let categories: Vec<String> = series.iter().map(|(label, _)| label.clone()).collect();
    let dials: Vec<Vec<(f64, Color)>> = series
        .iter()
        .enumerate()
        .map(|(i, (_, val))| vec![(*val, PALETTE[i % PALETTE.len()])])
        .collect();
    draw_gauge_grid(cx, &categories, &dials)
}

/// Build the draw-ops for a multi-series gauge chart: one 180° dial per category in `categories`,
/// drawing one needle per series colored by its series palette index.
pub(crate) fn gauge_chart_multi(
    cx: &ChartCtx,
    categories: &[String],
    series: &[(String, Vec<f64>)],
) -> Vec<DrawOp> {
    if categories.is_empty() || series.is_empty() {
        return Vec::new();
    }
    let dials: Vec<Vec<(f64, Color)>> = (0..categories.len())
        .map(|ci| {
            series
                .iter()
                .enumerate()
                .map(|(si, (_, vals))| {
                    let v = vals.get(ci).copied().unwrap_or(0.0);
                    (v, PALETTE[si % PALETTE.len()])
                })
                .collect()
        })
        .collect();
    draw_gauge_grid(cx, categories, &dials)
}

fn draw_gauge_grid(
    cx: &ChartCtx,
    categories: &[String],
    dials: &[Vec<(f64, Color)>],
) -> Vec<DrawOp> {
    let n = categories.len().min(dials.len());
    if n == 0 {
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

    let max_val = dials
        .iter()
        .take(n)
        .flat_map(|needles| needles.iter().map(|(v, _)| *v))
        .filter(|v| v.is_finite())
        .fold(0.0_f64, f64::max);
    let (nice_max, step) = nice_scale(max_val);
    let ticks = (nice_max / step).round().max(1.0) as i32;

    let plot_left = rl + pad;
    let plot_top = rt + title_h + pad;
    let plot_w = (rw - 2 * pad).max(1);
    let plot_h = (rt + rh - pad - plot_top).max(1);
    let (cols, rows) = grid_dims(n);
    let cell_w = (plot_w / cols as i32).max(1);
    let cell_h = (plot_h / rows as i32).max(1);

    let tick_pt = (style.label_pt() * if n > 1 { 0.85 } else { 1.0 }).max(4.0);
    let tick_box_h = ((tick_pt * 24.0) as i32).max(120);
    let tick_box_w = ((tick_pt * 72.0) as i32).max(360);
    let angle_at = |frac: f64| START + frac.clamp(0.0, 1.0) * SPAN;

    for ci in 0..n {
        let col = (ci % cols) as i32;
        let row = (ci / cols) as i32;
        let cell_left = plot_left + col * cell_w;
        let cell_top = plot_top + row * cell_h;

        let radius = ((cell_w as f64 * 0.34).min(cell_h as f64 * 0.52)).max(40.0);
        let compact_ticks = radius < 300.0;
        let cell_tick_pt = if compact_ticks {
            tick_pt.min((radius / 40.0) as f32).max(3.5)
        } else {
            tick_pt
        };
        let cell_tick_w = if compact_ticks {
            tick_box_w.min((cell_w / 2).max(160))
        } else {
            tick_box_w
        };
        let dcx = cell_left + cell_w / 2;
        let dcy = cell_top + (cell_h as f64 * 0.68) as i32;
        let at = |a: f64, r: f64| Point {
            x: Twips(dcx + (r * a.cos()) as i32),
            y: Twips(dcy + (r * a.sin()) as i32),
        };

        // 180° arc scale across the top semicircle.
        let arc_steps = 48;
        let arc: Vec<Point> = (0..=arc_steps)
            .map(|s| at(START + (s as f64 / arc_steps as f64) * SPAN, radius))
            .collect();
        ops.push(DrawOp::Polygon(PolygonOp {
            points: arc,
            closed: false,
            fill: None,
            stroke: Some(Stroke {
                color: AXIS,
                width: Twips(12),
                style: rpt_pages::LineStyle::Single,
            }),
            source: src(),
        }));

        // Tick marks and numeric scale labels around the arc.
        for t in 0..=ticks {
            let frac = t as f64 / ticks as f64;
            let a = angle_at(frac);
            ops.push(DrawOp::Line(LineOp {
                from: at(a, radius),
                to: at(a, radius * 0.88),
                stroke: Stroke {
                    color: AXIS,
                    width: Twips(12),
                    style: rpt_pages::LineStyle::Single,
                },
                source: src(),
            }));
            if compact_ticks && t != 0 && t != ticks {
                continue;
            }
            let lp = at(a, radius * 1.18);
            ops.push(DrawOp::Text(TextRun {
                bounds: Rect {
                    left: Twips(lp.x.0 - cell_tick_w / 2),
                    top: Twips(lp.y.0 - tick_box_h / 2),
                    width: Twips(cell_tick_w),
                    height: Twips(tick_box_h),
                },
                text: fmt_val(t as f64 * step),
                font: FontSpec {
                    family: "Arial".into(),
                    size_pt: cell_tick_pt,
                    ..Default::default()
                },
                color: LABEL,
                align: TextAlign::Center,
                rotation: 0.0,
                metrics: None,
                character_spacing: Twips(0),
                source: src(),
            }));
        }

        // One needle per series value on this dial.
        let needle_w = Twips((radius * 0.045).clamp(15.0, 35.0) as i32);
        for &(val, color) in &dials[ci] {
            let frac = if nice_max > 0.0 && val.is_finite() {
                (val.max(0.0) / nice_max).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ops.push(DrawOp::Line(LineOp {
                from: Point {
                    x: Twips(dcx),
                    y: Twips(dcy),
                },
                to: at(angle_at(frac), radius * 0.82),
                stroke: Stroke {
                    color,
                    width: needle_w,
                    style: rpt_pages::LineStyle::Single,
                },
                source: src(),
            }));
        }

        // Centre hub.
        let hub = (radius * 0.08).clamp(25.0, 80.0) as i32;
        ops.push(DrawOp::Ellipse(EllipseOp {
            bounds: Rect {
                left: Twips(dcx - hub),
                top: Twips(dcy - hub),
                width: Twips(hub * 2),
                height: Twips(hub * 2),
            },
            fill: Some(AXIS.into()),
            stroke: None,
            source: src(),
        }));

        // Category label under the dial.
        let cap_y = dcy + 40;
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(cell_left),
                top: Twips(cap_y),
                width: Twips(cell_w),
                height: Twips(tick_box_h),
            },
            text: categories[ci].clone(),
            font: FontSpec {
                family: "Arial".into(),
                size_pt: tick_pt,
                bold: true,
                ..Default::default()
            },
            color: LABEL,
            align: TextAlign::Center,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        }));

        // Optional numeric value readout for the first needle when "show value" is enabled.
        if show_labels {
            if let Some(&(val, _)) = dials[ci].first() {
                ops.push(DrawOp::Text(TextRun {
                    bounds: Rect {
                        left: Twips(cell_left),
                        top: Twips(cap_y + tick_box_h),
                        width: Twips(cell_w),
                        height: Twips(tick_box_h),
                    },
                    text: fmt_val(val),
                    font: FontSpec {
                        family: "Arial".into(),
                        size_pt: tick_pt,
                        ..Default::default()
                    },
                    color: LABEL,
                    align: TextAlign::Center,
                    rotation: 0.0,
                    metrics: None,
                    character_spacing: Twips(0),
                    source: src(),
                }));
            }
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
            height: Twips(6000),
        }
    }

    #[test]
    fn empty_series_yields_no_ops() {
        assert!(gauge_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), true),
            &[]
        )
        .is_empty());
    }

    /// One dial (arc + hub + needle + readout) per category; every needle lies in the 180° top
    /// semicircle (`[180°, 360°]`) and `show_labels` prints each dial's numeric readout.
    #[test]
    fn draws_needle_arc_and_value() {
        let s = vec![("A".into(), 15.0), ("B".into(), 7.0)];
        let ops = gauge_chart(
            &ChartCtx::test(rect(), "Load", AxisTitles::default(), true),
            &s,
        );

        let hubs: Vec<Rect> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Ellipse(e) if e.fill.is_some() => Some(e.bounds),
                _ => None,
            })
            .collect();
        assert_eq!(hubs.len(), 2, "one hub ellipse per category");

        let arcs = ops
            .iter()
            .filter(|o| matches!(o, DrawOp::Polygon(p) if !p.closed))
            .count();
        assert_eq!(arcs, 2, "one 180-degree arc polyline per category");

        for hub in &hubs {
            let cx = hub.left.0 + hub.width.0 / 2;
            let cy = hub.top.0 + hub.height.0 / 2;
            let needle = ops
                .iter()
                .find_map(|o| match o {
                    DrawOp::Line(l) if l.from.x.0 == cx && l.from.y.0 == cy => Some(l),
                    _ => None,
                })
                .expect("needle line from dial centre");
            let dx = (needle.to.x.0 - cx) as f64;
            let dy = (needle.to.y.0 - cy) as f64;
            let mut a = dy.atan2(dx);
            if a < 0.0 {
                a += 2.0 * PI;
            }
            // The 180° top semicircle covers [180°, 360°] (allowing 1° rounding at endpoints).
            let deg = a.to_degrees();
            assert!(
                (179.0..=361.0).contains(&deg),
                "needle angle {deg}° within the 180° top arc span"
            );
        }

        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&"15".to_string()),
            "dial A readout in {texts:?}"
        );
        assert!(
            texts.contains(&"7".to_string()),
            "dial B readout in {texts:?}"
        );
    }

    /// With "show value" off, the dials and category captions draw, but the numeric value readout
    /// is omitted.
    #[test]
    fn show_labels_false_omits_value_readout() {
        let s = vec![("A".into(), 13.0), ("B".into(), 7.0)];
        let ops = gauge_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), false),
            &s,
        );
        let has_value = ops.iter().any(|o| match o {
            DrawOp::Text(t) => t.text == "13" || t.text == "7",
            _ => false,
        });
        assert!(!has_value, "value readout omitted when show_labels=false");
        assert!(
            ops.iter().any(|o| matches!(o, DrawOp::Line(_))),
            "needle/ticks still drawn"
        );
    }

    #[test]
    fn multi_series_gauge_draws_one_dial_per_category_with_one_needle_per_series() {
        let cats = vec!["Open".to_string(), "Closed".to_string(), "Lost".to_string()];
        let series = vec![
            ("Count".to_string(), vec![10.0, 25.0, 5.0]),
            ("Target".to_string(), vec![15.0, 20.0, 10.0]),
        ];
        let ops = gauge_chart_multi(
            &ChartCtx::test(rect(), "Pipeline", AxisTitles::default(), false),
            &cats,
            &series,
        );
        let hubs: Vec<(i32, i32)> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Ellipse(e) if e.fill.is_some() => Some((
                    e.bounds.left.0 + e.bounds.width.0 / 2,
                    e.bounds.top.0 + e.bounds.height.0 / 2,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(hubs.len(), 3, "one dial per category");
        for (cx, cy) in hubs {
            let needles = ops
                .iter()
                .filter(|o| matches!(o, DrawOp::Line(l) if l.from.x.0 == cx && l.from.y.0 == cy))
                .count();
            assert_eq!(needles, 2, "two needles per dial matching series count");
        }
    }
}
