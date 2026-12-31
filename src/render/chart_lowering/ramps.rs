//! The ramps a value is coloured on (WIRE_FORMAT §3.6.35): the two a host's style carries and
//! the gate that admits them, the scale that bins a value onto one, and the column that keys it.
//! A heatmap's cells and a map's regions are coloured alike, so both read this module.

use super::*;
use crate::wire::ChartScale;
use std::fmt;

// ── The ramps, and the gate they pass ────────────────────────────────────────

/// The two ramps of a chart's style, one stop a bin: a sequential scale's, light to dark, and a
/// diverging one's, through a light centre. An author declares the scale and never a colour.
///
/// [`ChartRamps::install`] is the only way to another pair, so no chart is coloured on a ramp
/// that fails the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartRamps {
    sequential: &'static [&'static str],
    diverging: &'static [&'static str],
}

impl Default for ChartRamps {
    fn default() -> Self {
        ChartRamps {
            sequential: &["#e8f2f7", "#bcdae8", "#8ec2da", "#5caacb", "#2c92b9"],
            diverging: &[
                "#2c92b9", "#7ab2cc", "#b9d2df", "#f2f2f0", "#ddcbb2", "#c9a26c", "#b47803",
            ],
        }
    }
}

impl ChartRamps {
    /// A host's own ramps, or everything wrong with them: each finding names the ramp and the
    /// stop or the pair of stops it is about.
    pub fn install(
        sequential: &'static [&'static str],
        diverging: &'static [&'static str],
    ) -> Result<ChartRamps, Vec<RampFinding>> {
        let mut findings = ramp_findings("sequential", false, sequential);
        findings.extend(ramp_findings("diverging", true, diverging));
        if findings.is_empty() {
            Ok(ChartRamps {
                sequential,
                diverging,
            })
        } else {
            Err(findings)
        }
    }
}

/// The least OKLab distance (times 100) between two neighbouring stops, in full colour vision
/// and under either simulated deficiency.
const STEP_FLOOR: f64 = 6.0;

/// The least WCAG 2.x contrast of a stop with the ink a cell's value is written in.
const CONTRAST_FLOOR: f64 = 4.5;

/// The most stops, and so classes of value, a reader is asked to tell apart.
const MOST_STOPS: usize = 9;

/// Why a ramp was refused. Stops are counted from one.
#[derive(Debug, Clone, PartialEq)]
pub enum RampFinding {
    /// Fewer than two stops, more than nine, or an even count on a diverging ramp.
    Shape {
        ramp: &'static str,
        stops: usize,
        needs: &'static str,
    },
    /// A stop that is no `#rrggbb` literal, which is what is measured and drawn.
    NotLiteral {
        ramp: &'static str,
        stop: usize,
        value: &'static str,
    },
    /// A stop and the one after it are too close: `vision` says to whom.
    StepTooClose {
        ramp: &'static str,
        stop: usize,
        hexes: [&'static str; 2],
        vision: &'static str,
        distance: f64,
    },
    /// A stop a value cannot be read on.
    LabelContrast {
        ramp: &'static str,
        stop: usize,
        hex: &'static str,
        ratio: f64,
    },
}

impl fmt::Display for RampFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RampFinding::Shape { ramp, stops, needs } => {
                write!(
                    f,
                    "the {ramp} chart ramp has {stops} stops; a ramp needs {needs}"
                )
            }
            RampFinding::NotLiteral { ramp, stop, value } => write!(
                f,
                "chart {ramp}-ramp-{stop} is '{value}', not a #rrggbb literal: the gate measures, \
                 and the lowering draws, literal colour"
            ),
            RampFinding::StepTooClose {
                ramp,
                stop,
                hexes: [a, b],
                vision,
                distance,
            } => write!(
                f,
                "adjacent {ramp} ramp stops {stop} {a} and {} {b} are too close under {vision}: \
                 OKLab dE {distance:.1}, floor {STEP_FLOOR:.0}",
                stop + 1
            ),
            RampFinding::LabelContrast {
                ramp,
                stop,
                hex,
                ratio,
            } => write!(
                f,
                "{ramp} ramp stop {stop} {hex} does not carry a {RAMP_INK} value label: contrast \
                 {ratio:.2}:1, floor {CONTRAST_FLOOR:.1}:1"
            ),
        }
    }
}

/// Everything wrong with one ramp. One of the wrong shape, or with a stop that is no colour, is
/// refused for that alone: there is nothing to measure.
fn ramp_findings(ramp: &'static str, diverging: bool, stops: &[&'static str]) -> Vec<RampFinding> {
    let needs = match stops.len() {
        0 | 1 => Some("at least 2 stops"),
        count if count > MOST_STOPS => Some("at most 9 stops"),
        count if diverging && count % 2 == 0 => {
            Some("an odd number of stops, so the midpoint has a centre stop")
        }
        _ => None,
    };
    if let Some(needs) = needs {
        let stops = stops.len();
        return vec![RampFinding::Shape { ramp, stops, needs }];
    }
    let numbered = || (1..).zip(stops.iter().copied());
    let unread: Vec<RampFinding> = numbered()
        .filter(|(_, value)| linear_rgb(value).is_none())
        .map(|(stop, value)| RampFinding::NotLiteral { ramp, stop, value })
        .collect();
    if !unread.is_empty() {
        return unread;
    }
    let measured: Vec<(usize, &'static str, Linear)> = numbered()
        .filter_map(|(stop, hex)| Some((stop, hex, linear_rgb(hex)?)))
        .collect();
    let steps = measured.windows(2).flat_map(|pair| {
        let (stop, a, from) = pair[0];
        let (_, b, to) = pair[1];
        let seen = |vision, matrix: &[Linear; 3]| {
            let see = |colour| oklab(simulated(matrix, colour));
            (vision, distance(see(from), see(to)))
        };
        // The worse of the two simulations is the one a reader meets.
        let (protan, deutan) = (seen("protanopia", &PROTAN), seen("deuteranopia", &DEUTAN));
        let worse = if deutan.1 < protan.1 { deutan } else { protan };
        let full = ("full colour vision", distance(oklab(from), oklab(to)));
        [full, worse]
            .into_iter()
            .filter(|(_, distance)| *distance < STEP_FLOOR)
            .map(move |(vision, distance)| RampFinding::StepTooClose {
                ramp,
                stop,
                hexes: [a, b],
                vision,
                distance,
            })
    });
    let ink = linear_rgb(RAMP_INK).map_or(0.0, luminance);
    let unreadable = measured.iter().filter_map(|&(stop, hex, colour)| {
        let own = luminance(colour);
        let ratio = (own.max(ink) + 0.05) / (own.min(ink) + 0.05);
        (ratio < CONTRAST_FLOOR).then_some(RampFinding::LabelContrast {
            ramp,
            stop,
            hex,
            ratio,
        })
    });
    steps.chain(unreadable).collect()
}

/// A colour's red, green and blue in linear light.
type Linear = [f64; 3];

fn linear_rgb(hex: &str) -> Option<Linear> {
    let digits = hex.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| {
        let c = f64::from(u8::from_str_radix(&digits[at..at + 2], 16).ok()?) / 255.0;
        Some(if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        })
    };
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn luminance([r, g, b]: Linear) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn times(row: &Linear, by: Linear) -> f64 {
    row[0] * by[0] + row[1] * by[1] + row[2] * by[2]
}

fn oklab(colour: Linear) -> Linear {
    let cones = [
        [0.4122214708, 0.5363325363, 0.0514459929],
        [0.2119034982, 0.6806995451, 0.1073969566],
        [0.0883024619, 0.2817188376, 0.6299787005],
    ]
    .map(|row| times(&row, colour).cbrt());
    [
        [0.2104542553, 0.7936177850, -0.0040720468],
        [1.9779984951, -2.4285922050, 0.4505937099],
        [0.0259040371, 0.7827717662, -0.8086757660],
    ]
    .map(|row| times(&row, cones))
}

/// Machado, Oliveira and Fernandes (2009) at severity 1, in linear light.
const PROTAN: [Linear; 3] = [
    [0.152286, 1.052583, -0.204868],
    [0.114503, 0.786281, 0.099216],
    [-0.003882, -0.048116, 1.051998],
];
const DEUTAN: [Linear; 3] = [
    [0.367322, 0.860646, -0.227968],
    [0.280085, 0.672501, 0.047413],
    [-0.011820, 0.042940, 0.968881],
];

fn simulated(matrix: &[Linear; 3], colour: Linear) -> Linear {
    [0, 1, 2].map(|k| times(&matrix[k], colour).clamp(0.0, 1.0))
}

fn distance(a: Linear, b: Linear) -> f64 {
    let squares = [0, 1, 2].map(|k| (a[k] - b[k]).powi(2));
    100.0 * squares.iter().sum::<f64>().sqrt()
}

// ── The scale and its key ────────────────────────────────────────────────────

/// The ink on every stop of a ramp.
pub(super) const RAMP_INK: &str = "#1a1a19";

/// A declared scale, settled over the values it colours: the ramp, and the ends and midpoint
/// the key states. A diverging scale runs as far below its midpoint as above it.
pub(super) struct ColourScale {
    pub(super) ramp: &'static [&'static str],
    pub(super) low: f64,
    pub(super) high: f64,
    /// A diverging scale's midpoint, and how far it runs either way.
    middle: Option<(f64, f64)>,
}

impl ColourScale {
    pub(super) fn of(
        ramps: &ChartRamps,
        scale: Option<&ChartScale>,
        values: &[f64],
    ) -> ColourScale {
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
                    ramp: ramps.diverging,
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
                    ramp: ramps.sequential,
                    low: bound(min, least),
                    high: bound(max, most),
                    middle: None,
                }
            }
        }
    }

    /// The colour of a value: a bin is a run of the scale, and each has one stop of the ramp.
    pub(super) fn fill_of(&self, v: f64) -> &'static str {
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
    pub(super) fn words(&self, text: impl Fn(f64) -> String) -> [Option<String>; 3] {
        let middle = self.middle.map(|(at, _)| at);
        [Some(self.high), middle, Some(self.low)].map(|at| at.map(&text))
    }
}

/// A look that is no bin: its word, and its swatch by its left edge and middle.
pub(super) struct RampKey {
    pub(super) word: &'static str,
    pub(super) swatch: fn(f64, f64) -> Vec<Shape>,
}

/// How far below its top a key's line stands from the next one's.
pub(super) fn key_line() -> f64 {
    text_line_height(TICK_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR)
}

/// Where the first key stands below the ramp's foot.
pub(super) const KEY_DROP: f64 = CATEGORY_LABEL_OFFSET_Y - TICK_LABEL_BASELINE_DY;

/// The column beside a plot whose right edge is `plot_x1`: one swatch a stop with the highest
/// bin on top, the scale's ends and midpoint beside it, and the keys below.
pub(super) fn ramp_column(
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

/// How far right of the plot's edge that column reaches, by the words in it.
pub(super) fn ramp_reserve<'a>(words: impl Iterator<Item = &'a str>) -> f64 {
    let widest = words.map(|word| text_width(TICK_FONT_SIZE, word));
    LEGEND_COLUMN_GAP + LEGEND_LABEL_OFFSET_X + widest.fold(0.0, f64::max)
}

/// A key's swatch as a square in a look of its own.
pub(super) fn square_swatch(style: DrawStyle, x: f64, y: f64) -> Shape {
    Shape::Rectangle {
        x,
        y: r2(y - LEGEND_SWATCH_SIZE / 2.0),
        width: LEGEND_SWATCH_SIZE,
        height: LEGEND_SWATCH_SIZE,
        corner_radius: None,
        style,
    }
}
