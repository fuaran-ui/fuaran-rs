//! Regions (Phase 3131, D96, WIRE_FORMAT §3.6.52): a `Choropleth`, whose outlines the chart
//! states and whose rows say what each is filled for, by the scale a heatmap is filled by.
//!
//! D96 states every constant below, and `chart-lowering/marks/map*` pins them for every host.

use super::super::geometry::{Ring, hatch, ring_box, wound};
use super::super::mark_rows::Place;
use super::super::ramps::{
    ColourScale, KEY_DROP, RAMP_INK, RampKey, key_line, ramp_column, ramp_reserve, square_swatch,
};
use super::*;
use crate::wire::ChartRegion;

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

/// The look of a region that has no value: an outline in dashes.
fn bare_style(width: f64) -> DrawStyle {
    DrawStyle {
        stroke_dash: Some(vec![3.0, 2.0]),
        ..withheld_style(width)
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
            style: withheld_style(width),
        })
        .collect()
}

fn bare_swatch(x: f64, y: f64) -> Vec<Shape> {
    vec![square_swatch(bare_style(BORDER_MOST), x, y)]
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
    style: &ChartLowerStyle,
    places: &[Place],
    unmatched: usize,
) -> (DrawingSpec, LayoutMeasures) {
    let value_field = spec.y_fields.first().map_or("", String::as_str);
    let format = spec.value_format.as_ref();
    let words = |v: f64| exact_value_text(format, v);
    let values: Vec<f64> = places.iter().filter_map(|place| place.value).collect();
    let scale = ColourScale::of(&style.ramps, spec.scale.as_deref(), &values);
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
    plain.area.x1 = r2(plain.area.x1 - ramp_reserve(beside));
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
