//! Radar / polar chart: categories are spaced evenly around a circle (starting at 3 o'clock and
//! advancing counter-clockwise, matching Crystal's polar layout) and each category's value maps to
//! a radius on a `0..nice_max` radial scale. Concentric grid rings, radial spokes, a 3-o'clock
//! radial value axis with tick labels, outward-aligned rim category labels, and axis titles frame
//! the plot; the series draws as a stroked closed polygon with vertex markers.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{
    centered_disc, fmt_val, nice_scale, title_op, value_label, ChartCtx, ChartText, AXIS, GRID,
    LABEL, PALETTE,
};
use rpt_model::{ChartMarkerShape, Rect, Twips};
use rpt_pages::{DrawOp, EllipseOp, LineOp, Point, PolygonOp, RectOp, Stroke, TextAlign, TextRun};
use std::f64::consts::TAU;

/// Build the draw-ops for a radar chart of `series` (category label → value): categories are spread
/// evenly around a circle starting at 3 o'clock counter-clockwise, each value scaled to a radius on
/// a shared `0..nice_max` radial scale. Draws concentric grid rings, radial spokes, a 3-o'clock
/// value axis with tick labels, outward-aligned rim category labels, axis titles, and the series as
/// an unfilled stroked polygon with markers (square for [`ChartMarkerShape::Rectangle`], circular
/// otherwise). `show_labels` gates per-vertex data-value labels. Returns an empty vec if `series`
/// is empty.
pub(crate) fn radar_chart(cx: &ChartCtx, series: &[(String, f64)]) -> Vec<DrawOp> {
    if series.is_empty() {
        return Vec::new();
    }
    let &ChartCtx {
        style,
        rect,
        title,
        axis_titles,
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

    // Reserve narrow bands for the optional rotated value-axis title (left) and category-axis title
    // (bottom) so they never overlap the rim labels.
    let y_title_w = if axis_titles.value.is_empty() { 0 } else { 260 };
    let x_title_h = if axis_titles.category.is_empty() {
        0
    } else {
        260
    };
    let plot_rect = Rect {
        left: Twips(rl + y_title_w),
        top: Twips(rt),
        width: Twips((rw - y_title_w).max(200)),
        height: Twips((rh - x_title_h).max(200)),
    };

    // Centre the polar plot in the remaining area below the title, leaving room for rim labels.
    let (cx, cy, radius) = centered_disc(plot_rect, title_h);
    let radius = (radius as f64 * 0.88).max(40.0);

    let n = series.len() as i32;
    // Crystal starts category 0 at 3 o'clock (0 rad) and advances counter-clockwise (negative y in
    // screen coordinates = upward).
    let angle = |i: i32| -(i as f64 / n as f64) * TAU;

    let raw_max = series
        .iter()
        .map(|(_, v)| v.max(0.0))
        .fold(0.0_f64, f64::max);
    let (nice_max, step) = nice_scale(raw_max);
    let ticks = (nice_max / step).round().max(1.0) as i32;

    // Concentric grid rings at each radial tick.
    for t in 1..=ticks {
        let rr = (t as f64 * step / nice_max) * radius;
        let ring_color = if t == ticks { AXIS } else { GRID };
        ops.push(DrawOp::Ellipse(EllipseOp {
            bounds: Rect {
                left: Twips(cx - rr as i32),
                top: Twips(cy - rr as i32),
                width: Twips((2.0 * rr) as i32),
                height: Twips((2.0 * rr) as i32),
            },
            fill: None,
            stroke: Some(Stroke {
                color: ring_color,
                width: Twips(10),
                style: rpt_pages::LineStyle::Single,
            }),
            source: src(),
        }));
    }

    let group_font = style.font(ChartText::GroupLabel);
    let label_h = style.label_line_h().max(140);
    // Radial spokes + outward-aligned category label just past the rim of each spoke.
    for i in 0..n {
        let a = angle(i);
        let cos_a = a.cos();
        let sin_a = a.sin();
        let rim = Point {
            x: Twips(cx + (radius * cos_a) as i32),
            y: Twips(cy + (radius * sin_a) as i32),
        };
        ops.push(DrawOp::Line(LineOp {
            from: Point {
                x: Twips(cx),
                y: Twips(cy),
            },
            to: rim,
            stroke: Stroke {
                color: GRID,
                width: Twips(8),
                style: rpt_pages::LineStyle::Single,
            },
            source: src(),
        }));

        let label_text = &series[i as usize].0;
        let label_w = ((label_text.chars().count() as i32 * style.label_char_w()) + 160).max(500);
        let rim_gap = 70.0;
        let lx = cx + ((radius + rim_gap) * cos_a) as i32;
        let ly = cy + ((radius + rim_gap) * sin_a) as i32;
        let (box_left, align) = if cos_a > 0.08 {
            (lx, TextAlign::Left)
        } else if cos_a < -0.08 {
            (lx - label_w, TextAlign::Right)
        } else {
            (lx - label_w / 2, TextAlign::Center)
        };
        let box_top = if sin_a < -0.7 {
            ly - label_h
        } else if sin_a > 0.7 {
            ly
        } else {
            ly - label_h / 2
        };
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(box_left),
                top: Twips(box_top),
                width: Twips(label_w),
                height: Twips(label_h),
            },
            text: label_text.clone(),
            font: group_font.clone(),
            color: LABEL,
            align,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        }));
    }

    // 3-o'clock radial value axis line + tick marks + numeric scale labels (0 .. nice_max).
    ops.push(DrawOp::Line(LineOp {
        from: Point {
            x: Twips(cx),
            y: Twips(cy),
        },
        to: Point {
            x: Twips(cx + radius as i32),
            y: Twips(cy),
        },
        stroke: Stroke {
            color: AXIS,
            width: Twips(12),
            style: rpt_pages::LineStyle::Single,
        },
        source: src(),
    }));
    let tick_font = style.font(ChartText::DataLabel);
    for t in 0..=ticks {
        let val = t as f64 * step;
        let tx = cx + ((val / nice_max) * radius) as i32;
        ops.push(DrawOp::Line(LineOp {
            from: Point {
                x: Twips(tx),
                y: Twips(cy),
            },
            to: Point {
                x: Twips(tx),
                y: Twips(cy + 40),
            },
            stroke: Stroke {
                color: AXIS,
                width: Twips(10),
                style: rpt_pages::LineStyle::Single,
            },
            source: src(),
        }));
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(tx + label_h / 2),
                top: Twips(cy + 55),
                width: Twips(420),
                height: Twips(label_h),
            },
            text: fmt_val(val),
            font: tick_font.clone(),
            color: LABEL,
            align: TextAlign::Left,
            rotation: -90.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        }));
    }

    // Optional left (value, CCW bottom-to-top) and bottom (category) axis titles.
    if !axis_titles.value.is_empty() {
        let title_font = style.font(ChartText::DataAxisTitle);
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(rl + 20),
                top: Twips(cy + 900),
                width: Twips(1800),
                height: Twips(260),
            },
            text: axis_titles.value.to_string(),
            font: title_font,
            color: LABEL,
            align: TextAlign::Center,
            rotation: 90.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        }));
    }
    if !axis_titles.category.is_empty() {
        let title_font = style.font(ChartText::GroupAxisTitle);
        ops.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(plot_rect.left.0),
                top: Twips(rt + rh - x_title_h + 20),
                width: plot_rect.width,
                height: Twips(x_title_h - 20),
            },
            text: axis_titles.category.to_string(),
            font: title_font,
            color: LABEL,
            align: TextAlign::Center,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        }));
    }

    // The series as an unfilled closed polygon connecting the per-category radial points (Crystal's
    // standard Radar subtype 80 draws thin connecting lines + markers rather than a solid fill).
    let points: Vec<Point> = series
        .iter()
        .enumerate()
        .map(|(i, (_, v))| {
            let a = angle(i as i32);
            let r = (v.max(0.0) / nice_max) * radius;
            Point {
                x: Twips(cx + (r * a.cos()) as i32),
                y: Twips(cy + (r * a.sin()) as i32),
            }
        })
        .collect();
    ops.push(DrawOp::Polygon(PolygonOp {
        points: points.clone(),
        closed: true,
        fill: None,
        stroke: Some(Stroke {
            color: PALETTE[0],
            width: Twips(12),
            style: rpt_pages::LineStyle::Single,
        }),
        source: src(),
    }));

    // Vertex markers (square when Rectangle is requested, circle otherwise) + gated value labels.
    const M: i32 = 55;
    let square = matches!(style.def.marker_shape, ChartMarkerShape::Rectangle);
    for (i, p) in points.iter().enumerate() {
        let marker_rect = Rect {
            left: Twips(p.x.0 - M),
            top: Twips(p.y.0 - M),
            width: Twips(M * 2),
            height: Twips(M * 2),
        };
        if square {
            ops.push(DrawOp::Rect(RectOp {
                bounds: marker_rect,
                fill: Some(PALETTE[0].into()),
                stroke: None,
                corner_radius: Twips(0),
                source: src(),
            }));
        } else {
            ops.push(DrawOp::Ellipse(EllipseOp {
                bounds: marker_rect,
                fill: Some(PALETTE[0].into()),
                stroke: None,
                source: src(),
            }));
        }
        if show_labels {
            ops.push(value_label(
                style,
                p.x.0,
                p.y.0 - 200,
                &fmt_val(series[i].1),
                LABEL,
                &src,
            ));
        }
    }

    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series() -> Vec<(String, f64)> {
        vec![
            ("North".into(), 12.0),
            ("East".into(), 27.0),
            ("South".into(), 6.0),
            ("West".into(), 18.0),
        ]
    }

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
        assert!(radar_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), true),
            &[]
        )
        .is_empty());
    }

    /// n categories → one closed unfilled polygon with n vertices, grid rings, radial scale ticks,
    /// and a rim label per category.
    #[test]
    fn draws_polygon_rings_and_category_labels() {
        let s = series();
        let ops = radar_chart(
            &ChartCtx::test(rect(), "Compass", AxisTitles::default(), true),
            &s,
        );
        let closed: Vec<&PolygonOp> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Polygon(p) if p.closed => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(closed.len(), 1, "one closed series polygon");
        assert!(closed[0].fill.is_none(), "standard radar is unfilled");
        assert_eq!(closed[0].points.len(), s.len(), "n vertices");
        let rings = ops
            .iter()
            .filter(|o| matches!(o, DrawOp::Ellipse(e) if e.fill.is_none()))
            .count();
        assert!(rings >= 1, "at least one grid ring, got {rings}");
        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Compass"), "title");
        for (cat, _) in &s {
            assert!(
                texts.iter().any(|t| t == cat),
                "missing category rim label {cat} in {texts:?}"
            );
        }
        assert!(texts.iter().any(|t| t == "0"), "radial scale zero label");
    }

    /// `show_labels = false` suppresses per-vertex value labels while keeping rim labels and title.
    #[test]
    fn show_labels_false_omits_value_labels() {
        let s = series();
        let ops = radar_chart(
            &ChartCtx::test(rect(), "Compass", AxisTitles::default(), false),
            &s,
        );
        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Compass"));
        assert!(texts.iter().any(|t| t == "East"));
        assert!(!texts.iter().any(|t| t == "27"));
    }
}
