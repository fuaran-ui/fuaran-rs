//! What a reader may drag on a chart (Phase 3129, WIRE_FORMAT §3.6.50): which of a chart's
//! `handles` can be dragged, and where each rests on the data.
//!
//! This host's pages are static, so a chart is drawn AT REST: each handle's line at its
//! resting value, on an axis that reaches both its ends, and `Drawing.handles` saying where
//! each stands and on what scale. A value that is in state is not read.

use super::chart_lowering::{draws_time_axis, is_time_scale, place_on, time_place};
use crate::wire::{
    ChartAnnotation, ChartAnnotationX, ChartHandle, ChartHandleMove, ChartKind, ChartSeriesAxis,
    ChartSeriesKind, ChartSeriesSpec, ChartSpec, ChartXScale, ChartYScale, DrawingScale,
    DrawingScaleKind, Orientation, TextSource,
};

/// How near a pointer must be to a chart's handle: a target of 24 units across, which a live
/// page never lets fall below 24 CSS pixels.
pub(super) const HIT_RADIUS: f64 = 12.0;

const NO_LOGARITHM: &str = "moves down to zero or below, which a logarithmic axis has no place for";

/// A chart's two value scales, left and right: as it states them to the validator, and as
/// they are drawn to the lowering.
#[derive(Clone, Copy)]
pub(crate) struct ValueScales<'a> {
    pub left: Option<&'a ChartYScale>,
    pub right: Option<&'a ChartYScale>,
}

impl<'a> ValueScales<'a> {
    pub(crate) fn stated(spec: &'a ChartSpec) -> Self {
        ValueScales {
            left: spec.y_scale.as_ref(),
            right: spec.y2_scale.as_ref(),
        }
    }

    const fn of(self, secondary: bool) -> Option<&'a ChartYScale> {
        if secondary { self.right } else { self.left }
    }

    const fn is_log(self, secondary: bool) -> bool {
        matches!(self.of(secondary), Some(ChartYScale::Log10))
    }
}

/// Whether a marker can stand on the chart's x axis: a time axis that is drawn as one.
fn has_time_axis(spec: &ChartSpec) -> bool {
    draws_time_axis(spec.kind, spec.x_scale)
        && spec.kind != ChartKind::Heatmap
        && !(spec.kind == ChartKind::Bar && matches!(spec.orientation, Orientation::Horizontal))
}

fn has_number_axis(spec: &ChartSpec) -> bool {
    match spec.kind {
        ChartKind::Histogram => true,
        ChartKind::Scatter => !is_time_scale(spec.x_scale),
        _ => false,
    }
}

/// The two ends a handle moves between, in its axis's own units; NaN for a date the axis
/// cannot place.
fn ends_of(spec: &ChartSpec, moves: &ChartHandleMove) -> (f64, f64) {
    match moves {
        ChartHandleMove::ReferenceLine { max, min, .. }
        | ChartHandleMove::ReferenceLineX { max, min, .. }
        | ChartHandleMove::Point { max, min, .. } => (*min, *max),
        ChartHandleMove::EventMarker { max, min, .. } => (place(spec, min), place(spec, max)),
    }
}

fn place(spec: &ChartSpec, iso: &str) -> f64 {
    time_place(spec.x_scale, iso).map_or(f64::NAN, |at| at as f64)
}

/// Where a handle that moves a line of its own rests; `None` for a value of the chart's.
fn rest_of(spec: &ChartSpec, moves: &ChartHandleMove) -> Option<f64> {
    match moves {
        ChartHandleMove::ReferenceLine { value, .. }
        | ChartHandleMove::ReferenceLineX { value, .. } => Some(*value),
        ChartHandleMove::EventMarker { at, .. } => Some(place(spec, at)),
        ChartHandleMove::Point { .. } => None,
    }
}

/// Why the chart has nothing a handle could move along.
fn place_problem(spec: &ChartSpec) -> Option<String> {
    match spec.kind {
        ChartKind::Pie
        | ChartKind::Donut
        | ChartKind::Heatmap
        | ChartKind::Treemap
        | ChartKind::Fan
        | ChartKind::Dumbbell
        | ChartKind::Waterfall => Some(format!(
            "has nothing to move on a {}",
            spec.kind.as_str().to_lowercase()
        )),
        ChartKind::BoxPlot => Some("has nothing to move on a box plot".to_string()),
        ChartKind::RangeBar => Some("has nothing to move on a range bar".to_string()),
        ChartKind::Sankey => Some("has nothing to move on a flow diagram".to_string()),
        ChartKind::Choropleth => Some("has nothing to move on a map".to_string()),
        ChartKind::NestedFunnel => Some("has nothing to move on a funnel".to_string()),
        ChartKind::Slope => Some("has nothing to move on a slope chart".to_string()),
        ChartKind::CorrespondenceMap => {
            Some("has nothing to move on a correspondence map".to_string())
        }
        _ if spec.facet_field.is_some() => {
            Some("cannot move on a faceted chart, which has an axis in every panel".to_string())
        }
        _ => None,
    }
}

/// Why the chart has not got the value a point's handle moves.
fn point_problem(
    spec: &ChartSpec,
    scales: ValueScales<'_>,
    earlier: &[ChartHandle],
    (column, x, least): (&str, &str, f64),
) -> Option<String> {
    let stated: Option<&ChartSeriesSpec> = spec
        .series
        .iter()
        .flatten()
        .find(|series| series.field == column);
    let known = match &spec.series {
        Some(_) => stated.is_some(),
        None => spec.y_fields.is_empty() || spec.y_fields.iter().any(|field| field == column),
    };
    if !known {
        return Some(format!(
            "moves a point of '{column}', which is no series of the chart"
        ));
    }
    let bars = matches!(spec.kind, ChartKind::Bar | ChartKind::Histogram);
    let secondary = stated.is_some_and(|s| s.axis == Some(ChartSeriesAxis::Secondary));
    let is_part = match stated {
        Some(s) => {
            let line = match s.kind {
                Some(mark) => mark == ChartSeriesKind::Line,
                None => !bars && spec.kind != ChartKind::Area,
            };
            (!line && (spec.stacked || s.stack_group.is_some())) || (spec.normalized && !secondary)
        }
        None => spec.stacked && matches!(spec.kind, ChartKind::Bar | ChartKind::Area),
    };
    if is_part {
        return Some(format!(
            "moves a point of '{column}', which is drawn as a part of a stack"
        ));
    }
    if scales.is_log(secondary) && least <= 0.0 {
        return Some(NO_LOGARITHM.to_string());
    }
    earlier
        .iter()
        .position(|other| {
            matches!(&other.moves, ChartHandleMove::Point { series, x: at, .. } if series == column && at == x)
        })
        .map(|i| format!("moves the point handles[{i}] moves"))
}

/// Why the chart has not got what the handle moves.
fn move_problem(
    spec: &ChartSpec,
    scales: ValueScales<'_>,
    earlier: &[ChartHandle],
    moves: &ChartHandleMove,
) -> Option<String> {
    let said = match moves {
        ChartHandleMove::ReferenceLine { min, .. } if scales.is_log(false) && *min <= 0.0 => {
            NO_LOGARITHM
        }
        ChartHandleMove::ReferenceLineX { .. } if !has_number_axis(spec) => {
            "moves a line along a numeric x axis, which this chart has not"
        }
        ChartHandleMove::EventMarker { .. } if !has_time_axis(spec) => {
            "moves a marker along an x axis of dates or instants, which this chart has not"
        }
        ChartHandleMove::Point { .. } if spec.kind == ChartKind::Histogram => {
            "moves a histogram's bar, whose value belongs to its bin"
        }
        ChartHandleMove::Point { min, series, x, .. } => {
            return point_problem(spec, scales, earlier, (series, x, *min));
        }
        _ => return None,
    };
    Some(said.to_string())
}

fn ends_problem(spec: &ChartSpec, moves: &ChartHandleMove) -> Option<String> {
    let (least, most) = ends_of(spec, moves);
    let said = if least.is_nan() || most.is_nan() || least >= most {
        "moves between two ends that are not in order; min must be below max"
    } else if rest_of(spec, moves).is_some_and(|rest| !(least..=most).contains(&rest)) {
        "rests outside the two ends it moves between"
    } else {
        return None;
    };
    Some(said.to_string())
}

/// Why the handle's value has nowhere to be held.
fn held_problem(spec: &ChartSpec, earlier: &[ChartHandle], handle: &ChartHandle) -> Option<String> {
    let key = handle.state_key.as_str();
    if matches!(&handle.label, TextSource::Literal(label) if label.trim().is_empty()) {
        return Some("has an empty label, which is the name a reader is told".to_string());
    }
    if key.trim().is_empty() {
        let said = "declares an empty stateKey; name the State key its value is held under";
        return Some(said.to_string());
    }
    if key.starts_with(crate::render::HOST_RESERVED_STATE_PREFIX) {
        return Some(format!(
            "declares stateKey '{key}'; a key under 'host.' is the host's own, so a reader's gesture would be refused"
        ));
    }
    if [&spec.viewport_state_key, &spec.brush_state_key]
        .iter()
        .any(|held| held.as_deref() == Some(key))
    {
        return Some(format!(
            "holds its value under '{key}', where the chart holds a stretch of its x axis"
        ));
    }
    if let Some(step) = handle.step {
        if step.is_nan() || step <= 0.0 || step.is_infinite() {
            return Some("declares a step that is not above zero".to_string());
        }
        let in_days = matches!(handle.moves, ChartHandleMove::EventMarker { .. })
            && spec.x_scale == Some(ChartXScale::Temporal);
        if in_days && step.fract() != 0.0 {
            return Some("declares a step that is not a whole number of days".to_string());
        }
    }
    earlier
        .iter()
        .position(|other| other.state_key == key)
        .map(|i| {
            format!("holds its value under '{key}', as handles[{i}] does; give each its own key")
        })
}

/// Why the chart's `index`th handle cannot be dragged, in words that follow `handles[n]`, or
/// `None` where it can. The validator refuses what this names (`FUARAN217`) and the lowering
/// draws no handle for it, so the two agree.
pub(crate) fn handle_problem(
    spec: &ChartSpec,
    scales: ValueScales<'_>,
    index: usize,
) -> Option<String> {
    let handle = spec.handles.get(index)?;
    let earlier = &spec.handles[..index];
    place_problem(spec)
        .or_else(|| move_problem(spec, scales, earlier, &handle.moves))
        .or_else(|| ends_problem(spec, &handle.moves))
        .or_else(|| held_problem(spec, earlier, handle))
}

/// Why a place on a drawing handle's scale cannot be turned back into a value (`FUARAN216`),
/// or `None` where it can. `least` is the lower of the axis's bounds.
pub(crate) fn scale_problem(
    scale: &DrawingScale,
    least: Option<f64>,
    axis: &str,
) -> Option<String> {
    let kind = &scale.kind;
    let has_place_for = |v: f64| v.is_finite() && (*kind != DrawingScaleKind::Log10 || v > 0.0);
    let along = |v: f64| match kind {
        DrawingScaleKind::Log10 => place_on(Some(&ChartYScale::Log10), v),
        DrawingScaleKind::SymLog { linear_threshold } => {
            let linear_threshold = *linear_threshold;
            place_on(Some(&ChartYScale::SymLog { linear_threshold }), v)
        }
        _ => v,
    };
    let threshold = match kind {
        DrawingScaleKind::SymLog { linear_threshold } => *linear_threshold,
        _ => 1.0,
    };
    let invertible = threshold.is_finite()
        && threshold > 0.0
        && has_place_for(scale.value_from)
        && has_place_for(scale.value_to)
        && scale.place_from.is_finite()
        && scale.place_to.is_finite()
        && scale.place_from != scale.place_to
        && along(scale.value_from) != along(scale.value_to);
    if !invertible {
        let said =
            "it needs two different values, each of which it can place, at two different places";
        return Some(said.to_string());
    }
    least
        .filter(|least| !has_place_for(*least))
        .map(|_| format!("it has no place for the lower of its {axis}Bounds"))
}

/// A chart's handle found on the data it moves.
pub(super) struct DrawnHandle<'a> {
    /// Its place in `ChartSpec.handles`.
    pub index: usize,
    pub handle: &'a ChartHandle,
    /// The series and the row of the value it moves; `None` for a line of its own.
    pub point: Option<(usize, usize)>,
    /// Its two ends, and where it rests between them, in its axis's own units.
    pub least: f64,
    pub most: f64,
    pub rest: f64,
}

impl DrawnHandle<'_> {
    pub const fn on_x(&self) -> bool {
        matches!(
            self.handle.moves,
            ChartHandleMove::ReferenceLineX { .. } | ChartHandleMove::EventMarker { .. }
        )
    }

    pub const fn ends(&self) -> [f64; 2] {
        [self.least, self.most]
    }

    /// What its axis runs along, and so how its value is held.
    pub fn scale_kind(
        &self,
        x_scale: Option<ChartXScale>,
        value_scale: Option<&ChartYScale>,
    ) -> DrawingScaleKind {
        match (&self.handle.moves, value_scale) {
            (ChartHandleMove::ReferenceLineX { .. }, _) => DrawingScaleKind::Linear,
            (ChartHandleMove::EventMarker { at, .. }, _) => match x_scale {
                Some(ChartXScale::Instant) => {
                    let zone = at.get(16..).unwrap_or_default();
                    let zoned = zone.ends_with('Z') || zone.contains(['+', '-']);
                    DrawingScaleKind::Instant { zoned }
                }
                _ => DrawingScaleKind::Day,
            },
            (_, Some(ChartYScale::Log10)) => DrawingScaleKind::Log10,
            (_, Some(ChartYScale::SymLog { linear_threshold })) => DrawingScaleKind::SymLog {
                linear_threshold: *linear_threshold,
            },
            _ => DrawingScaleKind::Linear,
        }
    }
}

/// Each of a chart's handles that can be dragged and that moves something the chart draws: a
/// value the rows have not got, or have as missing, has none, and widens nothing.
pub(super) fn drawn_handles<'a>(
    spec: &'a ChartSpec,
    scales: ValueScales<'_>,
    categories: &[&str],
    value_of: impl Fn(&str, usize) -> Option<(usize, f64)>,
) -> Vec<DrawnHandle<'a>> {
    let row_at = |x: &str| {
        let at = has_time_axis(spec)
            .then(|| time_place(spec.x_scale, x))
            .flatten();
        categories.iter().position(|cell| match at {
            Some(_) => time_place(spec.x_scale, cell) == at,
            None => *cell == x,
        })
    };
    let drawn = |(index, handle): (usize, &'a ChartHandle)| {
        let (point, rest) = match (&handle.moves, rest_of(spec, &handle.moves)) {
            (_, Some(rest)) => (None, rest),
            (ChartHandleMove::Point { series, x, .. }, None) => {
                let row = row_at(x)?;
                let (j, value) = value_of(series, row)?;
                (Some((j, row)), value)
            }
            _ => return None,
        };
        let (least, most) = ends_of(spec, &handle.moves);
        Some(DrawnHandle {
            index,
            handle,
            point,
            least,
            most,
            rest: rest.max(least).min(most),
        })
    };
    spec.handles
        .iter()
        .enumerate()
        .filter(|(i, _)| handle_problem(spec, scales, *i).is_none())
        .filter_map(drawn)
        .collect()
}

/// The handles that move a line of their own, as the annotations that draw it, each at rest.
/// The line then has every rule an annotation has.
pub(super) fn handle_lines(drawn: &[DrawnHandle<'_>]) -> Vec<ChartAnnotation> {
    let line = |h: &DrawnHandle<'_>| {
        let label = Some(h.handle.label.clone());
        Some(match &h.handle.moves {
            ChartHandleMove::ReferenceLine { value, .. } => ChartAnnotation::ReferenceLine {
                value: *value,
                label,
            },
            ChartHandleMove::ReferenceLineX { value, .. } => ChartAnnotation::ReferenceLineX {
                value: *value,
                label,
            },
            ChartHandleMove::EventMarker { at, .. } => ChartAnnotation::EventMarker {
                at: ChartAnnotationX::Date(at.clone()),
                label,
            },
            ChartHandleMove::Point { .. } => return None,
        })
    };
    drawn.iter().filter_map(line).collect()
}
