use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, SharedString, Window,
    point, px,
};
use gpui_base::motion::spring;
use gpui_component_macros::IntoPlot;
use num_traits::{Num, ToPrimitive};

use crate::{
    ActiveTheme,
    plot::{
        Grid, PathCaches, Plot, PlotAxis, StrokeStyle,
        label::TEXT_SIZE,
        scale::{Scale, ScaleLinear, ScalePoint, Sealed},
        shape::Line,
        tooltip::{CrossLine, Dot, PlotHover, Tooltip, TooltipState},
        x_axis_gap,
    },
};

use super::{
    HOVER_DOT_SIZE, VALUE_END_PAD, build_point_x_labels, fit_label_stride, hover_halo_size,
    max_category_label_width, pointer_spring, value_tick_positions,
};

/// The hover a line chart paints, sampled once per frame in [`Plot::hover`].
#[derive(Clone, Copy)]
struct LineHover {
    /// Where the crosshair and the dot have slid to; the dot follows the line.
    dot: Point<Pixels>,
    /// How far the hover has faded in.
    focus: f32,
}

#[derive(IntoPlot)]
pub struct LineChart<T, X, Y>
where
    T: 'static,
    X: PartialEq + Into<SharedString> + 'static,
    Y: Copy + PartialOrd + Num + ToPrimitive + Sealed + 'static,
{
    data: Vec<T>,
    x: Option<Rc<dyn Fn(&T) -> X>>,
    y: Option<Rc<dyn Fn(&T) -> Y>>,
    stroke: Option<Hsla>,
    stroke_style: StrokeStyle,
    dot: bool,
    hover_dot: bool,
    tick_margin: usize,
    label_font_size: f32,
    x_axis: bool,
    grid: bool,
    id: Option<ElementId>,
    name: Option<SharedString>,
    hover: Option<LineHover>,
}

impl<T, X, Y> LineChart<T, X, Y>
where
    X: PartialEq + Into<SharedString> + 'static,
    Y: Copy + PartialOrd + Num + ToPrimitive + Sealed + 'static,
{
    pub fn new<I>(data: I) -> Self
    where
        I: IntoIterator<Item = T>,
    {
        Self {
            data: data.into_iter().collect(),
            stroke: None,
            stroke_style: Default::default(),
            dot: false,
            hover_dot: true,
            x: None,
            y: None,
            tick_margin: 1,
            label_font_size: TEXT_SIZE,
            x_axis: true,
            grid: true,
            id: None,
            name: None,
            hover: None,
        }
    }

    /// Enable an interactive hover tooltip (with crosshair and a data dot) for this chart.
    ///
    /// The `id` must be unique among sibling elements. Without it, the chart stays a
    /// non-interactive plot.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Set the series name shown in the hover tooltip row (e.g. "Desktop").
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn x(mut self, x: impl Fn(&T) -> X + 'static) -> Self {
        self.x = Some(Rc::new(x));
        self
    }

    pub fn y(mut self, y: impl Fn(&T) -> Y + 'static) -> Self {
        self.y = Some(Rc::new(y));
        self
    }

    pub fn stroke(mut self, stroke: impl Into<Hsla>) -> Self {
        self.stroke = Some(stroke.into());
        self
    }

    pub fn natural(mut self) -> Self {
        self.stroke_style = StrokeStyle::Natural;
        self
    }

    pub fn linear(mut self) -> Self {
        self.stroke_style = StrokeStyle::Linear;
        self
    }

    pub fn step_after(mut self) -> Self {
        self.stroke_style = StrokeStyle::StepAfter;
        self
    }

    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }

    /// Draw a dot on the hovered point, on top of its halo. Default is true.
    /// With `false`, only the halo marks the hovered point.
    pub fn hover_dot(mut self, hover_dot: bool) -> Self {
        self.hover_dot = hover_dot;
        self
    }

    pub fn tick_margin(mut self, tick_margin: usize) -> Self {
        self.tick_margin = tick_margin;
        self
    }

    /// Set the font size of the X-axis labels. The space below the plot
    /// grows with it. Default is [`TEXT_SIZE`].
    pub fn label_font_size(mut self, font_size: impl Into<Pixels>) -> Self {
        let font_size = font_size.into().as_f32();
        if font_size.is_finite() && font_size > 0. {
            self.label_font_size = font_size;
        }
        self
    }

    /// The height of the X-axis label band below the plot.
    fn axis_gap(&self) -> f32 {
        if self.x_axis {
            x_axis_gap(self.label_font_size)
        } else {
            0.
        }
    }

    /// Show or hide the x-axis line and labels.
    ///
    /// Default is true.
    pub fn x_axis(mut self, x_axis: bool) -> Self {
        self.x_axis = x_axis;
        self
    }

    pub fn grid(mut self, grid: bool) -> Self {
        self.grid = grid;
        self
    }

    /// Build the x (point) and y (linear) scales for the given bounds.
    ///
    /// Shared by `paint` and `tooltip_state` so the two stay in sync. Returns `None` when the
    /// x/y accessors have not been set.
    fn scales(&self, bounds: Bounds<Pixels>) -> Option<(ScalePoint<X>, ScaleLinear<Y>)> {
        let (x_fn, y_fn) = (self.x.as_ref()?, self.y.as_ref()?);

        let width = bounds.size.width.as_f32();
        let axis_gap = self.axis_gap();
        let height = bounds.size.height.as_f32() - axis_gap;

        let x = ScalePoint::new(self.data.iter().map(|v| x_fn(v)).collect(), vec![0., width]);
        // Y scale, ensure start from 0 and keep a non-zero span for all-zero series.
        let mut y_domain: Vec<Y> = self
            .data
            .iter()
            .map(|v| y_fn(v))
            .chain(Some(Y::zero()))
            .collect();
        if y_domain.iter().all(|v| v.is_zero()) {
            y_domain.push(Y::one());
        }
        let y = ScaleLinear::new(y_domain, vec![height, VALUE_END_PAD]);

        Some((x, y))
    }
}

impl<T, X, Y> Plot for LineChart<T, X, Y>
where
    X: PartialEq + Into<SharedString> + 'static,
    Y: Copy + PartialOrd + Num + ToPrimitive + Sealed + 'static,
{
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let (Some(x_fn), Some(y_fn)) = (self.x.as_ref(), self.y.as_ref()) else {
            return;
        };
        let Some((x, y)) = self.scales(bounds) else {
            return;
        };

        let axis_gap = self.axis_gap();
        let height = bounds.size.height.as_f32() - axis_gap;

        // Draw X axis
        let mut axis = PlotAxis::new().stroke(cx.theme().border);
        if self.x_axis {
            // Thin the labels so that they do not overlap at the current width.
            let spacing = match (self.data.first(), self.data.get(1)) {
                (Some(a), Some(b)) => match (x.tick(&x_fn(a)), x.tick(&x_fn(b))) {
                    (Some(ta), Some(tb)) => (tb - ta).abs(),
                    _ => 0.,
                },
                _ => 0.,
            };
            let stride = fit_label_stride(
                max_category_label_width(&self.data, x_fn.as_ref(), self.label_font_size, window),
                spacing,
                self.tick_margin,
            );
            let labels = build_point_x_labels(
                &self.data,
                x_fn.as_ref(),
                &x,
                stride,
                self.label_font_size,
                cx.theme().muted_foreground,
            );
            axis = axis.x(height).x_label(labels);
        }
        axis.paint(&bounds, window, cx);

        // Draw grid at the ticks of the value scale, without the line at the
        // baseline.
        if self.grid {
            let mut ticks = value_tick_positions(VALUE_END_PAD, height, 4);
            ticks.pop();
            Grid::new()
                .y(ticks)
                .stroke(cx.theme().border)
                .dash_array(&[px(4.), px(2.)])
                .paint(&bounds, window);
        }

        // Draw line
        let stroke = self.stroke.unwrap_or(cx.theme().chart_2);
        let x_fn = x_fn.clone();
        let y_fn = y_fn.clone();
        let mut line = Line::new()
            .data(&self.data)
            .x(move |d| x.tick(&x_fn(d)))
            .y(move |d| y.tick(&y_fn(d)))
            .stroke(stroke)
            .stroke_style(self.stroke_style)
            .stroke_width(2.);

        if self.dot {
            line = line.dot().dot_size(8.).dot_fill_color(stroke);
        }

        // An identified chart keeps its stroke tessellated across frames; without
        // an id, sibling charts would share one cache slot and thrash it.
        if self.id.is_some() {
            let caches = PathCaches::for_paint("line", window, cx);
            caches.update(cx, |caches, _| {
                line.paint_cached(&bounds, caches.slot(0), window);
            });
        } else {
            line.paint(&bounds, window);
        }
    }

    fn id(&self) -> Option<ElementId> {
        self.id.clone()
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _cx: &App,
    ) -> Option<TooltipState> {
        let (x_fn, y_fn) = (self.x.as_ref()?, self.y.as_ref()?);
        let (x, y) = self.scales(bounds)?;

        // Ignore the x-axis label gutter so hovering the labels doesn't show a tooltip.
        let axis_gap = self.axis_gap();
        if position.y.as_f32() > bounds.size.height.as_f32() - axis_gap {
            return None;
        }

        let index = x.least_index(position.x.as_f32());
        let d = self.data.get(index)?;
        let x_tick = x.tick(&x_fn(d))?;
        let y_tick = y.tick(&y_fn(d))?;

        Some(TooltipState::new(
            index,
            point(px(x_tick), position.y),
            vec![point(px(x_tick), px(y_tick))],
        ))
    }

    fn hover(&mut self, hover: Option<&PlotHover>, window: &mut Window, cx: &mut App) {
        self.hover = hover.and_then(|hover| {
            // The crosshair and dot slide along the line to the hovered point; on the
            // first hovered frame they adopt it instead of travelling from where the
            // last hover ended.
            let target = *hover.state().dots.first()?;
            let policy = pointer_spring(cx).with_travel(!hover.is_entering());
            let dot = point(
                spring(("line-chart", "x"), target.x, policy, window, cx),
                spring(("line-chart", "y"), target.y, policy, window, cx),
            );
            Some(LineHover {
                dot,
                focus: hover.focus(),
            })
        });
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let (x_fn, y_fn) = (self.x.as_ref()?, self.y.as_ref()?);
        let d = self.data.get(state.index)?;
        let title: SharedString = x_fn(d).into();
        let value = y_fn(d).to_f64()?;
        let stroke = self.stroke.unwrap_or(cx.theme().chart_2);
        let name = self.name.clone().unwrap_or_default();

        // Where the hover has slid to this frame; the data point itself, in full
        // focus, before the first `hover` sample.
        let (dot, focus) = match self.hover {
            Some(hover) => (hover.dot, hover.focus),
            None => (*state.dots.first()?, 1.),
        };

        Some(
            // Follow the cursor; the crosshair and dot stay snapped to the data point.
            Tooltip::new(cursor, bounds.size)
                .gap(px(8.))
                // Confine the crosshair to the plot area so it doesn't cross the x-axis.
                .cross_line(
                    CrossLine::new(point(dot.x, state.cross_line.y))
                        .height(bounds.size.height.as_f32() - self.axis_gap()),
                )
                .dots(Some(
                    Dot::new(dot)
                        .size(HOVER_DOT_SIZE)
                        .halo(hover_halo_size(focus))
                        .marker(self.hover_dot)
                        .stroke(cx.theme().background)
                        .fill(stroke),
                ))
                .title(title)
                .row(stroke, name, format!("{}", value))
                .into_any_element(),
        )
    }
}
