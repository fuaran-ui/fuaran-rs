//! The `Heatmap` arm (WIRE_FORMAT §3.6.35, and §3.6.36 rule 8 for its withheld cells): a grid
//! of cells, not a series chart. Its columns are the distinct values of `xField`, its rows
//! those of `yFields[0]`, each in the order they first appear, and a cell holds the
//! `yFields[1]` of the first data row that names the pair, coloured on the declared scale.
//!
//! A cell with nothing in it is an outline and never a zero, and a withheld one is outlined
//! apart from it and says so.

use super::ramps::{ColourScale, RAMP_INK, RampKey, ramp_column, ramp_reserve, square_swatch};
use super::*;
use crate::canonical::JVal;
use crate::wire::ChartSpec;
use std::collections::HashMap;

/// The room between two neighbouring cells.
const CELL_GAP: f64 = 2.0;

/// What a pair of a column and a row holds.
enum Held {
    Value { value: f64, fact: Option<String> },
    Withheld,
    Nothing,
}

/// A heatmap's cells, read once.
pub(super) struct HeatmapGrid {
    columns: Vec<String>,
    rows: Vec<String>,
    /// The pairs the data names, in the order it names them, by column and row.
    named: Vec<((usize, usize), Held)>,
}

fn row_field(spec: &ChartSpec) -> &str {
    spec.y_fields.first().map_or("", String::as_str)
}

fn value_field(spec: &ChartSpec) -> &str {
    spec.y_fields.get(1).map_or("", String::as_str)
}

/// The place of `key` among `keys`, added at the end where it is new.
fn place_of(key: String, keys: &mut Vec<String>, places: &mut HashMap<String, usize>) -> usize {
    *places.entry(key).or_insert_with_key(|key| {
        keys.push(key.clone());
        keys.len() - 1
    })
}

fn grid_of(spec: &ChartSpec, rows: &[JVal]) -> HeatmapGrid {
    let mut grid = HeatmapGrid {
        columns: Vec::new(),
        rows: Vec::new(),
        named: Vec::new(),
    };
    let (mut columns, mut lines) = (HashMap::new(), HashMap::new());
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let x = text_of(row, &spec.x_field);
        let y = text_of(row, row_field(spec));
        let at = (
            place_of(x, &mut grid.columns, &mut columns),
            place_of(y, &mut grid.rows, &mut lines),
        );
        if !seen.insert(at) {
            continue;
        }
        let held = if withheld_row(spec, row) {
            Held::Withheld
        } else {
            present_value_of(row, value_field(spec)).map_or(Held::Nothing, |value| Held::Value {
                value,
                fact: spec
                    .fact_field
                    .as_ref()
                    .map(|field| text_of(row, field))
                    .filter(|id| !id.is_empty()),
            })
        };
        grid.named.push((at, held));
    }
    grid
}

/// More points than the cap, counted no further than the reader counts them.
fn too_many_points(count: usize) -> Refusal {
    let limit = TABLE_MAX_POINTS;
    let why = format!("at least {count} data points exceeds the limit of {limit} per series.");
    refused("too-many-points", limit, count, why)
}

/// [`read_chart`] for a heatmap. Its cells are what it costs: a few rows that name as many
/// columns and rows as there are of them draw the square of their number, so the grid is held
/// to the cap its rows are.
pub(super) fn read(spec: &ChartSpec, rows: &[JVal]) -> ChartReading {
    let (grid, refusal) = if rows.len() > TABLE_MAX_POINTS {
        (None, Some(too_many_points(TABLE_MAX_POINTS + 1)))
    } else {
        let grid = grid_of(spec, rows);
        let cells = grid.columns.len() * grid.rows.len();
        let refusal = (cells > TABLE_MAX_POINTS).then(|| too_many_points(cells));
        (Some(grid), refusal)
    };
    ChartReading {
        y_fields: spec.y_fields.clone(),
        rows: Vec::new(),
        plotted: Vec::new(),
        normalized: false,
        form: ChartForm::default(),
        refusal,
        facts: Vec::new(),
        marks: None,
        grid,
    }
}

/// The data table: a row for each cell the data names, in its order.
pub(super) fn table(spec: &ChartSpec, grid: &HeatmapGrid, caption: TextSource) -> ChartTable {
    let cells = |(at, held): &((usize, usize), Held)| {
        let value = match held {
            Held::Value { value, .. } => exact_value_text(spec.value_format.as_ref(), *value),
            Held::Withheld => WITHHELD_WORD.to_string(),
            Held::Nothing => String::new(),
        };
        vec![grid.columns[at.0].clone(), grid.rows[at.1].clone(), value]
    };
    let columns = [&spec.x_field, row_field(spec), value_field(spec)];
    ChartTable {
        caption,
        columns: columns.map(str::to_string).to_vec(),
        rows: grid.named.iter().take(TABLE_ROW_LIMIT).map(cells).collect(),
        row_count: grid.named.len(),
    }
}

/// The plot under the title block: the left margin is as wide as the row names need, and the
/// right one holds the ramp's column.
struct GridFrame {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    /// A cell's share of the plot, the gap round it included.
    cell_w: f64,
    cell_h: f64,
}

impl GridFrame {
    /// The left edge or the middle of a column, as `along` is 0 or a half.
    fn x(&self, column: usize, along: f64) -> f64 {
        self.x0 + self.cell_w * column as f64 + self.cell_w * along
    }

    fn y(&self, row: usize, along: f64) -> f64 {
        self.y0 + self.cell_h * row as f64 + self.cell_h * along
    }
}

pub(super) fn lower(
    spec: &ChartSpec,
    grid: &HeatmapGrid,
    style: &ChartLowerStyle,
) -> (DrawingSpec, LayoutMeasures) {
    let (row_field, value_field) = (row_field(spec), value_field(spec));
    let format = spec.value_format.as_ref();
    let (n, m) = (grid.columns.len(), grid.rows.len());
    let held: HashMap<(usize, usize), &Held> =
        grid.named.iter().map(|(at, held)| (*at, held)).collect();
    // Column by column, the order the cells are drawn in.
    let places = || (0..n).flat_map(|i| (0..m).map(move |j| (i, j)));
    let value_at = |at: (usize, usize)| match held.get(&at) {
        Some(Held::Value { value, .. }) => Some(*value),
        _ => None,
    };
    let values: Vec<f64> = places().filter_map(value_at).collect();
    let withheld = held.values().filter(|h| matches!(h, Held::Withheld));
    let withheld = withheld.count();
    let scale = ColourScale::of(&style.ramps, spec.scale.as_deref(), &values);
    let (_, _, step, _) = nice_domain(scale.low, scale.high);
    let value_text = |v: f64| format_value(format, 1.0, false, step, v);

    // ── The frame ──
    let line = text_line_height(TICK_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR);
    let title_of = |stated: Option<&TextSource>, field: &str| {
        let named = (!field.is_empty()).then(|| TextSource::Literal(capitalise(field)));
        stated.cloned().or(named)
    };
    let x_title = title_of(spec.x_title.as_ref(), &spec.x_field);
    let y_title = title_of(spec.y_title.as_ref(), row_field);
    let subtitle = spec.subtitle.as_deref();
    let subtitle_band = subtitle.map_or(0.0, |_| {
        text_line_height(SUBTITLE_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR)
    });
    let ceiling = MARGIN_LEFT_MAX_SHARE * W;
    let title_band = y_title.as_ref().map_or(0.0, |_| line + AXIS_LABEL_PADDING);
    let room = (ceiling - TICK_LABEL_GAP - AXIS_LABEL_PADDING - title_band).max(0.0);
    let row_labels: Vec<String> = grid
        .rows
        .iter()
        .map(|name| truncate_to_width(TICK_FONT_SIZE, room, name))
        .collect();
    let required = TICK_LABEL_GAP
        + widest_of_with(TICK_FONT_SIZE, &row_labels)
        + AXIS_LABEL_PADDING
        + title_band;
    let keys: Vec<RampKey> = (withheld > 0)
        .then_some(RampKey {
            word: WITHHELD_WORD,
            swatch: |x, y| vec![square_swatch(withheld_style(1.0), x, y)],
        })
        .into_iter()
        .collect();
    let legended = spec.legend_position != Some(ChartLegendPosition::None);
    let ends = scale.words(value_text);
    let reserve = if legended {
        let beside = ends.iter().flatten().map(String::as_str);
        ramp_reserve(beside.chain(keys.iter().map(|key| key.word)))
    } else {
        0.0
    };
    let x0 = r2(MARGIN_LEFT.max(ceiling.min(required)));
    let x1 = r2(W - MARGIN_RIGHT - reserve);
    let y0 = r2(MARGIN_TOP + subtitle_band);
    let y1 = r2(H - MARGIN_BOTTOM);
    let (plot_w, plot_h) = (x1 - x0, y1 - y0);
    let frame = GridFrame {
        x0,
        x1,
        y0,
        y1,
        cell_w: plot_w / n.max(1) as f64,
        cell_h: plot_h / m.max(1) as f64,
    };

    // ── The cells ──
    let half = CELL_GAP / 2.0;
    let cell = |at: (usize, usize)| {
        let (x, y) = (&grid.columns[at.0], &grid.rows[at.1]);
        let id = [value_field, x, y];
        let paint = match held.get(&at) {
            Some(Held::Withheld) => {
                let tip = [y.as_str(), x, WITHHELD_WORD];
                marked(&id, &tip, None, withheld_style(1.0))
            }
            Some(Held::Value { value, fact }) => {
                let tip = [y.as_str(), x, &exact_value_text(format, *value)];
                let paint = style_fill(scale.fill_of(*value));
                marked(&id, &tip, fact.as_deref(), paint)
            }
            Some(Held::Nothing) | None => DrawStyle {
                fill: Some(static_str("none")),
                ..style_stroke_ink(GRID_OPACITY, 1.0)
            },
        };
        Shape::Rectangle {
            x: r2(frame.x(at.0, 0.0) + half),
            y: r2(frame.y(at.1, 0.0) + half),
            width: r2((frame.cell_w - CELL_GAP).max(0.0)),
            height: r2((frame.cell_h - CELL_GAP).max(0.0)),
            corner_radius: None,
            style: paint,
        }
    };
    let mut shapes: Vec<Shape> = places().map(cell).collect();

    // ── The value in each cell, where it fits ──
    let labelled = spec.data_labels == Some(ChartDataLabels::Ends);
    let margin = CELL_GAP + 2.0 * DATA_LABEL_PADDING;
    let value_label = |at: (usize, usize)| {
        let text = value_text(value_at(at)?);
        let fits = text_fits_box(
            DATA_LABEL_FONT_SIZE,
            TEXT_LINE_HEIGHT_FACTOR,
            frame.cell_w - margin,
            frame.cell_h - margin,
            &text,
        );
        fits.then(|| Shape::Label {
            x: r2(frame.x(at.0, 0.5)),
            y: r2(frame.y(at.1, 0.5) + TICK_LABEL_BASELINE_DY),
            text: TextSource::Literal(text),
            style: DrawStyle {
                fill: Some(static_str(RAMP_INK)),
                ..text_style(
                    None,
                    TextAnchor::Middle,
                    DATA_LABEL_FONT_SIZE,
                    Emphasis::Normal,
                )
            },
        })
    };
    let unlabelled = shapes.len();
    shapes.extend(places().filter(|_| labelled).filter_map(value_label));
    let written = shapes.len() - unlabelled;

    // ── The names of the rows and the columns, and the axis titles ──
    let name = |x: f64, y: f64, text: &str, anchor: TextAnchor| Shape::Label {
        x: r2(x),
        y: r2(y),
        text: TextSource::Literal(text.to_string()),
        style: text_style(
            Some(LABEL_OPACITY),
            anchor,
            TICK_FONT_SIZE,
            Emphasis::Normal,
        ),
    };
    shapes.extend(row_labels.iter().enumerate().map(|(j, text)| {
        let y = frame.y(j, 0.5) + TICK_LABEL_BASELINE_DY;
        name(frame.x0 - TICK_LABEL_GAP, y, text, TextAnchor::End)
    }));
    let column_labels: Vec<String> = grid
        .columns
        .iter()
        .map(|name| truncate_to_width(TICK_FONT_SIZE, frame.cell_w, name))
        .collect();
    shapes.extend(column_labels.iter().enumerate().map(|(i, text)| {
        let y = frame.y1 + CATEGORY_LABEL_OFFSET_Y;
        name(frame.x(i, 0.5), y, text, TextAnchor::Middle)
    }));
    shapes.extend(x_title.map(|t| Shape::Label {
        x: r2((frame.x0 + frame.x1) / 2.0),
        y: r2(H - AXIS_TITLE_BOTTOM_OFFSET),
        text: bound_text(TICK_FONT_SIZE, plot_w, &t),
        style: text_style(None, TextAnchor::Middle, TICK_FONT_SIZE, Emphasis::Normal),
    }));
    shapes.extend(y_title.map(|t| Shape::Label {
        x: r2(Y_AXIS_TITLE_OFFSET_X),
        y: r2((frame.y0 + frame.y1) / 2.0),
        text: bound_text(TICK_FONT_SIZE, plot_h, &t),
        style: text_style_rotated(
            None,
            TextAnchor::Middle,
            TICK_FONT_SIZE,
            Emphasis::Normal,
            r2(-Y_AXIS_TITLE_DEGREES),
        ),
    }));
    if legended {
        shapes.extend(ramp_column(
            scale.ramp,
            ends,
            &keys,
            frame.x1,
            (frame.y0, frame.y1),
        ));
    }
    shapes.extend(title_block(spec.title.as_ref(), subtitle, x0, plot_w));

    // ── What a reader who cannot see it is told ──
    let extent = values
        .iter()
        .copied()
        .reduce(f64::min)
        .zip(values.iter().copied().reduce(f64::max));
    let clauses: Vec<String> = [
        format!(
            "{} of {} by {} and {}",
            summary_kind_words(spec.kind, false, &[]),
            said(value_field),
            said(&spec.x_field),
            said(row_field)
        ),
        format!("{n} columns by {m} rows"),
        extent.map_or("no values".to_string(), |(least, most)| {
            format!("values from {} to {}", value_text(least), value_text(most))
        }),
    ]
    .into_iter()
    .chain(some_of(
        n * m - values.len() - withheld,
        "cells empty",
        "cells empty",
    ))
    .chain(withheld_clause(withheld))
    .collect();
    let measures = LayoutMeasures {
        x_label_degrees: (n > 0).then_some(0.0),
        x_label_stride: n.min(1),
        truncated_category_labels: truncated_count(&grid.columns, &column_labels)
            + truncated_count(&grid.rows, &row_labels),
        suppressed_data_labels: if labelled { values.len() - written } else { 0 },
        legend_placement: legended.then_some(ChartLegendPosition::Right),
        plot_units: plot_w.max(0.0) * plot_h.max(0.0),
        ..LayoutMeasures::default()
    };
    let summary = summary_of(&clauses);
    (
        drawing(spec.title.as_ref(), shapes, Some(summary)),
        measures,
    )
}
