//! Regions (Phase 3131, D96, WIRE_FORMAT §3.6.52): a `Choropleth`, whose outlines the chart
//! states and whose rows say what each is filled for, by the scale a heatmap is filled by.
//!
//! D96 states every constant below, and `chart-lowering/marks/map*` pins them for every host.

use super::super::geometry::{Ring, hatch, ring_box, wound};
use super::super::mark_rows::Place;
use super::*;
use crate::wire::{ChartRegion, ChartScale};

// ── The scale and its key ────────────────────────────────────────────────────

const SEQUENTIAL_RAMP: [&str; 5] = ["#e8f2f7", "#bcdae8", "#8ec2da", "#5caacb", "#2c92b9"];
const DIVERGING_RAMP: [&str; 7] = [
    "#2c92b9", "#7ab2cc", "#b9d2df", "#f2f2f0", "#ddcbb2", "#c9a26c", "#b47803",
];

/// The ink on every stop of a ramp.
const RAMP_INK: &str = "#1a1a19";

/// A declared scale, settled over the values it colours: the ramp, and the ends and midpoint
/// the key states. A diverging scale runs as far below its midpoint as above it.
struct ColourScale {
    ramp: &'static [&'static str],
    low: f64,
    high: f64,
    /// A diverging scale's midpoint, and how far it runs either way.
    middle: Option<(f64, f64)>,
}

impl ColourScale {
    fn of(scale: Option<&ChartScale>, values: &[f64]) -> ColourScale {
        let least = values.iter().copied().reduce(f64::min).unwrap_or(0.0);
        let most = values.iter().copied().reduce(f64::max).unwrap_or(0.0);
        let bound =
            |stated: Option<f64>, from: f64| stated.filter(|v| v.is_finite()).unwrap_or(from);
        match scale {
            Some(ChartScale::Diverging { midpoint, min, max }) => {
                let middle = bound(*midpoint, 0.0);
                let reach = (middle - bound(*min, least)).max(bound(*max, most) - middle);
                let reach = if reach > 0.0 { reach } else { 0.0 };
                ColourScale {
                    ramp: &DIVERGING_RAMP,
                    low: middle - reach,
                    high: middle + reach,
                    middle: Some((middle, reach)),
                }
            }
            stated => {
                let (min, max) = match stated {
                    Some(ChartScale::Sequential { min, max }) => (*min, *max),
                    _ => (None, None),
                };
                ColourScale {
                    ramp: &SEQUENTIAL_RAMP,
                    low: bound(min, least),
                    high: bound(max, most),
                    middle: None,
                }
            }
        }
    }

    /// The colour of a value: a bin is a run of the scale, and each has one stop of the ramp.
    fn fill_of(&self, v: f64) -> &'static str {
        let stops = self.ramp.len() as f64;
        let at = match self.middle {
            Some((middle, reach)) if reach > 0.0 => {
                (((v - middle) / reach).clamp(-1.0, 1.0) + 1.0) / 2.0 * stops
            }
            Some(_) => stops / 2.0,
            None if self.high > self.low => {
                ((v - self.low) / (self.high - self.low)).clamp(0.0, 1.0) * stops
            }
            None => 0.0,
        };
        self.ramp[(at.floor().max(0.0) as usize).min(self.ramp.len() - 1)]
    }

    /// The words at the ramp's top, its middle and its foot.
    fn words(&self, text: impl Fn(f64) -> String) -> [Option<String>; 3] {
        let middle = self.middle.map(|(at, _)| at);
        [Some(self.high), middle, Some(self.low)].map(|at| at.map(&text))
    }
}

/// A look that is no bin: its word, and its swatch by its left edge and middle.
struct RampKey {
    word: &'static str,
    swatch: fn(f64, f64) -> Vec<Shape>,
}

/// How far below its top a key's line stands from the next one's.
fn key_line() -> f64 {
    text_line_height(TICK_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR)
}

/// Where the first key stands below the ramp's foot.
const KEY_DROP: f64 = CATEGORY_LABEL_OFFSET_Y - TICK_LABEL_BASELINE_DY;

/// The column beside a plot whose right edge is `plot_x1`: one swatch a stop with the highest
/// bin on top, the scale's ends and midpoint beside it, and the keys below.
fn ramp_column(
    ramp: &[&str],
    words: [Option<String>; 3],
    keys: &[RampKey],
    plot_x1: f64,
    (y0, y1): (f64, f64),
) -> Vec<Shape> {
    let swatch_x = r2(plot_x1 + LEGEND_COLUMN_GAP);
    let label = |y: f64, text: String| Shape::Label {
        x: r2(plot_x1 + LEGEND_COLUMN_GAP + LEGEND_LABEL_OFFSET_X),
        y: r2(y + TICK_LABEL_BASELINE_DY),
        text: TextSource::Literal(text),
        style: text_style(
            Some(LABEL_OPACITY),
            TextAnchor::Start,
            TICK_FONT_SIZE,
            Emphasis::Normal,
        ),
    };
    let stop = (y1 - y0) / ramp.len() as f64;
    let mut shapes: Vec<Shape> = Vec::new();
    for (k, fill) in ramp.iter().enumerate() {
        shapes.push(Shape::Rectangle {
            x: swatch_x,
            y: r2(y0 + stop * (ramp.len() - 1 - k) as f64),
            width: LEGEND_SWATCH_SIZE,
            height: r2(stop),
            corner_radius: None,
            style: style_fill(fill),
        });
    }
    let beside = [y0, (y0 + y1) / 2.0, y1].into_iter().zip(words);
    shapes.extend(beside.filter_map(|(y, text)| Some(label(y, text?))));
    for (k, key) in keys.iter().enumerate() {
        let y = y1 + KEY_DROP + key_line() * k as f64;
        shapes.extend((key.swatch)(swatch_x, y));
        shapes.push(label(y, key.word.to_string()));
    }
    shapes
}

// ── The looks of a region ────────────────────────────────────────────────────

/// How thick a region's border is, by the shorter side of its box: a hair where it is small, so
/// that a border never fills the region it is around.
const BORDER_LEAST: f64 = 0.25;
const BORDER_MOST: f64 = 0.75;

/// How many borders a region's shorter side holds before its border thins.
const BORDER_SHARE: f64 = 30.0;

/// How far apart a withheld region's lines stand, along either axis.
const HATCH_STEP: f64 = 6.0;

/// The word where a region has no value.
const MISSING_WORDS: &str = "no value";

/// A path round some rings, each joined back to its start.
fn ring_path(rings: &[Ring]) -> Vec<CurveCommand> {
    let mut path = Vec::new();
    for ring in rings {
        let mut points = ring.chunks_exact(2).map(|p| DrawPoint { x: p[0], y: p[1] });
        if let Some(start) = points.next() {
            path.push(CurveCommand::MoveTo(start.clone()));
            path.extend(points.map(CurveCommand::LineTo));
            path.push(CurveCommand::LineTo(start));
        }
    }
    path
}

/// The withheld paint with a border of its own.
fn bordered(width: f64) -> DrawStyle {
    DrawStyle {
        fill: Some(static_str("none")),
        ..style_stroke_ink(AXIS_OPACITY, width)
    }
}

/// The look of a region that has no value: an outline in dashes.
fn bare_style(width: f64) -> DrawStyle {
    DrawStyle {
        stroke_dash: Some(vec![3.0, 2.0]),
        ..bordered(width)
    }
}

/// The withheld look: an outline, and lines across it but for a gap where words stand.
fn hatched(width: f64, step: f64, gap: Option<&Rect>, rings: &[Ring]) -> Vec<Shape> {
    let point = |x: f64, y: f64| DrawPoint { x: r2(x), y: r2(y) };
    let lines = hatch(step, gap, rings).into_iter().flat_map(|line| {
        [
            CurveCommand::MoveTo(point(line.x0, line.y0)),
            CurveCommand::LineTo(point(line.x1, line.y1)),
        ]
    });
    let paths = [ring_path(rings), lines.collect()];
    let drawn = paths.into_iter().filter(|path| !path.is_empty());
    drawn
        .map(|commands| Shape::Curve {
            commands,
            style: bordered(width),
        })
        .collect()
}

fn bare_swatch(x: f64, y: f64) -> Vec<Shape> {
    vec![Shape::Rectangle {
        x,
        y: r2(y - LEGEND_SWATCH_SIZE / 2.0),
        width: LEGEND_SWATCH_SIZE,
        height: LEGEND_SWATCH_SIZE,
        corner_radius: None,
        style: bare_style(BORDER_MOST),
    }]
}

fn withheld_swatch(x: f64, y: f64) -> Vec<Shape> {
    let half = LEGEND_SWATCH_SIZE / 2.0;
    let (x1, y0, y1) = (r2(x + LEGEND_SWATCH_SIZE), r2(y - half), r2(y + half));
    let square = vec![x, y0, x1, y0, x1, y1, x, y1];
    hatched(BORDER_MOST, HATCH_STEP / 2.0, None, &[square])
}

// ── The map ──────────────────────────────────────────────────────────────────

/// Where a map's own coordinates stand on the canvas: one factor both ways, and centred.
struct Fit {
    from: Rect,
    left: f64,
    top: f64,
    factor: f64,
}

impl Fit {
    fn of(from: Rect, plot: &Rect) -> Fit {
        let factor = (plot.width() / from.width()).min(plot.height() / from.height());
        Fit {
            left: plot.x0 + (plot.width() - from.width() * factor) / 2.0,
            top: plot.y0 + (plot.height() - from.height() * factor) / 2.0,
            from,
            factor,
        }
    }

    fn at(&self, x: f64, y: f64) -> [f64; 2] {
        [
            r2(self.left + (x - self.from.x0) * self.factor),
            r2(self.top + (y - self.from.y0) * self.factor),
        ]
    }

    /// A ring in the canvas's units, without the points that fall on the one before, nor a last
    /// that is the first again.
    fn ring(&self, ring: &[f64]) -> Ring {
        let mut kept: Vec<[f64; 2]> = Vec::with_capacity(ring.len() / 2);
        for point in ring.chunks_exact(2) {
            let point = self.at(point[0], point[1]);
            if kept.last() != Some(&point) {
                kept.push(point);
            }
        }
        if kept.len() > 1 && kept.last() == kept.first() {
            kept.pop();
        }
        kept.concat()
    }
}

/// A region's words, where they fit: their middle, their box, and a line of them a line.
struct Words {
    x: f64,
    own: Rect,
    lines: Vec<TextSource>,
}

/// The words over a region where its author put them, with its value under its name if both fit
/// its box and meet no words already there, and else its name.
fn words_over(
    fit: &Fit,
    (region, name, value): (&ChartRegion, &str, Option<String>),
    own: &Rect,
    taken: &mut Vec<Rect>,
) -> Option<Words> {
    let at = region.label_at.as_ref()?;
    let [x, y] = fit.at(at.x, at.y);
    for value in value.map(Some).into_iter().chain([None]) {
        let lines: Vec<&str> = [name].into_iter().chain(value.as_deref()).collect();
        let wide = lines.iter().map(|text| text_width(WORD_SIZE, text));
        let half = wide.fold(0.0, f64::max) / 2.0;
        let tall = word_line() * lines.len() as f64 / 2.0;
        let words = Rect {
            x0: x - half,
            y0: y - tall,
            x1: x + half,
            y1: y + tall,
        };
        let inside =
            words.x0 >= own.x0 && words.x1 <= own.x1 && words.y0 >= own.y0 && words.y1 <= own.y1;
        if inside && !taken.iter().any(|other| words.meets(other)) {
            taken.push(words);
            let label = region.label.clone();
            let label = label.unwrap_or_else(|| TextSource::Literal(name.to_string()));
            let rest = value.map(TextSource::Literal);
            return Some(Words {
                x,
                own: words,
                lines: [label].into_iter().chain(rest).collect(),
            });
        }
    }
    None
}

/// The extremes of a map in the words of its summary.
fn extremes(places: &[Place], words: impl Fn(f64) -> String) -> Vec<String> {
    let valued: Vec<(&Place, f64)> = places.iter().filter_map(|p| Some((p, p.value?))).collect();
    let (least, most) = (
        least(&valued, |held| held.1),
        greatest(&valued, |held| held.1),
    );
    let Some(((low, least), (high, most))) = least.zip(most) else {
        return vec!["No values".to_string()];
    };
    let highest = format!("Highest {}, {}", said(&high.name), words(*most));
    if valued.len() == 1 {
        vec![highest]
    } else if least == most {
        vec![format!("Every value {}", words(*least))]
    } else {
        vec![
            format!("Lowest {}, {}", said(&low.name), words(*least)),
            highest,
        ]
    }
}

pub(super) fn lower_regions(
    spec: &ChartSpec,
    places: &[Place],
    unmatched: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let value_field = spec.y_fields.first().map_or("", String::as_str);
    let format = spec.value_format.as_ref();
    let words = |v: f64| exact_value_text(format, v);
    let values: Vec<f64> = places.iter().filter_map(|place| place.value).collect();
    let scale = ColourScale::of(spec.scale.as_deref(), &values);
    let (_, _, step, _) = nice_domain(scale.low, scale.high);
    let withheld = places.iter().filter(|place| place.withheld).count();
    let bare = places.len() - withheld - values.len();
    let astray = some_of(unmatched, "row matches no region", "rows match no region");
    let nothing = values.is_empty().then(|| "no values".to_string());
    let note: Vec<String> = nothing.into_iter().chain(astray.clone()).collect();
    let mut plain = PlainFrame::of(spec, &note);

    // The key: the ramp where a region is coloured, and the looks that are no bin.
    let bare_key = (bare > 0).then_some(RampKey {
        word: MISSING_WORDS,
        swatch: bare_swatch,
    });
    let withheld_key = (withheld > 0).then_some(RampKey {
        word: WITHHELD_WORD,
        swatch: withheld_swatch,
    });
    let keys: Vec<RampKey> = bare_key.into_iter().chain(withheld_key).collect();
    let (ramp, ends) = if values.is_empty() {
        (&[][..], [None, None, None])
    } else {
        let ends = scale.words(|v| format_value(format, 1.0, false, step, v));
        (scale.ramp, ends)
    };
    let beside = ends.iter().flatten().map(String::as_str);
    let beside = beside.chain(keys.iter().map(|key| key.word));
    let widest = beside.map(|word| text_width(TICK_FONT_SIZE, word));
    let reserve = LEGEND_COLUMN_GAP + LEGEND_LABEL_OFFSET_X + widest.fold(0.0, f64::max);
    plain.area.x1 = r2(plain.area.x1 - reserve);
    let plot = plain.area;
    let ramp_foot = match keys.len() {
        0 => plot.y1,
        held => plot.y1 - KEY_DROP - key_line() * (held - 1) as f64 - LEGEND_SWATCH_SIZE / 2.0,
    };

    let fit = Fit::of(
        ring_box(spec.regions.iter().flat_map(|region| &region.outline)),
        &plot,
    );
    let wants_value = spec.data_labels == Some(ChartDataLabels::Ends);
    let mut taken: Vec<Rect> = Vec::new();
    // A coloured region first and one without a colour after, so that no neighbour's border
    // hides the look that says why it has none.
    let (mut coloured, mut bared, mut labels) = (Vec::new(), Vec::new(), Vec::new());
    for (region, place) in spec.regions.iter().zip(places) {
        let rings = region.outline.iter().map(|ring| fit.ring(ring)).collect();
        let rings = wound(rings);
        let own = ring_box(&rings);
        let border =
            r2((own.width().min(own.height()) / BORDER_SHARE).clamp(BORDER_LEAST, BORDER_MOST));
        let value = place.value.filter(|_| wants_value).map(words);
        let label = words_over(&fit, (region, &place.name, value), &own, &mut taken);

        let told = match place.value {
            _ if place.withheld => WITHHELD_WORD.to_string(),
            None => MISSING_WORDS.to_string(),
            Some(v) => words(v),
        };
        let key = (place.name != region.key).then_some(region.key.as_str());
        let tip: Vec<&str> = [place.name.as_str()]
            .into_iter()
            .chain(key)
            .chain([told.as_str()])
            .collect();
        let identity = |paint: DrawStyle| {
            marked(
                &[value_field, &region.key],
                &tip,
                place.fact.as_deref(),
                paint,
            )
        };
        if let Some(v) = place.value {
            coloured.push(Shape::Curve {
                commands: ring_path(&rings),
                style: identity(DrawStyle {
                    fill: Some(static_str(scale.fill_of(v))),
                    ..style_stroke(RAMP_INK, border)
                }),
            });
        } else if place.withheld {
            let gap = label.as_ref().map(|words| &words.own);
            bared.push(Shape::Group {
                children: hatched(border, HATCH_STEP, gap, &rings),
                style: identity(DrawStyle::default()),
            });
        } else {
            bared.push(Shape::Curve {
                commands: ring_path(&rings),
                style: identity(bare_style(border)),
            });
        }
        if let Some(Words { x, own, lines }) = label {
            let ink = if place.value.is_some() { RAMP_INK } else { INK };
            let descent = text_line_height(WORD_SIZE, 0.25);
            labels.extend(lines.into_iter().enumerate().map(|(k, text)| Shape::Label {
                x,
                y: r2(own.y0 + word_line() * (k + 1) as f64 - descent),
                text,
                style: DrawStyle {
                    fill: Some(static_str(ink)),
                    ..text_style(None, TextAnchor::Middle, WORD_SIZE, Emphasis::Normal)
                },
            }));
        }
    }

    let kind = summary_kind_words(spec.kind, false, &[]);
    let clauses: Vec<String> = [
        format!("{kind} of {} by {}", said(value_field), said(&spec.x_field)),
        counted(places.len(), "region", "regions"),
    ]
    .into_iter()
    .chain(extremes(places, words))
    .chain(some_of(
        bare,
        "region without a value",
        "regions without a value",
    ))
    .chain(withheld_clause(withheld))
    .chain(astray)
    .collect();
    let placed = spec
        .regions
        .iter()
        .filter(|region| region.label_at.is_some())
        .count();
    let declared = placed + if wants_value { values.len() } else { 0 };
    let measures = LayoutMeasures {
        suppressed_data_labels: declared - labels.len(),
        unmatched_rows: unmatched,
        legend_placement: Some(ChartLegendPosition::Right),
        ..LayoutMeasures::default()
    };
    let key = ramp_column(ramp, ends, &keys, plot.x1, (plot.y0, ramp_foot));
    let marks = coloured
        .into_iter()
        .chain(bared)
        .chain(labels)
        .chain(key)
        .collect();
    plain.drawn(spec, &clauses, marks, measures)
}
