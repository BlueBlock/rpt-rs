//! Histogram chart (graph type code 15): the frequency distribution of one value series, binned into
//! nice equal-width ranges over the data's span, one bar per populated bin whose height is the count
//! of values that fall in it. The value axis is the frequency count; the category axis is the nice
//! round bin boundaries.

#[cfg(test)]
use super::common::AxisTitles;
use super::common::{
    compute_frame, emit_value_axis, fmt_val, nice_scale, nice_scale_max_divs, value_frac,
    value_label, ChartCtx, ChartText, AXIS, LABEL, PALETTE,
};
use rpt_model::{Rect, Twips};
use rpt_pages::{DrawOp, LineOp, Point, RectOp, Stroke, TextAlign, TextRun};

/// Maximum divisions on the histogram's frequency (Y) axis (5..=6 ticks, matching the native
/// engine's 0/2/4/6/8/10 ladder for a max count of 9).
const MAX_FREQ_DIVISIONS: f64 = 6.0;

/// Choose nice round bin boundaries `(bin_min, bin_width, bin_count)` covering `values`.
///
/// For non-negative data (`min >= 0`), the histogram anchors at `0` and uses [`nice_scale`] on
/// `max` so the bin edges land on clean round numbers (e.g. `3..59` → `0, 10, 20, 30, 40, 50, 60`).
/// When negative values are present, the span is scaled with [`nice_scale`] and floored/ceiled to
/// multiples of the step.
fn nice_histogram_bins(values: &[f64]) -> (f64, f64, usize) {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &v in values {
        if v.is_finite() {
            min = min.min(v);
            max = max.max(v);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return (0.0, 1.0, 1);
    }
    if min >= 0.0 {
        if max > 0.0 {
            let (nice_max, step) = nice_scale(max);
            let bins = (nice_max / step).round().max(1.0) as usize;
            (0.0, step, bins)
        } else {
            (0.0, 1.0, 1)
        }
    } else {
        let span = if max > min { max - min } else { 1.0 };
        let (_, step) = nice_scale(span);
        let bin_min = (min / step).floor() * step;
        let bin_max = (max / step).ceil() * step;
        let bins = ((bin_max - bin_min) / step).round().max(1.0) as usize;
        (bin_min, step, bins)
    }
}

/// Build the draw-ops for a histogram of `values` binned into nice equal-width ranges (or into an
/// explicit `explicit_bins` count when `Some`): the shared value-axis frame (the value axis being
/// the bin frequency), one bar per populated bin, and the bin-boundary labels along the category
/// axis. `show_labels` gates the per-bar frequency labels. Returns an empty vec when there are no
/// finite values or zero bins.
pub(crate) fn histogram_chart(
    cx: &ChartCtx,
    values: &[f64],
    explicit_bins: Option<usize>,
) -> Vec<DrawOp> {
    let finite_vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite_vals.is_empty() || explicit_bins == Some(0) {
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

    let (bin_min, width, bins) = match explicit_bins {
        Some(n) => {
            let min = finite_vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = finite_vals
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let w = if max > min {
                (max - min) / n as f64
            } else {
                1.0
            };
            (min, w, n)
        }
        None => nice_histogram_bins(&finite_vals),
    };

    let mut counts = vec![0u32; bins];
    for &v in &finite_vals {
        let idx = if width > 0.0 {
            (((v - bin_min) / width).floor().max(0.0) as usize).min(bins - 1)
        } else {
            0
        };
        counts[idx] += 1;
    }

    // The value axis is the frequency; label each slot by its bin's lower boundary.
    let series: Vec<(String, f64)> = counts
        .iter()
        .enumerate()
        .map(|(i, c)| (fmt_val(bin_min + i as f64 * width), *c as f64))
        .collect();
    let mut ops: Vec<DrawOp> = Vec::new();
    let mut f = compute_frame(style, rect, title, axis_titles, &series);
    let max_count = counts.iter().copied().max().unwrap_or(0) as f64;
    let (freq_max, freq_step) = nice_scale_max_divs(max_count, MAX_FREQ_DIVISIONS);
    f.max_val = freq_max;
    f.step = freq_step;
    // Snap the plot's right edge to the last bin boundary so gridlines and the top/right frame
    // lines align cleanly with the final bin edge.
    f.plot_right = f.plot_left + bins as i32 * f.slot;
    emit_value_axis(style, &mut ops, &f, rect, title, axis_titles, &src);

    // Close the top and right edges of the plot frame so the histogram sits inside a boxed plot.
    let frame_stroke = Stroke {
        color: AXIS,
        width: Twips(15),
        style: rpt_pages::LineStyle::Single,
    };
    let plot_top = f.plot_top();
    ops.push(DrawOp::Line(LineOp {
        from: Point {
            x: Twips(f.plot_left),
            y: Twips(plot_top),
        },
        to: Point {
            x: Twips(f.plot_right),
            y: Twips(plot_top),
        },
        stroke: frame_stroke,
        source: src(),
    }));
    ops.push(DrawOp::Line(LineOp {
        from: Point {
            x: Twips(f.plot_right),
            y: Twips(plot_top),
        },
        to: Point {
            x: Twips(f.plot_right),
            y: Twips(f.plot_bottom),
        },
        stroke: frame_stroke,
        source: src(),
    }));

    // One bar per populated bin, cycling the base palette by bin index (empty bins draw nothing).
    let bar_w = (f.slot * 4 / 5).max(15);
    let stride = f.cats.stride;
    for (i, &count) in counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let h = ((value_frac(count as f64, f.max_val) * f.plot_h as f64) as i32).max(1);
        let bx = f.plot_left + i as i32 * f.slot + (f.slot - bar_w) / 2;
        let by = f.plot_bottom - h;
        ops.push(DrawOp::Rect(RectOp {
            bounds: Rect {
                left: Twips(bx),
                top: Twips(by),
                width: Twips(bar_w),
                height: Twips(h),
            },
            fill: Some(PALETTE[i % PALETTE.len()].into()),
            stroke: None,
            corner_radius: Twips(0),
            source: src(),
        }));
        if show_labels {
            ops.push(value_label(
                style,
                bx + bar_w / 2,
                (by - 230).max(plot_top),
                &fmt_val(count as f64),
                LABEL,
                &src,
            ));
        }
    }

    // Bin-boundary labels at each slot's left edge, plus the final upper boundary (thinned when the
    // bin count is dense).
    let boundary = |i: usize| -> DrawOp {
        DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(f.plot_left + i as i32 * f.slot - f.slot / 2),
                top: Twips(f.plot_bottom + 30),
                width: Twips(f.slot),
                height: Twips(f.cat_h),
            },
            text: fmt_val(bin_min + i as f64 * width),
            font: style.font(ChartText::GroupLabel),
            color: LABEL,
            align: TextAlign::Center,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: src(),
        })
    };
    for i in 0..=bins {
        if i % stride == 0 {
            ops.push(boundary(i));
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

    #[test]
    fn empty_values_yield_no_ops() {
        assert!(histogram_chart(
            &ChartCtx::test(rect(), "T", AxisTitles::default(), false),
            &[],
            None
        )
        .is_empty());
    }

    /// Automatic binning over values spanning 3..59 yields six nice 10-wide bins (0..60), omits
    /// empty bins instead of drawing 1-twip stubs, and puts frequency ticks on a 0/2/4/6/8/10 scale.
    #[test]
    fn auto_bins_use_nice_round_boundaries_and_skip_empty_bins() {
        // Mirrors a 25-point distribution across [0,60] with bin counts [6, 8, 9, 1, 0, 1].
        let mut values = Vec::new();
        values.extend([3.0, 3.0, 4.0, 7.0, 8.0, 9.0]);
        values.extend([11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0]);
        values.extend([21.0, 21.0, 22.0, 23.0, 24.0, 25.0, 26.0, 27.0, 28.0]);
        values.push(39.0);
        values.push(59.0);

        let ops = histogram_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), false),
            &values,
            None,
        );
        let bars: Vec<&RectOp> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Rect(r) => Some(r),
                _ => None,
            })
            .collect();
        // Bin 4 ([40, 50)) is empty, so only the 5 populated bins emit bars.
        assert_eq!(bars.len(), 5, "empty bin emits no bar");
        // Populated bars keep their bin-indexed palette color (bin 5 uses PALETTE[5], not [4]).
        assert_eq!(bars[4].fill, Some(PALETTE[5].into()));

        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        for expected in ["0", "10", "20", "30", "40", "50", "60"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing nice bin boundary {expected}: {texts:?}"
            );
        }
        // Max bin count is 9 → frequency ticks 0, 2, 4, 6, 8, 10 (no odd ticks).
        for expected in ["2", "4", "6", "8", "10"] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing frequency tick {expected}: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|t| t == "9"),
            "frequency axis uses step 2 (not 1): {texts:?}"
        );
    }

    /// Populated bars ascend left-to-right across the nice bins; bin 0 holds the two low values and
    /// is taller than the single-value bins.
    #[test]
    fn bins_values_into_ascending_bars() {
        let values = vec![1.0, 5.0, 35.0, 65.0, 69.0];
        let ops = histogram_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), false),
            &values,
            None,
        );
        let bars: Vec<&RectOp> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Rect(r) => Some(r),
                _ => None,
            })
            .collect();
        // 0..70 in 10-wide bins: [1,5] in bin 0 (count 2), [35] in bin 3 (count 1), [65,69] in bin 6 (count 2).
        assert_eq!(bars.len(), 3, "only the three populated bins draw bars");
        let lefts: Vec<i32> = bars.iter().map(|b| b.bounds.left.0).collect();
        assert!(
            lefts.windows(2).all(|w| w[0] < w[1]),
            "bars ascend: {lefts:?}"
        );
        assert!(
            bars[0].bounds.height.0 > bars[1].bounds.height.0,
            "count-2 bin is taller than count-1 bin"
        );
    }

    /// With "show value" on, a per-bar frequency label is drawn for a populated bin.
    #[test]
    fn show_labels_true_draws_frequency() {
        let values = vec![1.0, 2.0, 3.0];
        let ops = histogram_chart(
            &ChartCtx::test(rect(), "", AxisTitles::default(), true),
            &values,
            Some(3),
        );
        let texts: Vec<String> = ops
            .iter()
            .filter_map(|o| match o {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        // Three values spread across three bins → each bin count is 1; the frequency label "1" shows.
        assert!(
            texts.contains(&"1".to_string()),
            "frequency label present: {texts:?}"
        );
    }
}
