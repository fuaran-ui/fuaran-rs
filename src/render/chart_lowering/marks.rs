//! Boxes, spans, tiles and flows (Phase 3130, D95, WIRE_FORMAT §3.6.51): `BoxPlot`, `RangeBar`,
//! `Treemap` and `Sankey`, whose marks are not a value a category. [`regions`] draws a fifth.
//!
//! [`mark_rows`](super::mark_rows) reads the rows and says what is wrong with them,
//! [`geometry`](super::geometry) places tiles, nodes and ribbons, and this module draws them. A
//! box plot and a range bar are drawn in the frame a `Bar` has, either way up, over one band a
//! group ([`LaneFrame`]), so their margins, labels, ticks and titles are its own. A treemap and
//! a flow diagram have no axis and take the whole width ([`PlainFrame`]).
//!
//! D95 states every constant below, and `chart-lowering/marks/` pins them for every host.

use super::geometry::{
    FlowNode, FlowRoom, Link, Rect, flow_in, from_greatest, from_least, sum_of, tiles_in,
};
use super::mark_rows::{
    Flow, Group, Lane, MarkRows, Span, Tile, ends_on_time, flow_nodes, mark_names, mark_values,
    read_mark_rows,
};
use super::*;
use crate::canonical::JVal;
use crate::wire::{ChartSpec, Orientation, SortDirection};
use std::collections::HashSet;

mod regions;

/// The ribbons of a flow diagram and the nodes they run between, past which its height can tell
/// none apart: the reference host's `ChartLimits.defaults`.
const MAX_FLOWS: usize = 1_000;
const MAX_FLOW_NODES: usize = 200;

/// A name as a summary says it.
fn said(name: &str) -> String {
    clamp_text(SUMMARY_MAX_NAME_CHARS, name)
}

/// "1 box", "2 boxes".
fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The same, and nothing for none.
fn some_of(count: usize, one: &str, many: &str) -> Option<String> {
    (count > 0).then(|| counted(count, one, many))
}

fn withheld_clause(count: usize) -> Option<String> {
    some_of(count, "value", "values").map(|words| format!("{words} {WITHHELD_WORD}"))
}

/// The style of a mark: the parts of its identity (`data-fuaran-mark`), the column first and
/// then what tells its marks apart; its readout; and its row's fact.
fn marked(id: &[&str], tip: &[&str], fact: Option<&str>, paint: DrawStyle) -> DrawStyle {
    let paint = DrawStyle {
        mark_id: Some(id.join("|")),
        ..paint
    };
    with_fact(fact, with_tip(tip.join(TIP_SEPARATOR), paint))
}

/// The first of `items` whose key is above every other's.
fn greatest<T>(items: &[T], key: impl Fn(&T) -> f64) -> Option<&T> {
    items
        .iter()
        .reduce(|held, next| if key(next) > key(held) { next } else { held })
}

/// The first of `items` whose key is below every other's.
fn least<T>(items: &[T], key: impl Fn(&T) -> f64) -> Option<&T> {
    greatest(items, |item| -key(item))
}

/// The ink words are written in on a mark of `fill`, a `#rrggbb` literal: black or white,
/// whichever stands out more. One of the two always clears WCAG's 4.5:1. The luminance is a
/// cubic within a hundredth of sRGB's own curve, so that every host reaches the same answer by
/// adding and multiplying.
fn ink_on(fill: &str) -> &'static str {
    let linear = |at: usize| {
        let channel = fill.get(at..at + 2);
        let channel = channel.and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let c = f64::from(channel.unwrap_or(0)) / 255.0;
        c * (c * (c * 0.305306011 + 0.682171111) + 0.012522878)
    };
    let level = 0.2126 * linear(1) + 0.7152 * linear(3) + 0.0722 * linear(5) + 0.05;
    // Black's own level is 0.05 and white's 1.05.
    if level * level < 1.05 * 0.05 {
        "#ffffff"
    } else {
        "#000000"
    }
}

// ── Whether the chart is drawn, and from what ────────────────────────────────

/// The rows in the declared `sortBy` order (D39), which a box plot and a range bar read: by the
/// row's present value in the sort column, and then the rows with none and every withheld one
/// as they came.
fn sorted_rows<'a>(spec: &ChartSpec, rows: &'a [JVal]) -> Vec<&'a JVal> {
    let sort = spec.sort_by.as_ref();
    let sort = sort.filter(|_| matches!(spec.kind, ChartKind::BoxPlot | ChartKind::RangeBar));
    let Some(sort) = sort else {
        return rows.iter().collect();
    };
    let key = |row: &JVal| present_value_of(row, &sort.field).filter(|_| !withheld_row(spec, row));
    let (present, missing): (Vec<&JVal>, Vec<&JVal>) =
        rows.iter().partition(|row| key(row).is_some());
    let keys: Vec<f64> = present.iter().filter_map(|row| key(row)).collect();
    let order = match sort.direction {
        SortDirection::Asc => from_least(&keys),
        SortDirection::Desc => from_greatest(&keys),
    };
    let ordered = order.into_iter().map(|at| present[at]);
    ordered.chain(missing).collect()
}

/// A value at or below zero on a logarithmic axis, column by column.
fn off_logarithm(spec: &ChartSpec, rows: &[&JVal]) -> Option<Refusal> {
    let columns = mark_values(spec);
    let mut unplaced = columns.iter().flat_map(|column| {
        let released = rows.iter().filter(|row| !withheld_row(spec, row));
        released.filter_map(move |row| {
            let v = present_value_of(row, column).filter(|v| *v <= 0.0)?;
            Some((column, row, v))
        })
    });
    let (column, row, v) = unplaced.next()?;
    let count = 1 + unplaced.count();
    let why = format!(
        "'{}' holds {} at '{}', and a logarithmic axis has no place for a value at or below \
         zero{}.",
        said(column),
        exact_value_text(spec.value_format.as_ref(), v),
        said(&text_of(row, &spec.x_field)),
        and_others(count)
    );
    Some(refused("non-positive-on-log", 0, count, why))
}

fn too_many_flows(read: &MarkRows) -> Option<Refusal> {
    let MarkRows::Flows { flows, .. } = read else {
        return None;
    };
    let (count, nodes) = (flows.len(), flow_nodes(flows).0.len());
    if count > MAX_FLOWS {
        let why = format!("{count} flows exceeds the limit of {MAX_FLOWS}.");
        return Some(refused("too-many-flows", MAX_FLOWS, count, why));
    }
    let why = format!("flows between {nodes} nodes exceeds the limit of {MAX_FLOW_NODES}.");
    (nodes > MAX_FLOW_NODES).then(|| refused("too-many-flow-nodes", MAX_FLOW_NODES, nodes, why))
}

/// What the rows hold, or why they are not drawn. What is wrong with them is said of the rows
/// as they came, as the validator reads them.
fn admitted(spec: &ChartSpec, form: &ChartForm, rows: &[JVal]) -> Result<MarkRows, Refusal> {
    if rows.len() > TABLE_MAX_POINTS {
        // The count is not said: the reference host stops at the first past the limit.
        let observed = TABLE_MAX_POINTS + 1;
        let why = format!("{observed} points exceeds the limit of {TABLE_MAX_POINTS}.");
        return Err(refused("too-many-points", TABLE_MAX_POINTS, observed, why));
    }
    let misshapen = |problem: String| refused("mark-shape", 0, 1, format!("the chart {problem}."));
    let as_they_came: Vec<&JVal> = rows.iter().collect();
    let read = read_mark_rows(spec, &as_they_came).map_err(misshapen)?;
    if let Some(refusal) = too_many_flows(&read) {
        return Err(refusal);
    }
    let ordered = sorted_rows(spec, rows);
    if matches!(form.y_scale, Some(ChartYScale::Log10))
        && let Some(refusal) = off_logarithm(spec, &ordered)
    {
        return Err(refusal);
    }
    if spec.sort_by.is_none() {
        return Ok(read);
    }
    read_mark_rows(spec, &ordered).map_err(misshapen)
}

/// [`read_chart`] for a chart drawn from its marks.
pub(super) fn read(spec: &ChartSpec, rows: &[JVal]) -> ChartReading {
    let form = chart_form(spec, &[], false);
    let (marks, refusal) = match admitted(spec, &form, rows) {
        Ok(read) => (Some(read), None),
        Err(refusal) => (None, Some(refusal)),
    };
    ChartReading {
        y_fields: Vec::new(),
        rows: Vec::new(),
        plotted: Vec::new(),
        normalized: false,
        form,
        refusal,
        facts: Vec::new(),
        marks,
    }
}

/// The data table: one row a row, the columns that name a mark and then those that say what it
/// is worth. A date stands as it is held.
pub(super) fn table(spec: &ChartSpec, rows: &[JVal], caption: TextSource) -> ChartTable {
    let (names, values) = (mark_names(spec), mark_values(spec));
    let cells = |row: &&JVal| -> Vec<String> {
        let value = |column: &&String| {
            if withheld_row(spec, row) {
                WITHHELD_WORD.to_string()
            } else if ends_on_time(spec) {
                text_of(row, column)
            } else {
                let format = spec.value_format.as_ref();
                present_value_of(row, column)
                    .map_or_else(String::new, |v| exact_value_text(format, v))
            }
        };
        let named = names.iter().map(|column| text_of(row, column));
        named.chain(values.iter().map(value)).collect()
    };
    let ordered = sorted_rows(spec, rows);
    ChartTable {
        caption,
        columns: names.iter().chain(&values).map(|c| (*c).clone()).collect(),
        rows: ordered.iter().take(TABLE_ROW_LIMIT).map(cells).collect(),
        row_count: rows.len(),
    }
}

/// One of the five kinds, drawn from what its rows hold.
pub(super) fn lower(
    spec: &ChartSpec,
    form: &ChartForm,
    read: &MarkRows,
    style: &ChartLowerStyle,
) -> (DrawingSpec, LayoutMeasures) {
    match read {
        MarkRows::Groups { groups, incomplete } => {
            lower_boxes(spec, form, style, groups, *incomplete)
        }
        MarkRows::Lanes { lanes, incomplete } => lower_spans(spec, form, style, lanes, *incomplete),
        MarkRows::Tiles {
            tiles,
            withheld,
            empty,
        } => lower_tiles(spec, tiles, *withheld, *empty),
        MarkRows::Flows {
            flows,
            withheld,
            empty,
        } => lower_flows(spec, flows, withheld, *empty),
        MarkRows::Places { places, unmatched } => regions::lower_regions(spec, places, *unmatched),
    }
}

// ── The frame a box plot and a range bar are drawn in ────────────────────────

/// How far the ends of an axis of dates stand beyond its first and last date, as a share of the
/// time between them: room for a milestone's mark at either.
const DATED_AXIS_ROOM: f64 = 0.025;

/// The least length of a span along its axis, in drawing units.
const SPAN_LEAST: f64 = 2.0;

/// How strongly a span is filled, so that two that overlap show that they do.
const SPAN_OPACITY: f64 = 0.8;

/// A milestone's mark: a square on its corner, this far across.
const MILESTONE_SIZE: f64 = 12.0;

/// How strongly a box is filled: its outline, its median and its whiskers are the ink's.
const BOX_OPACITY: f64 = 0.35;

/// An outlier's radius.
const OUTLIER_RADIUS: f64 = 3.0;

/// The most groups whose medians a summary names one by one.
const MEDIANS_NAMED: usize = 4;

/// A value axis of dates or instants: the calendar's ticks over the time the rows hold, and a
/// little room beyond each end that no tick stands in.
fn dated_axis(instants: bool, places: &[f64], style: &ChartLowerStyle) -> ValueAxis {
    let places: Vec<i64> = places.iter().map(|v| *v as i64).collect();
    let (lo, hi) = if instants {
        temporal::instant_domain(&places)
    } else {
        temporal::domain(&places)
    };
    // The step an x axis of time would take, or the next finer that ticks twice: one date alone
    // tells nobody how long anything is.
    let mut max_ticks = TARGET_TICK_COUNT as i64 + 1;
    let (step, ticks) = loop {
        let (step, ticks) = if instants {
            let step = temporal::choose_instant_step(max_ticks, lo, hi);
            (
                TimeStep::Instants(step),
                temporal::instant_ticks(step, lo, hi),
            )
        } else {
            let step = temporal::choose_step(max_ticks, lo, hi);
            (TimeStep::Days(step), temporal::ticks(step, lo, hi))
        };
        if ticks.len() >= 2 {
            break (step, ticks);
        }
        max_ticks += 1;
    };
    let room = (hi - lo) as f64 * DATED_AXIS_ROOM;
    let ticks = ticks.into_iter().map(|at| at as f64).collect();
    let domain = (lo as f64 - room, hi as f64 + room, 1.0, ticks);
    let unscaled = ChartLowerStyle {
        axis_unit_mode: ChartAxisUnitMode::Off,
        ..*style
    };
    ValueAxis {
        time_step: Some(step),
        shared_zero: false,
        ..axis_over(&unscaled, None, None, &None, domain)
    }
}

/// One band a name in the frame of a `Bar`, upright or across. Its marks are laid out upright:
/// `across` a band, and `along` the value axis.
struct LaneFrame {
    axis: ValueAxis,
    horizontal: bool,
    /// Where the value axis starts, and how far and which way it runs.
    from: f64,
    run: f64,
    /// Where the bands start, and how wide each is.
    lanes_from: f64,
    band: f64,
    /// How thick a mark is across its band.
    thickness: f64,
    shapes: Vec<Shape>,
    titles: Vec<Shape>,
    measures: LayoutMeasures,
}

impl LaneFrame {
    fn along(&self, v: f64) -> f64 {
        let place = |v: f64| place_on(self.axis.scale.as_ref(), v);
        let (lo, hi) = (place(self.axis.nice_lo), place(self.axis.nice_hi));
        r2(self.from + (place(v) - lo) / (hi - lo) * self.run)
    }

    fn centre_of(&self, lane: usize) -> f64 {
        centre_x_with(self.lanes_from, self.band, lane)
    }

    fn point(&self, across: f64, along: f64) -> DrawPoint {
        let (x, y) = if self.horizontal {
            (along, across)
        } else {
            (across, along)
        };
        DrawPoint { x, y }
    }

    fn line(&self, from: (f64, f64), to: (f64, f64), style: DrawStyle) -> Shape {
        let (a, b) = (self.point(from.0, from.1), self.point(to.0, to.1));
        Shape::Line {
            x1: a.x,
            y1: a.y,
            x2: b.x,
            y2: b.y,
            style,
        }
    }

    fn rectangle(&self, at: (f64, f64), thick: f64, long: f64, style: DrawStyle) -> Shape {
        let (at, size) = (self.point(at.0, at.1), self.point(thick, long));
        Shape::Rectangle {
            x: at.x,
            y: at.y,
            width: size.x,
            height: size.y,
            corner_radius: None,
            style,
        }
    }

    /// A lane something is withheld in (D38): the placeholder's outline over the whole axis,
    /// which is the same whatever is behind it.
    fn withheld(&self, column: &str, name: &str, centre: f64) -> Shape {
        let (a, b) = (self.along(self.axis.nice_lo), self.along(self.axis.nice_hi));
        let paint = DrawStyle {
            fill: Some(static_str("none")),
            ..style_stroke_ink(AXIS_OPACITY, 1.0)
        };
        self.rectangle(
            (r2(centre - self.thickness / 2.0), a.min(b)),
            self.thickness,
            r2((a - b).abs()),
            marked(&[column, name], &[name, WITHHELD_WORD], None, paint),
        )
    }

    /// The chart: the frame, the marks over it, and the titles.
    fn drawn(
        mut self,
        spec: &ChartSpec,
        clauses: &[String],
        marks: Vec<Shape>,
    ) -> (DrawingSpec, LayoutMeasures) {
        self.shapes.extend(marks);
        self.shapes.extend(self.titles);
        let summary = summary_of(clauses);
        (
            drawing(spec.title.as_ref(), self.shapes, Some(summary)),
            self.measures,
        )
    }
}

/// The frame of `names` over an axis holding `values`: its text, its axes and where its marks
/// stand.
fn lane_frame(
    spec: &ChartSpec,
    form: &ChartForm,
    style: &ChartLowerStyle,
    names: &[&str],
    values: &[f64],
) -> LaneFrame {
    let instants = matches!(form.y_scale, Some(ChartYScale::Instant));
    let utc = TextSource::Literal("UTC".to_string());
    let y_title = spec.y_title.as_ref().or(instants.then_some(&utc));
    // A `Bar` over the names with one series that has no column, and so no title of its own and
    // nothing to draw: the stages lay its axes out and draw no mark. It is given only what these
    // kinds read.
    let plotted = plotted_series(ChartKind::Bar, false, None, vec![column_series("")]);
    let rows = names.iter().map(|name| LowerRow {
        category: (*name).to_string(),
        x_value: 0.0,
        values: vec![None],
    });
    let rows: Vec<LowerRow> = rows.collect();
    let titles = ChartTitles {
        x_title: spec.x_title.as_ref(),
        y_title,
        subtitle: spec.subtitle.as_deref(),
        ..ChartTitles::default()
    };
    let form = ChartForm {
        y_scale: form.y_scale.clone(),
        ..ChartForm::default()
    };
    let input = ChartInput {
        kind: ChartKind::Bar,
        x_field: &spec.x_field,
        plotted: &plotted,
        normalized: false,
        facts: &[],
        title: spec.title.as_ref(),
        titles: &titles,
        y2_title: None,
        value_format: spec.value_format.as_ref(),
        y2_format: None,
        style,
        form: &form,
        handles: &[],
        rows: &rows,
    };
    let mut data = series_data(&input);
    if let Some((lo, hi)) = reference_min(values).zip(reference_max(values)) {
        (data.data_min, data.data_max) = (lo, hi);
    }
    let axis = if ends_on_time(spec) {
        dated_axis(instants, values, style)
    } else {
        value_axis(&input, &data)
    };
    let x_axis = category_axis(&input, &data);
    let mut frm = frame(&input, &data, &axis, &x_axis);
    if instants && spec.y_title.is_some() {
        frm.y_title_suffix = " (UTC)";
    }
    let mut shapes = Vec::new();
    let horizontal = matches!(spec.orientation, Orientation::Horizontal);
    let (from, run, lanes_from, band, title_width, measures) = if horizontal {
        let plot = horizontal_chrome(&data, &axis, &mut frm, titles.subtitle, &mut shapes);
        let measures = LayoutMeasures {
            x_label_degrees: (data.n > 0).then_some(0.0),
            x_label_stride: data.n.min(plot.stride),
            truncated_category_labels: truncated_count(&data.categories, &plot.names),
            plot_units: plot.area.width().max(0.0) * plot.area.height().max(0.0),
            ..LayoutMeasures::default()
        };
        let area = plot.area;
        let band = plot.band;
        (area.x0, area.width(), area.y0, band, area.width(), measures)
    } else {
        let legend_box = legend_layout(&input, &data, &frm, false);
        let plot = plot_area(&data, &axis, &x_axis, &frm, &legend_box);
        axis_chrome(
            &input,
            &data,
            &axis,
            &x_axis,
            &frm,
            &legend_box,
            &plot,
            &mut shapes,
        );
        let measures = layout_measures(
            &input,
            &data,
            &axis,
            &x_axis,
            &frm,
            &legend_box,
            &plot,
            &[],
            0,
            0,
        );
        (
            plot.plot_y1,
            -plot.plot_h,
            frm.plot_x0,
            plot.band_w,
            plot.plot_w,
            measures,
        )
    };
    LaneFrame {
        horizontal,
        from,
        run,
        lanes_from,
        band,
        thickness: bar_thickness(band * BAR_GROUP_WIDTH_FRACTION),
        titles: title_block(input.title, titles.subtitle, frm.plot_x0, title_width),
        shapes,
        measures,
        axis,
    }
}

/// Where a horizontal chart's plot stands, how deep each of its bands is, and its names as they
/// are drawn.
struct HorizontalPlot {
    area: Rect,
    band: f64,
    names: Vec<String>,
    /// Every how many names one is written.
    stride: usize,
}

/// The chrome of a chart that lies on its side: the names down the left and the value axis along
/// the bottom, from the text sizes and titles the upright frame settles. It has no legend.
fn horizontal_chrome(
    data: &SeriesData<'_>,
    axis: &ValueAxis,
    frm: &mut Frame,
    subtitle: Option<&TextSource>,
    shapes: &mut Vec<Shape>,
) -> HorizontalPlot {
    let (n, tick_size, line_height) = (data.n, frm.tick_size, frm.line_height);
    // The LEFT margin holds the names and the category axis's title, on the rule the upright
    // frame applies to its value tick labels.
    let left_ceiling = MARGIN_LEFT_MAX_SHARE * W;
    let title_band = if frm.x_title.is_some() {
        line_height + AXIS_LABEL_PADDING
    } else {
        0.0
    };
    let budget = (left_ceiling - TICK_LABEL_GAP - AXIS_LABEL_PADDING - title_band).max(0.0);
    let names = data.categories.iter();
    let names: Vec<String> = names
        .map(|name| truncate_to_width(tick_size, budget, name))
        .collect();
    let required =
        TICK_LABEL_GAP + widest_of_with(tick_size, &names) + AXIS_LABEL_PADDING + title_band;
    frm.plot_x0 = r2(MARGIN_LEFT.max(left_ceiling.min(required)));
    // The BOTTOM margin holds the value tick labels and the value axis's title.
    let on_the_clock = matches!(
        axis.time_step,
        Some(TimeStep::Instants(InstantStep::Clock(_)))
    );
    let day_row = if on_the_clock { line_height } else { 0.0 };
    let required = CATEGORY_LABEL_OFFSET_Y
        + day_row
        + AXIS_LABEL_PADDING
        + line_height
        + AXIS_TITLE_BOTTOM_OFFSET;
    let margin_bottom = r2(MARGIN_BOTTOM.max((MARGIN_BOTTOM_MAX_SHARE * H).min(required)));
    let area = Rect {
        x0: frm.plot_x0,
        y0: frm.margin_top,
        x1: W - MARGIN_RIGHT,
        y1: H - margin_bottom,
    };
    let band = if n > 0 {
        area.height() / n as f64
    } else {
        area.height()
    };
    let place = |v: f64| place_on(axis.scale.as_ref(), v);
    let (lo, hi) = (place(axis.nice_lo), place(axis.nice_hi));
    let raw = |v: f64| area.x0 + (place(v) - lo) / (hi - lo) * area.width();
    let boundary = |i: usize| boundary_x_with(area.y0, band, i);

    let line = |x1: f64, y1: f64, x2: f64, y2: f64, opacity: f64| Shape::Line {
        x1,
        y1,
        x2,
        y2,
        style: style_stroke_ink(opacity, 1.0),
    };
    let label = |x: f64, y: f64, text: String, anchor: TextAnchor| Shape::Label {
        x,
        y,
        text: TextSource::Literal(text),
        style: text_style(Some(LABEL_OPACITY), anchor, tick_size, Emphasis::Normal),
    };
    let (left, top, right, foot) = (r2(area.x0), r2(area.y0), r2(area.x1), r2(area.y1));
    let ticks = &axis.ticks;
    let across = |v: f64, opacity: f64| line(r2(raw(v)), top, r2(raw(v)), foot, opacity);
    shapes.extend(ticks.iter().map(|&t| across(t, GRID_OPACITY)));
    if axis.nice_lo < 0.0 && axis.nice_hi > 0.0 && axis.shared_zero {
        shapes.push(across(0.0, AXIS_OPACITY));
    }
    shapes.push(line(left, top, left, foot, AXIS_OPACITY));
    shapes.push(line(left, foot, right, foot, AXIS_OPACITY));
    if TICK_MARK_LENGTH > 0.0 {
        let below = r2(area.y1 + TICK_MARK_LENGTH);
        let marks = ticks.iter().map(|&t| r2(raw(t)));
        shapes.extend(marks.map(|x| line(x, foot, x, below, AXIS_OPACITY)));
        let beside = r2(area.x0 - TICK_MARK_LENGTH);
        let bounds = (0..=n).filter(|_| n > 0).map(boundary);
        shapes.extend(bounds.map(|y| line(beside, y, left, y, AXIS_OPACITY)));
    }
    let row = |down: f64| r2(area.y1 + CATEGORY_LABEL_OFFSET_Y + down);
    let (texts, days) = match axis.time_step {
        Some(step) => spaced_ticks(step, ticks, tick_size, raw),
        None => (ticks.iter().map(|&t| axis.tick_text(t)).collect(), vec![]),
    };
    let labelled = ticks.iter().zip(texts).filter(|(_, text)| !text.is_empty());
    shapes.extend(labelled.map(|(&t, text)| label(r2(raw(t)), row(0.0), text, TextAnchor::Middle)));
    let days = days.into_iter();
    shapes.extend(days.map(|(x, day)| label(x, row(line_height), day, TextAnchor::Middle)));
    let beside = r2(area.x0 - TICK_LABEL_GAP);
    // Names stand clear of one another: every one, or every second, third...
    let stride = (line_height / band).ceil().max(1.0) as usize;
    shapes.extend(names.iter().enumerate().step_by(stride).map(|(i, name)| {
        let y = r2(centre_x_with(area.y0, band, i) + TICK_LABEL_BASELINE_DY);
        label(beside, y, name.clone(), TextAnchor::End)
    }));
    let plain = |anchor| text_style(None, anchor, tick_size, Emphasis::Normal);
    if let Some(title) = &frm.y_title {
        shapes.push(Shape::Label {
            x: r2((area.x0 + area.x1) / 2.0),
            y: r2(H - AXIS_TITLE_BOTTOM_OFFSET),
            text: bound_title(tick_size, area.width(), title, frm.y_title_suffix),
            style: plain(TextAnchor::Middle),
        });
    }
    if let Some(title) = &frm.x_title {
        shapes.push(Shape::Label {
            x: r2(Y_AXIS_TITLE_OFFSET_X),
            y: r2((area.y0 + area.y1) / 2.0),
            text: bound_text(tick_size, area.height(), title),
            style: DrawStyle {
                rotation: Some(r2(-Y_AXIS_TITLE_DEGREES)),
                ..plain(TextAnchor::Middle)
            },
        });
    }
    let unit = &axis.y_display_unit.label;
    if !unit.is_empty() && subtitle.is_none() {
        shapes.push(Shape::Label {
            x: r2(8.0),
            y: r2(area.y0 - 12.0),
            text: TextSource::Literal(unit.clone()),
            style: plain(TextAnchor::Start),
        });
    }
    HorizontalPlot {
        area,
        band,
        names,
        stride,
    }
}

/// A box in its lane: the whiskers and their ends, the box, and its median over it.
fn box_of(
    frame: &LaneFrame,
    median: &str,
    group: &Group,
    [low, q1, middle, q3, high]: [f64; 5],
    centre: f64,
) -> Shape {
    let half = frame.thickness / 2.0;
    let ink = || style_stroke_ink(AXIS_OPACITY, 1.0);
    let along = |v: f64| frame.along(v);
    let words = |v: f64| frame.axis.words(v);
    let level = |v: f64, reach: f64, paint: DrawStyle| {
        let at = along(v);
        frame.line((r2(centre - reach), at), (r2(centre + reach), at), paint)
    };
    let (upper, lower) = (along(q1).min(along(q3)), along(q1).max(along(q3)));
    let outline = |paint: DrawStyle| {
        let long = r2(lower - upper).max(1.0);
        frame.rectangle((r2(centre - half), upper), frame.thickness, long, paint)
    };
    let hollow = DrawStyle {
        fill: Some(static_str("none")),
        ..ink()
    };
    let between = |a: f64, b: f64| format!("{}{INTERVAL_DASH}{}", words(a), words(b));
    let tip = [
        group.name.as_str(),
        &format!("median {}", words(middle)),
        &format!("quartiles {}", between(q1, q3)),
        &format!("range {}", between(low, high)),
    ];
    let id = [median, group.name.as_str()];
    Shape::Group {
        children: vec![
            frame.line((centre, along(low)), (centre, along(q1)), ink()),
            frame.line((centre, along(q3)), (centre, along(high)), ink()),
            level(low, half / 2.0, ink()),
            level(high, half / 2.0, ink()),
            outline(style_fill_opacity(colour_for(0), BOX_OPACITY)),
            outline(hollow),
            level(middle, half, style_stroke(INK, 2.0)),
        ],
        style: marked(&id, &tip, group.fact.as_deref(), DrawStyle::default()),
    }
}

fn lower_boxes(
    spec: &ChartSpec,
    form: &ChartForm,
    style: &ChartLowerStyle,
    groups: &[Group],
    incomplete: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let median = spec.y_fields.get(2).map_or("", String::as_str);
    let outlier_field = spec.outlier_field.as_deref().unwrap_or("");
    let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    let reach = |g: &Group| -> Vec<f64> {
        let ends = g.five.iter().flat_map(|five| [five[0], five[4]]);
        ends.chain(g.outliers.iter().map(|far| far.value)).collect()
    };
    let values: Vec<f64> = groups.iter().flat_map(reach).collect();
    let frame = lane_frame(spec, form, style, &names, &values);
    let words = |v: f64| frame.axis.words(v);

    let mut marks = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let (centre, name) = (frame.centre_of(i), group.name.as_str());
        if group.withheld {
            marks.push(frame.withheld(median, name, centre));
        }
        marks.extend(
            group
                .five
                .map(|five| box_of(&frame, median, group, five, centre)),
        );
        let far: Vec<f64> = group.outliers.iter().map(|far| far.value).collect();
        for far in from_least(&far).into_iter().map(|at| &group.outliers[at]) {
            let DrawPoint { x: cx, y: cy } = frame.point(centre, frame.along(far.value));
            let id = [outlier_field, name, &far.text];
            let tip = [name, &format!("outlier {}", words(far.value))];
            marks.push(Shape::Circle {
                cx,
                cy,
                r: OUTLIER_RADIUS,
                style: marked(&id, &tip, far.fact.as_deref(), style_fill(colour_for(0))),
            });
        }
    }

    let medians = groups.iter().filter_map(|g| Some((&g.name, g.five?[2])));
    let medians: Vec<(&String, f64)> = medians.collect();
    let outliers = groups.iter().map(|g| g.outliers.len()).sum();
    let middle = |m: &(&String, f64)| m.1;
    let median_words = match (least(&medians, middle), greatest(&medians, middle)) {
        (Some(low), Some(high)) if medians.len() > MEDIANS_NAMED => format!(
            "Medians from {} ({}) to {} ({})",
            words(low.1),
            said(low.0),
            words(high.1),
            said(high.0)
        ),
        (Some(_), _) => {
            let each = medians
                .iter()
                .map(|(name, v)| format!("{} {}", said(name), words(*v)));
            format!("Medians {}", each.collect::<Vec<_>>().join(", "))
        }
        _ if outliers == 0 => "No values".to_string(),
        _ => "No boxes".to_string(),
    };
    let kind = summary_kind_words(spec.kind, false, &[]);
    let clauses = [
        Some(format!("{kind} by {}", said(&spec.x_field))),
        Some(counted(groups.len(), "group", "groups")),
        scale_clause("Value axis", form.y_scale.as_ref()),
        Some(median_words),
        some_of(outliers, "outlier", "outliers"),
        some_of(incomplete, "row without a box", "rows without a box"),
        withheld_clause(groups.iter().filter(|g| g.withheld).count()),
    ];
    let clauses: Vec<String> = clauses.into_iter().flatten().collect();
    frame.drawn(spec, &clauses, marks)
}

/// A span in its lane, or, where it starts and ends at once, a milestone.
fn span_in(frame: &LaneFrame, from_field: &str, name: &str, span: &Span, centre: f64) -> Shape {
    let (start, end) = (frame.axis.words(span.start), frame.axis.words(span.end));
    let moment = span.start == span.end;
    let (a, b) = (frame.along(span.start), frame.along(span.end));
    let id = [from_field, name, &span.start_text, &span.end_text];
    let time = if moment {
        start
    } else {
        format!("{start}{INTERVAL_DASH}{end}")
    };
    let paint = |style| marked(&id, &[name, &time], span.fact.as_deref(), style);
    let half = frame.thickness / 2.0;
    if moment {
        let half = (MILESTONE_SIZE / 2.0).min(half.max(SPAN_LEAST / 2.0));
        return Shape::Polygon {
            points: vec![
                frame.point(centre, r2(a - half)),
                frame.point(r2(centre + half), a),
                frame.point(centre, r2(a + half)),
                frame.point(r2(centre - half), a),
            ],
            style: paint(DrawStyle {
                fill: Some(static_str(colour_for(0))),
                ..style_stroke_ink(1.0, 1.0)
            }),
        };
    }
    // Two that meet are a gap apart, which each gives half of.
    let length = ((a - b).abs() - STACK_SEGMENT_GAP).max(SPAN_LEAST);
    frame.rectangle(
        (r2(centre - half), r2((a + b) / 2.0 - length / 2.0)),
        frame.thickness,
        r2(length),
        paint(style_fill_opacity(colour_for(0), SPAN_OPACITY)),
    )
}

fn lower_spans(
    spec: &ChartSpec,
    form: &ChartForm,
    style: &ChartLowerStyle,
    lanes: &[Lane],
    incomplete: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let from_field = spec.y_fields.first().map_or("", String::as_str);
    let names: Vec<&str> = lanes.iter().map(|lane| lane.name.as_str()).collect();
    let spans: Vec<(&str, &Span)> = lanes
        .iter()
        .flat_map(|lane| lane.spans.iter().map(|span| (lane.name.as_str(), span)))
        .collect();
    let ends: Vec<f64> = spans.iter().flat_map(|(_, s)| [s.start, s.end]).collect();
    let frame = lane_frame(spec, form, style, &names, &ends);
    let words = |v: f64| frame.axis.words(v);

    let mut marks = Vec::new();
    for (i, lane) in lanes.iter().enumerate() {
        let centre = frame.centre_of(i);
        if lane.withheld > 0 {
            marks.push(frame.withheld(from_field, &lane.name, centre));
        }
        let starts: Vec<f64> = lane.spans.iter().map(|span| span.start).collect();
        let ordered = from_least(&starts).into_iter().map(|at| &lane.spans[at]);
        marks.extend(ordered.map(|span| span_in(&frame, from_field, &lane.name, span, centre)));
    }

    let moments = spans.iter().filter(|(_, s)| s.start == s.end).count();
    let counts = [
        Some(counted(lanes.len(), "group", "groups")),
        some_of(spans.len() - moments, "span", "spans"),
        some_of(moments, "milestone", "milestones"),
    ];
    let counts: Vec<String> = counts.into_iter().flatten().collect();
    let extent = match (least(&spans, |s| s.1.start), greatest(&spans, |s| s.1.end)) {
        (Some(first), Some(last)) => format!(
            "From {} ({}) to {} ({})",
            words(first.1.start),
            said(first.0),
            words(last.1.end),
            said(last.0)
        ),
        _ => "No values".to_string(),
    };
    let kind = summary_kind_words(spec.kind, false, &[]);
    // A span has no zero to be fitted away from.
    let scale = form.y_scale.as_ref();
    let scale = scale.filter(|scale| !matches!(scale, ChartYScale::FitData));
    let clauses = [
        Some(format!("{kind} by {}", said(&spec.x_field))),
        Some(counts.join(", ")),
        scale_clause("Value axis", scale),
        Some(extent),
        some_of(incomplete, "row without a span", "rows without a span"),
        withheld_clause(lanes.iter().map(|lane| lane.withheld).sum()),
    ];
    let clauses: Vec<String> = clauses.into_iter().flatten().collect();
    frame.drawn(spec, &clauses, marks)
}

// ── The frame a treemap and a flow diagram are drawn in ──────────────────────

/// The space between a tile's edge and its words.
const TILE_PADDING: f64 = 5.0;

/// The least of a tile, a node or a ribbon that is drawn, in drawing units: a value too small to
/// see is still there.
const LEAST_DRAWN: f64 = 1.0;

/// The space between two tiles.
const TILE_GAP: f64 = 2.0;

/// The type size of a tile's and a node's words.
const WORD_SIZE: f64 = DATA_LABEL_FONT_SIZE;

/// The height of a line of those words.
fn word_line() -> f64 {
    text_line_height(WORD_SIZE, TEXT_LINE_HEIGHT_FACTOR)
}

/// Where the last of so many lines of words from `top` is written.
fn word_baseline(top: f64, lines: usize) -> f64 {
    r2(top + word_line() * lines as f64 - text_line_height(WORD_SIZE, 0.25))
}

/// The canvas under the title, and over the marks the titles and a line at its foot for what
/// the picture leaves out.
struct PlainFrame {
    area: Rect,
    above: Vec<Shape>,
}

impl PlainFrame {
    fn of(spec: &ChartSpec, note: &[String]) -> PlainFrame {
        let (x0, x1, foot) = (MARGIN_RIGHT, W - MARGIN_RIGHT, H - MARGIN_RIGHT);
        let line = |size: f64| text_line_height(size, TEXT_LINE_HEIGHT_FACTOR);
        let subtitle = spec.subtitle.as_deref();
        let top = MARGIN_TOP + subtitle.map_or(0.0, |_| line(SUBTITLE_FONT_SIZE));
        let mut above = Vec::new();
        let mut y1 = foot;
        if !note.is_empty() {
            y1 = foot - line(TICK_FONT_SIZE);
            let words = TextSource::Literal(note.join(", "));
            above.push(Shape::Label {
                x: r2(x0),
                y: r2(foot + TICK_LABEL_BASELINE_DY),
                text: bound_text(TICK_FONT_SIZE, x1 - x0, &words),
                style: text_style(
                    Some(LABEL_OPACITY),
                    TextAnchor::Start,
                    TICK_FONT_SIZE,
                    Emphasis::Normal,
                ),
            });
        }
        above.extend(title_block(spec.title.as_ref(), subtitle, x0, x1 - x0));
        PlainFrame {
            area: Rect {
                x0,
                y0: r2(top),
                x1,
                y1: r2(y1),
            },
            above,
        }
    }

    fn drawn(
        self,
        spec: &ChartSpec,
        clauses: &[String],
        mut marks: Vec<Shape>,
        measures: LayoutMeasures,
    ) -> (DrawingSpec, LayoutMeasures) {
        let area = self.area;
        marks.extend(self.above);
        let summary = summary_of(clauses);
        (
            drawing(spec.title.as_ref(), marks, Some(summary)),
            LayoutMeasures {
                plot_units: area.width().max(0.0) * area.height().max(0.0),
                ..measures
            },
        )
    }
}

fn share_words(share: f64) -> String {
    let format = Format::Percent { decimals: Some(1) };
    exact_value_text(Some(&format), share)
}

/// A treemap's group, or all of it where it has none; and, once it is laid out, the box its
/// tiles fill and the name drawn over them.
struct TileGroup<'a> {
    name: &'a str,
    colour: &'static str,
    tiles: Vec<&'a Tile>,
    total: f64,
    inner: Rect,
    header: Option<String>,
}

/// A box drawn in from its neighbours by half the gap, and never away to nothing nor out of the
/// `plot`.
fn drawn_box(plot: &Rect, own: &Rect) -> Rect {
    let inset = |edge: f64, a: f64, b: f64| {
        let half = (TILE_GAP / 2.0).min(((b - a - LEAST_DRAWN) / 2.0).max(0.0));
        let start = (a + half).min(edge - LEAST_DRAWN);
        (r2(start), r2((start + LEAST_DRAWN).max(b - half)))
    };
    let (x0, x1) = inset(plot.x1, own.x0, own.x1);
    let (y0, y1) = inset(plot.y1, own.y0, own.y1);
    Rect { x0, y0, x1, y1 }
}

/// Each group's place in `plot`, largest first, and its name over its tiles where it is named.
fn laid_groups<'a>(spec: &ChartSpec, plot: &Rect, tiles: &'a [Tile]) -> Vec<TileGroup<'a>> {
    let mut groups: Vec<TileGroup<'a>> = Vec::new();
    let mut places: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for tile in tiles {
        let place = *places.entry(&tile.group).or_insert(groups.len());
        if place == groups.len() {
            groups.push(TileGroup {
                name: &tile.group,
                colour: colour_for(place),
                tiles: Vec::new(),
                total: 0.0,
                inner: *plot,
                header: None,
            });
        }
        groups[place].tiles.push(tile);
        groups[place].total += tile.value;
    }
    if spec.group_field.is_none() {
        return groups;
    }
    let totals: Vec<f64> = groups.iter().map(|group| group.total).collect();
    let strip = word_line() + 2.0 * DATA_LABEL_PADDING;
    for (group, own) in groups.iter_mut().zip(tiles_in(plot, &totals)) {
        group.inner = drawn_box(plot, &own);
        let room = group.inner.width() - 2.0 * TILE_PADDING;
        let name = truncate_to_width(WORD_SIZE, room, group.name);
        // The name takes a strip of the group's own, where that leaves its tiles the greater
        // part, and is cut to it; else the group goes unnamed.
        let says_enough = name == group.name || name.encode_utf16().count() > 3;
        group.header = (group.inner.height() >= 3.0 * strip && says_enough).then_some(name);
    }
    groups.sort_by(|a, b| {
        b.total
            .partial_cmp(&a.total)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    groups
}

fn lower_tiles(
    spec: &ChartSpec,
    tiles: &[Tile],
    withheld: usize,
    empty: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let value_field = spec.y_fields.first().map_or("", String::as_str);
    let grouped = spec.group_field.is_some();
    let total = sum_of(tiles.iter().map(|tile| tile.value));
    // What a mark's words call a share of, where something is withheld from the total.
    let shown = if withheld > 0 { " shown" } else { "" };
    let note = [
        tiles.is_empty().then(|| "no values".to_string()),
        withheld_clause(withheld),
    ];
    let note: Vec<String> = note.into_iter().flatten().collect();
    let plain = PlainFrame::of(spec, &note);
    let plot = plain.area;
    let words = |v: f64| exact_value_text(spec.value_format.as_ref(), v);
    let word_style = |emphasis| text_style(None, TextAnchor::Start, WORD_SIZE, emphasis);
    let strip = word_line() + 2.0 * DATA_LABEL_PADDING;

    let mut groups = laid_groups(spec, &plot, tiles);
    let mut headers = Vec::new();
    let (mut cut, mut unnamed) = (0, 0);
    for group in &mut groups {
        let Some(name) = group.header.take() else {
            unnamed += usize::from(grouped);
            continue;
        };
        cut += usize::from(name != group.name);
        headers.push(Shape::Label {
            x: r2(group.inner.x0 + TILE_PADDING),
            y: word_baseline(group.inner.y0 + DATA_LABEL_PADDING, 1),
            text: TextSource::Literal(name),
            style: word_style(Emphasis::Loud),
        });
        group.inner.y0 = r2(group.inner.y0 + strip);
    }

    let wants_value = spec.data_labels == Some(ChartDataLabels::Ends);
    let mut lines = 0;
    let mut tile_of = |group: &TileGroup<'_>, tile: &Tile, own: &Rect| {
        let value = words(tile.value);
        let fits = |lines: usize, text: &str| {
            text_width(WORD_SIZE, text) <= own.width() - 2.0 * TILE_PADDING
                && word_line() * lines as f64 <= own.height() - 2.0 * TILE_PADDING
        };
        let mut children = vec![Shape::Rectangle {
            x: own.x0,
            y: own.y0,
            width: r2(own.width()),
            height: r2(own.height()),
            corner_radius: None,
            style: style_fill(group.colour),
        }];
        let label = Some(&tile.label).filter(|label| fits(1, label));
        let printed = label.and(Some(&value).filter(|value| wants_value && fits(2, value)));
        for (k, text) in label.into_iter().chain(printed).enumerate() {
            children.push(Shape::Label {
                x: r2(own.x0 + TILE_PADDING),
                y: word_baseline(own.y0 + TILE_PADDING, k + 1),
                text: TextSource::Literal(text.clone()),
                style: DrawStyle {
                    fill: Some(static_str(ink_on(group.colour))),
                    ..word_style(Emphasis::Normal)
                },
            });
        }
        lines += children.len() - 1;
        let share = format!("{} of total{shown}", share_words(tile.value / total));
        let named: &[&str] = if grouped { &[group.name] } else { &[] };
        let id = [&[value_field], named, &[&tile.label]].concat();
        let tip = [named, &[&tile.label, &value, &share]].concat();
        Shape::Group {
            children,
            style: marked(&id, &tip, tile.fact.as_deref(), DrawStyle::default()),
        }
    };
    let mut marks = Vec::new();
    for group in &groups {
        let sizes: Vec<f64> = group.tiles.iter().map(|tile| tile.value).collect();
        let placed = tiles_in(&group.inner, &sizes);
        for at in from_greatest(&sizes) {
            marks.push(tile_of(
                group,
                group.tiles[at],
                &drawn_box(&plot, &placed[at]),
            ));
        }
    }
    marks.extend(headers);

    let within = if grouped {
        format!(" in {}", counted(groups.len(), "group", "groups"))
    } else {
        String::new()
    };
    let largest = greatest(tiles, |tile| tile.value);
    let kind = summary_kind_words(spec.kind, false, &[]);
    let clauses = [
        Some(format!(
            "{kind} of {} by {}",
            said(value_field),
            said(&spec.x_field)
        )),
        Some(counted(tiles.len(), "tile", "tiles") + &within),
        Some(match largest {
            None => "No values".to_string(),
            Some(_) => format!("Total{shown} {}", words(total)),
        }),
        largest.map(|tile| {
            let share = share_words(tile.value / total);
            format!("Largest {}, {share} of total{shown}", said(&tile.label))
        }),
        some_of(empty, "row of no size", "rows of no size"),
        withheld_clause(withheld),
    ];
    let clauses: Vec<String> = clauses.into_iter().flatten().collect();
    let declared = tiles.len() * if wants_value { 2 } else { 1 };
    let measures = LayoutMeasures {
        truncated_category_labels: cut,
        suppressed_data_labels: declared - lines + unnamed,
        ..LayoutMeasures::default()
    };
    plain.drawn(spec, &clauses, marks, measures)
}

/// How wide a node is.
const FLOW_NODE_WIDTH: f64 = 14.0;

/// The gap between two nodes of a column, where there is room for it.
const FLOW_NODE_GAP: f64 = 12.0;

/// How strongly a ribbon is filled, so that one shows through another.
const RIBBON_OPACITY: f64 = 0.35;

/// A node's two totals in words: one where nothing enters or nothing leaves, or where they are
/// the same.
fn through(node: &FlowNode, words: impl Fn(f64) -> String) -> Vec<String> {
    let (into, out) = (words(node.entering), words(node.leaving));
    if node.entering <= 0.0 {
        vec![format!("out {out}")]
    } else if node.leaving <= 0.0 {
        vec![format!("in {into}")]
    } else if into == out {
        vec![format!("through {into}")]
    } else {
        vec![format!("in {into}"), format!("out {out}")]
    }
}

fn lower_flows(
    spec: &ChartSpec,
    flows: &[Flow],
    withheld: &[(String, String)],
    empty: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let column_of = |at: usize| spec.y_fields.get(at).map_or("", String::as_str);
    let (target_field, value_field) = (column_of(0), column_of(1));
    let (names, ends) = flow_nodes(flows);
    // As `withheld_clause`, for a chart that draws no withheld flow at all.
    let hidden = some_of(withheld.len(), "flow", "flows");
    let hidden = hidden.map(|words| format!("{words} {WITHHELD_WORD}"));
    let nothing = flows.is_empty().then(|| "no values".to_string());
    let note: Vec<String> = nothing.into_iter().chain(hidden.clone()).collect();
    let plain = PlainFrame::of(spec, &note);
    let area = plain.area;
    let links = flows.iter().zip(&ends);
    let links: Vec<Link> = links
        .map(|(flow, &(source, target))| Link {
            source,
            target,
            value: flow.value,
        })
        .collect();
    let room = FlowRoom {
        top: area.y0,
        bottom: area.y1,
        gap: FLOW_NODE_GAP,
    };
    let layout = flow_in(room, names.len(), &links);
    let pitch = if layout.columns > 1 {
        (area.width() - FLOW_NODE_WIDTH) / (layout.columns - 1) as f64
    } else {
        0.0
    };
    let words = |v: f64| exact_value_text(spec.value_format.as_ref(), v);
    let left = |node: usize| r2(area.x0 + pitch * layout.nodes[node].column as f64);
    let right = |node: usize| r2(left(node) + FLOW_NODE_WIDTH);

    let ribbon_of = |k: usize| {
        let (flow, link, ribbon) = (&flows[k], links[k], layout.ribbons[k]);
        let (x0, x1) = (right(link.source), left(link.target));
        let middle = r2((x0 + x1) / 2.0);
        let thick = ribbon.thickness.max(LEAST_DRAWN);
        let (y0, y1) = (r2(ribbon.from_y), r2(ribbon.into_y));
        let (y2, y3) = (r2(ribbon.from_y + thick), r2(ribbon.into_y + thick));
        let point = |x, y| DrawPoint { x, y };
        let edge = |from: f64, to: DrawPoint| CurveCommand::CubicTo {
            control1: point(middle, from),
            control2: point(middle, to.y),
            to,
        };
        let id = [value_field, &flow.source, &flow.target];
        let route = format!("{} to {}", flow.source, flow.target);
        let tip = [route.as_str(), &words(flow.value)];
        let paint = style_fill_opacity(colour_for(link.source), RIBBON_OPACITY);
        Shape::Curve {
            commands: vec![
                CurveCommand::MoveTo(point(x0, y0)),
                edge(y0, point(x1, y1)),
                CurveCommand::LineTo(point(x1, y3)),
                edge(y3, point(x0, y2)),
                CurveCommand::Close,
            ],
            style: marked(&id, &tip, flow.fact.as_deref(), paint),
        }
    };
    let sizes: Vec<f64> = flows.iter().map(|flow| flow.value).collect();
    let mut marks: Vec<Shape> = from_greatest(&sizes).into_iter().map(ribbon_of).collect();

    // The names, each beside its node, on the side the picture has more of: the thicker first,
    // and one that would meet a node or a name already there is left out.
    let mut taken: Vec<Rect> = Vec::with_capacity(2 * names.len());
    for (i, (name, node)) in names.iter().zip(&layout.nodes).enumerate() {
        let y = r2(node.y0);
        let tall = r2((node.y1() - node.y0).max(LEAST_DRAWN));
        let totals = through(node, words);
        let tip: Vec<&str> = [*name]
            .into_iter()
            .chain(totals.iter().map(String::as_str))
            .collect();
        marks.push(Shape::Rectangle {
            x: left(i),
            y,
            width: FLOW_NODE_WIDTH,
            height: tall,
            corner_radius: None,
            style: marked(
                &[&spec.x_field, name],
                &tip,
                None,
                style_fill(colour_for(i)),
            ),
        });
        taken.push(Rect {
            x0: left(i),
            y0: y,
            x1: right(i),
            y1: r2(y + tall),
        });
    }
    let wants_value = spec.data_labels == Some(ChartDataLabels::Ends);
    let sizes: Vec<f64> = layout.nodes.iter().map(|node| node.size).collect();
    let mut lines = 0;
    for i in from_greatest(&sizes) {
        let node = &layout.nodes[i];
        let on_right = 2 * node.column + 1 < layout.columns;
        let across = (node.y0 + node.y1()) / 2.0;
        let place = |text: &str| {
            let wide = text_width(WORD_SIZE, text);
            let x0 = if on_right {
                right(i) + TILE_PADDING
            } else {
                left(i) - TILE_PADDING - wide
            };
            let y0 = across - word_line() / 2.0;
            Rect {
                x0,
                y0,
                x1: x0 + wide,
                y1: y0 + word_line(),
            }
        };
        let valued = wants_value.then(|| {
            (
                2,
                format!("{}{TIP_SEPARATOR}{}", names[i], words(node.size)),
            )
        });
        let attempts = valued.into_iter().chain([(1, names[i].to_string())]);
        let mut attempts = attempts.map(|(held, text)| (held, place(&text), text));
        let fits = |(_, own, _): &(usize, Rect, String)| {
            own.x0 >= area.x0 && own.x1 <= area.x1 && !taken.iter().any(|o| own.meets(o))
        };
        let Some((held, own, text)) = attempts.find(fits) else {
            continue;
        };
        let (x, anchor) = if on_right {
            (own.x0, TextAnchor::Start)
        } else {
            (own.x1, TextAnchor::End)
        };
        marks.push(Shape::Label {
            x: r2(x),
            y: r2(across + TICK_LABEL_BASELINE_DY),
            text: TextSource::Literal(text),
            style: text_style(None, anchor, WORD_SIZE, Emphasis::Normal),
        });
        taken.push(own);
        lines += held;
    }

    let touched = withheld.iter().flat_map(|(a, b)| [a.as_str(), b.as_str()]);
    let touched: HashSet<&str> = touched.collect();
    let mut uneven = names.iter().zip(&layout.nodes).filter_map(|(name, node)| {
        let (into, out) = (words(node.entering), words(node.leaving));
        let joined = node.entering > 0.0 && node.leaving > 0.0;
        (joined && into != out && !touched.contains(name))
            .then(|| format!("{} takes in {into} and gives out {out}", said(name)))
    });
    let uneven = uneven.next().map(|first| match uneven.count() {
        0 => first,
        more => format!("{first}, and {more} more do not balance"),
    });
    let largest = greatest(flows, |flow| flow.value);
    let given = layout
        .nodes
        .iter()
        .map(|node| (node.leaving - node.entering).max(0.0));
    let total = words(sum_of(given));
    let shown = if withheld.is_empty() { "" } else { " shown" };
    let kind = summary_kind_words(spec.kind, false, &[]);
    let counts = [
        counted(names.len(), "node", "nodes"),
        counted(flows.len(), "flow", "flows"),
    ];
    let clauses = [
        Some(format!(
            "{kind} of {} from {} to {}",
            said(value_field),
            said(&spec.x_field),
            said(target_field)
        )),
        Some(counts.join(", ")),
        Some(largest.map_or_else(
            || "No values".to_string(),
            |flow| {
                let (source, target) = (said(&flow.source), said(&flow.target));
                format!("Largest {source} to {target}, {}", words(flow.value))
            },
        )),
        largest.map(|_| format!("Total{shown} {total}")),
        uneven,
        some_of(empty, "row of no size", "rows of no size"),
        hidden,
    ];
    let clauses: Vec<String> = clauses.into_iter().flatten().collect();
    let declared = names.len() * if wants_value { 2 } else { 1 };
    let measures = LayoutMeasures {
        suppressed_data_labels: declared - lines,
        ..LayoutMeasures::default()
    };
    plain.drawn(spec, &clauses, marks, measures)
}

#[cfg(test)]
mod tests {
    use super::{PALETTE, ink_on};

    #[test]
    fn words_on_every_palette_colour_can_be_read() {
        let luminance = |colour: &str| {
            let channel = |at: usize| {
                let c = f64::from(u8::from_str_radix(&colour[at..at + 2], 16).unwrap()) / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5) + 0.05
        };
        for colour in PALETTE {
            let (fill, ink) = (luminance(colour), luminance(ink_on(colour)));
            assert!(fill.max(ink) / fill.min(ink) >= 4.5, "{colour}");
        }
    }
}
