//! Stock chart (graph type code 10): a vertical hi-lo bar per category over a currency-formatted
//! numeric value axis against a shaded plot frame. A High-Low subtype draws just the low→high bar;
//! a High-Low-Open-Close subtype adds a left open tick and a right close tick when open/close
//! series are bound. One slot per category (the report's group / the chart's own bucketing), the
//! low and high being that category's minimum and maximum of the bound value fields.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{
    category_label, compute_frame, emit_value_axis_styled, value_frac, AxisChrome, ChartCtx,
    PALETTE,
};
use rpt_model::{Color, Rect, Twips};
use rpt_pages::{DrawOp, LineOp, Point, RectOp, Stroke};

/// Light grey plot backdrop matching the native engine's stock-chart plot wall (`#d7d7d7`).
const STOCK_PLOT_BG: Color = Color {
    a: 255,
    r: 0xd7,
    g: 0xd7,
    b: 0xd7,
};

/// Medium-dark gridlines that stay crisp against [`STOCK_PLOT_BG`].
const STOCK_GRID: Color = Color {
    a: 255,
    r: 0x73,
    g: 0x73,
    b: 0x73,
};

/// One category's stock values: the low→high range, plus optional open/close ticks (present only for
/// the OHLC subtype when open/close bindings are supplied).
#[derive(Debug, Clone)]
pub(crate) struct StockPoint {
    pub(crate) label: String,
    pub(crate) high: f64,
    pub(crate) low: f64,
    /// Open value — a left tick when present (OHLC subtype).
    pub(crate) open: Option<f64>,
    /// Close value — a right tick when present (OHLC subtype).
    pub(crate) close: Option<f64>,
}

/// Build the draw-ops for a stock chart of `points` (one per category): a grey-filled boxed value
/// frame with currency-prefixed ticks, a solid vertical low→high bar for every category with a
/// non-zero span (`high > low`), and — for OHLC points — a left open tick and a right close tick.
/// Category labels are thinned like the other axis families. Returns an empty vec when there are
/// no points.
pub(crate) fn stock_chart(
    cx: &ChartCtx,
    points: &[StockPoint],
    currency_symbol: &str,
) -> Vec<DrawOp> {
    if points.is_empty() {
        return Vec::new();
    }
    let &ChartCtx {
        style,
        rect,
        title,
        axis_titles,
        ..
    } = cx;
    let src = || cx.src();
    let mut ops: Vec<DrawOp> = Vec::new();

    // The value scale reserves `points.len()` category slots and scales to the tallest high.
    let series: Vec<(String, f64)> = points.iter().map(|p| (p.label.clone(), p.high)).collect();
    let f = compute_frame(style, rect, title, axis_titles, &series);
    let chrome = AxisChrome {
        plot_fill: Some(STOCK_PLOT_BG),
        grid_color: STOCK_GRID,
        box_frame: true,
        tick_prefix: currency_symbol,
    };
    emit_value_axis_styled(style, &mut ops, &f, rect, title, axis_titles, &chrome, &src);
    let y_at = |v: f64| f.plot_bottom - (value_frac(v, f.max_val) * f.plot_h as f64) as i32;

    // Solid hi-lo bars roughly half the slot width (matching the native stock chart's bold bars).
    let bar_w = (f.slot / 2).clamp(45, 240);
    let tick = (bar_w / 2 + 45).max(60);
    let bar_fill = PALETTE[0];
    let stroke = Stroke {
        color: bar_fill,
        width: Twips(15),
        style: rpt_pages::LineStyle::Single,
    };
    let stride = f.cats.stride;
    for (i, p) in points.iter().enumerate() {
        let cx = f.plot_left + i as i32 * f.slot + f.slot / 2;
        let hy = y_at(p.high);
        let ly = y_at(p.low);
        // Only emit a vertical range bar when low < high; single-value slots (high == low) have
        // zero height and stay blank rather than drawing stray horizontal hairlines.
        if ly > hy {
            ops.push(DrawOp::Rect(RectOp {
                bounds: Rect {
                    left: Twips(cx - bar_w / 2),
                    top: Twips(hy),
                    width: Twips(bar_w),
                    height: Twips(ly - hy),
                },
                fill: Some(bar_fill.into()),
                stroke: None,
                corner_radius: Twips(0),
                source: src(),
            }));
        }
        // OHLC ticks: open on the left, close on the right.
        if let Some(open) = p.open {
            let oy = y_at(open);
            ops.push(DrawOp::Line(LineOp {
                from: Point {
                    x: Twips(cx - tick),
                    y: Twips(oy),
                },
                to: Point {
                    x: Twips(cx),
                    y: Twips(oy),
                },
                stroke,
                source: src(),
            }));
        }
        if let Some(close) = p.close {
            let cy = y_at(close);
            ops.push(DrawOp::Line(LineOp {
                from: Point {
                    x: Twips(cx),
                    y: Twips(cy),
                },
                to: Point {
                    x: Twips(cx + tick),
                    y: Twips(cy),
                },
                stroke,
                source: src(),
            }));
        }
        if i % stride == 0 {
            ops.push(category_label(style, &f, i as i32, &p.label, &src));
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

    fn hilo(label: &str, high: f64, low: f64) -> StockPoint {
        StockPoint {
            label: label.into(),
            high,
            low,
            open: None,
            close: None,
        }
    }

    /// Filter out the grey plot backdrop rect to leave only the data hi-lo bar rects.
    fn bar_rects(ops: &[DrawOp]) -> Vec<&RectOp> {
        ops.iter()
            .filter_map(|o| match o {
                DrawOp::Rect(r) if r.fill == Some(PALETTE[0].into()) => Some(r),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_points_yield_no_ops() {
        assert!(stock_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), false),
            &[],
            "$",
        )
        .is_empty());
    }

    /// A hi-lo point with `high > low` draws one vertical bar, a grey plot backdrop, and currency-
    /// prefixed Y-axis ticks. Flat `high == low` slots emit no stray bar.
    #[test]
    fn hilo_draws_vertical_bars_only_for_nonzero_spans_and_formats_currency_ticks() {
        let pts = vec![
            hilo("Jan", 200.0, 40.0),
            hilo("Feb", 120.0, 120.0),
            hilo("Mar", 180.0, 80.0),
        ];
        let ops = stock_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), false),
            &pts,
            "$",
        );
        // Plot backdrop fill is present.
        assert!(
            ops.iter()
                .any(|o| matches!(o, DrawOp::Rect(r) if r.fill == Some(STOCK_PLOT_BG.into()))),
            "expected grey plot backdrop rect"
        );
        // Only Jan and Mar have non-zero hi-lo spans; flat Feb draws no bar.
        let bars = bar_rects(&ops);
        assert_eq!(bars.len(), 2, "only non-zero spans draw bars");
        assert!(
            bars.iter().all(|b| b.bounds.height.0 > b.bounds.width.0),
            "hi-lo bars are vertical"
        );
        // Value-axis ticks carry the currency symbol.
        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "$0") && texts.iter().any(|t| t == "$200"),
            "currency-prefixed Y ticks expected: {texts:?}"
        );
    }

    /// The taller hi-lo range yields a taller bar than a narrow range.
    #[test]
    fn taller_range_makes_a_taller_bar() {
        let pts = vec![hilo("wide", 240.0, 0.0), hilo("narrow", 120.0, 100.0)];
        let ops = stock_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), false),
            &pts,
            "$",
        );
        let heights: Vec<i32> = bar_rects(&ops)
            .into_iter()
            .map(|r| r.bounds.height.0)
            .collect();
        assert!(
            heights[0] > heights[1],
            "wider range → taller bar: {heights:?}"
        );
    }

    /// An OHLC point adds an open tick (left) and a close tick (right) — two extra line segments per
    /// point beyond the boxed frame and gridlines.
    #[test]
    fn ohlc_adds_open_and_close_ticks() {
        let pts = vec![StockPoint {
            label: "Jan".into(),
            high: 200.0,
            low: 40.0,
            open: Some(60.0),
            close: Some(180.0),
        }];
        let ops = stock_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), false),
            &pts,
            "$",
        );
        let lines = ops.iter().filter(|o| matches!(o, DrawOp::Line(_))).count();
        let hilo_lines = {
            let h = vec![hilo("Jan", 200.0, 40.0)];
            stock_chart(
                &ChartCtx::test(rect(), "", AxisTitles::default(), false),
                &h,
                "$",
            )
            .iter()
            .filter(|o| matches!(o, DrawOp::Line(_)))
            .count()
        };
        assert_eq!(lines, hilo_lines + 2, "OHLC adds an open and a close tick");
    }
}
