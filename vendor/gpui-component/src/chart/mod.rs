mod area_chart;
mod bar_chart;
mod candlestick_chart;
mod line_chart;
mod pie_chart;
mod radar_chart;
mod sankey_chart;

pub use area_chart::AreaChart;
pub use bar_chart::BarChart;
pub use candlestick_chart::CandlestickChart;
pub use line_chart::LineChart;
pub use pie_chart::PieChart;
pub use radar_chart::{RadarChart, RadarLabel};
pub use sankey_chart::{SankeyChart, SankeyLabel};

use std::hash::Hash;

use gpui::{App, Hsla, Pixels, SharedString, TextAlign, Window, px};
use gpui_base::Spring;

use crate::{
    ActiveTheme,
    plot::{
        AxisText,
        label::measure_text_width,
        scale::{Scale, ScaleBand, ScalePoint},
    },
};

/// The space between the far end of the value axis of a `LineChart` or a
/// vertical `BarChart` and the edge of the chart, in pixels. See
/// [`BarChart::value_end_padding`] for when a bar chart reserves more.
pub const VALUE_END_PAD: f32 = 10.;

/// Tick positions along the value axis, dividing it into `steps` even intervals.
///
/// Runs from `far` (the value domain's maximum) through `baseline` (its minimum)
/// inclusive, so the result holds `steps + 1` positions and the last one is the
/// baseline.
pub fn value_tick_positions(far: f32, baseline: f32, steps: usize) -> Vec<f32> {
    (0..=steps)
        .map(|i| far + (baseline - far) * i as f32 / steps as f32)
        .collect()
}

/// The smallest horizontal space between two adjacent category labels.
pub(crate) const LABEL_MIN_GAP: f32 = 8.;

/// The most labels measured to size the category-axis stride. Larger data
/// sets are sampled evenly; the first and last labels are always measured.
const LABEL_MEASURE_SAMPLE: usize = 64;

/// Measure the widest category label, sampling at most
/// [`LABEL_MEASURE_SAMPLE`] labels evenly across `data`.
pub(crate) fn max_category_label_width<T, X>(
    data: &[T],
    x_fn: &dyn Fn(&T) -> X,
    font_size: f32,
    window: &mut Window,
) -> f32
where
    X: Into<SharedString>,
{
    let len = data.len();
    if len == 0 {
        return 0.;
    }
    let sample = len.min(LABEL_MEASURE_SAMPLE);
    let mut widest = 0_f32;
    let mut last_ix = usize::MAX;
    for k in 0..sample {
        // Spread `sample` indices over `0..len`, including both ends.
        let ix = if sample == 1 {
            0
        } else {
            k * (len - 1) / (sample - 1)
        };
        if ix == last_ix {
            continue;
        }
        last_ix = ix;
        let text: SharedString = x_fn(&data[ix]).into();
        widest = widest.max(measure_text_width(&text, px(font_size), window));
    }
    widest
}

/// The label stride at which category labels `spacing` pixels apart do not
/// overlap. Never less than `min_stride` (the caller's `tick_margin`) or 1.
pub(crate) fn fit_label_stride(max_label_width: f32, spacing: f32, min_stride: usize) -> usize {
    let min_stride = min_stride.max(1);
    if !(spacing > 0.) || !max_label_width.is_finite() || max_label_width <= 0. {
        return min_stride;
    }
    let needed = ((max_label_width + LABEL_MIN_GAP) / spacing).ceil();
    if needed.is_finite() && needed >= 1. {
        min_stride.max(needed.min(usize::MAX as f32) as usize)
    } else {
        min_stride
    }
}

/// Clamp the centre `x` of a centred label `width` pixels wide so the label
/// stays inside `0..extent`. A label wider than `extent` is centred.
pub(crate) fn clamp_centered_label_x(x: f32, width: f32, extent: f32) -> f32 {
    let half = width / 2.;
    if width >= extent {
        extent / 2.
    } else {
        x.clamp(half, extent - half)
    }
}

/// The spring a chart's pointer — the crosshair, highlight band or hover dot —
/// follows the hovered datum with.
///
/// A pointer chases the cursor across neighbouring data, so it has to arrive
/// well within the time the cursor takes to reach the next datum: ECharts moves
/// its axis pointer over 200 ms on an exponential ease-out, which is most of
/// the way there in the first third. The fast tier as a critically damped
/// response lands in the same place, and the tolerance is sub-pixel so the
/// spring rests once nothing visible moves.
pub(crate) fn pointer_spring(cx: &App) -> Spring {
    Spring::new(cx.theme().motion_tokens().duration_fast).with_epsilon(0.1)
}

/// The size of the dot marking the hovered data point.
pub(crate) const HOVER_DOT_SIZE: Pixels = px(8.);

/// The ring behind the hovered dot at full focus.
const HOVER_HALO_SIZE: f32 = 20.;

/// The ring behind a hovered dot, growing out of the dot as the hover fades in.
pub(crate) fn hover_halo_size(focus: f32) -> Pixels {
    px(HOVER_HALO_SIZE * focus)
}

/// Build x-axis labels for point-based scales (`LineChart`, `AreaChart`).
///
/// Point scales place items at evenly spaced positions. The first label is
/// left-aligned, the last is right-aligned, and the rest are centered.
pub(crate) fn build_point_x_labels<T, X>(
    data: &[T],
    x_fn: &dyn Fn(&T) -> X,
    x_scale: &ScalePoint<X>,
    tick_margin: usize,
    font_size: f32,
    color: Hsla,
) -> Vec<AxisText>
where
    X: PartialEq + Into<SharedString>,
{
    let data_len = data.len();
    data.iter()
        .enumerate()
        .filter_map(|(i, d)| {
            if (i + 1) % tick_margin != 0 {
                return None;
            }
            x_scale.tick(&x_fn(d)).map(|x_tick| {
                let align = match i {
                    0 if data_len == 1 => TextAlign::Center,
                    0 => TextAlign::Left,
                    i if i == data_len - 1 => TextAlign::Right,
                    _ => TextAlign::Center,
                };
                // Call x_fn again to get an owned value for the label text.
                AxisText::new(x_fn(d).into(), x_tick, color)
                    .font_size(px(font_size))
                    .align(align)
            })
        })
        .collect()
}

/// Build axis labels for band-based scales (`BarChart`, `CandlestickChart`).
///
/// Band scales place items in evenly sized bands. The returned `tick`
/// coordinate is the centre of each band along the band axis; the caller
/// decides whether to feed the result to `PlotAxis::x_label` (vertical
/// charts) or `PlotAxis::y_label` (horizontal charts).
pub(crate) fn build_band_labels<T, X>(
    data: &[T],
    x_fn: &dyn Fn(&T) -> X,
    x_scale: &ScaleBand<X>,
    band_width: f32,
    tick_margin: usize,
    color: Hsla,
) -> Vec<AxisText>
where
    X: Eq + Hash + Into<SharedString>,
{
    data.iter()
        .enumerate()
        .filter_map(|(i, d)| {
            if (i + 1) % tick_margin != 0 {
                return None;
            }
            x_scale.tick(&x_fn(d)).map(|x_tick| {
                // Call x_fn again to get an owned value for the label text.
                AxisText::new(x_fn(d).into(), x_tick + band_width / 2., color)
                    .align(TextAlign::Center)
            })
        })
        .collect()
}

#[cfg(test)]
mod label_fit_tests {
    use super::{clamp_centered_label_x, fit_label_stride};

    #[test]
    fn stride_keeps_caller_minimum_when_labels_fit() {
        assert_eq!(fit_label_stride(30., 60., 1), 1);
        assert_eq!(fit_label_stride(30., 60., 3), 3);
        assert_eq!(fit_label_stride(30., 60., 0), 1);
    }

    #[test]
    fn stride_grows_until_labels_do_not_overlap() {
        // A 110 px label plus the 8 px gap needs 118 px; bands are 16 px apart.
        let stride = fit_label_stride(110., 16., 1);
        assert_eq!(stride, 8);
        assert!(stride as f32 * 16. >= 110. + 8.);
        assert!((stride - 1) as f32 * 16. < 110. + 8.);
    }

    #[test]
    fn stride_ignores_invalid_geometry() {
        assert_eq!(fit_label_stride(100., 0., 2), 2);
        assert_eq!(fit_label_stride(100., f32::NAN, 2), 2);
        assert_eq!(fit_label_stride(f32::INFINITY, 10., 2), 2);
        assert_eq!(fit_label_stride(0., 10., 2), 2);
    }

    #[test]
    fn edge_labels_stay_inside_the_chart() {
        // Last band centre near the right edge: the label moves left.
        assert_eq!(clamp_centered_label_x(395., 100., 400.), 350.);
        // First band centre near the left edge: the label moves right.
        assert_eq!(clamp_centered_label_x(5., 100., 400.), 50.);
        // A label that fits is not moved.
        assert_eq!(clamp_centered_label_x(200., 100., 400.), 200.);
        // A label wider than the chart is centred.
        assert_eq!(clamp_centered_label_x(10., 500., 400.), 200.);
    }
}
