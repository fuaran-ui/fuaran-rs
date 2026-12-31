//! Chart → Drawing lowering (Phase 551, lower-in-host posture for fuaran-rs).
//!
//! `Chart` is a *semantic* wire kind; it must be *lowered* to a `Drawing`
//! subtree before it can paint. This module is the Rust port of the canonical
//! F# reference lowering (`Fuaran.UI.Charts.lower`, themed per the theme-aware
//! chart-lowering tier) — the bounded layout engine that turns a resolved
//! `ChartSpec` + data rows into a canonical [`DrawingSpec`] (scales, ticks,
//! axes, gridlines, legend, series geometry).
//!
//! **Why fuaran-rs lowers in-host (unlike the headless fuaran-go host).**
//! fuaran-rs ships a browser-native `wasm32` client that *renders* — through the
//! very same server renderer. Lowering a raw `Chart` to a `Drawing` here means a
//! chart reaches the browser as first-party inline SVG, so the WASM client hits
//! parity with the "Chart-as-data" demo without a bespoke per-host chart drawer.
//! A headless host that paints nothing has no such claim; this one does.
//!
//! **Determinism (the byte-parity contract).** A fixed pixel `viewBox`, a
//! `{1,2,5}·10ⁿ` nice-tick rule, and round-half-up-to-2dp coordinate rounding,
//! so the output depends only on the `ChartSpec` + data — never on enumeration
//! order or platform float printing. The F# output is the golden; the shared
//! `wire-format-fixtures/chart-lowering/*` corpus pins this port byte-identical
//! to it (see `tests/chart_lowering.rs`).
//!
//! **Lowered arms:** `Bar` (grouped + stacked), `Line`, `Area` (overlaid +
//! stacked), `Scatter` (linear numeric x-scale, point marks), `Pie` (polar,
//! cubic-approximated wedges), `Donut`, `Histogram`, and `Heatmap` (its grid of
//! cells, in [`heatmap`]). `stacked` on a kind where stacking is meaningless (`Line` /
//! `Scatter` / `Pie`) is ignored — the flag only changes `Bar` / `Area`
//! geometry.
//!
//! **Stated series (Phase 3126).** `Bar`, `Line` and `Area` draw the series a chart
//! states in `series`, each with its own mark, axis, stack, role and label, and
//! `normalized` draws the left axis's stacks as shares. A series' `interval` is not drawn.
//!
//! **Missing and withheld values (Phase 2808).** Neither is a zero, on any kind. A missing
//! value is a gap: no mark, no slice and no legend entry. A withheld one, its row's
//! `withheld_field` being `true`, is a placeholder of one size that names its series and its
//! category and no number, and the summary counts them.
//!
//! **Boxes, spans, tiles and flows (Phase 3130).** `BoxPlot`, `RangeBar`, `Treemap` and
//! `Sankey` are drawn from what their rows hold rather than a value a category, whole and
//! either way up, by the child module [`marks`]; `mark_rows` reads their rows, for the
//! validator too, and `geometry` places tiles, nodes and ribbons.
//!
//! **Regions (Phase 3131).** `Choropleth` colours the outlines it states by its rows' values,
//! on a heatmap's scale, in `marks::regions`; `ramps` holds the scale, its key and its gate.
//!
//! **Legend placement (Phase 880).** ONE legend with four placements
//! (`legendPosition`: `Top | Right | Bottom | None`), the default `Right` — a
//! vertical column whose width is the MAX of its entries (bounded, truncated)
//! rather than a band whose width is their SUM (unbounded, and silently off the
//! canvas past enough entries). Since the 2026-08-18 operator decision an
//! explicit `Top`/`Bottom` whose entries do not PACK into one band row falls
//! back to that column too, so the band can no longer overflow at all — the arms
//! read "band if it fits, column if it cannot", with no wire change.
//! The cartesian arms legend their SERIES and only
//! when there is more than one; the PIE arm legends its CATEGORIES with
//! `name (NN%)` labels, which is why a single-series pie legends and a
//! single-series bar does not. Both arms now draw through the same emitter.
//!
//! **Keyed mark identity (Phase 642).** Every data-bearing shape's style is
//! stamped with a derivation-based `markId` — `series-field|category-key` on a
//! per-datum mark, the series field alone on a series-level mark (Line/Area) —
//! stable under row reorder and data refresh (object constancy). Chrome (axes,
//! gridlines, labels, legend) deliberately stays unstamped.

use super::chart_handles::{DrawnHandle, HIT_RADIUS, ValueScales, drawn_handles, handle_lines};
use crate::canonical::format_number;
use crate::wire::{
    Binding, ChartAnnotation, ChartAnnotationRange, ChartAnnotationX, ChartDataLabels,
    ChartInterval, ChartKind, ChartLegendPosition, ChartSeriesAxis, ChartSeriesKind,
    ChartSeriesRole, ChartSeriesSpec, ChartXScale, ChartYScale, CurveCommand, CurveMethod,
    DrawPoint, DrawStyle, DrawingHandle, DrawingScale, DrawingSpec, Emphasis, Format, RangePair,
    Shape, StaticValue, TextAnchor, TextSource, ViewBox,
};

mod geometry;
mod heatmap;
pub(crate) mod mark_rows;
mod marks;
mod ramps;

pub use ramps::{ChartRamps, RampFinding};

use mark_rows::{MarkRows, draws_marks, is_promoted_kind};

// ─── Layout constants (the fixed canonical drawing space) ────────────────────

const W: f64 = 640.0;
const H: f64 = 400.0;
/// The radius of a Scatter point.
const SCATTER_POINT_RADIUS: f64 = 4.0;
const MARGIN_TOP: f64 = 64.0; // title + legend band
const MARGIN_RIGHT: f64 = 28.0;
// Phase 879 — both of these are now the FLOOR of an autosized margin, not the
// margin itself: the left one is derived from the widest FORMATTED y tick, the
// bottom one from the drop a tilted (or vertical) category label needs.
const MARGIN_BOTTOM: f64 = 56.0; // x-axis category labels + x-axis title
const MARGIN_LEFT: f64 = 64.0; // right-aligned y-axis tick labels

// The plot rectangle is NOT a constant since Phase 879: it depends on the text
// the chart is going to print (the widest formatted y tick decides the left
// margin, the category labels' tilt decides the bottom one), so it is computed
// per lowering.

/// Ceiling on the autosized left margin, as a share of the canvas width.
const MARGIN_LEFT_MAX_SHARE: f64 = 0.3;
/// Ceiling on the autosized bottom margin, as a share of the canvas height.
const MARGIN_BOTTOM_MAX_SHARE: f64 = 0.35;
/// Breathing room between an autosized margin's content and the canvas edge —
/// also absorbs the few percent by which a real font differs from the table.
const AXIS_LABEL_PADDING: f64 = 6.0;
/// Font size of tick / category / axis-title / legend text.
const TICK_FONT_SIZE: f64 = 13.0;
/// A line's height as a multiple of its font size (Phase 879).
const TEXT_LINE_HEIGHT_FACTOR: f64 = 1.2;
/// Drop from the x-axis spine to the category / x-tick label baseline.
const CATEGORY_LABEL_OFFSET_Y: f64 = 20.0;
/// Distance from the canvas bottom to the x-axis title's BASELINE.
const AXIS_TITLE_BOTTOM_OFFSET: f64 = 12.0;
/// Font size of the subtitle (Phase 878). Deliberately BELOW the title's — the
/// subtitle is a qualifier on the title, and a qualifier set at the same size
/// competes with what it qualifies.
const SUBTITLE_FONT_SIZE: f64 = 13.0;
/// Baseline y of the subtitle — directly under the title, and sharing its
/// anchor, so the two read as one block.
const SUBTITLE_BASELINE_Y: f64 = 38.0;
/// x of the ROTATED y-axis title's baseline, measured from the canvas LEFT EDGE
/// (Phase 878) — not from the autosized margin, so the title does not slide
/// about as tick widths change. A rotated-by `-Y_AXIS_TITLE_DEGREES` label's
/// ascenders extend LEFT of its baseline, which is why this sits near the outer
/// edge of the reserved band rather than at it.
const Y_AXIS_TITLE_OFFSET_X: f64 = 18.0;
/// The MAGNITUDE of the y-axis title's rotation, in degrees (Phase 878).
/// Emitted as `rotation = -Y_AXIS_TITLE_DEGREES`: rotation is clockwise (SVG's
/// convention), so the negative angle reads BOTTOM-UP — the conventional
/// treatment, and the same sign convention `VERTICAL_TILT_DEGREES` already uses.
const Y_AXIS_TITLE_DEGREES: f64 = 90.0;
/// The MAGNITUDE of the MIDDLE RUNG of the category-label angle ladder, in
/// degrees. The ladder is fit-driven and UNIFORM per axis: flat while every label
/// fits its band, all at this angle when any does not, all vertical when this
/// angle no longer packs either. (Phase 879 read the tilt as the resting state;
/// Phase 903's correction makes it the middle rung.) `0` opts out of rotation
/// entirely — flat at every label length, never escalated instead.
const LABEL_TILT_DEGREES: f64 = 30.0;
/// The terminal rung of the ladder: one line height along the axis whatever the
/// label's length, so it packs at any category count.
const VERTICAL_TILT_DEGREES: f64 = 90.0;
// ── Legend geometry (Phase 880 — ONE legend, four placements) ───────────────
//
// Both shapes are here because both are reachable from any arm: a horizontal
// BAND (the `Top` / `Bottom` arms — Phase 879's per-entry pitch) and a vertical
// COLUMN (`Right`, the default — one row per entry, the plot shrinking by the
// column's width). The pie arm draws through exactly these constants too since
// Phase 880; its own inlined legend numbers are retired into them at their own
// values, so no pie geometry was restyled by the unification.
/// Gap from a legend swatch's left edge to its label's left edge.
const LEGEND_LABEL_OFFSET_X: f64 = 15.0;
/// BAND arms only. Horizontal padding after a legend entry's label, before the
/// next entry's swatch (Phase 879). The pitch itself is per-entry, not a fixed
/// stride.
const LEGEND_ENTRY_GAP: f64 = 24.0;
/// Side length of a (square) legend swatch.
const LEGEND_SWATCH_SIZE: f64 = 10.0;
/// Corner radius of a legend swatch.
const LEGEND_SWATCH_CORNER_RADIUS: f64 = 2.0;
/// BAND arms only. Top y of a legend swatch in the TOP band, measured from the
/// canvas top. The `Bottom` band mirrors from the canvas bottom via
/// `LEGEND_LABEL_BASELINE_DY`, so it needs no second constant.
const LEGEND_SWATCH_Y: f64 = 34.0;
/// BAND arms only. Baseline y of a legend label in the TOP band.
const LEGEND_LABEL_BASELINE_Y: f64 = 43.0;
/// COLUMN arms only. Vertical pitch between legend rows.
const LEGEND_ROW_PITCH_Y: f64 = 20.0;
/// Phase 3126 — how many rows a band legend may wrap to when its names say a role
/// or an axis; past them it takes the right-hand column.
const LEGEND_BAND_MAX_ROWS: usize = 3;
/// COLUMN arms (and the `Bottom` band). Baseline nudge from a legend row's TOP
/// to its label's baseline — the relation that lets a row be placed by its top
/// edge and still read as one line.
const LEGEND_LABEL_BASELINE_DY: f64 = 9.0;
/// COLUMN arms only. Gap between the plot's edge and the legend column's
/// swatches. The column's own trailing clearance to the canvas edge is
/// `MARGIN_RIGHT`, which is what it always was.
const LEGEND_COLUMN_GAP: f64 = 16.0;
/// Ceiling on the legend column's width, as a share of `W`. Same posture as the
/// margin autosizes: a pathological series name is truncated with the
/// deterministic ellipsis rather than allowed to eat the plot. The column is
/// otherwise sized from the widest name.
const LEGEND_COLUMN_MAX_SHARE: f64 = 0.3;

/// A fixed, deterministic categorical palette (series index → colour).
///
/// Phase 875 — palette v2, 8 slots, fixed assignment order. Validated on both
/// surfaces (light + dark) against the OKLab gate set (lightness band, chroma
/// floor, adjacent-pair CVD ΔE, adjacent-pair normal-vision ΔE). The
/// ASSIGNMENT ORDER is load-bearing — the gates are measured over ADJACENT
/// pairs, so re-ordering the array can drop a passing set below the floor.
/// Do not cycle or sort it.
const PALETTE: [&str; 8] = [
    "#1a86ac", // loch blue
    "#bf831c", // ochre
    "#a51574", // magenta
    "#21a766", // green
    "#6454e5", // violet
    "#af153d", // crimson
    "#21a2b2", // teal
    "#d3241b", // vermilion
];

fn colour_for(i: usize) -> &'static str {
    PALETTE[i % PALETTE.len()]
}

// ─── Surface-relative ink (theme-aware lowering) ─────────────────────────────
//
// Structural + text ink is `currentColor` at a per-role opacity, so a lowered
// chart inks from the surface's own text colour and is legible on a light OR a
// dark surface without a CSS override. Series (data) colours stay hex — they
// must stay distinct + read on both surfaces.
const INK: &str = "currentColor";
const AXIS_OPACITY: f64 = 0.8;
const GRID_OPACITY: f64 = 0.12;
const LABEL_OPACITY: f64 = 0.66;

/// Gap between the y-axis spine and the right edge of a tick label (Phase 875:
/// widened alongside `TICK_MARK_LENGTH`, which occupies the first stretch of
/// this gap).
const TICK_LABEL_GAP: f64 = 12.0;
/// The middle of a line of tick labels → its baseline.
const TICK_LABEL_BASELINE_DY: f64 = 4.0;

/// Length of the small OUTSIDE tick marks on both axes (Phase 875): y-axis
/// marks run left from the spine, x-axis marks run down from it, so neither
/// eats plot area. Inked at axis strength, one per y tick and one per
/// category band centre (or per x tick on the Scatter arm).
const TICK_MARK_LENGTH: f64 = 5.0;

/// Hard pixel ceiling on a single bar's thickness (Phase 875). The bar takes
/// the MIN of its band share and this cap, then is centred in its slot.
const BAR_MAX_THICKNESS: f64 = 28.0;
/// The share of a category's band its bars take between them.
const BAR_GROUP_WIDTH_FRACTION: f64 = 0.7;

/// How thick a bar is in its own slot.
fn bar_thickness(slot: f64) -> f64 {
    r2((slot * 0.9).min(BAR_MAX_THICKNESS))
}

// ── Data-label geometry (Phase 881 — the `Ends` placements) ─────────────────
//
// NONE of these feeds a margin: a data label never makes the plot smaller, it
// either fits the room the picture already has or it is suppressed. That is what
// keeps `Off` byte-identical to the pre-881 layout rather than merely visually
// similar.
//
// The font size is one point BELOW the tick size, and a constant of its own: a
// tick sits OUTSIDE the plot in a column, where a data label sits INSIDE it
// competing with the mark it describes.
const DATA_LABEL_FONT_SIZE: f64 = 12.0;
// Clearance between a bar's cap and the nearest ink of its label, in BOTH
// directions — one constant used twice, so the two placements are mirrors.
const DATA_LABEL_OFFSET_Y: f64 = 5.0;
// Clearance a label keeps from the plot edge, and half the clearance it keeps
// from its neighbour's. Feeds the fit gate only.
const DATA_LABEL_PADDING: f64 = 2.0;
// Gap from a line/area endpoint to the left edge of its label.
const DATA_LABEL_END_OFFSET_X: f64 = 6.0;
// Rise from a line/area endpoint to its label's baseline — the nudge that takes
// the text off the line it belongs to.
const DATA_LABEL_END_NUDGE_Y: f64 = 5.0;

// ── Annotation ink + geometry (Phase 1490/1491/1492 — §4l) ───────────────────
//
// §4l's "never geometry, never style" prohibition has two halves with two owners,
// and this is the second: an annotation carries an ADDRESS and a LABEL, and every
// pixel and every drop of ink it draws with comes from here. That is what makes a
// data-addressed annotation survive a theme flip and a restyle where a placed
// overlay does not.
//
// The LABEL constants are named for the FAMILY, not for the reference line: all
// three members label under exactly the same rule (carried `TextSource`,
// fit-gated, suppressed on no-fit), so one set serves them all and a later member
// adds only its own INK. The four match their Phase-881 data-label counterparts by
// VALUE rather than by reference.

/// Stroke width of a reference line. Between the grid's and the series': an
/// annotation is more than chrome and less than data.
const REFERENCE_STROKE_WIDTH: f64 = 1.5;
/// Per-role opacity for a reference line's ink. Well above `GRID_OPACITY` — a
/// threshold a reader is meant to see — and below `AXIS_OPACITY`, because it is
/// not a boundary of the space.
const REFERENCE_OPACITY: f64 = 0.55;
/// Phase 1491 — the event marker's ink, matching the reference line's by VALUE
/// rather than by reference: the two are the same weight of statement across the
/// two axes, but a host that wanted to distinguish them must be able to without
/// moving the horizontal one.
const EVENT_STROKE_WIDTH: f64 = 1.5;
const EVENT_OPACITY: f64 = 0.55;
/// Phase 1492 — the range band's FILL opacity. The LOWEST in this module, below
/// `GRID_OPACITY`, and that is the point rather than timidity: every other role
/// inks a hairline or a glyph, this one inks an AREA. A band is a tint of the
/// surface saying "this region", not a fill saying "this value".
const BAND_OPACITY: f64 = 0.08;
/// Font size of an annotation's label — one step below the tick size.
const ANNOTATION_LABEL_FONT_SIZE: f64 = 12.0;
/// Inset from the plot's LEFT edge to an annotation label's left edge. Left, not
/// right: the right edge is where the series-endpoint labels live.
const ANNOTATION_LABEL_OFFSET_X: f64 = 6.0;
/// Rise from an annotation's line to its label's baseline.
const ANNOTATION_LABEL_NUDGE_Y: f64 = 5.0;
/// Clearance an annotation label must keep from the edge of its budget. Feeds the
/// fit gate only; a label that cannot hold it is SUPPRESSED.
const ANNOTATION_LABEL_PADDING: f64 = 2.0;

/// One range band as a PLOT RECTANGLE: `(per-case index, x0, y0, x1, y1, label)`.
/// The index is the one both arms — value bands and x bands — were numbered with,
/// so sorting on it makes the paint order and the `annotation|band|<n>` mark ids
/// agree by construction rather than by the arms happening to be appended the
/// right way round.
type RangeBandRect<'a> = (usize, f64, f64, f64, f64, Option<&'a TextSource>);

/// GEOMETRIC gap between consecutive segments of a stacked bar (Phase 875) —
/// the segment is shortened on the side facing the next segment, so the
/// separation is absence of ink, not a surface-coloured stroke.
const STACK_SEGMENT_GAP: f64 = 2.0;

/// GEOMETRIC angular padding between pie wedges, in DEGREES (Phase 875) — half
/// is taken from each end of every wedge's sweep.
const WEDGE_GAP_DEGREES: f64 = 0.75;

/// A translucent categorical fill (Phase 637 — area bands; opacity dropped to
/// a wash by Phase 875). The gridlines stay legible through the band; the
/// series' full-strength Polyline edge on top carries the categorical colour
/// at full contrast.
const AREA_FILL_OPACITY: f64 = 0.12;

/// Phase 3126 — a forecast line: lengths of ink and of gap.
const FORECAST_DASH: [f64; 2] = [6.0, 6.0];
/// The opacity of a forecast bar, and the share of an area's own fill opacity a
/// forecast area takes. No stroke is added.
const FORECAST_OPACITY: f64 = 0.5;
/// The opacity of a comparison mark, on the same terms, its line included.
const COMPARISON_OPACITY: f64 = 0.5;

/// The chart's own font stack — carried in the wire, so a lowered chart is
/// self-contained + legible on every host without host CSS.
const TITLE_BASELINE_Y: f64 = 22.0;
const TITLE_FONT_SIZE: f64 = 18.0;
/// Phase 3127 — a `Donut`'s hole as a share of its radius, where none is stated.
const DONUT_INNER_RATIO: f64 = 0.6;
/// The total in a `Donut`'s hole; its label is at [`TICK_FONT_SIZE`].
const CENTRE_VALUE_FONT_SIZE: f64 = 24.0;
/// Enough to part two bars of a histogram, too little to read as a gap in the scale.
const HISTOGRAM_BAR_GAP: f64 = 1.0;
/// The line joining a series' name to a last point it was moved away from.
const SERIES_END_LEADER_OPACITY: f64 = 0.6;
/// Between a bin's start and its end.
const INTERVAL_DASH: &str = " – ";
/// What is said wherever a value would be, had it not been withheld (D38).
const WITHHELD_WORD: &str = "withheld";
/// The side of a withheld value's placeholder (Phase 2809): one size, so that no height reads
/// as a value.
const WITHHELD_MARK_SIZE: f64 = 8.0;
const CHART_FONT: &str = "system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif";

// ─── Deterministic numeric helpers ───────────────────────────────────────────

/// Round-half-up to 2 dp — a single deterministic rule every host reproduces
/// (avoids banker's-rounding / platform float-print divergence).
///
/// `pub(crate)` because the sparkline lowering beside this one obeys the SAME
/// rule (the `sparkline-lowering/*` corpus pins it in the same words), and two
/// copies of a rounding rule is exactly the shape both lowerings exist to
/// remove.
pub(crate) fn r2(x: f64) -> f64 {
    (x * 100.0 + 0.5).floor() / 100.0
}

// ─── Deterministic text metrics (Phase 879) ──────────────────────────────────
//
// A byte-for-byte MIRROR of the F# reference table
// (`Fuaran.UI.Charts.TextMetrics`) — mirrored, never re-derived, because the
// margins, the legend pitch and the label rotations it decides are all pinned
// by the shared `chart-lowering/*` corpus.
//
// THE APPROXIMATION IS THE SPEC. No host measures text: this one is headless
// (and, in the wasm32 arm, has no layout pass to consult either), and a
// browser's measurement depends on which member of the font stack actually
// resolved — either would make the lowering's output a function of the host,
// destroying the byte-identical cross-host property the corpus rests on. So the
// widths come from a FIXED table of per-character advance widths as a fraction
// of the font size (em), approximating a typical sans-serif. A real font
// differs by a few percent; `AXIS_LABEL_PADDING` absorbs it.
//
//   1. Five width classes; an unlisted character (including every non-ASCII
//      one) takes the DEFAULT, which is what makes the table total.
//   2. Width = font_size × Σ advance_em(ch), summed LEFT TO RIGHT (float
//      addition is not associative — the order is part of the spec), rounded
//      once at the end.
//   3. Line height = font_size × TEXT_LINE_HEIGHT_FACTOR.
//   4. Truncation keeps the longest prefix that still fits with the ellipsis;
//      when nothing fits the result is a bare `…`, never the empty string.

const THIN_EM: f64 = 0.28;
const NARROW_EM: f64 = 0.33;
const DEFAULT_EM: f64 = 0.55;
const WIDE_EM: f64 = 0.7;
const EXTRA_WIDE_EM: f64 = 0.9;
const ELLIPSIS: &str = "…";

/// One character's advance width as a fraction of the font size. Total: an
/// unlisted character takes `DEFAULT_EM`, so no host enumerates Unicode.
fn advance_em(ch: char) -> f64 {
    match ch {
        ' ' | '!' | '\'' | ',' | '.' | ':' | ';' | 'I' | 'i' | 'j' | 'l' | '|' => THIN_EM,
        '"' | '(' | ')' | '*' | '-' | '/' | '\\' | '[' | ']' | '{' | '}' | 'f' | 'r' | 't' => {
            NARROW_EM
        }
        '%' | '@' | 'M' | 'W' | 'm' => EXTRA_WIDE_EM,
        'J' | 'L' => DEFAULT_EM,
        'A'..='Z' | 'w' => WIDE_EM,
        _ => DEFAULT_EM,
    }
}

/// A string's advance width in em — summed LEFT TO RIGHT (rule 2).
fn advance_em_of(text: &str) -> f64 {
    let mut acc = 0.0;
    for ch in text.chars() {
        acc += advance_em(ch);
    }
    acc
}

/// The estimated rendered width of `text` at `font_size`, rounded once.
fn text_width(font_size: f64, text: &str) -> f64 {
    r2(font_size * advance_em_of(text))
}

/// The estimated line height at `font_size` (rule 3).
fn text_line_height(font_size: f64, line_height_factor: f64) -> f64 {
    r2(font_size * line_height_factor)
}

/// Does `text` fit a box `max_width` × `max_height` at `font_size`? The single
/// predicate a data-label gate answers inside/outside/suppress with, so a label
/// can never disagree with the margin that made room for it.
pub fn text_fits_box(
    font_size: f64,
    line_height_factor: f64,
    max_width: f64,
    max_height: f64,
    text: &str,
) -> bool {
    text_width(font_size, text) <= max_width
        && text_line_height(font_size, line_height_factor) <= max_height
}

/// Deterministic ellipsis truncation to `max_width` (rule 4). A string that
/// already fits comes back unchanged, so a host that never hits a bound never
/// sees a `…`.
fn truncate_to_width(font_size: f64, max_width: f64, text: &str) -> String {
    if text_width(font_size, text) <= max_width {
        return text.to_string();
    }
    let budget = max_width - text_width(font_size, ELLIPSIS);
    if budget < 0.0 {
        return ELLIPSIS.to_string();
    }
    let mut acc = 0.0;
    let mut take = 0usize;
    for (i, ch) in text.char_indices() {
        let next = acc + advance_em(ch);
        if r2(font_size * next) > budget {
            break;
        }
        acc = next;
        take = i + ch.len_utf8();
    }
    format!("{}{}", &text[..take], ELLIPSIS)
}

/// A "nice" number for the magnitude of `x` — the classic `{1,2,5}·10ⁿ`
/// selection used for axis ticks.
/// The reference host's `List.min` / `Array.min`, ported exactly (Phase 1677).
///
/// **Not `fold(f64::INFINITY, f64::min)`, which is what this file used and what
/// diverges.** Two differences, both observable:
///
///   * `f64::min` DISCARDS a NaN — it returns the other operand — where the
///     reference seeds on the FIRST element and moves only on `x < acc`. Since
///     every comparison against NaN is false, a NaN that arrives first is never
///     displaced and the extent IS NaN; one that arrives later never displaces
///     what is there. So the two hosts agree on a NaN in the middle of a series
///     and disagree on a NaN at its head, which is the discriminating case.
///   * seeding on ±∞ means an all-NaN series lowers to a `+∞ .. -∞` domain — an
///     inverted axis nothing in the pipeline refuses — where the reference
///     yields NaN and the downstream formatter shows it as such. An impossible
///     domain that renders is worse than a visibly absent one.
///
/// Returns `None` for an empty slice rather than a sentinel: the reference
/// throws there, and both call sites already guard emptiness with their own
/// value (`[0.0]` for the value axis, `0.0 .. 1.0` for a scatter's x). Handing
/// back a number would mean inventing the guard a third time, differently.
fn reference_min(values: &[f64]) -> Option<f64> {
    let (first, rest) = values.split_first()?;
    let mut acc = *first;
    for &v in rest {
        if v < acc {
            acc = v;
        }
    }
    Some(acc)
}

/// The reference host's `List.max` / `Array.max` — `reference_min`'s twin, and
/// the same reasoning with the comparison reversed.
fn reference_max(values: &[f64]) -> Option<f64> {
    let (first, rest) = values.split_first()?;
    let mut acc = *first;
    for &v in rest {
        if v > acc {
            acc = v;
        }
    }
    Some(acc)
}

/// `10^k`, by multiplication alone, so every host gets the same bits (Phase 3127): exact
/// going up to `10^22`, and correctly rounded going down.
fn pow10(k: i32) -> f64 {
    let p = (0..k.unsigned_abs()).fold(1.0, |p, _| p * 10.0);
    if k < 0 { 1.0 / p } else { p }
}

/// The greatest whole `k` with `10^k <= x`, for a finite `x` above zero.
fn decade_of(x: f64) -> i32 {
    let (mut k, mut p) = (0, 1.0f64);
    if x >= 1.0 {
        while p * 10.0 <= x && k < 400 {
            p *= 10.0;
            k += 1;
        }
    } else {
        while 1.0 / p > x && k > -400 {
            p *= 10.0;
            k -= 1;
        }
    }
    k
}

/// `log10 x` for a finite `x` above zero: the decade, and the logarithm of what is left of
/// it by the area-tangent series, whose eighteenth term is below a double's last bit once
/// the mantissa is under two. A library `log10` differs in its last bit between hosts.
fn log10(x: f64) -> f64 {
    const LN_2: f64 = std::f64::consts::LN_2;
    const LN_10: f64 = std::f64::consts::LN_10;
    if x.is_nan() || x <= 0.0 {
        return -400.0;
    }
    let decade = decade_of(x);
    let mut m = x / pow10(decade);
    let mut halvings = 0;
    while m >= 2.0 && halvings < 4 {
        m /= 2.0;
        halvings += 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let sum = (0..=18)
        .rev()
        .fold(0.0, |acc, k| acc * t2 + 1.0 / f64::from(2 * k + 1));
    f64::from(decade) + (f64::from(halvings) * LN_2 + 2.0 * t * sum) / LN_10
}

/// `text` in lines no wider than `max_width`, broken at its spaces; a word wider than a
/// line is cut to it.
fn wrap_to_width(font_size: f64, max_width: f64, text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        match lines.last_mut() {
            Some(line) if text_width(font_size, &format!("{line} {word}")) <= max_width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
        .iter()
        .map(|line| truncate_to_width(font_size, max_width, line))
        .collect()
}

fn nice_num(x: f64, round_it: bool) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let magnitude = pow10(decade_of(x));
    let f = x / magnitude;
    let nf = if round_it {
        if f < 1.5 {
            1.0
        } else if f < 3.0 {
            2.0
        } else if f < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    nf * magnitude
}

/// The value axis's target tick count — `nice_domain`'s target, and the base the
/// temporal ladder's ceiling is ONE MORE than (Phase 882): a continuous step can
/// be tuned to hit a target, a calendar rung jumps by 2–3× and cannot.
const TARGET_TICK_COUNT: f64 = 5.0;

/// A nice value domain + its tick values for `[lo, hi]`, targeting ~5 ticks.
fn nice_domain(lo: f64, hi: f64) -> (f64, f64, f64, Vec<f64>) {
    let hi = if hi == lo { lo + 1.0 } else { hi };
    let target_ticks = TARGET_TICK_COUNT;
    let range = nice_num(hi - lo, false);
    let step = nice_num(range / (target_ticks - 1.0), true);
    let nice_lo = (lo / step).floor() * step;
    let nice_hi = (hi / step).ceil() * step;
    // Enumerate ticks by integer count (float accumulation would drift).
    let count = ((nice_hi - nice_lo) / step).round() as i64;
    // Phase 3127 — a tick is a whole number of steps, never rounded: two decimals moved a
    // tick stepped finer than a hundredth.
    let first = (nice_lo / step).round() as i64;
    let ticks = (0..=count).map(|i| (first + i) as f64 * step).collect();
    (nice_lo, nice_hi, step, ticks)
}

// ─── The temporal x-axis (Phase 882) ─────────────────────────────────────────
//
// NORMATIVE CROSS-HOST SPEC, the same standing as the text metrics and the
// number formatter above: every conformant host reproduces this module exactly,
// and the shared `chart-lowering/*temporal*` goldens pin it byte-for-byte.
//
// FIVE RULES, and each one exists to remove a way two hosts could disagree.
//
//   1. THE UNIT IS THE DAY, and a date is an INTEGER: days since 1970-01-01 in
//      the PROLEPTIC GREGORIAN calendar. Nothing here reads a host date type, a
//      locale, a time zone, or a clock — no `std::time`, no date crate, ever, in
//      the layout path. The conversions are the fixed integer algorithms below
//      (Howard Hinnant's `days_from_civil` / `civil_from_days`, public domain),
//      exact for every date they admit and needing no leap-year table. A
//      timestamp cell's TIME-OF-DAY IS DISCARDED: the value is its UTC date.
//      That is the whole of the axis's time-zone policy, and it is stated rather
//      than inherited, because inheriting it from a host would make the picture
//      depend on where it was drawn.
//
//      Integer division must TRUNCATE TOWARD ZERO. Rust's `/` on integers
//      already does, which is exactly what these algorithms require — do NOT
//      "fix" it to a floor (JavaScript needs `Math.trunc`, Python a truncating
//      helper rather than `//`, which floors). The two algorithms bias their
//      operands into the non-negative range precisely so truncation is the only
//      convention they need.
//
//   2. THE DOMAIN IS THE DATA'S OWN EXTENT, UNEXPANDED — `[min, max]`, so the
//      first and last points sit on the plot's edges. It is NOT snapped outward
//      to a tick boundary (the value axis's `nice_domain` posture), because a
//      calendar boundary is a coarse thing to round to: nicing a 30-day domain
//      to whole months would add a month of empty plot at each end to make room
//      for ticks nobody asked for. The ticks come to the domain instead. A
//      degenerate domain (every row the same date, or no rows) becomes
//      `[lo, lo+1]`, the same guard `nice_domain` applies for the same reason.
//
//   3. THE TICKS ARE CALENDAR-ALIGNED INSTANTS INSIDE THE DOMAIN, at a step
//      drawn from a FIXED LADDER — the `{1,2,5}·10ⁿ` rule's analogue for units
//      that are not decimal:
//
//        1, 2, 5, 10 DAYS · 1, 2, 3, 6 MONTHS · {1,2,5}·10ⁿ YEARS (n ≤ 6)
//
//      The chosen rung is the FIRST whose in-domain tick count fits the ceiling;
//      the coarsest rung is the fallback nothing else fits. Day rungs step from
//      the DOMAIN'S OWN START (a "nice" 2-day or 5-day boundary does not exist —
//      days are uniform, so the honest anchor is the first datum); month rungs
//      land on month starts where `(month-1) mod k = 0`, which makes `k = 3` the
//      calendar quarters and `k = 6` January and July; year rungs land on the
//      January 1 of years where `year mod k = 0`.
//
//      The ceiling is `TARGET_TICK_COUNT + 1` (6 at the shipped default) rather
//      than the target itself. The value axis's step is CONTINUOUS and can be
//      tuned to hit a target; a calendar rung jumps by 2–3× and cannot, so
//      rounding down a rung loses roughly half the ticks. Counts are computed
//      WITHOUT generating the ticks, so the ladder can be walked from its
//      densest rung on a millennium-wide domain without unbounded work.
//
//   4. THE FORMAT FOLLOWS THE STEP'S NOMINAL LENGTH, at the operator's
//      thresholds: `> 365` days ⇒ `yyyy`, `> 27` ⇒ `mmm yy`, else `dd mmm yy`.
//      Nominal, not measured: a month is `365.2425 / 12 = 30.436875` days and a
//      year `365.2425`, so the rung decides the format and the DATA cannot.
//      Measuring the actual tick gaps instead would put the year rung's average
//      at exactly 365.0 across a run of non-leap years (1900–1903, say) and flip
//      a decade chart from `yyyy` to `mmm yy` on a property of the calendar
//      nobody was asking about. The thresholds are calibrated for this: the
//      1-month rung clears 27 and the 6-month rung does not clear 365, so each
//      threshold separates two ADJACENT rungs.
//
//   5. THE MONTH NAMES ARE PART OF THE SPEC. English three-letter
//      abbreviations, invariant, never a locale lookup — an i18n date axis is a
//      different feature with its own vocabulary, and a chart whose golden bytes
//      changed with the host's culture would not be certifiable at all.

/// The English three-letter month abbreviations, in calendar order. INVARIANT —
/// part of the wire-visible spec (rule 5), never a locale lookup.
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The calendar unit a tick step counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemporalUnit {
    Days,
    Months,
    Years,
}

/// One rung of the ladder: `count` of `unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TemporalStep {
    unit: TemporalUnit,
    count: i64,
}

/// Phase 3127 — how far apart an instant axis's ticks stand: a step of the clock in
/// milliseconds, or one of the calendar's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstantStep {
    Clock(i64),
    Calendar(TemporalStep),
}

/// The step a time axis is ticked at: in days on a `Temporal` one, in milliseconds on an
/// `Instant` one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeStep {
    Days(TemporalStep),
    Instants(InstantStep),
}

/// The calendar the temporal x-axis runs on, and the tick rule over it. Pure
/// integer arithmetic over days since 1970-01-01 (proleptic Gregorian): no host
/// date type, no locale, no time zone, no time-of-day.
mod temporal {
    use super::{InstantStep, MONTH_NAMES, TemporalStep, TemporalUnit};

    /// Gregorian leap year (proleptic — the rule applies to every year the parser
    /// admits, with no historical exception).
    const fn is_leap_year(y: i64) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }

    /// Days in a month — the one place the calendar's irregularity is written
    /// down, used by the PARSER only (the conversions below need no table).
    const fn days_in_month(y: i64, m: i64) -> i64 {
        if m == 2 {
            if is_leap_year(y) { 29 } else { 28 }
        } else if m == 4 || m == 6 || m == 9 || m == 11 {
            30
        } else {
            31
        }
    }

    /// `(y, m, d)` → days since 1970-01-01. Hinnant's `days_from_civil`: exact for
    /// every proleptic-Gregorian date, no leap table, integer-only. Division
    /// truncates toward zero — the operands are biased so that is the only
    /// convention needed (rule 1).
    pub const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
        let y = if month <= 2 { year - 1 } else { year };
        let era = (if y >= 0 { y } else { y - 399 }) / 400;
        let yoe = y - era * 400; // [0, 399]
        let mp = if month > 2 { month - 3 } else { month + 9 }; // March-based month
        let doy = (153 * mp + 2) / 5 + day - 1; // [0, 365]
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
        era * 146097 + doe - 719468
    }

    /// Days since 1970-01-01 → `(y, m, d)`. Hinnant's `civil_from_days`, the exact
    /// inverse of [`days_from_civil`].
    pub const fn civil_from_days(days: i64) -> (i64, i64, i64) {
        let z = days + 719468;
        let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
        let doe = z - era * 146097; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11], March-based
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    /// Parse a canonical ISO-8601 date to days since epoch — `YYYY-MM-DD`,
    /// optionally followed by `T…`, whose time-of-day is DISCARDED (rule 1).
    /// STRICT by shape and by calendar: four digits, two, two, both hyphens, a
    /// month in 1–12 and a day the month actually has. `None` for everything
    /// else, including a locale spelling (`15/01/2026`) and a bare year —
    /// admitting either would be the string-sniffing this axis exists to avoid.
    ///
    /// Indexes BYTES, never chars, and never slices: every byte the shape admits
    /// is ASCII, so a multi-byte character can only make a comparison FAIL. Both
    /// length gates precede every index, so a non-ASCII input returns `None`
    /// rather than panicking.
    pub fn try_parse_day(text: &str) -> Option<i64> {
        let b = text.as_bytes();
        if b.len() < 10 {
            return None;
        }
        if b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        if b.len() > 10 && b[10] != b'T' {
            return None;
        }
        let digits = |start: usize, len: usize| -> Option<i64> {
            let mut acc: i64 = 0;
            for &c in &b[start..start + len] {
                if c.is_ascii_digit() {
                    acc = acc * 10 + i64::from(c - b'0');
                } else {
                    return None;
                }
            }
            Some(acc)
        };
        match (digits(0, 4), digits(5, 2), digits(8, 2)) {
            (Some(y), Some(m), Some(d))
                if (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m) =>
            {
                Some(days_from_civil(y, m, d))
            }
            _ => None,
        }
    }

    /// The step's NOMINAL length in days (rule 4) — a mean Gregorian month and
    /// year, so the FORMAT is a property of the rung rather than of the data.
    pub fn nominal_days(step: TemporalStep) -> f64 {
        match step.unit {
            TemporalUnit::Days => step.count as f64,
            TemporalUnit::Months => step.count as f64 * 30.436_875, // 365.2425 / 12
            TemporalUnit::Years => step.count as f64 * 365.2425,
        }
    }

    /// One rung, spelled out.
    const fn rung(unit: TemporalUnit, count: i64) -> TemporalStep {
        TemporalStep { unit, count }
    }

    /// The ladder, ASCENDING (rule 3). Written out rather than generated: it is a
    /// pinned vocabulary five hosts mirror, and an explicit list cannot drift on a
    /// difference of opinion about integer exponentiation.
    const LADDER: [TemporalStep; 29] = [
        rung(TemporalUnit::Days, 1),
        rung(TemporalUnit::Days, 2),
        rung(TemporalUnit::Days, 5),
        rung(TemporalUnit::Days, 10),
        rung(TemporalUnit::Months, 1),
        rung(TemporalUnit::Months, 2),
        rung(TemporalUnit::Months, 3),
        rung(TemporalUnit::Months, 6),
        rung(TemporalUnit::Years, 1),
        rung(TemporalUnit::Years, 2),
        rung(TemporalUnit::Years, 5),
        rung(TemporalUnit::Years, 10),
        rung(TemporalUnit::Years, 20),
        rung(TemporalUnit::Years, 50),
        rung(TemporalUnit::Years, 100),
        rung(TemporalUnit::Years, 200),
        rung(TemporalUnit::Years, 500),
        rung(TemporalUnit::Years, 1_000),
        rung(TemporalUnit::Years, 2_000),
        rung(TemporalUnit::Years, 5_000),
        rung(TemporalUnit::Years, 10_000),
        rung(TemporalUnit::Years, 20_000),
        rung(TemporalUnit::Years, 50_000),
        rung(TemporalUnit::Years, 100_000),
        rung(TemporalUnit::Years, 200_000),
        rung(TemporalUnit::Years, 500_000),
        rung(TemporalUnit::Years, 1_000_000),
        rung(TemporalUnit::Years, 2_000_000),
        rung(TemporalUnit::Years, 5_000_000),
    ];

    /// Round an index UP to the next multiple of `k`.
    const fn ceil_to(k: i64, i: i64) -> i64 {
        (i + k - 1) / k * k
    }

    /// The aligned window a MONTH rung covers: `(first aligned month index,
    /// count)` over `[lo, hi]`, in month-index space (`year·12 + month - 1`).
    /// Closed-form, so a count never generates a tick.
    fn month_window(k: i64, lo: i64, hi: i64) -> (i64, i64) {
        let (y0, m0, d0) = civil_from_days(lo);
        // A `lo` past the 1st means `lo`'s own month start is outside the domain.
        let first_idx = (y0 * 12 + m0 - 1) + i64::from(d0 > 1);
        let first = ceil_to(k, first_idx);
        let (y1, m1, _) = civil_from_days(hi);
        // `hi`'s own month start is always inside the domain (its day ≥ 1).
        let last = (y1 * 12 + m1 - 1) / k * k;
        if last < first {
            (first, 0)
        } else {
            (first, (last - first) / k + 1)
        }
    }

    /// The YEAR rung's twin of [`month_window`], in year space.
    fn year_window(k: i64, lo: i64, hi: i64) -> (i64, i64) {
        let (y0, m0, d0) = civil_from_days(lo);
        let first_year = y0 + i64::from(!(m0 == 1 && d0 == 1));
        let first = ceil_to(k, first_year);
        let (y1, _, _) = civil_from_days(hi);
        let last = y1 / k * k;
        if last < first {
            (first, 0)
        } else {
            (first, (last - first) / k + 1)
        }
    }

    /// How many `step`-aligned ticks fall in `[lo, hi]` — CLOSED-FORM, never by
    /// generation (rule 3), so walking the ladder is O(rungs) whatever the span.
    fn tick_count(step: TemporalStep, lo: i64, hi: i64) -> i64 {
        if hi < lo {
            return 0;
        }
        match step.unit {
            TemporalUnit::Days => (hi - lo) / step.count + 1,
            TemporalUnit::Months => month_window(step.count, lo, hi).1,
            TemporalUnit::Years => year_window(step.count, lo, hi).1,
        }
    }

    /// The `step`-aligned ticks in `[lo, hi]`, ascending.
    pub fn ticks(step: TemporalStep, lo: i64, hi: i64) -> Vec<i64> {
        if hi < lo {
            return vec![];
        }
        match step.unit {
            TemporalUnit::Days => (0..=(hi - lo) / step.count)
                .map(|i| lo + i * step.count)
                .collect(),
            TemporalUnit::Months => {
                let (first, count) = month_window(step.count, lo, hi);
                (0..count)
                    .map(|i| {
                        let idx = first + i * step.count;
                        days_from_civil(idx / 12, idx % 12 + 1, 1)
                    })
                    .collect()
            }
            TemporalUnit::Years => {
                let (first, count) = year_window(step.count, lo, hi);
                (0..count)
                    .map(|i| days_from_civil(first + i * step.count, 1, 1))
                    .collect()
            }
        }
    }

    /// The chosen rung: the FIRST whose in-domain tick count fits `max_ticks`,
    /// else the coarsest (rule 3). Total — the ladder is never empty.
    pub fn choose_step(max_ticks: i64, lo: i64, hi: i64) -> TemporalStep {
        LADDER
            .iter()
            .copied()
            .find(|s| tick_count(*s, lo, hi) <= max_ticks)
            .unwrap_or(LADDER[LADDER.len() - 1])
    }

    /// The domain: the data's own extent, unexpanded, with the degenerate guard
    /// (rule 2). No rows ⇒ `[0, 1]` — the epoch day and the one after it, which
    /// draws an axis rather than dividing by zero.
    pub fn domain(days: &[i64]) -> (i64, i64) {
        if days.is_empty() {
            return (0, 1);
        }
        let lo = days.iter().copied().min().unwrap_or(0);
        let hi = days.iter().copied().max().unwrap_or(0);
        if hi == lo { (lo, lo + 1) } else { (lo, hi) }
    }

    /// Left-pad `v` with zeroes to `width`.
    fn pad(width: usize, v: i64) -> String {
        let s = v.to_string();
        if s.len() >= width {
            s
        } else {
            format!("{}{s}", "0".repeat(width - s.len()))
        }
    }

    /// The tick label for `day` under `step` — the granularity-adaptive format
    /// (rule 4). `yyyy` past a year, `mmm yy` past 27 days, else `dd mmm yy`.
    pub fn label(step: TemporalStep, day: i64) -> String {
        let (y, m, d) = civil_from_days(day);
        let nominal = nominal_days(step);
        let yy = pad(2, y % 100);
        let mmm = MONTH_NAMES[(m - 1) as usize];
        if nominal > 365.0 {
            pad(4, y)
        } else if nominal > 27.0 {
            format!("{mmm} {yy}")
        } else {
            format!("{} {mmm} {yy}", pad(2, d))
        }
    }

    // ── Instants (Phase 3127, D91): milliseconds since 1970-01-01 UTC ─────────────

    const DAY_MS: i64 = 86_400_000;
    const HOUR_MS: i64 = 3_600_000;
    const MINUTE_MS: i64 = 60_000;

    /// The instant a timestamp names. `YYYY-MM-DD`, or that and `THH:MM`, with seconds, a
    /// fraction of a second (cut to the millisecond) and an offset (`Z`, `±HH:MM`) each
    /// optional. An offset is converted; without one the time is read as UTC, and a bare
    /// date is that day's midnight. `None` for everything else: no locale spelling, no
    /// `24:00`, no sixty-first second.
    pub fn try_parse_instant(text: &str) -> Option<i64> {
        let day = try_parse_day(text)? * DAY_MS;
        let Some(time) = text.get(11..) else {
            return (text.len() == 10).then_some(day);
        };
        // `HH:MM` at the head of `s`, as minutes, and what follows it.
        let clock = |s: &str| -> Option<(i64, usize)> {
            let b = s.as_bytes().get(..5)?;
            let two = |a: u8, b: u8| {
                (a.is_ascii_digit() && b.is_ascii_digit())
                    .then(|| i64::from(a - b'0') * 10 + i64::from(b - b'0'))
            };
            let (h, m) = (two(b[0], b[1])?, two(b[3], b[4])?);
            (b[2] == b':' && h < 24 && m < 60).then_some((h * 60 + m, 5))
        };
        let (minutes, mut at) = clock(time)?;
        let bytes = time.as_bytes();
        let mut ms = minutes * MINUTE_MS;
        if bytes.get(at) == Some(&b':') {
            let two = bytes.get(at + 1..at + 3)?;
            if !two.iter().all(u8::is_ascii_digit) || two[0] > b'5' {
                return None;
            }
            ms += (i64::from(two[0] - b'0') * 10 + i64::from(two[1] - b'0')) * 1000;
            at += 3;
            if bytes.get(at) == Some(&b'.') {
                let digits = bytes[at + 1..].iter().take_while(|c| c.is_ascii_digit());
                let digits: Vec<i64> = digits.map(|c| i64::from(c - b'0')).collect();
                if digits.is_empty() {
                    return None;
                }
                let place = |k: usize| digits.get(k).copied().unwrap_or(0);
                ms += place(0) * 100 + place(1) * 10 + place(2);
                at += 1 + digits.len();
            }
        }
        let offset = match bytes.get(at) {
            None => return Some(day + ms),
            Some(b'Z') => (0, 0),
            Some(b'+') => clock(time.get(at + 1..)?)?,
            Some(b'-') => clock(time.get(at + 1..)?).map(|(m, n)| (-m, n))?,
            Some(_) => return None,
        };
        (time.len() == at + 1 + offset.1).then_some(day + ms - offset.0 * MINUTE_MS)
    }

    /// The clock steps, before the calendar's own ladder.
    const CLOCK_LADDER: [i64; 26] = [
        1,
        2,
        5,
        10,
        20,
        50,
        100,
        200,
        500,
        1000,
        2000,
        5000,
        10_000,
        15_000,
        30_000,
        MINUTE_MS,
        2 * MINUTE_MS,
        5 * MINUTE_MS,
        10 * MINUTE_MS,
        15 * MINUTE_MS,
        30 * MINUTE_MS,
        HOUR_MS,
        2 * HOUR_MS,
        3 * HOUR_MS,
        6 * HOUR_MS,
        12 * HOUR_MS,
    ];

    const fn ceil_div(v: i64, by: i64) -> i64 {
        -((-v).div_euclid(by))
    }

    /// The whole UTC days whose midnights lie inside `[lo, hi]`.
    const fn midnights(lo: i64, hi: i64) -> (i64, i64) {
        (ceil_div(lo, DAY_MS), hi.div_euclid(DAY_MS))
    }

    fn instant_tick_count(step: InstantStep, lo: i64, hi: i64) -> i64 {
        match step {
            InstantStep::Clock(ms) => hi.div_euclid(ms) - ceil_div(lo, ms) + 1,
            InstantStep::Calendar(step) => {
                let (first, last) = midnights(lo, hi);
                tick_count(step, first, last)
            }
        }
    }

    /// The instants the axis is ticked at, all inside `[lo, hi]`.
    pub fn instant_ticks(step: InstantStep, lo: i64, hi: i64) -> Vec<i64> {
        match step {
            InstantStep::Clock(ms) => (ceil_div(lo, ms)..=hi.div_euclid(ms))
                .map(|k| k * ms)
                .collect(),
            InstantStep::Calendar(step) => {
                let (first, last) = midnights(lo, hi);
                let days = ticks(step, first, last);
                days.into_iter().map(|day| day * DAY_MS).collect()
            }
        }
    }

    /// The finest step that ticks the domain at most `max_ticks` times.
    pub fn choose_instant_step(max_ticks: i64, lo: i64, hi: i64) -> InstantStep {
        CLOCK_LADDER
            .into_iter()
            .map(InstantStep::Clock)
            .chain(LADDER.into_iter().map(InstantStep::Calendar))
            .find(|step| instant_tick_count(*step, lo, hi) <= max_ticks)
            .unwrap_or(InstantStep::Calendar(LADDER[LADDER.len() - 1]))
    }

    /// The axis's domain: exactly the instants it holds. One instant is given the hour
    /// after it, so that it has a scale to stand on.
    pub fn instant_domain(instants: &[i64]) -> (i64, i64) {
        let lo = instants.iter().copied().min().unwrap_or(0);
        let hi = instants.iter().copied().max().unwrap_or(0);
        (lo, if hi == lo { lo + HOUR_MS } else { hi })
    }

    /// The time of day under a step of `step_ms`: hours and minutes, and seconds and
    /// milliseconds only where the ticks stand that close.
    pub fn time_text(step_ms: i64, at: i64) -> String {
        let in_day = at.rem_euclid(DAY_MS);
        let (h, m) = (in_day / HOUR_MS, in_day / MINUTE_MS % 60);
        let (sec, ms) = (in_day / 1000 % 60, in_day % 1000);
        if step_ms < 1000 {
            format!("{h:02}:{m:02}:{sec:02}.{ms:03}")
        } else if step_ms < MINUTE_MS {
            format!("{h:02}:{m:02}:{sec:02}")
        } else {
            format!("{h:02}:{m:02}")
        }
    }

    /// The day an instant falls on, as a daily tick writes it.
    pub fn day_text(at: i64) -> String {
        date_text(at.div_euclid(DAY_MS))
    }

    /// A day in words, as a daily tick writes it.
    pub fn date_text(day: i64) -> String {
        label(rung(TemporalUnit::Days, 1), day)
    }

    /// An instant to the minute, or finer where it is.
    pub fn exact_instant_text(at: i64) -> String {
        let step = [MINUTE_MS, 1000].into_iter().find(|step| at % step == 0);
        instant_label(InstantStep::Clock(step.unwrap_or(1)), at)
    }

    /// An instant written alone, to the precision the axis is ticked at.
    pub fn instant_label(step: InstantStep, at: i64) -> String {
        match step {
            InstantStep::Clock(ms) => format!("{} {}", day_text(at), time_text(ms, at)),
            InstantStep::Calendar(step) => label(step, at.div_euclid(DAY_MS)),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{
            DAY_MS, HOUR_MS, InstantStep, MINUTE_MS, choose_instant_step, civil_from_days,
            days_from_civil, instant_label, instant_ticks, try_parse_day, try_parse_instant,
        };

        /// Phase 3127 — a timestamp is whole milliseconds of UTC, on either side of 1970, a
        /// leap day and a year's end, whatever offset it was written with.
        #[test]
        fn an_instant_is_whole_milliseconds_of_utc() {
            let at = |text: &str| try_parse_instant(text);
            let leap = days_from_civil(2024, 2, 29) * DAY_MS;
            for (text, want) in [
                ("1970-01-01", 0),
                ("1970-01-01T00:00:00.001Z", 1),
                ("1969-12-31T23:59:59.999Z", -1),
                ("2024-02-29T09:30Z", leap + 9 * HOUR_MS + 30 * MINUTE_MS),
                ("2024-02-29T00:00:00.1234567Z", leap + 123),
                ("2024-02-29T00:30+01:00", leap - 30 * MINUTE_MS),
                (
                    "2023-12-31T23:30-05:30",
                    days_from_civil(2024, 1, 1) * DAY_MS + 5 * HOUR_MS,
                ),
            ] {
                assert_eq!(at(text), Some(want), "{text}");
            }
            for text in [
                "",
                "2023-02-29T00:00Z",
                "2024-02-29T",
                "2024-02-29 09:30",
                "2024-02-29T24:00Z",
                "2024-02-29T09:60",
                "2024-02-29T09:30:60Z",
                "2024-02-29T09:30:00.Z",
                "2024-02-29T09:30+0100",
                "2024-02-29T09:30Zjunk",
                "2024-02-29T09:3é",
                "2024-02-29T09:30:é",
            ] {
                assert_eq!(at(text), None, "{text}");
            }
        }

        #[test]
        fn ticks_before_1970_stand_on_whole_steps() {
            let hi = -DAY_MS;
            let lo = hi - 6 * HOUR_MS;
            let step = choose_instant_step(6, lo, hi);
            assert_eq!(step, InstantStep::Clock(2 * HOUR_MS));
            let ticks = instant_ticks(step, lo + 1, hi);
            assert_eq!(ticks, [hi - 4 * HOUR_MS, hi - 2 * HOUR_MS, hi]);
            assert_eq!(instant_label(step, ticks[0]), "30 Dec 69 20:00");
        }

        /// The two conversions are exact inverses across four centuries. Sampled
        /// (every 7th day) rather than exhaustive, so the test stays fast while
        /// still crossing every leap rule and every month length.
        #[test]
        fn civil_conversions_round_trip_across_four_centuries() {
            // 1800-01-01 .. 2200-01-01 in days since the epoch.
            let lo = days_from_civil(1800, 1, 1);
            let hi = days_from_civil(2200, 1, 1);
            let mut d = lo;
            while d <= hi {
                let (y, m, dd) = civil_from_days(d);
                assert_eq!(days_from_civil(y, m, dd), d, "round-trip failed at day {d}");
                d += 7;
            }
        }

        /// The pair a naive four-year rule fails: 1900 is NOT a leap year (divisible
        /// by 100, not by 400) and 2000 IS. Pinned because the whole calendar rests
        /// on the century exception being right.
        #[test]
        fn leap_century_exception_is_honoured() {
            assert_eq!(try_parse_day("1900-02-29"), None);
            assert!(try_parse_day("2000-02-29").is_some());
            // 1900-03-01 is exactly one day after 1900-02-28.
            assert_eq!(
                days_from_civil(1900, 3, 1) - days_from_civil(1900, 2, 28),
                1
            );
            // 2000-03-01 is two days after 2000-02-28, the 29th between them.
            assert_eq!(
                days_from_civil(2000, 3, 1) - days_from_civil(2000, 2, 28),
                2
            );
        }

        /// The epoch itself, and a date the goldens depend on.
        #[test]
        fn the_epoch_is_day_zero() {
            assert_eq!(try_parse_day("1970-01-01"), Some(0));
            assert_eq!(try_parse_day("2026-02-01"), Some(20485));
            // Pre-epoch dates are negative, not refused.
            assert_eq!(try_parse_day("1969-12-31"), Some(-1));
        }

        /// STRICT by shape and by calendar, and TOTAL over any input — including
        /// non-ASCII, which must return `None` rather than panic on a byte index.
        #[test]
        fn the_parser_is_strict_and_total() {
            // A timestamp's time-of-day is discarded, never refused.
            assert_eq!(try_parse_day("2026-02-01T13:45:00Z"), Some(20485));
            assert_eq!(try_parse_day("2026-02-01T00:00:00"), Some(20485));
            for bad in [
                "",
                "2026",
                "2026-02",
                "2026-2-1",
                "15/01/2026",
                "1 Feb 2026",
                "2026-13-01", // month out of range
                "2026-00-01",
                "2026-02-30",  // a day February never has
                "2026-04-31",  // nor April
                "2026/02/01",  // wrong separators
                "2026-02-01X", // a suffix that is not `T`
                "20xx-02-01",
                "2026-02-0é", // multi-byte tail — must not panic
                "202é-02-01", // multi-byte inside the year
                "日付-02-01", // wholly non-ASCII
            ] {
                assert_eq!(try_parse_day(bad), None, "expected {bad:?} to be refused");
            }
        }
    }
}

/// Canonical SVG number form for a stored tick-label string — a whole value
/// drops the decimal (`10`), else the invariant shortest round-trip (`1.5`).
/// Matches the reference `DrawingSvg.formatNum` so ticks read consistently.
fn format_num(n: f64) -> String {
    if n.is_nan() || n.is_infinite() {
        "0".to_string()
    } else if n == n.floor() && n.abs() < 1e15 {
        (n as i64).to_string()
    } else {
        format_number(n)
    }
}

// ─── The canonical invariant number formatter (Phase 876) ────────────────────
//
// A byte-for-byte port of the reference spec. The chart lowering does NOT
// inherit the locale-aware rendering other surfaces give `Format`: a chart's
// ticks are part of a drawing whose bytes must be identical on every host, so
// the rendering here is locale-INVARIANT by definition — period decimal
// separator, comma thousands separator, no locale data anywhere.
//
//   1. Decimals come from the TICK STEP, never the data (`dps_of_step`).
//   2. The base render is round-half-up on the magnitude at that precision,
//      grouped in threes, zero-padded to exactly d places, a leading `-` only
//      when the rounded magnitude is non-zero.
//   3. The `Format` arms layer meaning over that base; `Date` / `RelativeTime`
//      / `Duration` are not value-axis formats and fall through to the base.
//   4. Display-unit scaling divides BOTH the value and the step by 10^n.
//   5. THE INTEGER PART IS RENDERED IN POSITIONAL NOTATION AT EVERY MAGNITUDE,
//      by an expansion this module owns — never by inheriting a host's default
//      float→string switch. Grouping walks decimal digits, so handing it an
//      exponent form corrupts it silently (`group_thousands("1E+17")` is
//      `"1E,+17"`), and the hosts do not agree on WHEN that form appears: the
//      .NET `"R"` layout that `format_finite_double` mirrors (and that
//      `WIRE_FORMAT.md` §5 pins) goes scientific once the leading-digit
//      exponent passes 16, i.e. at 1e17, while JavaScript's
//      `Number.prototype.toString` stays positional until 1e21. So above 1e17
//      four hosts drew a grouped exponent and one drew correct digits: the same
//      chart, different bytes. `expand_to_fixed` re-lays any `d[.ddd]E±NN`
//      mantissa/exponent pair (JavaScript's lower-case `e+NN` included) as its
//      digits zero-padded to `exp + 1` places, and leaves an already-positional
//      form untouched — so every host groups the same digit string and nothing
//      below 1e17 moves.
//      NOTE the threshold is 1e17, not the 1e15 in `format_num` — that constant
//      bounds the exact `i64` fast path, not the notation switch.
//      The expansion is over the SHORTEST-ROUND-TRIP digits, the canonical
//      decimal identity of the f64, not its exact binary value: 1e21 reads
//      `1,000,000,000,000,000,000,000`, never `999,999,999,999,999,916,000`.
//      Only the INTEGER part needs this — the fraction is bounded by
//      `10^d <= 10^6` by rule 1's cap.

/// Decimal places implied by a tick step: the smallest `d <= 6` for which
/// `step * 10^d` is (within relative float tolerance) an integer.
fn dps_of_step(step: f64) -> i32 {
    let s = step.abs();
    if s.is_nan() || s.is_infinite() || s <= 0.0 {
        return 0;
    }
    let mut scaled = s;
    for d in 0..6 {
        if (scaled - (scaled + 0.5).floor()).abs() <= 1e-9 * 1.0_f64.max(scaled) {
            return d;
        }
        scaled *= 10.0;
    }
    6
}

/// Group an integral digit string in threes from the right with `,`.
fn group_thousands(digits: &str) -> String {
    let n = digits.len();
    if n <= 3 {
        return digits.to_string();
    }
    let head = n % 3;
    let mut parts: Vec<&str> = Vec::new();
    if head > 0 {
        parts.push(&digits[..head]);
    }
    let mut i = head;
    while i + 3 <= n {
        parts.push(&digits[i..i + 3]);
        i += 3;
    }
    parts.join(",")
}

/// Expand a canonical round-trip number form into POSITIONAL notation (rule 5).
/// `s` is whatever the host's shortest-round-trip formatter produced for a
/// non-negative INTEGER-valued `f64`: positional at small magnitudes, and
/// `d[.ddd]E±NN` — or JavaScript's lower-case `e+NN` — above whichever
/// magnitude that host switches at. Total by construction: a form carrying no
/// exponent is returned unchanged, as is the negative-exponent form an integer
/// part cannot produce.
fn expand_to_fixed(s: &str) -> String {
    let Some(e_idx) = s.find('E').or_else(|| s.find('e')) else {
        return s.to_string();
    };
    let mant = &s[..e_idx];
    let Ok(exp) = s[e_idx + 1..].parse::<i32>() else {
        return s.to_string();
    };
    if exp < 0 {
        return s.to_string();
    }
    let digits = match mant.find('.') {
        Some(dot) => format!("{}{}", &mant[..dot], &mant[dot + 1..]),
        None => mant.to_string(),
    };
    // An integer-valued f64's shortest round-trip always has at least as many
    // places as digits; the guard keeps the function total rather than
    // describing a reachable case.
    let want = (exp + 1) as usize;
    if digits.len() >= want {
        digits
    } else {
        let pad = "0".repeat(want - digits.len());
        format!("{digits}{pad}")
    }
}

/// Render `v` with EXACTLY `dps` decimals — round-half-up on the magnitude,
/// comma thousands separators, period decimal point, locale-invariant.
fn render_fixed(dps: i32, v: f64) -> String {
    if v.is_nan() || v.is_infinite() {
        return "0".to_string();
    }
    let d = dps.clamp(0, 6);
    let scale = 10.0_f64.powi(d);
    let units = (v.abs() * scale + 0.5).floor();
    let int_part = (units / scale).floor();
    let frac_part = units - int_part * scale;
    // Rule 5 — expand before grouping. `format_num` alone would hand the
    // grouper an exponent form above the host's own switch magnitude.
    let int_str = group_thousands(&expand_to_fixed(&format_num(int_part)));
    let body = if d == 0 {
        int_str
    } else {
        let raw = format_num(frac_part);
        let pad = "0".repeat((d as usize).saturating_sub(raw.len()));
        format!("{int_str}.{pad}{raw}")
    };
    if v < 0.0 && units > 0.0 {
        format!("-{body}")
    } else {
        body
    }
}

/// ISO-4217 code -> symbol, the invariant table. An unlisted code renders as
/// the code itself — deterministic, and never a wrong symbol.
fn currency_symbol(iso: &str) -> String {
    match iso {
        "EUR" => "\u{20ac}",
        "USD" => "$",
        "GBP" => "\u{a3}",
        "JPY" | "CNY" => "\u{a5}",
        "CHF" => "CHF",
        "AUD" | "CAD" | "NZD" | "HKD" | "SGD" | "MXN" => "$",
        "INR" => "\u{20b9}",
        "KRW" => "\u{20a9}",
        "BRL" => "R$",
        "RUB" => "\u{20bd}",
        "ZAR" => "R",
        "SEK" | "NOK" | "DKK" => "kr",
        "PLN" => "z\u{142}",
        "CZK" => "K\u{10d}",
        "HUF" => "Ft",
        "TRY" => "\u{20ba}",
        "THB" => "\u{e3f}",
        "ILS" => "\u{20aa}",
        other => return other.to_string(),
    }
    .to_string()
}

/// The unit symbol a `Format` contributes to an axis-unit label.
fn format_unit_symbol(fmt: Option<&Format>) -> String {
    match fmt {
        Some(Format::Currency { iso_code, .. }) => currency_symbol(iso_code),
        _ => String::new(),
    }
}

/// The x100 a `Format::Percent` applies to BOTH the value and the step.
fn format_value_scale(fmt: Option<&Format>) -> f64 {
    match fmt {
        Some(Format::Percent { .. }) => 100.0,
        _ => 1.0,
    }
}

/// Render one value-axis number. `divisor` is the display unit (`1.0` when no
/// scaling applies); `drop_symbol` suppresses a currency symbol on the ticks
/// because the axis-unit label already states it once.
fn format_value(
    fmt: Option<&Format>,
    divisor: f64,
    drop_symbol: bool,
    step: f64,
    v: f64,
) -> String {
    let pct = format_value_scale(fmt);
    let dv = v * pct / divisor;
    let ds = step * pct / divisor;
    let pinned = match fmt {
        Some(Format::Number { decimals }) | Some(Format::Percent { decimals }) => *decimals,
        _ => None,
    };
    let dps = pinned.map_or_else(|| dps_of_step(ds), |d| d as i32);
    let body = render_fixed(dps, dv);
    match fmt {
        Some(Format::Percent { .. }) => format!("{body}%"),
        Some(Format::Currency { iso_code, .. }) if !drop_symbol => {
            let sym = currency_symbol(iso_code);
            if let Some(rest) = body.strip_prefix('-') {
                format!("-{sym}{rest}")
            } else {
                format!("{sym}{body}")
            }
        }
        _ => body,
    }
}

/// A value's exact readout: unscaled, at its own precision, as a tip and a table give it.
fn exact_value_text(fmt: Option<&Format>, v: f64) -> String {
    format_value(fmt, 1.0, false, v, v)
}

/// A number on a logarithmic axis (Phase 3127, D91), where one step's precision fits no two
/// ticks: three significant figures and no trailing zeros, with the decimals the chart's
/// format declares as the fewest. `lettered` gives each value of a thousand or more its own
/// letter, for an axis tall enough to need them. A value under a millionth is written with
/// its exponent.
fn decade_tick_text(fmt: Option<&Format>, lettered: bool, v: f64) -> String {
    let pct = format_value_scale(fmt);
    let scaled = (v * pct).abs();
    if scaled == 0.0 {
        return format_value(fmt, 1.0, false, 1.0, v);
    }
    let decade = decade_of(scaled);
    let percent = matches!(fmt, Some(Format::Percent { .. }));
    if decade < -6 {
        let sign = if v < 0.0 { "-" } else { "" };
        let symbol = format_unit_symbol(fmt);
        let mantissa = format_num(r2(scaled / pow10(decade)));
        let suffix = if percent { "%" } else { "" };
        return format!("{sign}{symbol}{mantissa}e{decade}{suffix}");
    }
    let exponent = if !percent && lettered && decade >= 3 {
        (decade / 3 * 3).min(15)
    } else {
        0
    };
    let divisor = pow10(exponent);
    let places = (2 - (decade - exponent)).max(0);
    let unit = pow10(places);
    let rounded = (scaled / divisor * unit + 0.5).floor() / unit;
    let fewest = |d: i64| Some(d.max(i64::from(places.min(dps_of_step(rounded)))));
    let floored = match fmt {
        Some(Format::Number { decimals: Some(d) }) => Some(Format::Number {
            decimals: fewest(*d),
        }),
        Some(Format::Percent { decimals: Some(d) }) => Some(Format::Percent {
            decimals: fewest(*d),
        }),
        _ => None,
    };
    let number = format_value(
        floored.as_ref().or(fmt),
        divisor,
        false,
        rounded * divisor / pct,
        v,
    );
    format!("{number}{}", unit_compact(exponent))
}

// ─── Display units (Phase 876) ───────────────────────────────────────────────
//
// The operator's prefix table: thresholds sit at 1 + 3k and the selected
// threshold `t` for a magnitude of exponent `e` satisfies `e - 1 <= t < e + 2`,
// giving the unit exponent `n = t - 1`. Each unit covers three exponents —
// Thousands for e in {3,4,5}, Millions for {6,7,8} — which is why a 12-million
// axis and a 900-million axis both read in millions.

/// How a value axis states its display unit once scaling applies. NOT a wire
/// value: the chart style is a lowering parameter, so a display-unit convention
/// is the host's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartAxisUnitMode {
    /// One word in the axis-unit slot — "Millions" (the shipped default).
    #[default]
    Words,
    /// The word plus the value format's unit symbol — "Millions of £".
    WordsWithSymbol,
    /// The SI prefix plus the unit symbol — "M£" (or bare "M").
    SIAbbreviation,
    /// No axis-unit label: every tick carries its own compact suffix (`12K`).
    CompactPerTick,
    /// Never scale; every tick prints its full magnitude.
    Off,
}

/// The smallest unit exponent that triggers scaling at the shipped default —
/// the operator's `unit > 3` gate, so scaling begins at MILLIONS and a
/// thousands-range axis still reads `12,500` in full.
pub const DISPLAY_UNIT_MIN_EXPONENT: i32 = 6;

fn unit_exponent_of(max_abs: f64) -> i32 {
    if max_abs.is_nan() || max_abs.is_infinite() || max_abs <= 0.0 {
        return 0;
    }
    let e = (max_abs.log10() + 0.5).floor() as i32;
    let n = 3 * (f64::from(e - 2) / 3.0).ceil() as i32;
    n.clamp(-15, 15)
}

fn unit_words(n: i32) -> &'static str {
    match n {
        3 => "Thousands",
        6 => "Millions",
        9 => "Billions",
        12 => "Trillions",
        15 => "Quadrillions",
        _ => "",
    }
}

fn unit_si(n: i32) -> &'static str {
    match n {
        3 => "k",
        6 => "M",
        9 => "G",
        12 => "T",
        15 => "P",
        _ => "",
    }
}

fn unit_compact(n: i32) -> &'static str {
    match n {
        3 => "K",
        6 => "M",
        9 => "B",
        12 => "T",
        15 => "Q",
        _ => "",
    }
}

/// A resolved display unit for one value axis.
struct DisplayUnit {
    divisor: f64,
    tick_suffix: String,
    drop_symbol: bool,
    label: String,
}

impl Default for DisplayUnit {
    fn default() -> Self {
        Self {
            divisor: 1.0,
            tick_suffix: String::new(),
            drop_symbol: false,
            label: String::new(),
        }
    }
}

/// Resolve the display unit for a value axis whose PRINTED magnitudes peak at
/// `max_abs` (already through any `Format::Percent` x100).
fn resolve_display_unit(
    mode: ChartAxisUnitMode,
    min_exponent: i32,
    fmt: Option<&Format>,
    max_abs: f64,
) -> DisplayUnit {
    let n = unit_exponent_of(max_abs);
    let threshold = if mode == ChartAxisUnitMode::CompactPerTick {
        3
    } else {
        min_exponent
    };
    let words = unit_words(n);
    if mode == ChartAxisUnitMode::Off || n < 3 || n < threshold || words.is_empty() {
        return DisplayUnit::default();
    }
    let symbol = format_unit_symbol(fmt);
    let divisor = 10.0_f64.powi(n);
    match mode {
        ChartAxisUnitMode::Words => DisplayUnit {
            divisor,
            label: words.to_string(),
            ..DisplayUnit::default()
        },
        ChartAxisUnitMode::WordsWithSymbol => DisplayUnit {
            divisor,
            drop_symbol: !symbol.is_empty(),
            label: if symbol.is_empty() {
                words.to_string()
            } else {
                format!("{words} of {symbol}")
            },
            ..DisplayUnit::default()
        },
        ChartAxisUnitMode::SIAbbreviation => DisplayUnit {
            divisor,
            drop_symbol: !symbol.is_empty(),
            label: format!("{}{symbol}", unit_si(n)),
            ..DisplayUnit::default()
        },
        ChartAxisUnitMode::CompactPerTick => DisplayUnit {
            divisor,
            tick_suffix: unit_compact(n).to_string(),
            ..DisplayUnit::default()
        },
        ChartAxisUnitMode::Off => DisplayUnit::default(),
    }
}

// ─── DrawStyle builders ──────────────────────────────────────────────────────

fn static_str(v: &str) -> Binding {
    Binding::Static {
        value: StaticValue::Ast(crate::canonical::JVal::Str(v.to_string())),
    }
}

fn static_num(v: f64) -> Binding {
    Binding::Static {
        value: StaticValue::Ast(crate::canonical::JVal::Num(v)),
    }
}

fn style_fill(fill: &str) -> DrawStyle {
    DrawStyle {
        fill: Some(static_str(fill)),
        ..DrawStyle::default()
    }
}

/// A stroked, unfilled shape style. `pub(crate)` for the sparkline lowering,
/// whose one `Polyline` carries exactly this chrome.
pub(crate) fn style_stroke(stroke: &str, width: f64) -> DrawStyle {
    DrawStyle {
        stroke: Some(static_str(stroke)),
        stroke_width: Some(static_num(width)),
        ..DrawStyle::default()
    }
}

fn style_fill_opacity(fill: &str, opacity: f64) -> DrawStyle {
    DrawStyle {
        fill: Some(static_str(fill)),
        opacity: Some(static_num(opacity)),
        ..DrawStyle::default()
    }
}

/// A surface-relative structural stroke: `currentColor` at a per-role opacity,
/// so axis + gridlines ink from the surface's own text colour.
fn style_stroke_ink(opacity: f64, width: f64) -> DrawStyle {
    DrawStyle {
        stroke: Some(static_str(INK)),
        stroke_width: Some(static_num(width)),
        opacity: Some(static_num(opacity)),
        ..DrawStyle::default()
    }
}

/// Phase 642 — stamp a derivation-based mark identity onto a data-bearing
/// shape's style: `series-field|category-key`, stable under row reorder and
/// data refresh (object constancy).
fn with_mark(series_field: &str, category_key: &str, style: DrawStyle) -> DrawStyle {
    DrawStyle {
        mark_id: Some(format!("{series_field}|{category_key}")),
        ..style
    }
}

/// A series-level mark (one shape carries the whole series — Line/Area): the
/// identity is the series field alone.
fn with_series_mark(series_field: &str, style: DrawStyle) -> DrawStyle {
    DrawStyle {
        mark_id: Some(series_field.to_string()),
        ..style
    }
}

/// The paint of a withheld value's placeholder: an outline in the axis's ink and no fill, so
/// it reads on every surface and never as a series.
fn withheld_style(width: f64) -> DrawStyle {
    DrawStyle {
        fill: Some(static_str("none")),
        ..style_stroke_ink(AXIS_OPACITY, width)
    }
}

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

/// Phase 3126 — stamp the id of the fact a drawn value reads as, where its series
/// names a fact column and the row has one.
fn with_fact(fact_id: Option<&str>, style: DrawStyle) -> DrawStyle {
    DrawStyle {
        fact_id: fact_id.map(str::to_string),
        ..style
    }
}

/// Phase 883 — the separator between the three parts of a hover readout. A
/// middle dot with spaces of its own: not a character a series or category name
/// is likely to contain (a hyphen, a slash and a comma all are), and it reads as
/// a separator rather than as punctuation belonging to either side.
const TIP_SEPARATOR: &str = " \u{b7} ";

/// Phase 883 — stamp the hover readout onto a data-bearing shape's style. An
/// EMPTY readout is dropped rather than encoded: an empty SVG `<title>`
/// suppresses the native tooltip AND overrides the element's accessible name
/// with nothing, which is worse than having no title at all.
fn with_tip(text: String, style: DrawStyle) -> DrawStyle {
    if text.is_empty() {
        style
    } else {
        DrawStyle {
            tip: Some(TextSource::Literal(text)),
            ..style
        }
    }
}

/// A text-label style: surface-relative ink (`currentColor`) + an optional
/// per-role opacity (`None` = full-strength, e.g. titles) + alignment + size +
/// weight + the chart font.
fn text_style(
    opacity: Option<f64>,
    anchor: TextAnchor,
    size: f64,
    emphasis: Emphasis,
) -> DrawStyle {
    DrawStyle {
        fill: Some(static_str(INK)),
        opacity: opacity.map(static_num),
        text_anchor: Some(anchor),
        font_size: Some(size),
        emphasis: Some(emphasis),
        font_family: Some(CHART_FONT.to_string()),
        ..DrawStyle::default()
    }
}

/// A text-label style carrying a rotation (Phase 879): the clockwise rotation
/// in degrees about the label's own anchor point. Omitted from the wire when
/// `None`, so an unrotated drawing is byte-unchanged.
fn text_style_rotated(
    opacity: Option<f64>,
    anchor: TextAnchor,
    size: f64,
    emphasis: Emphasis,
    rotation: f64,
) -> DrawStyle {
    DrawStyle {
        rotation: Some(rotation),
        ..text_style(opacity, anchor, size, emphasis)
    }
}

// ─── The lowering ─────────────────────────────────────────────────────────────

/// One resolved data row: the x-axis category label, the x value read
/// NUMERICALLY (the Scatter arm's linear x-scale), and one numeric value per
/// series (in series order). The caller projects the resolved rows into this
/// shape. A value slot missing / non-numeric / non-finite is `None`, which draws
/// nothing; such an x is NaN, which has no place on a scatter's axis.
pub struct LowerRow {
    pub category: String,
    pub x_value: f64,
    pub values: Vec<Option<f64>>,
}

fn capitalise(sr: &str) -> String {
    let mut chars = sr.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// The styling knobs this lowering exposes (Phase 876). NOT wire values — a
/// display-unit convention is the host's, made at render time, and must never
/// rewrite a semantic node. `Default` is what the `chart-lowering/*` goldens
/// pin.
#[derive(Debug, Clone, Copy)]
pub struct ChartLowerStyle {
    pub axis_unit_mode: ChartAxisUnitMode,
    pub display_unit_min_exponent: i32,
    /// Phase 880 — which edge the legend occupies when the `ChartSpec` does not
    /// say: the DEFAULT, not the answer. An explicit
    /// [`ChartTitles::legend_position`] beats it, because WHERE the legend goes
    /// is the author's meaning where the geometry realising it is the host's.
    pub legend_position: ChartLegendPosition,
    /// Phase 2808 — the ramps a heatmap's cells and a map's regions are coloured on.
    pub ramps: ChartRamps,
}

impl Default for ChartLowerStyle {
    fn default() -> Self {
        Self {
            axis_unit_mode: ChartAxisUnitMode::default(),
            display_unit_min_exponent: DISPLAY_UNIT_MIN_EXPONENT,
            // The shipped default is the vertical RIGHT column (operator decision
            // 2026-08-16): a band's width is the SUM of its entries and runs off a
            // 640 px canvas once the names are long enough or numerous enough,
            // silently and with no ellipsis; a column's width is their MAX,
            // bounded by `LEGEND_COLUMN_MAX_SHARE` and truncated at it, and its
            // height is one pitch per entry into 400 px. Neither term grows
            // without limit, so the eight-slot palette legends itself by
            // construction rather than by luck of naming.
            legend_position: ChartLegendPosition::Right,
            ramps: ChartRamps::default(),
        }
    }
}

/// Lower under the shipped default style — the corpus-pinned form.
pub fn lower_chart(
    kind: ChartKind,
    stacked: bool,
    x_field: &str,
    y_fields: &[String],
    title: Option<&TextSource>,
    rows: &[LowerRow],
) -> DrawingSpec {
    lower_chart_with(
        kind,
        stacked,
        x_field,
        y_fields,
        title,
        &ChartTitles::default(),
        None,
        &ChartLowerStyle::default(),
        rows,
    )
}

/// The author's own optional `ChartSpec` declarations beyond the main title —
/// the Phase-878 axis names + subtitle, and the Phase-880 legend placement. All
/// optional, all WIRE declarations, grouped so the lowering's parameter list
/// stays readable; every resolution (the capitalised-field-name fallback, the
/// style default behind an absent placement) happens inside the lowering, never
/// here.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChartTitles<'a> {
    pub x_title: Option<&'a TextSource>,
    pub y_title: Option<&'a TextSource>,
    pub subtitle: Option<&'a TextSource>,
    /// Phase 880 — which edge the legend occupies. Absent means the host style's
    /// default ([`ChartLowerStyle::legend_position`], which ships as `Right`),
    /// NOT "no legend": suppression is the explicit `ChartLegendPosition::None`.
    pub legend_position: Option<ChartLegendPosition>,
    /// Phase 881 — whether the values are written onto the picture. Absent means
    /// `ChartDataLabels::Off`, which is ALSO the default, so an absent field lowers
    /// to the pre-881 picture byte-for-byte. `Ends` labels bar CAPS (a stacked
    /// bar's TOTAL only) and LINE/AREA ENDPOINTS, and there is no third value.
    pub data_labels: Option<ChartDataLabels>,
    /// Phase 882 — what the x column MEANS: discrete `Category` bands (the
    /// default, and what an absent field means) or `Temporal` dates on a
    /// continuous day-scale. DECLARED, never inferred — see the temporal-axis
    /// spec block above. Absent lowers to the pre-882 picture byte-for-byte, and
    /// a `Temporal` declaration on a PIE is neutralised (a pie has no x axis).
    pub x_scale: Option<ChartXScale>,
    /// Phase 1490 — the data-addressed annotations (§4l): reference lines, event
    /// markers and range bands, one closed union. An annotation names a place in
    /// the DATA's coordinates and, optionally, a label; it carries no geometry and
    /// no style at all — every pixel comes from the constants above.
    ///
    /// Absent (and empty) draws nothing, so a pre-1490 spec lowers byte-for-byte.
    pub annotations: Option<&'a [ChartAnnotation]>,
}

// ─── The accessible summary (Phase 921) ──────────────────────────────────────
//
// NORMATIVE CROSS-HOST SPEC, ported verbatim from the F# reference and pinned by
// the `chart-lowering/*` goldens; `docs/CHARTS-DRAWING-PRIMITIVE-DESIGN.md` §4i
// carries the language-neutral statement.
//
// The drawing root is `role="img"`, which presents the chart as ONE graphic and
// does not traverse into it — so the per-mark `<title>`s are never announced.
// Operator decision 2026-08-18: the root keeps that role, and the lowering
// generates a deterministic summary as the drawing's `description`, which the
// SVG builder wires to the root's `aria-label`. The title is NOT part of it: it
// is a `TextSource` whose bound/i18n arms resolve only at render time, so the
// builder composes it in front instead.

/// The clause separator + terminator. Periods, not commas: a screen reader
/// pauses at a sentence boundary.
const SUMMARY_CLAUSE_SEPARATOR: &str = ". ";

/// At most this many series are NAMED before the summary folds the rest into a
/// count — a legibility bound, not a technical one.
const SUMMARY_MAX_SERIES_NAMED: usize = 4;

/// At most this many ANNOTATIONS are named in one annotation clause (Phase 1494)
/// before that clause folds the rest into a count — the same legibility bound
/// [`SUMMARY_MAX_SERIES_NAMED`] states, over a different list. A SEPARATE
/// constant because the two lists are different things: a chart carrying twenty
/// markers and four series is an ordinary chart, and a future decision to fold
/// one list sooner must not silently move the other.
const SUMMARY_MAX_ANNOTATIONS_NAMED: usize = 4;

/// The per-NAME character cap (a series field, a category label) — untrusted
/// strings straight off the data feed.
const SUMMARY_MAX_NAME_CHARS: usize = 32;

/// The whole summary's character cap.
const SUMMARY_MAX_CHARS: usize = 320;

/// Truncate to at most `max_chars`, marking the cut with the ellipsis.
///
/// The cap counts UTF-16 code units, which is what the F#/TypeScript hosts count
/// natively — so a non-BMP character costs two here as it does there and the cut
/// lands in the same place on every host. Filling by whole `char`s is also why a
/// surrogate pair can never be split.
fn clamp_text(max_chars: usize, s: &str) -> String {
    let total: usize = s.chars().map(char::len_utf16).sum();
    if total <= max_chars {
        return s.to_string();
    }
    let budget = max_chars - 1; // one unit for the ellipsis
    let mut used = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = ch.len_utf16();
        if used + w > budget {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.push_str(ELLIPSIS);
    out
}

/// The chart's kind in words. Stacking earns a word only on the marks whose geometry
/// it changes — the same rule the lowering itself applies.
///
/// Phase 3126 — a chart whose series are of more than one kind names each, in the
/// order they are painted, and a stack of shares says so.
fn summary_kind_words(kind: ChartKind, normalized: bool, plotted: &[PlottedSeries]) -> String {
    let painted = [
        (ChartSeriesKind::Area, "area"),
        (ChartSeriesKind::Bar, "bar"),
        (ChartSeriesKind::Line, "line"),
    ];
    let marks: Vec<String> = painted
        .iter()
        .filter(|(mark, _)| draws_series(kind) && plotted.iter().any(|s| s.kind == *mark))
        .map(|(mark, word)| {
            let stacked = plotted.iter().any(|s| s.kind == *mark && s.stacked);
            let stack = match (stacked, normalized) {
                (false, _) => "",
                (true, false) => "stacked ",
                (true, true) => "100% stacked ",
            };
            format!("{stack}{word}")
        })
        .collect();
    match marks.split_last() {
        None if kind == ChartKind::Histogram => "Histogram".to_string(),
        None if kind == ChartKind::BoxPlot => "Box plot".to_string(),
        None if kind == ChartKind::RangeBar => "Range bar chart".to_string(),
        None if kind == ChartKind::Treemap => "Treemap".to_string(),
        None if kind == ChartKind::Sankey => "Flow diagram".to_string(),
        None if kind == ChartKind::Choropleth => "Region map".to_string(),
        None if kind == ChartKind::Fan => "Fan chart".to_string(),
        None if kind == ChartKind::NestedFunnel => "Nested funnel".to_string(),
        None if kind == ChartKind::Dumbbell => "Dumbbell chart".to_string(),
        None if kind == ChartKind::Waterfall => "Waterfall chart".to_string(),
        None if kind == ChartKind::Slope => "Slope chart".to_string(),
        None if kind == ChartKind::CorrespondenceMap => "Correspondence map".to_string(),
        None => format!("{} chart", kind.as_str()),
        Some((last, [])) => format!("{} chart", capitalise(last)),
        Some((last, rest)) => format!("Combined {} and {last} chart", rest.join(", ")),
    }
}

// ─── The plotted series (Phase 3126, WIRE_FORMAT §3.6.47) ────────────────────
//
// A chart names its series in `y_fields` or states them in `series`. The lowering
// reads one form: `plotted_series` gives every chart's series as the same records, a
// `y_fields` column being a series with nothing else said about it. No stage after it
// asks which of the two the author wrote.

/// One series as every stage reads it.
#[derive(Debug, Clone)]
struct PlottedSeries {
    field: String,
    /// The author's label, where there is one.
    label: Option<TextSource>,
    /// The series in words: its label where that is literal text, else its column,
    /// then its role and its axis where either needs saying. What the tip, the
    /// summary, the data table and the legend call it.
    words: String,
    /// What `words` says after the name: ` (forecast, right axis)`, or nothing.
    qualifier: String,
    kind: ChartSeriesKind,
    secondary: bool,
    role: ChartSeriesRole,
    stacked: bool,
    stack_group: Option<String>,
    /// The interval it states, which this lowering does not draw.
    interval: Option<ChartInterval>,
    fact_field: Option<String>,
}

impl PlottedSeries {
    fn role_opacity(&self) -> Option<f64> {
        match self.role {
            ChartSeriesRole::Actual => None,
            ChartSeriesRole::Forecast => Some(FORECAST_OPACITY),
            ChartSeriesRole::Comparison => Some(COMPARISON_OPACITY),
        }
    }

    /// A bar's paint, and a legend square's.
    fn fill_style(&self, colour: &str) -> DrawStyle {
        self.role_opacity().map_or_else(
            || style_fill(colour),
            |opacity| style_fill_opacity(colour, opacity),
        )
    }

    /// An area's paint: its role takes its share of the opacity every area has.
    fn wash_style(&self, colour: &str) -> DrawStyle {
        let share = self.role_opacity().unwrap_or(1.0);
        style_fill_opacity(colour, AREA_FILL_OPACITY * share)
    }

    /// A line's stroke, and an area's edge: a forecast is dashed at full strength, a
    /// comparison is faint and whole.
    fn line_style(&self, colour: &str) -> DrawStyle {
        let stroke = style_stroke(colour, 2.0);
        match self.role {
            ChartSeriesRole::Actual => stroke,
            ChartSeriesRole::Forecast => DrawStyle {
                stroke_dash: Some(FORECAST_DASH.to_vec()),
                ..stroke
            },
            ChartSeriesRole::Comparison => DrawStyle {
                opacity: Some(static_num(COMPARISON_OPACITY)),
                ..stroke
            },
        }
    }
}

/// Whether a kind draws bars, lines or areas, the marks a series may choose from.
fn draws_series(kind: ChartKind) -> bool {
    matches!(kind, ChartKind::Bar | ChartKind::Line | ChartKind::Area)
}

/// The series a chart states, or `None` where it names them in `y_fields`: one series
/// a column, and what the reference validator refuses by name neutralised rather than
/// drawn in part. `series` is read on a Bar, Line or Area alone, and the right axis is
/// drawn beside a left one and never in a facet grid.
fn stated_series(spec: &crate::wire::ChartSpec) -> Option<Vec<ChartSeriesSpec>> {
    let stated = spec.series.as_ref().filter(|_| draws_series(spec.kind))?;
    let mut series: Vec<ChartSeriesSpec> = Vec::with_capacity(stated.len());
    for s in stated {
        if series.iter().all(|first| first.field != s.field) {
            series.push(s.clone());
        }
    }
    let right_alone = series
        .iter()
        .all(|s| s.axis == Some(ChartSeriesAxis::Secondary));
    if spec.facet_field.is_some() || right_alone {
        for s in &mut series {
            s.axis = None;
        }
    }
    Some(series)
}

/// A `y_fields` column as a series with nothing else said about it.
fn column_series(field: &str) -> ChartSeriesSpec {
    ChartSeriesSpec {
        field: field.to_string(),
        label: None,
        kind: None,
        axis: None,
        stack_group: None,
        interval: None,
        role: None,
        fact_field: None,
    }
}

/// The chart's series in the order it states them. On a Pie, a Scatter or a Heatmap
/// the `kind` is not read.
fn plotted_series(
    kind: ChartKind,
    stacked: bool,
    fact_field: Option<&String>,
    stated: Vec<ChartSeriesSpec>,
) -> Vec<PlottedSeries> {
    let plotted = |s: ChartSeriesSpec| {
        let mark = s.kind.unwrap_or(match kind {
            ChartKind::Bar | ChartKind::Histogram => ChartSeriesKind::Bar,
            ChartKind::Area => ChartSeriesKind::Area,
            _ => ChartSeriesKind::Line,
        });
        let role = s.role.unwrap_or(ChartSeriesRole::Actual);
        let secondary = s.axis == Some(ChartSeriesAxis::Secondary);
        let stacked = mark != ChartSeriesKind::Line
            && draws_series(kind)
            && (stacked || s.stack_group.is_some());
        let said = match role {
            ChartSeriesRole::Actual => None,
            ChartSeriesRole::Forecast => Some("forecast"),
            ChartSeriesRole::Comparison => Some("comparison"),
        };
        let said: Vec<&str> = said
            .into_iter()
            .chain(secondary.then_some("right axis"))
            .collect();
        let qualifier = if said.is_empty() {
            String::new()
        } else {
            format!(" ({})", said.join(", "))
        };
        let name = match &s.label {
            Some(TextSource::Literal(text)) if !text.is_empty() => text,
            _ => &s.field,
        };
        PlottedSeries {
            words: format!("{name}{qualifier}"),
            field: s.field,
            label: s.label,
            qualifier,
            kind: mark,
            secondary,
            role,
            stacked,
            stack_group: s.stack_group,
            // A stacked mark ends at a running sum, so an interval of the series' own
            // value would be drawn away from it: no host draws one.
            interval: s.interval.filter(|_| !stacked),
            fact_field: s.fact_field.or_else(|| fact_field.cloned()),
        }
    };
    stated.into_iter().map(plotted).collect()
}

/// Whether the left axis measures SHARES: `normalized` on a chart whose every left-axis
/// series is stacked, with nothing stacked on the right. Anywhere else the chart is
/// drawn as if the member were absent.
fn normalized_applies(spec: &crate::wire::ChartSpec, plotted: &[PlottedSeries]) -> bool {
    spec.normalized
        && draws_series(spec.kind)
        && !plotted.is_empty()
        && plotted.iter().all(|s| s.stacked != s.secondary)
}

/// Phase 3127 (D91) — the members a chart's marks are drawn by, each kept only where it is
/// drawn and otherwise as if it had not been stated: a scale nothing on the axis can be read
/// on (FUARAN212), a curve, markers or names at the ends where no mark is a line, and a hole
/// or a centre that is not one (FUARAN214).
#[derive(Debug, Clone, Default)]
struct ChartForm {
    y_scale: Option<ChartYScale>,
    y2_scale: Option<ChartYScale>,
    curve: Option<CurveMethod>,
    markers: bool,
    x_scale: Option<ChartXScale>,
    legend_position: Option<ChartLegendPosition>,
    inner_radius: Option<f64>,
    centre_label: Option<TextSource>,
    /// Each of a histogram's bins, from its start to its end, and how a reader is told it.
    bins: Vec<Span>,
    bin_names: Vec<String>,
    /// Which rows are withheld.
    withheld: Vec<bool>,
}

impl ChartForm {
    fn withheld_at(&self, row: usize) -> bool {
        self.withheld.get(row).copied().unwrap_or(false)
    }
}

/// Whether a chart draws its x column on a continuous run of dates or of instants: a slice
/// has no axis, and a bin has its own.
pub(super) fn draws_time_axis(kind: ChartKind, x_scale: Option<ChartXScale>) -> bool {
    is_time_scale(x_scale)
        && !matches!(
            kind,
            ChartKind::Pie | ChartKind::Donut | ChartKind::Histogram
        )
        && !draws_marks(kind)
        && !is_promoted_kind(kind)
}

pub(super) const fn is_time_scale(x_scale: Option<ChartXScale>) -> bool {
    matches!(x_scale, Some(ChartXScale::Temporal | ChartXScale::Instant))
}

/// Whether EVERY mark of a chart is a line or an area, so that each series has a last point
/// for its name to stand beside.
fn only_lines(kind: ChartKind, plotted: &[PlottedSeries]) -> bool {
    draws_series(kind)
        && !plotted.is_empty()
        && plotted.iter().all(|s| s.kind != ChartSeriesKind::Bar)
}

/// The scale an axis is drawn on, or `None` for one that starts at zero: every axis with a
/// bar or an area on it, whose length or height IS its value, or with shares of a total.
fn applied_scale(
    kind: ChartKind,
    plotted: &[PlottedSeries],
    normalized: bool,
    scale: Option<&ChartYScale>,
    secondary: bool,
) -> Option<ChartYScale> {
    let mut on_axis = plotted.iter().filter(|s| s.secondary == secondary);
    let zero_based = match kind {
        // A box and a span stand where their ends are and measure nothing from zero.
        ChartKind::Scatter
        | ChartKind::BoxPlot
        | ChartKind::RangeBar
        | ChartKind::Dumbbell
        | ChartKind::Slope
        | ChartKind::CorrespondenceMap => false,
        ChartKind::Bar | ChartKind::Area if plotted.is_empty() => true,
        _ if draws_series(kind) => {
            (normalized && !secondary) || on_axis.any(|s| s.kind != ChartSeriesKind::Line)
        }
        _ => true,
    };
    scale
        .filter(|scale| match scale {
            ChartYScale::IncludeZero => false,
            ChartYScale::SymLog { linear_threshold } => {
                *linear_threshold > 0.0 && linear_threshold.is_finite()
            }
            ChartYScale::FitData | ChartYScale::Log10 => true,
            // The one axis of values that may be of dates is a RangeBar's (Phase 3130).
            ChartYScale::Temporal | ChartYScale::Instant => {
                kind == ChartKind::RangeBar && !secondary
            }
        })
        .filter(|_| !zero_based)
        .cloned()
}

fn chart_form(
    spec: &crate::wire::ChartSpec,
    plotted: &[PlottedSeries],
    normalized: bool,
) -> ChartForm {
    let kind = spec.kind;
    let scale = |scale: &Option<ChartYScale>, secondary| {
        applied_scale(kind, plotted, normalized, scale.as_ref(), secondary)
    };
    let lines = draws_series(kind) && plotted.iter().any(|s| s.kind != ChartSeriesKind::Bar);
    let ends = only_lines(kind, plotted) && spec.facet_field.is_none();
    let donut = kind == ChartKind::Donut;
    ChartForm {
        // A RangeBar's axis fits its spans where it states no scale (Phase 3130).
        y_scale: match &spec.y_scale {
            None if kind == ChartKind::RangeBar => Some(ChartYScale::FitData),
            stated => scale(stated, false),
        },
        y2_scale: scale(&spec.y2_scale, true),
        curve: spec.curve.filter(|_| lines),
        markers: spec.markers && lines,
        x_scale: spec.x_scale.filter(|_| kind != ChartKind::Histogram),
        legend_position: spec
            .legend_position
            .filter(|at| ends || *at != ChartLegendPosition::EndsWithSeries),
        inner_radius: spec
            .inner_radius
            .filter(|hole| donut && *hole > 0.0 && *hole < 1.0),
        centre_label: spec.centre_label.as_deref().cloned().filter(|_| donut),
        ..ChartForm::default()
    }
}

// ─── The staged lowering (Phase 2800) ────────────────────────────────────────
//
// `lower_chart_with` runs the stages below in the reference host's order. Each stage is a
// function of the input and of the records of the stages before it; its body is the
// original statements, moved with their comments, and its record is exactly what a later
// stage reads. A closure read across a stage boundary is a function of its captures, and
// each stage that calls it binds the name to a one-line closure over its own record
// fields, so the bodies read as they did. Every stage runs in the order the single
// function ran it, so the drawing is byte-identical to the unstaged lowering. The
// painter's-order assembly (the reference's stage 13) is `lower_chart_with` itself.

/// The declarations a lowering reads: the parameters of [`lower_chart_with`], and what
/// the wire chart says beyond them (Phase 3126).
struct ChartInput<'a> {
    kind: ChartKind,
    x_field: &'a str,
    plotted: &'a [PlottedSeries],
    normalized: bool,
    /// Per series and row, the drawn value's fact id; a series with no fact column has
    /// none.
    facts: &'a [Vec<Option<String>>],
    title: Option<&'a TextSource>,
    titles: &'a ChartTitles<'a>,
    y2_title: Option<&'a TextSource>,
    value_format: Option<&'a Format>,
    y2_format: Option<&'a Format>,
    style: &'a ChartLowerStyle,
    form: &'a ChartForm,
    /// What a reader may drag, each found on the rows (Phase 3129).
    handles: &'a [DrawnHandle<'a>],
    rows: &'a [LowerRow],
}

impl ChartInput<'_> {
    fn fact(&self, series: usize, row: usize) -> Option<&str> {
        self.facts.get(series)?.get(row)?.as_deref()
    }
}

/// Whether a handle moves along the right axis.
fn secondary_of(plotted: &[PlottedSeries], h: &DrawnHandle<'_>) -> bool {
    h.point.is_some_and(|(j, _)| plotted[j].secondary)
}

/// Where a drawn value starts and ends on its axis.
type Span = (f64, f64);

/// What the series-data stage hands to the stages after it.
struct SeriesData<'a> {
    categories: Vec<&'a str>,
    n: usize,
    m: usize,
    plotted: &'a [PlottedSeries],
    normalized: bool,
    /// The bar slots of a category, in first-appearance order: the series of one stack
    /// share one, and any other bar series has its own.
    slots: Vec<Vec<usize>>,
    /// Per series and row, where the value is drawn from and to: zero to the value, or
    /// its stack's running sums either side of it, a share of the stack's total under
    /// `normalized`. `None` draws nothing.
    spans: Vec<Vec<Option<Span>>>,
    /// Per series and row, the number the value is read out as: itself, or its share.
    shown: Vec<Vec<Option<f64>>>,
    is_pie: bool,
    /// How a reader is told of each row: its category, or for a histogram where its bin
    /// starts and ends.
    names: Vec<&'a str>,
    declared: &'a [ChartAnnotation],
    reference_lines: Vec<(f64, Option<&'a TextSource>)>,
    /// How many of those the chart states itself (Phase 3129). The rest are its handles' own,
    /// which may stand at the top of the axis, so their labels need somewhere to go there.
    stated_lines: usize,
    /// The same line standing at a numeric x.
    reference_lines_x: Vec<(f64, Option<&'a TextSource>)>,
    range_bands_declared: Vec<(usize, &'a ChartAnnotationRange, Option<&'a TextSource>)>,
    value_bands: Vec<(usize, f64, f64, Option<&'a TextSource>)>,
    data_min: f64,
    data_max: f64,
    /// The extent of the series read against the right axis, or `None` with no such
    /// series.
    right_extent: Option<(f64, f64)>,
}

/// Stage 1 (`seriesData`): the categories, the series values and their domain, and the declared
/// annotations.
fn series_data<'a>(input: &ChartInput<'a>) -> SeriesData<'a> {
    let kind = input.kind;
    let titles = input.titles;
    let rows = input.rows;
    let plotted = input.plotted;
    let normalized = input.normalized;
    let categories: Vec<&str> = rows.iter().map(|r| r.category.as_str()).collect();
    let n = rows.len();
    // shown[j][i] — value of series j at row i (in series order).
    let m = plotted.len();
    let mut shown: Vec<Vec<Option<f64>>> = (0..m)
        .map(|j| {
            rows.iter()
                .map(|r| r.values.get(j).copied().flatten())
                .collect()
        })
        .collect();
    // Stacking applies to bars and areas only (Phase 637), and a stack is one mark's, on
    // one axis, in one group (Phase 3126): series that name no group share the unnamed
    // one. Values stack as-is by plain cumulative sum per category — deterministic and
    // total; a negative value simply lowers the running sum.
    let mut slots: Vec<Vec<usize>> = Vec::new();
    let mut stacks: Vec<Vec<usize>> = Vec::new();
    let same_stack = |a: &PlottedSeries, b: &PlottedSeries| {
        a.kind == b.kind && a.secondary == b.secondary && a.stack_group == b.stack_group
    };
    for (j, s) in plotted.iter().enumerate() {
        let joins = |group: &&mut Vec<usize>| {
            let first = &plotted[group[0]];
            s.stacked && first.stacked && same_stack(first, s)
        };
        if s.stacked {
            match stacks.iter_mut().find(joins) {
                Some(stack) => stack.push(j),
                None => stacks.push(vec![j]),
            }
        }
        if s.kind == ChartSeriesKind::Bar {
            match slots.iter_mut().find(joins) {
                Some(slot) => slot.push(j),
                None => slots.push(vec![j]),
            }
        }
    }
    let mut spans: Vec<Vec<Option<Span>>> = shown
        .iter()
        .map(|values| values.iter().map(|v| v.map(|v| (0.0, v))).collect())
        .collect();
    // Per stack and category, the running sums across its series, from 0. A missing
    // value adds nothing: the stack is a sum of what is drawn. Under `normalized` every
    // sum is taken over the stack's total, so the last is 1 exactly, and a total of zero
    // has no shares to draw.
    for stack in &stacks {
        for i in 0..n {
            let total = stack
                .iter()
                .fold(0.0, |acc, &j| acc + shown[j][i].unwrap_or(0.0));
            let mut from = 0.0;
            for &j in stack {
                let Some(v) = shown[j][i] else { continue };
                let to = from + v;
                (spans[j][i], shown[j][i]) = if !normalized {
                    (Some((from, to)), Some(v))
                } else if total > 0.0 {
                    (Some((from / total, to / total)), Some(v / total))
                } else {
                    (None, None)
                };
                from = to;
            }
        }
    }
    // Hoisted here (Phase 1490): the annotation slots below are neutralised on the
    // polar arm, so the answer is needed before the value domain rather than after
    // it.
    let is_pie = matches!(kind, ChartKind::Pie | ChartKind::Donut);
    let form = input.form;
    // Phase 3126 — an axis of shares runs from 0 to 1, so an address outside it names no
    // place on the chart and is dropped with the non-finite ones.
    let logarithm = matches!(form.y_scale, Some(ChartYScale::Log10));
    let addressable = |v: f64| {
        v.is_finite() && (!normalized || (0.0..=1.0).contains(&v)) && !(logarithm && v <= 0.0)
    };
    let declared: &[ChartAnnotation] = titles.annotations.unwrap_or(&[]);
    // ── Data-addressed annotations (Phase 1490 — §4l) ────────────────────────
    //
    // The reference lines, in DOCUMENT ORDER, which is what `<n>` in the mark id
    // `annotation|reference|<n>` indexes. The index is per CASE, so a later member
    // of a different case never renumbers one of these.
    //
    // PIE IS EXCLUDED, and neutralised rather than half-applied: the polar arm has
    // no value axis, so a value-axis address names nothing there.
    //
    // A NON-FINITE VALUE IS DROPPED HERE, and the lowering stays TOTAL. It cannot
    // arrive from the wire (the decoder refuses it) and it is refused pre-emit on
    // the authoring path, so this filter is the third gate and not the first: what
    // it buys is that a lowering handed one anyway draws the chart it can rather
    // than taking `nice_domain`, every gridline and every mark to NaN.
    let lines_of = |annotations: &'a [ChartAnnotation]| -> Vec<(f64, Option<&'a TextSource>)> {
        if is_pie {
            return Vec::new();
        }
        annotations
            .iter()
            .filter_map(|a| match a {
                ChartAnnotation::ReferenceLine { value, label } if addressable(*value) => {
                    Some((*value, label.as_ref()))
                }
                _ => None,
            })
            .collect()
    };
    let reference_lines = lines_of(declared);
    // The handles' own were put after the chart's (`handle_lines`).
    let own = input.handles.iter().filter(|h| h.point.is_none()).count();
    let stated_lines = lines_of(&declared[..declared.len() - own]).len();
    // ── Range bands (Phase 1492 — §4l) ───────────────────────────────────────
    //
    // The band subsequence in DOCUMENT ORDER, carrying its per-case index — `<n>`
    // in `annotation|band|<n>` — because the two arms are resolved in two different
    // places and a band's identity must not depend on which. A value band's ends
    // must join the value domain HERE, before `nice_domain`; an x band's addresses
    // cannot be resolved until the axis form is known, further down. Numbering
    // once, over the whole case, is what keeps the two halves from inventing two
    // orderings of one list.
    let range_bands_declared: Vec<(usize, &ChartAnnotationRange, Option<&TextSource>)> = if is_pie {
        Vec::new()
    } else {
        declared
            .iter()
            .filter_map(|a| match a {
                ChartAnnotation::RangeBand { range, label } => Some((range, label.as_ref())),
                _ => None,
            })
            .enumerate()
            .map(|(i, (range, label))| (i, range, label))
            .collect()
    };
    // The VALUE-axis bands, as `(index, lo, hi, label)` in the axis's own units.
    // `lo`/`hi` are the pair NORMALISED, not the pair as authored: an unordered
    // pair is refused at the wire boundary and pre-emit, so what reaches here
    // backwards came through a construction site neither gate sits on — and the
    // lowering's job at that point is to stay TOTAL and draw the region the author
    // named. A non-finite end drops the WHOLE band rather than half of it: half a
    // band is not a smaller claim, it is a different one.
    let value_bands: Vec<(usize, f64, f64, Option<&TextSource>)> = range_bands_declared
        .iter()
        .filter_map(|(i, range, label)| match range {
            ChartAnnotationRange::ValueRange { from, to }
                if addressable(*from) && addressable(*to) =>
            {
                Some((*i, from.min(*to), from.max(*to), *label))
            }
            _ => None,
        })
        .collect();
    // What the series of one axis are drawn across: both ends of every value.
    let reference_lines_x = if matches!(kind, ChartKind::Histogram)
        || (matches!(kind, ChartKind::Scatter) && !is_time_scale(titles.x_scale))
    {
        let lines = declared.iter().filter_map(|a| match a {
            ChartAnnotation::ReferenceLineX { value, label } if value.is_finite() => {
                Some((*value, label.as_ref()))
            }
            _ => None,
        });
        lines.collect()
    } else {
        Vec::new()
    };
    // What the series of one axis are drawn across: both ends of every value. On an axis
    // that need not start at zero it is the values themselves (Phase 3127): the zero a line
    // is measured from is not a value it is drawn at.
    let drawn_on = |secondary: bool, scale: &Option<ChartYScale>| -> Vec<f64> {
        let on_axis = plotted.iter().zip(shown.iter().zip(&spans));
        let on_axis = on_axis.filter(|(s, _)| s.secondary == secondary);
        on_axis
            .flat_map(|(_, (values, spans))| -> Vec<f64> {
                if scale.is_some() {
                    values.iter().flatten().copied().collect()
                } else {
                    spans.iter().flatten().flat_map(|&(a, b)| [a, b]).collect()
                }
            })
            .collect()
    };
    // Both ends of every handle on an axis, so that no drag between them moves it (Phase
    // 3129).
    let reached_on = |secondary: bool| {
        input
            .handles
            .iter()
            .filter(move |h| !h.on_x() && secondary == secondary_of(plotted, h))
            .flat_map(DrawnHandle::ends)
    };
    let mut all_values = drawn_on(false, &form.y_scale);
    all_values.extend(reached_on(false));
    all_values.extend(reference_lines.iter().map(|(v, _)| *v));
    all_values.extend(value_bands.iter().flat_map(|(_, lo, hi, _)| [*lo, *hi]));
    // The extent of what an axis holds, and one it can still scale where it holds nothing.
    let extent_or_empty = |scale: &Option<ChartYScale>, values: &[f64]| {
        let empty = match scale {
            Some(ChartYScale::Log10) => (1.0, 10.0),
            Some(ChartYScale::FitData) => (0.0, 1.0),
            _ => (0.0, 0.0),
        };
        reference_min(values)
            .zip(reference_max(values))
            .unwrap_or(empty)
    };
    let (data_min, data_max) = extent_or_empty(&form.y_scale, &all_values);
    let right_extent = plotted.iter().any(|s| s.secondary).then(|| {
        let mut values = drawn_on(true, &form.y2_scale);
        values.extend(reached_on(true));
        extent_or_empty(&form.y2_scale, &values)
    });
    let names = if form.bin_names.len() == n {
        form.bin_names.iter().map(String::as_str).collect()
    } else {
        categories.clone()
    };
    SeriesData {
        categories,
        n,
        m,
        plotted,
        normalized,
        slots,
        spans,
        shown,
        is_pie,
        names,
        declared,
        reference_lines,
        stated_lines,
        reference_lines_x,
        range_bands_declared,
        value_bands,
        data_min,
        data_max,
        right_extent,
    }
}

/// The runs of consecutive rows that have a value, as row ranges.
fn present_runs<T>(values: &[Option<T>]) -> Vec<std::ops::Range<usize>> {
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, _) in values.iter().enumerate().filter(|(_, v)| v.is_some()) {
        match runs.last_mut() {
            Some(run) if run.end == i => run.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

// The readout for a SERIES-LEVEL mark (a line, an area band or its edge).
// THE TIP'S GRANULARITY FOLLOWS THE MARK'S IDENTITY GRANULARITY — one
// element IS the whole series, and SVG resolves a tooltip per ELEMENT, so a
// single `<title>` cannot honestly report one point's value: whichever was
// chosen would show for a hover anywhere along the line.
fn series_tip(series_field: &str, style: DrawStyle) -> DrawStyle {
    with_tip(series_field.to_string(), style)
}

/// What the value-axis stage hands to the stages after it.
struct ValueAxis {
    nice_lo: f64,
    nice_hi: f64,
    y_step: f64,
    ticks: Vec<f64>,
    y_display_unit: DisplayUnit,
    format: Option<Format>,
    tip_format: Option<Format>,
    /// The right axis, where a series is read against one.
    right: Option<Box<ValueAxis>>,
    /// Phase 3127 — how the axis places a value, and `None` for a linear one from zero.
    scale: Option<ChartYScale>,
    /// Whether the two axes put zero at one height, and so share a line at it.
    shared_zero: bool,
    /// Whether a logarithmic axis is tall enough to give each tick its own letter.
    lettered: bool,
    /// Phase 3130 (D95) — the calendar an axis of dates or instants is ticked by.
    time_step: Option<TimeStep>,
}

impl ValueAxis {
    /// The axis a series is read against.
    fn of(&self, series: &PlottedSeries) -> &ValueAxis {
        match &self.right {
            Some(right) if series.secondary => right,
            _ => self,
        }
    }

    /// A value as this axis writes it.
    fn tick_text(&self, v: f64) -> String {
        let unit = &self.y_display_unit;
        if self.time_step.is_some() {
            return x_tick_text_with(self.time_step, self.y_step, v);
        }
        if is_logarithmic(self.scale.as_ref()) {
            return decade_tick_text(self.format.as_ref(), self.lettered, v);
        }
        let number = format_value(
            self.format.as_ref(),
            unit.divisor,
            unit.drop_symbol,
            self.y_step,
            v,
        );
        format!("{number}{}", unit.tick_suffix)
    }

    /// A value as every readout writes it: at its own precision, in its own unit.
    fn words(&self, v: f64) -> String {
        match self.time_step {
            Some(TimeStep::Days(_)) => temporal::date_text(v as i64),
            Some(TimeStep::Instants(_)) => temporal::exact_instant_text(v as i64),
            None => exact_value_text(self.tip_format.as_ref(), v),
        }
    }

    /// The axis's display unit as a suffix to a value in words, or nothing.
    fn unit_suffix(&self) -> String {
        if self.y_display_unit.label.is_empty() {
            String::new()
        } else {
            format!(" {}", self.y_display_unit.label)
        }
    }

    /// The readout for a PER-DATUM mark (bar, stack segment, wedge, scatter point). Both
    /// leading parts are untrusted strings straight off the data feed — the renderer's
    /// XML escape is what makes that safe. The series name is the one the LEGEND gives
    /// it ([`PlottedSeries::words`]), not the capitalised axis title.
    fn datum_tip(&self, series: &str, category_key: &str, v: f64, style: DrawStyle) -> DrawStyle {
        // ── Hover readout (Phase 883) ────────────────────────────────────────────
        //
        // THE TIP IS WHERE FULL PRECISION LIVES. A printed data label (Phase 881)
        // goes through `tick_text` — the axis's own formatter, step precision and
        // display unit — and reads ROUGHLY WHERE. The tip answers the other
        // question, WHAT EXACTLY IS THIS, so it takes the opposite three decisions:
        // UNSCALED by the display unit (a tooltip has no unit slot beside it), the
        // DATUM's own precision rather than the tick step's (an author's EXPLICIT
        // `Number` / `Percent` precision still wins — a declared precision is a
        // statement about the data, not about the axis), and the currency symbol
        // KEPT (the ticks drop it because the axis-unit label states it once).
        //
        // Passing `v` as the step is what selects the datum's own precision:
        // `format_value` derives its decimals from the step when no explicit
        // precision is declared, so step = value gives the fewest decimals that
        // reproduce the value exactly.
        let value = self.words(v);
        with_tip(
            format!("{series}{TIP_SEPARATOR}{category_key}{TIP_SEPARATOR}{value}"),
            style,
        )
    }
}

/// A nice domain: its ends, its step and its ticks.
type Domain = (f64, f64, f64, Vec<f64>);

const fn is_logarithmic(scale: Option<&ChartYScale>) -> bool {
    matches!(scale, Some(ChartYScale::Log10 | ChartYScale::SymLog { .. }))
}

/// Where a value stands on the scale, in units a length is a share of. A symmetric logarithm
/// is linear up to its threshold and a decade a unit beyond it, so the two pieces meet.
pub(super) fn place_on(scale: Option<&ChartYScale>, v: f64) -> f64 {
    match scale {
        Some(ChartYScale::Log10) => log10(v),
        Some(ChartYScale::SymLog { linear_threshold }) => {
            let size = v.abs() / linear_threshold;
            if size <= 1.0 {
                v / linear_threshold
            } else if v < 0.0 {
                -1.0 - log10(size)
            } else {
                1.0 + log10(size)
            }
        }
        _ => v,
    }
}

/// How many decades apart the ticks stand, so an axis over many is not all ticks.
fn decade_stride(decades: i32) -> i32 {
    ((f64::from(decades) / (2.0 * TARGET_TICK_COUNT)).ceil() as i32).max(1)
}

/// How many strides of `stride` decades cover `decades`.
const fn strides_over(decades: i32, stride: i32) -> i32 {
    (decades + stride - 1).div_euclid(stride)
}

/// Whole powers of ten enclosing the data, and under two decades the 2s and 5s between them
/// as well.
fn decade_ticks(lo: f64, hi: f64) -> Vec<f64> {
    let (first, last) = (decade_of(lo), decade_of(hi));
    if hi < 100.0 * lo {
        let steps: Vec<f64> = (first - 1..=last + 1)
            .flat_map(|k| [1.0, 2.0, 5.0].map(|digit| digit * pow10(k)))
            .collect();
        let start = steps.iter().rposition(|t| *t <= lo).unwrap_or(0);
        let end = steps.iter().position(|t| *t >= hi).unwrap_or(start);
        let (start, end) = if start == end {
            (start.saturating_sub(1), end + 1)
        } else {
            (start, end)
        };
        return steps[start..=end.min(steps.len() - 1)].to_vec();
    }
    let top = if pow10(last) >= hi { last } else { last + 1 };
    let stride = decade_stride(top - first);
    (0..=strides_over(top - first, stride))
        .map(|i| pow10(first + i * stride))
        .collect()
}

/// Zero, the threshold, and the threshold's own decades out to the data on each side the
/// data reaches.
fn sym_log_ticks(threshold: f64, lo: f64, hi: f64) -> Vec<f64> {
    let reach = |size: f64| -> Option<i32> {
        let within = |k: &i32| threshold * pow10(*k) >= size * (1.0 - 1e-12);
        (size > 0.0).then(|| (0..400).find(within).unwrap_or(400))
    };
    let (down, up) = match (reach(-lo), reach(hi)) {
        (None, None) => (None, Some(0)),
        sides => sides,
    };
    let stride = decade_stride(down.unwrap_or(0) + up.unwrap_or(0));
    let side = |decades: Option<i32>| -> Vec<f64> {
        let ticks = decades.map(|decades| 0..=strides_over(decades, stride));
        let ticks = ticks.into_iter().flatten();
        ticks.map(|i| threshold * pow10(i * stride)).collect()
    };
    let below = side(down).into_iter().rev().map(|t| -t);
    below.chain([0.0]).chain(side(up)).collect()
}

/// The domain and the ticks of an axis holding `lo` to `hi`. One value is given room either
/// side of itself, so it has a scale to stand on.
fn scale_domain(scale: Option<&ChartYScale>, lo: f64, hi: f64) -> Domain {
    let ticks = match scale {
        Some(ChartYScale::Log10) => decade_ticks(lo, hi),
        Some(ChartYScale::SymLog { linear_threshold }) => sym_log_ticks(*linear_threshold, lo, hi),
        Some(ChartYScale::FitData) => {
            let room = match (hi > lo, lo == 0.0) {
                (true, _) => 0.0,
                (false, true) => 0.5,
                (false, false) => lo.abs() * 0.1,
            };
            return nice_domain(lo - room, hi + room);
        }
        _ => return nice_domain(lo.min(0.0), hi.max(0.0)),
    };
    (ticks[0], ticks[ticks.len() - 1], 1.0, ticks)
}

/// What an axis title says of its scale, in words: a logarithmic axis read as a linear one
/// is misread.
const fn scale_words(scale: Option<&ChartYScale>) -> &'static str {
    match scale {
        Some(ChartYScale::Log10) => " (log scale)",
        Some(ChartYScale::SymLog { .. }) => " (symmetric log scale)",
        _ => "",
    }
}

/// Phase 3126 — two axes on one set of gridlines. Each keeps its own nice step, and both
/// take the larger count of steps above zero and the larger count below it, so zero is at
/// one height and every tick of either is level with a tick of the other. The ticks are
/// whole steps, unrounded: a rate's step is often finer than the two decimals
/// `nice_domain` rounds its own to.
fn levelled_domains(left: &Domain, right: &Domain) -> (Domain, Domain) {
    let steps = |end: f64, step: f64| (end / step + 0.5).floor() as i64;
    let below = steps(-left.0, left.2).max(steps(-right.0, right.2));
    let above = steps(left.1, left.2).max(steps(right.1, right.2));
    let levelled = |step: f64| {
        let at = |k: i64| k as f64 * step;
        (
            at(-below),
            at(above),
            step,
            (-below..=above).map(at).collect(),
        )
    };
    (levelled(left.2), levelled(right.2))
}

/// Stage 2 (`valueAxis`): the nice value domain, its ticks and its display unit; and the same
/// again for the right axis, where a series is read against one.
fn value_axis<'a>(input: &ChartInput<'a>, data: &'a SeriesData<'a>) -> ValueAxis {
    // Bars + lines share a zero-anchored domain — deterministic + honest for
    // bars. Stacked domains come from the cumulative partial sums, so the axis
    // covers the stack totals, never a single series' range. An axis of shares is 0 to 1
    // whatever was drawn on it.
    let shares = data.normalized;
    let (y_scale, y2_scale) = (&input.form.y_scale, &input.form.y2_scale);
    let domain = if shares {
        scale_domain(None, 0.0, 1.0)
    } else {
        scale_domain(y_scale.as_ref(), data.data_min, data.data_max)
    };
    // A SHARE is a quotient, with no precision of its own to give, so its readout states
    // one: a tenth of a percent.
    let percent = |decimals| Some(Format::Percent { decimals });
    let (format, tip_format) = if shares {
        (percent(None), percent(Some(1)))
    } else {
        (input.value_format.cloned(), input.value_format.cloned())
    };
    let Some((right_lo, right_hi)) = data.right_extent else {
        return axis_over(input.style, format, tip_format, y_scale, domain);
    };
    // Phase 3127 — the two axes share a zero only while both start from it.
    let shared_zero = y_scale.is_none() && y2_scale.is_none();
    let right = scale_domain(y2_scale.as_ref(), right_lo, right_hi);
    let (mut left, right) = if shared_zero {
        levelled_domains(&domain, &right)
    } else {
        (domain, right)
    };
    if shares {
        // No tick, and so no gridline, stands for a share that cannot be.
        left.3.retain(|t| (0.0..=1.0).contains(t));
    }
    let y2_format = input.y2_format.cloned();
    let right = axis_over(input.style, y2_format.clone(), y2_format, y2_scale, right);
    ValueAxis {
        right: Some(Box::new(right)),
        shared_zero,
        ..axis_over(input.style, format, tip_format, y_scale, left)
    }
}

/// One value axis over a settled domain, writing through `format`.
fn axis_over(
    style: &ChartLowerStyle,
    format: Option<Format>,
    tip_format: Option<Format>,
    scale: &Option<ChartYScale>,
    (nice_lo, nice_hi, y_step, ticks): Domain,
) -> ValueAxis {
    // ── Value-axis number formatting (Phase 876) ──
    // The declared meaning (`value_format`) chooses the arms; the style chooses
    // whether a large magnitude is stated once as a display unit; the tick STEP
    // chooses the precision. The unit is resolved from the PRINTED magnitude,
    // so a `Percent` axis is measured after its x100.
    let y_display_unit = resolve_display_unit(
        style.axis_unit_mode,
        style.display_unit_min_exponent,
        format.as_ref(),
        nice_lo.abs().max(nice_hi.abs()) * format_value_scale(format.as_ref()),
    );
    // Phase 3127 — one unit cannot serve the decades of a logarithm, nor an axis fitted so
    // close that its ticks would need more than two decimals of it.
    let unit = &y_display_unit;
    let resolved = !unit.label.is_empty() || !unit.tick_suffix.is_empty() || unit.drop_symbol;
    let step_in_units = y_step * format_value_scale(format.as_ref()) / unit.divisor;
    let too_fine = matches!(scale, Some(ChartYScale::FitData)) && dps_of_step(step_in_units) > 2;
    let y_display_unit = if is_logarithmic(scale.as_ref()) || too_fine {
        DisplayUnit::default()
    } else {
        y_display_unit
    };
    ValueAxis {
        scale: scale.clone(),
        shared_zero: true,
        lettered: resolved && style.axis_unit_mode != ChartAxisUnitMode::Off,
        nice_lo,
        nice_hi,
        y_step,
        ticks,
        y_display_unit,
        format,
        tip_format,
        right: None,
        time_step: None,
    }
}

/// Where a time axis puts a date: a day on a `Temporal` axis, which discards the time of day,
/// and a millisecond on an `Instant` one, which keeps it. An unparseable cell reads as the
/// epoch on the first, whose grounding rule (FUARAN097) is loud upstream, and refuses the
/// chart on the second.
pub(super) fn time_place(x_scale: Option<ChartXScale>, text: &str) -> Option<i64> {
    if matches!(x_scale, Some(ChartXScale::Instant)) {
        temporal::try_parse_instant(text)
    } else {
        temporal::try_parse_day(text)
    }
}

// The Scatter arm's x IS a value axis, so its ticks take the same canonical
// formatter (Phase 876). `value_format` is deliberately NOT applied to it:
// one declared meaning cannot be true of two different measures, and there
// is no second axis-unit slot to state an x display unit in.
//
// A TEMPORAL tick takes the calendar label instead (Phase 882) — the same
// one-formatter-per-axis discipline over a different vocabulary: the number
// formatter has nothing true to say about a date.
fn x_tick_text_with(time_step: Option<TimeStep>, x_step: f64, v: f64) -> String {
    match time_step {
        Some(TimeStep::Days(step)) => temporal::label(step, v as i64),
        Some(TimeStep::Instants(step)) => temporal::instant_label(step, v as i64),
        None => format_value(None, 1.0, false, x_step, v),
    }
}

/// What the category-axis stage hands to the stages after it.
struct CategoryAxis<'a> {
    /// Whether the axis is ticked in numbers: a scatter's x, or a histogram's bins.
    is_numeric_x: bool,
    /// Whether it is ticked in time: days, or instants.
    is_temporal: bool,
    event_markers: Vec<(i64, Option<&'a TextSource>)>,
    x_bands: Vec<(usize, i64, i64, Option<&'a TextSource>)>,
    is_continuous_x: bool,
    x_values: Vec<f64>,
    time_step: Option<TimeStep>,
    x_nice_lo: f64,
    x_nice_hi: f64,
    x_step: f64,
    x_ticks: Vec<f64>,
}

/// Stage 3 (`categoryAxis`): what the x column means, its domain and ticks, and the x-anchored
/// annotations.
fn category_axis<'a>(input: &ChartInput<'a>, data: &'a SeriesData<'a>) -> CategoryAxis<'a> {
    let kind = input.kind;
    let titles = input.titles;
    let rows = input.rows;
    let categories = &data.categories;
    let is_pie = data.is_pie;
    let declared = data.declared;
    let range_bands_declared = &data.range_bands_declared;
    // ── Linear x-scale (Phase 636 — the Scatter arm's numeric x axis) ──
    // Scatter reads the x-field NUMERICALLY and plots on a linear x-domain (the
    // first non-band x-scale arm). The domain is NOT zero-anchored — a
    // scatter's x range carries no baseline semantics (the y domain stays
    // zero-anchored with the other arms, deliberately: one shared y-domain
    // rule).
    let is_numeric_x = matches!(kind, ChartKind::Scatter | ChartKind::Histogram);
    // ── Temporal x-scale (Phase 882 — the SECOND non-band x-scale) ──
    //
    // DECLARED, never inferred. `ChartSpec.xScale = Temporal` is the author
    // saying "this column is dates"; the language then GROUNDS that claim against
    // the statically-known column type (FUARAN097) wherever it can. Inference was
    // the alternative and is wrong twice over: the schema is statically known only
    // for an embedded table with an EMPTY pipeline (FUARAN086's window), so an
    // inferred axis would make the same tree draw a band axis or a temporal one
    // depending on where its rows came from — a picture that depends on data
    // PROVENANCE — and sniffing the cell strings for an ISO-8601 shape is the
    // guess-dressed-as-a-rule Phase 878 refused. Absent is `Category`, which is
    // every pre-882 chart, byte-for-byte.
    //
    // Pie is excluded because it HAS no x axis: a temporal declaration there is
    // dead intent the polar arm cannot honour, and neutralising it here keeps the
    // pie geometry free of a scale it never reads.
    let is_temporal = draws_time_axis(kind, titles.x_scale);
    let is_instant = is_temporal && matches!(titles.x_scale, Some(ChartXScale::Instant));
    let place_in_time = |text: &str| time_place(titles.x_scale, text);
    // Each row's x as a DAY NUMBER, read off the same string projection the band
    // arms label with — which is exactly the canonical ISO-8601 form a date /
    // timestamp cell carries through the row bridge. So the mark identity keeps
    // the ISO string while the geometry uses the integer, and neither has to be
    // derived from the other.
    let day_values: Vec<i64> = if is_temporal {
        let places = categories.iter().map(|c| place_in_time(c).unwrap_or(0));
        places.collect()
    } else {
        vec![]
    };
    // ── Event markers (Phase 1491 — §4l) ─────────────────────────────────────
    //
    // The vertical half of the annotation family, in DOCUMENT ORDER within its own
    // case — which is what `<n>` in the mark id `annotation|event|<n>` indexes, and
    // why a reference line landing between two of these never renumbers them.
    //
    // ONE FORM PER CHART, which is what lets the resolved address be a single
    // `i64`. §4l rule 1 admits a `Category` key on a BAND axis and a `Date` under a
    // TEMPORAL one, and those two axes are mutually exclusive — so every marker
    // this lowering admits carries the chart's one form, and the integer is a BAND
    // INDEX under `band_x` and a DAY NUMBER under `is_temporal`.
    //
    // PIE IS NEUTRALISED and Scatter's numeric x admits neither form: a polar arm
    // has no x axis at all, and a continuous NUMERIC x has neither bands to name
    // nor a calendar to name a day in.
    //
    // THE DROPS HERE ARE THE THIRD GATE, not the first — a mismatched form, an
    // unparseable date and an ungrounded key are all refused upstream. A DUPLICATED
    // key resolves to the FIRST matching band, deterministically.
    let band_x = !is_temporal && !is_numeric_x && !is_pie;
    let resolve_annotation_x = |at: &ChartAnnotationX| -> Option<i64> {
        match at {
            ChartAnnotationX::Category(key) if band_x => categories
                .iter()
                .position(|c| *c == key.as_str())
                .map(|i| i as i64),
            ChartAnnotationX::Date(iso) if is_temporal => place_in_time(iso),
            _ => None,
        }
    };
    let event_markers: Vec<(i64, Option<&TextSource>)> = declared
        .iter()
        .filter_map(|a| match a {
            ChartAnnotation::EventMarker { at, label } => {
                resolve_annotation_x(at).map(|i| (i, label.as_ref()))
            }
            _ => None,
        })
        .collect();
    // The X-AXIS bands (Phase 1492), as `(index, from, to, label)` with the two
    // addresses RESOLVED to the chart's one form, exactly as `event_markers`
    // resolves its single address and for the same reason.
    //
    // BOTH ENDS MUST BE THE SAME FORM. A `Category` paired with a `Date` is a
    // mismatch the validator refuses; here it simply yields no band, because half a
    // pair addresses no interval. The pair is NORMALISED, on `value_bands`'
    // argument.
    let x_bands: Vec<(usize, i64, i64, Option<&TextSource>)> = range_bands_declared
        .iter()
        .filter_map(|(i, range, label)| match range {
            ChartAnnotationRange::XRange { from, to } => {
                match (resolve_annotation_x(from), resolve_annotation_x(to)) {
                    (Some(a), Some(b)) => Some((*i, a.min(b), a.max(b), *label)),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    // §4l rule 3 on the X axis — A TEMPORAL ADDRESS ENTERS THE EXTENT, before the
    // ticks are chosen, on the same terms the row dates do. A launch marked a month
    // after the last datum is still drawn, and the axis says so; a recession band
    // whose end lies past the last datum would otherwise be silently truncated at
    // the plot's right edge, which reads as the recession ENDING there.
    //
    // A CATEGORY ADDRESS WIDENS NOTHING, and the asymmetry is §4l's rather than an
    // inconsistency: a band axis's domain IS the set of keys in the rows, so a key
    // outside it is not a wider axis but an ungrounded reference.
    //
    // This does NOT reopen §4h's no-nicing rule: the marker's day joins the data
    // whose extent the domain is, and the domain is still not snapped outward to a
    // calendar boundary.
    // Phase 3129 — and so do a handle's two ends, on whichever of the two axes it moves along.
    let reached = input.handles.iter().filter(|h| h.on_x());
    let reached = reached.flat_map(DrawnHandle::ends);
    let domain_days: Vec<i64> = if is_temporal {
        let mut d = day_values.clone();
        d.extend(event_markers.iter().map(|(at, _)| *at));
        for (_, a, b, _) in &x_bands {
            d.push(*a);
            d.push(*b);
        }
        d.extend(reached.clone().map(|at| at as i64));
        d
    } else {
        vec![]
    };
    // The x axis is CONTINUOUS (Phase 903's split) on exactly two arms: the
    // Scatter arm's numeric x and a temporal x. Everything keyed off this — tick
    // marks AT the value, vertical gridlines, marks placed by value rather than by
    // band index — follows from that one property rather than from a list of kinds.
    let is_continuous_x = is_numeric_x || is_temporal;
    let x_values: Vec<f64> = if is_temporal {
        day_values.iter().map(|&d| d as f64).collect()
    } else if matches!(kind, ChartKind::Histogram) {
        let bins = input.form.bins.iter();
        bins.map(|(lo, hi)| (lo + hi) / 2.0).collect()
    } else if is_numeric_x {
        rows.iter().map(|r| r.x_value).collect()
    } else {
        vec![]
    };
    // The chosen calendar rung, on a temporal axis only. ONE value decides both
    // the tick positions and the label format, so the two cannot disagree about
    // the axis's granularity.
    let max_ticks = TARGET_TICK_COUNT as i64 + 1;
    let in_x = |ticks: Vec<i64>| ticks.into_iter().map(|t| t as f64).collect();
    let (time_step, (x_nice_lo, x_nice_hi, x_step, x_ticks)) = if is_instant {
        let (lo, hi) = temporal::instant_domain(&domain_days);
        let step = temporal::choose_instant_step(max_ticks, lo, hi);
        let ticks = in_x(temporal::instant_ticks(step, lo, hi));
        let domain = (lo as f64, hi as f64, 1.0, ticks);
        (Some(TimeStep::Instants(step)), domain)
    } else if is_temporal {
        // The domain is EXACT (no rounding outward to a tick), so the ticks are INTERIOR.
        let (lo, hi) = temporal::domain(&domain_days);
        let step = temporal::choose_step(max_ticks, lo, hi);
        let ticks = in_x(temporal::ticks(step, lo, hi));
        let domain = (lo as f64, hi as f64, temporal::nominal_days(step), ticks);
        (Some(TimeStep::Days(step)), domain)
    } else if is_numeric_x {
        let mut held: Vec<f64> = if matches!(kind, ChartKind::Histogram) {
            let bins = input.form.bins.iter();
            bins.flat_map(|(lo, hi)| [*lo, *hi]).collect()
        } else {
            // A row with no x has no place, and widens nothing.
            x_values.iter().copied().filter(|x| !x.is_nan()).collect()
        };
        held.extend(data.reference_lines_x.iter().map(|(v, _)| *v));
        held.extend(reached);
        let lo = reference_min(&held).unwrap_or(0.0);
        let hi = reference_max(&held).unwrap_or(1.0);
        (None, nice_domain(lo, hi))
    } else {
        (None, (0.0, 1.0, 1.0, vec![]))
    };
    CategoryAxis {
        is_numeric_x,
        is_temporal,
        event_markers,
        x_bands,
        is_continuous_x,
        x_values,
        time_step,
        x_nice_lo,
        x_nice_hi,
        x_step,
        x_ticks,
    }
}

fn widest_of_with(tick_size: f64, texts: &[String]) -> f64 {
    texts
        .iter()
        .fold(0.0f64, |acc, t| acc.max(text_width(tick_size, t)))
}

/// What the frame stage hands to the stages after it.
struct Frame {
    tick_size: f64,
    line_height: f64,
    x_title: Option<TextSource>,
    y_title: Option<TextSource>,
    subtitle_band: f64,
    margin_top: f64,
    tick_text_budget: f64,
    plot_x0: f64,
    /// The right axis's title, its tick text's budget and its band's width: absent and
    /// nothing where no series is read against a right axis.
    y2_title: Option<TextSource>,
    /// Phase 3127 — what each title says after its own words: the scale, or the time zone.
    x_title_suffix: &'static str,
    y_title_suffix: &'static str,
    y2_title_suffix: &'static str,
    y2_tick_text_budget: f64,
    y2_band: f64,
    /// A pie's values, `None` for a category that has none to show, which has no share.
    pie_values: Vec<Option<f64>>,
    pie_refused: bool,
    pie_fractions: Vec<f64>,
}

impl Frame {
    /// The margin-bounded tick text (Phase 879): whatever the margin was sized for is
    /// exactly what gets drawn.
    fn tick_label_text(&self, axis: &ValueAxis, v: f64) -> String {
        truncate_to_width(self.tick_size, self.tick_text_budget, &axis.tick_text(v))
    }

    /// The same for the right axis.
    fn y2_tick_label_text(&self, right: &ValueAxis, v: f64) -> String {
        truncate_to_width(
            self.tick_size,
            self.y2_tick_text_budget,
            &right.tick_text(v),
        )
    }
}

/// Stage 4 (`frame`): the title band, the axis names, the left margin and the pie shares.
fn frame<'a>(
    input: &ChartInput<'a>,
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    x_axis: &'a CategoryAxis<'a>,
) -> Frame {
    let x_field = input.x_field;
    let titles = input.titles;
    let m = data.m;
    let is_pie = data.is_pie;
    let is_temporal = x_axis.is_temporal;
    let tick_size = TICK_FONT_SIZE;
    // ── Text-metric layout (Phase 879) ───────────────────────────────────────
    //
    // ORDER IS LOAD-BEARING. The plot rectangle used to be six consts; it is now
    // DERIVED from the text the chart prints — the widest formatted y tick
    // decides the left margin, and the category labels' tilt decides the bottom
    // one. So: the left margin, the band pitch that follows from it, the tilt,
    // and the bottom margin the tilt needs, in that order.

    let line_height = text_line_height(tick_size, TEXT_LINE_HEIGHT_FACTOR);
    let widest_of = |texts: &[String]| -> f64 { widest_of_with(tick_size, texts) };
    // ── Axis names + subtitle (Phase 878) ────────────────────────────────────
    //
    // Resolved HERE, before any margin, because both margins have to reserve a
    // line for text whose presence is decided by these three fields — the left
    // margin for the rotated y-axis title, the top margin for the subtitle. The
    // same dependency Phase 879 established when the bottom margin started
    // reserving the x-axis title's line.
    //
    // An axis title is the author's own `TextSource` when declared, else the
    // capitalised field name — which is exactly what the x axis has always
    // drawn, now stated once and applied to both axes. `None` only where there
    // is no honest fallback: an empty field name, or a y axis carrying no
    // series at all.
    let axis_title_of =
        |declared: Option<&TextSource>, fallback_field: &str| -> Option<TextSource> {
            match declared {
                Some(t) => Some(t.clone()),
                None if fallback_field.is_empty() => None,
                None => Some(TextSource::Literal(capitalise(fallback_field))),
            }
        };
    // Phase 882 wires Phase 878's date-axis rule: a SELF-EVIDENT DATE AXIS
    // SUPPRESSES ITS DEFAULT TITLE — an axis reading "Jan Feb Mar" does not need
    // the word "Month" beneath it. Two boundaries, both stated when the rule was written
    // down and both kept: it applies to the FALLBACK only (an explicit `xTitle` is
    // the author overriding the default and always draws), and it suppresses the
    // TITLE, never the axis. The declaration is what made it wirable — nothing
    // before 882 could tell a date column from a string one, which is why 878
    // recorded the rule instead of shipping it.
    let is_instant = is_temporal && matches!(titles.x_scale, Some(ChartXScale::Instant));
    let x_title = if is_temporal && titles.x_title.is_none() {
        is_instant.then(|| TextSource::Literal("UTC".to_string()))
    } else {
        axis_title_of(titles.x_title, x_field)
    };
    // The y fallback is the capitalised FIRST y-field. It is the honest answer
    // to "what is on this axis", where the retired `"Value"` literal named
    // neither the measure nor its unit — and it makes ONE rule cover both axes
    // rather than a rule for x and a constant for y. The multi-series chart is
    // the case it serves least well; there the legend already names every
    // series, and an author plotting genuinely different measures should
    // declare `yTitle`, which is precisely why the field exists. Phase 3126: the first
    // series read against that axis, by its label where it has one; and on an axis of
    // shares, which measures no series, what it does measure.
    let title_on = |secondary: bool, declared: Option<&TextSource>| {
        let first = data.plotted.iter().find(|s| s.secondary == secondary);
        axis_title_of(
            declared.or_else(|| first?.label.as_ref()),
            first.map_or("", |s| &s.field),
        )
    };
    let y_title = if data.normalized {
        axis_title_of(titles.y_title, "Share of total")
    } else {
        title_on(false, titles.y_title)
    };
    let right = v_axis.right.as_deref();
    let y2_title = right.and_then(|_| title_on(true, input.y2_title));
    // ── Top margin ──
    // A subtitle takes one line under the visible title, and EVERYTHING below
    // it in the top band moves down by exactly that line: the legend row, the
    // display-unit slot, and the plot itself (so on the Pie arm the wedge
    // centre moves too). Reserved only when a subtitle is present, so a chart
    // without one keeps the pre-878 layout byte-for-byte.
    let subtitle_band = if titles.subtitle.is_some() {
        text_line_height(SUBTITLE_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR)
    } else {
        0.0
    };
    let margin_top = r2(MARGIN_TOP + subtitle_band);
    // ── Left margin ──
    // The truncation budget is derived from the CEILING — a constant — so the
    // truncation that feeds the margin never depends on the margin it decides.
    let left_ceiling = MARGIN_LEFT_MAX_SHARE * W;
    // Phase 878 — the rotated y-axis title occupies one LINE of the left margin,
    // outboard of the tick column. Only its line height (plus the padding beside
    // it) is reserved here: the title is rotated, so its LENGTH runs vertically
    // and is bounded against the plot height further down. That is what keeps
    // this acyclic — exactly the shape Phase 879 gave the x-axis title's line in
    // the bottom margin.
    let title_band_of = |title: &Option<TextSource>| {
        if title.is_some() {
            line_height + AXIS_LABEL_PADDING
        } else {
            0.0
        }
    };
    // The width a column of tick labels takes beside its title: what each label is
    // truncated to, and the widest of them as drawn.
    let tick_column = |axis: &ValueAxis, title_band: f64| {
        let budget = (left_ceiling - TICK_LABEL_GAP - AXIS_LABEL_PADDING - title_band).max(0.0);
        let texts: Vec<String> = axis
            .ticks
            .iter()
            .map(|&t| truncate_to_width(tick_size, budget, &axis.tick_text(t)))
            .collect();
        let required = TICK_LABEL_GAP + widest_of(&texts) + AXIS_LABEL_PADDING + title_band;
        (budget, required)
    };
    let (tick_text_budget, required_left) = tick_column(v_axis, title_band_of(&y_title));
    let margin_left = r2(MARGIN_LEFT.max(left_ceiling.min(required_left)));
    let plot_x0 = margin_left;
    // ── The right axis's band (Phase 3126) ──
    // The left margin's own rule turned: the ticks clear the spine and the outer edge by
    // the same constants, the title takes one line outboard of them, and the same ceiling
    // truncates a column that would eat the plot.
    let (y2_tick_text_budget, y2_band) = right.map_or((0.0, 0.0), |right| {
        let (budget, required) = tick_column(right, title_band_of(&y2_title));
        (budget, r2(left_ceiling.min(required)))
    });
    // ── Legend placement (Phase 880; BAND overflow fallback 2026-08-18) ──────
    //
    // ONE legend with four placements, resolved HERE — AFTER the left margin,
    // whose `plot_x0` is where a band packs FROM, and before the plot's right
    // edge, because a `Right` legend's column width is an INPUT to the plot
    // rectangle and a `Bottom` legend's band is an input to the bottom margin.
    // The same acyclicity discipline the text metrics established: everything
    // the layout reads is computed before the layout that reads it. Phase 880
    // resolved this block above ALL the margins; the overflow rule moved it
    // below the LEFT one, because that is where the band's available width
    // comes from. Nothing between the two reads the legend, so the block moved
    // whole.
    //
    // The pie arm's guard + shares are resolved here for the same reason: its
    // legend labels carry them ("name (NN%)"), so they are layout input, not
    // output.
    let pie_values: Vec<Option<f64>> = if is_pie && m == 1 {
        data.shown[0].clone()
    } else {
        vec![]
    };
    let pie_total: f64 = pie_values.iter().flatten().sum();
    // The Phase-638 bounded-v1 guard, unchanged and merely lifted: exactly one
    // series, no negative value, a positive total. A refused pie draws no
    // geometry AND no legend — a legend for a picture that was refused would be
    // a claim about data the drawing declined to show.
    let below_zero = pie_values.iter().flatten().any(|&v| v < 0.0);
    let pie_refused = is_pie && (m != 1 || below_zero || pie_total <= 0.0);
    let pie_fractions: Vec<f64> = if is_pie && !pie_refused {
        let shares = pie_values.iter().map(|v| v.unwrap_or(0.0) / pie_total);
        shares.collect()
    } else {
        vec![]
    };
    Frame {
        tick_size,
        line_height,
        x_title,
        y_title,
        subtitle_band,
        margin_top,
        tick_text_budget,
        plot_x0,
        y2_title,
        x_title_suffix: if is_instant && titles.x_title.is_some() {
            " (UTC)"
        } else {
            ""
        },
        y_title_suffix: scale_words(v_axis.scale.as_ref()),
        y2_title_suffix: right.map_or("", |right| scale_words(right.scale.as_ref())),
        y2_tick_text_budget,
        y2_band,
        pie_values,
        pie_refused,
        pie_fractions,
    }
}

/// What the legend-layout stage hands to the stages after it.
struct LegendLayout {
    legend_entries: Vec<(&'static str, String)>,
    /// Each entry's swatch paint, and whether the swatch is a line.
    legend_swatches: Vec<(DrawStyle, bool)>,
    /// What each entry's label draws: `legend_texts`, or a label whose text is not known
    /// here (a bound or a translated one), as authored.
    legend_labels: Vec<TextSource>,
    /// Each entry's row and x in a band.
    band_places: Vec<(usize, f64)>,
    /// The height a `Top` band's rows past the first take.
    legend_top_rows_h: f64,
    /// The entries' packed width and the width there was, when a band overflowed.
    band_overflow: Option<(f64, f64)>,
    legend_pos: ChartLegendPosition,
    legend_texts: Vec<String>,
    legend_column_w: f64,
    legend_band_h: f64,
}

/// Stage 5 (`legendLayout`): the legend entries, the edge they occupy and the room they take.
fn legend_layout<'a>(
    input: &ChartInput<'a>,
    data: &'a SeriesData<'a>,
    frm: &Frame,
    ends_admitted: bool,
) -> LegendLayout {
    let titles = input.titles;
    let style = input.style;
    let categories = &data.categories;
    let plotted = data.plotted;
    let is_pie = data.is_pie;
    let tick_size = frm.tick_size;
    let line_height = frm.line_height;
    let plot_x0 = frm.plot_x0;
    let pie_fractions = &frm.pie_fractions;
    let widest_of = |texts: &[String]| -> f64 { widest_of_with(tick_size, texts) };
    // The legend's rows in draw order — `(colour, label)`. TWO sources, ONE
    // shape, which is what Phase 880 unified: the cartesian arms legend their
    // SERIES and only when there is more than one (with a single series the
    // title already names it — the pre-880 rule, preserved exactly), while the
    // pie arm legends its CATEGORIES, which is why a single-series pie legends
    // and a single-series bar does not. Before this phase these were two
    // separate emitters with two separate constant sets, and only one of them
    // could have honoured a position.
    //
    // A pie's MISSING category has no entry: `0%` would be the zero it is not. A WITHHELD
    // one's swatch is its placeholder, since a pie has no zero line to stand one on.
    type Swatch = (DrawStyle, bool);
    let entries: Vec<((&'static str, String), Swatch)> = if is_pie {
        let shares = pie_fractions.iter().enumerate();
        shares
            .filter_map(|(i, f)| {
                let (colour, name) = (colour_for(i), categories[i]);
                if input.form.withheld_at(i) {
                    let pie = &plotted[0];
                    let id = [pie.field.as_str(), name];
                    let tip = [pie.words.as_str(), name, WITHHELD_WORD];
                    let paint = marked(&id, &tip, None, withheld_style(1.0));
                    return Some((
                        (colour, format!("{name} ({WITHHELD_WORD})")),
                        (paint, false),
                    ));
                }
                frm.pie_values[i]?;
                // Routed through the canonical formatter (Phase 876) — one
                // rounding + rendering rule for every number this module prints.
                // A share is a whole percent, so the shipped `NN%` shape is
                // unchanged.
                let pct = format_value(None, 1.0, false, 1.0, f * 100.0);
                Some((
                    (colour, format!("{name} ({pct}%)")),
                    (style_fill(colour), false),
                ))
            })
            .collect()
    } else if plotted.len() > 1 || plotted.iter().any(|s| !s.qualifier.is_empty()) {
        // Phase 3126 — a series is legended when there is another beside it, or when its
        // name must say a role or an axis. Where the chart draws more than one kind of mark,
        // or a role a line shows by its stroke, a line's swatch is a line.
        let lines_told = plotted
            .iter()
            .any(|s| s.kind != plotted[0].kind || s.role != ChartSeriesRole::Actual);
        plotted
            .iter()
            .enumerate()
            .map(|(j, s)| {
                let colour = colour_for(j);
                let swatch = if lines_told && s.kind == ChartSeriesKind::Line {
                    (s.line_style(colour), true)
                } else {
                    (s.fill_style(colour), false)
                };
                ((colour, s.words.clone()), swatch)
            })
            .collect()
    } else {
        vec![]
    };
    let (legend_entries, legend_swatches): (Vec<(&'static str, String)>, Vec<Swatch>) =
        entries.into_iter().unzip();
    // The placement the author ASKED FOR: their explicit `ChartSpec` value where
    // there is one, else the host style's default. With no entries at all the
    // answer is `None` whatever either of them said — so an explicit position on
    // a single-series chart still draws nothing and, more to the point, reserves
    // no space.
    let requested_pos = if legend_entries.is_empty() {
        ChartLegendPosition::None
    } else {
        titles
            .legend_position
            .filter(|at| ends_admitted || *at != ChartLegendPosition::EndsWithSeries)
            .unwrap_or(style.legend_position)
    };
    // A BAND entry's PITCH: the swatch's label offset, the label's own natural width, and
    // the gap before the next entry.
    let band_entry_width =
        |t: &str| LEGEND_LABEL_OFFSET_X + text_width(tick_size, t) + LEGEND_ENTRY_GAP;
    // The width a BAND has to pack into: from the plot's left edge, where the
    // band starts, to the plot's right edge — which on a band arm is the canvas
    // less the right margin, since a band reserves no column and
    // `legend_column_w` is 0 there by construction. So the term is not circular,
    // and it is the PLOT's width rather than canvas-minus-declared-margins: the
    // band packs from `plot_x0`, the AUTOSIZED left margin, not from
    // `MARGIN_LEFT`.
    let band_available_w = W - MARGIN_RIGHT.max(frm.y2_band) - plot_x0;
    let qualifier_of = |j: usize| if is_pie { "" } else { &plotted[j].qualifier };
    // A name cut to `budget`. Phase 3126 — it is the NAME that is cut: what follows it says
    // which axis or role the colour stands for, and nothing else in the legend does.
    let bounded_name = |budget: f64, j: usize, t: &str| -> String {
        let qualifier = qualifier_of(j);
        if qualifier.is_empty() || text_width(tick_size, t) <= budget {
            return truncate_to_width(tick_size, budget, t);
        }
        let name = t.strip_suffix(qualifier).unwrap_or(t);
        let name_budget = (budget - text_width(tick_size, qualifier)).max(0.0);
        truncate_to_width(tick_size, name_budget, name) + qualifier
    };
    // **The BAND overflow rule (operator decision, 2026-08-18).** An explicit
    // `Top` or `Bottom` legend whose entries do not pack into one band row FALLS
    // BACK TO THE RIGHT-HAND COLUMN. A band's width is the SUM of its entries,
    // so it runs off the canvas once the names are long enough or numerous
    // enough — and truncating any one name cannot fix a sum, which is why Phase
    // 879's per-entry natural pitch and Phase 880's repositioning both left it
    // standing.
    //
    // The column never loses information, never grows the band unboundedly, and
    // reuses layout that already shipped. Two alternatives were considered and
    // DECLINED: a second row grows the reserved band and moves the plot
    // rectangle with the entry COUNT (chrome sliding under a data refresh); a
    // refusal loses the legend entirely, when the author's intent — a visible
    // legend — is honourable at another edge. So `Top`/`Bottom` mean "band if it
    // fits, column if it cannot"; the wire is unchanged.
    //
    // The comparison INCLUDES the last entry's trailing `LEGEND_ENTRY_GAP`,
    // exactly as the emitter computes it — that gap is the clearance to the
    // right margin. Strict `>`, so an exact fit stays a band. And the fallback
    // is UNIFORM: the whole legend moves, never a split across two edges.
    //
    // Phase 3126 — a legend whose names say a role or an axis wraps before it falls back:
    // such names are long, and the column they would need takes the room a right axis has
    // already taken from the plot. The entries fill each row in turn, up to
    // `LEGEND_BAND_MAX_ROWS`; a name longer than a row is cut to it.
    let wraps = (0..legend_entries.len()).any(|j| !qualifier_of(j).is_empty());
    let band_names: Vec<String> = legend_entries
        .iter()
        .enumerate()
        .map(|(j, (_, t))| {
            if wraps {
                bounded_name(band_available_w - LEGEND_LABEL_OFFSET_X, j, t)
            } else {
                t.clone()
            }
        })
        .collect();
    let (mut band_row, mut band_x) = (0usize, 0.0f64);
    let mut band_places: Vec<(usize, f64)> = Vec::with_capacity(band_names.len());
    for t in &band_names {
        let entry_w = band_entry_width(t);
        if wraps && band_x > 0.0 && band_x + entry_w > band_available_w {
            (band_row, band_x) = (band_row + 1, 0.0);
        }
        band_places.push((band_row, plot_x0 + band_x));
        band_x += entry_w;
    }
    let band_overflow = (matches!(
        requested_pos,
        ChartLegendPosition::Top | ChartLegendPosition::Bottom
    ) && !(wraps && band_row < LEGEND_BAND_MAX_ROWS))
        .then(|| {
            legend_entries
                .iter()
                .fold(0.0f64, |acc, (_, t)| acc + band_entry_width(t))
        })
        .filter(|packed| *packed > band_available_w)
        .map(|packed| (packed, band_available_w));
    // The placement actually used.
    let legend_pos = if band_overflow.is_some() {
        ChartLegendPosition::Right
    } else {
        requested_pos
    };
    // COLUMN arms: the widest label decides the column, bounded by
    // `LEGEND_COLUMN_MAX_SHARE` of the canvas and truncated beyond it — the
    // margin autosizes' posture, adopted for the same reason. A name with no
    // bound is a data problem the layout should report by truncating, not absorb
    // by shrinking the picture.
    let legend_name_budget =
        (LEGEND_COLUMN_MAX_SHARE * W - LEGEND_LABEL_OFFSET_X - LEGEND_COLUMN_GAP).max(0.0);
    let legend_texts: Vec<String> = match legend_pos {
        ChartLegendPosition::Right | ChartLegendPosition::EndsWithSeries => legend_entries
            .iter()
            .enumerate()
            .map(|(j, (_, t))| bounded_name(legend_name_budget, j, t))
            .collect(),
        // A BAND arm packs at NATURAL width and never truncates: its overflow is in the
        // SUM, not in one name, so truncating would cost information without fixing
        // anything — a band that cannot pack falls back to the column above.
        _ => band_names,
    };
    // The height of a band's rows past the first.
    let band_rows_h = LEGEND_ROW_PITCH_Y * band_row as f64;
    let legend_column_w = match legend_pos {
        ChartLegendPosition::Right => {
            r2(LEGEND_COLUMN_GAP + LEGEND_LABEL_OFFSET_X + widest_of(&legend_texts))
        }
        ChartLegendPosition::EndsWithSeries => r2(LEGEND_COLUMN_GAP + widest_of(&legend_texts)),
        _ => 0.0,
    };
    // The `Bottom` band's height — one line plus its padding, reserved BELOW
    // everything the bottom margin's autosize already accounts for (the x-axis
    // title's line included), so the two computations never contend for the same
    // pixels. The exact mirror of `subtitle_band` at the top: one term that
    // shifts the whole band, present only when the arm is.
    let legend_band_h = match legend_pos {
        ChartLegendPosition::Bottom => r2(line_height + AXIS_LABEL_PADDING + band_rows_h),
        _ => 0.0,
    };
    let legend_labels = legend_texts
        .iter()
        .enumerate()
        .map(|(j, text)| match plotted.get(j).map(|s| &s.label) {
            Some(Some(label))
                if !is_pie
                    && qualifier_of(j).is_empty()
                    && !matches!(label, TextSource::Literal(_)) =>
            {
                label.clone()
            }
            _ => TextSource::Literal(text.clone()),
        })
        .collect();
    LegendLayout {
        legend_entries,
        legend_swatches,
        legend_labels,
        band_places,
        legend_top_rows_h: match legend_pos {
            ChartLegendPosition::Top => band_rows_h,
            _ => 0.0,
        },
        band_overflow,
        legend_pos,
        legend_texts,
        legend_column_w,
        legend_band_h,
    }
}

fn centre_x_with(plot_x0: f64, band_w: f64, i: usize) -> f64 {
    r2(plot_x0 + band_w * (i as f64 + 0.5))
}

// The `i`th BAND BOUNDARY — `n` bands have `n+1` of them, boundary `0` on the
// y-axis spine and boundary `n` on the plot's right edge. Phase 903's category
// tick marks land here, where a label lands at `centre_x`.
fn boundary_x_with(plot_x0: f64, band_w: f64, i: usize) -> f64 {
    r2(plot_x0 + band_w * i as f64)
}

/// What the plot-area stage hands to the stages after it.
struct PlotArea {
    plot_x1: f64,
    plot_w: f64,
    /// Where a continuous x axis starts and how far it runs: over the plot, less where the names
    /// at the ends of the lines stand between it and a right axis (Phase 3127), and half a bar's
    /// slot at each end where bars stand on dates (Phase 3130).
    scale_x0: f64,
    scale_w: f64,
    band_w: f64,
    tilt_degrees: f64,
    x_labels_authored: Vec<String>,
    x_label_texts: Vec<String>,
    /// The days under a clock-ticked axis's times, each with where it stands.
    x_days: Vec<(f64, String)>,
    plot_y0: f64,
    plot_y1: f64,
    plot_h: f64,
}

impl PlotArea {
    /// Where a continuous axis puts an x, before rounding: a bar derives its slot from this and
    /// rounds once.
    fn x_raw(&self, x_axis: &CategoryAxis<'_>, v: f64) -> f64 {
        x_scale_raw_with(self.scale_x0, self.scale_w, x_axis, v)
    }

    /// A value's height on the axis it is read against.
    fn y_on(&self, axis: &ValueAxis, v: f64) -> f64 {
        let place = |v: f64| place_on(axis.scale.as_ref(), v);
        let (lo, hi) = (place(axis.nice_lo), place(axis.nice_hi));
        r2(self.plot_y1 - (place(v) - lo) / (hi - lo) * self.plot_h)
    }

    /// What a mark of the axis stands on: zero, or the plot's lower edge where the axis does
    /// not reach it (Phase 3127).
    fn baseline_on(&self, axis: &ValueAxis) -> f64 {
        let logarithm = matches!(axis.scale, Some(ChartYScale::Log10));
        if axis.nice_lo <= 0.0 && axis.nice_hi >= 0.0 && !logarithm {
            self.y_on(axis, 0.0)
        } else {
            r2(self.plot_y1)
        }
    }
}

/// Ticks' words along an axis of time that runs across: every tick that can carry its own and
/// stand clear of the next, by the smallest stride that lets them, and an empty text for one
/// left out. Under an axis ticked by the clock a second row names the day where it changes,
/// kept inside the canvas and clear of the next name too (Phase 3127).
fn spaced_ticks(
    step: TimeStep,
    ticks: &[f64],
    tick_size: f64,
    place: impl Fn(f64) -> f64,
) -> (Vec<String>, Vec<(f64, String)>) {
    let clock = match step {
        TimeStep::Instants(InstantStep::Clock(ms)) => Some(ms),
        _ => None,
    };
    let text_at = |at: f64| match clock {
        Some(ms) => temporal::time_text(ms, at as i64),
        None => x_tick_text_with(Some(step), 1.0, at),
    };
    let day_place = |text: &str, at: f64| {
        let half = text_width(tick_size, text) / 2.0;
        r2((W - half).min(half.max(place(at))))
    };
    let apart = |row: &[(f64, String)]| {
        row.windows(2).all(|pair| {
            let widths: f64 = pair.iter().map(|(_, t)| text_width(tick_size, t)).sum();
            widths / 2.0 + AXIS_LABEL_PADDING <= pair[1].0 - pair[0].0
        })
    };
    let mut stride = 1;
    loop {
        let labelled = || ticks.iter().copied().step_by(stride);
        let texts: Vec<(f64, String)> = labelled().map(|at| (place(at), text_at(at))).collect();
        let mut days: Vec<(f64, String)> = Vec::new();
        for at in labelled().filter(|_| clock.is_some()) {
            let day = temporal::day_text(at as i64);
            if days.last().is_none_or(|(_, before)| *before != day) {
                days.push((day_place(&day, at), day));
            }
        }
        if stride >= ticks.len() || (apart(&texts) && apart(&days)) {
            let text = |(k, &at): (usize, &f64)| {
                if k % stride == 0 {
                    text_at(at)
                } else {
                    String::new()
                }
            };
            return (ticks.iter().enumerate().map(text).collect(), days);
        }
        stride += 1;
    }
}

/// Stage 6 (`plotArea`): the plot rectangle, the band pitch and the category labels' tilt and
/// budget.
fn plot_area<'a>(
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    x_axis: &'a CategoryAxis<'a>,
    frm: &Frame,
    legend_box: &LegendLayout,
) -> PlotArea {
    let categories = &data.categories;
    let n = data.n;
    let is_temporal = x_axis.is_temporal;
    let time_step = x_axis.time_step;
    let x_nice_lo = x_axis.x_nice_lo;
    let x_nice_hi = x_axis.x_nice_hi;
    let x_step = x_axis.x_step;
    let x_ticks = &x_axis.x_ticks;
    let tick_size = frm.tick_size;
    let line_height = frm.line_height;
    let margin_top = frm.margin_top;
    let plot_x0 = frm.plot_x0;
    let legend_column_w = legend_box.legend_column_w;
    let legend_band_h = legend_box.legend_band_h;
    let x_tick_text = |v: f64| -> String { x_tick_text_with(time_step, x_step, v) };
    let widest_of = |texts: &[String]| -> f64 { widest_of_with(tick_size, texts) };
    // Phase 880 — a `Right` legend takes its column off the PLOT, not off the
    // right margin: the margin stays the clearance between the legend's widest
    // label and the canvas edge, exactly as it was the clearance to the plot
    // before. Every other placement leaves `legend_column_w = 0`, so the pre-880
    // rectangle is recovered term-for-term.
    //
    // Phase 3126 — a right axis's band sits between the plot and that column, or, with
    // no column, takes the place of the margin it is wider than.
    let ends = legend_box.legend_pos == ChartLegendPosition::EndsWithSeries;
    let plot_x1 = match legend_box.legend_pos {
        ChartLegendPosition::EndsWithSeries if v_axis.right.is_none() => {
            W - MARGIN_RIGHT - legend_column_w
        }
        ChartLegendPosition::Right => W - MARGIN_RIGHT - frm.y2_band - legend_column_w,
        _ => W - MARGIN_RIGHT.max(frm.y2_band),
    };
    let plot_w = plot_x1 - plot_x0;
    let marks_w = if ends && v_axis.right.is_some() {
        plot_w - legend_column_w - AXIS_LABEL_PADDING
    } else {
        plot_w
    };
    let band_w = if n > 0 { marks_w / n as f64 } else { marks_w };
    // Phase 3130 (D95) — a bar on a time axis stands over its date, so the axis's first and
    // last dates stand half a slot in from the plot's ends, as the first and last categories
    // of a band axis do, and never more than a quarter of the way.
    let bars = data.plotted.iter().any(|s| s.kind == ChartSeriesKind::Bar);
    let inset = if is_temporal && bars && n > 0 {
        marks_w * (0.5 / n as f64).min(0.25)
    } else {
        0.0
    };
    let (scale_x0, scale_w) = (plot_x0 + inset, marks_w - 2.0 * inset);
    // ── The x-axis-label ANGLE LADDER (Phase 903, correcting Phase 879) ──
    // The BAND arms label categories; Pie has no x axis at all and Scatter labels
    // numeric x ticks (short by construction, left horizontal). Both of those must
    // contribute NO drop, or their bottom margin — and with it the pie's centre —
    // would move for a decision they never take.
    let draws_category_labels = !x_axis.is_numeric_x && !is_temporal && !data.is_pie;
    // A rotated label's footprint ALONG the axis is `w·cos θ + h·sin θ`. At 0°
    // that is the bare width (`cos 0 = 1`, `sin 0 = 0`, both exact on every
    // IEEE-754 host, so the flat rung needs no special case); at 90° the width
    // term vanishes, so the vertical rung takes one line height per label at any
    // count — which is why it is terminal.
    let along_axis_footprint = |deg: f64, w: f64| -> f64 {
        w * deg.to_radians().cos() + line_height * deg.to_radians().sin()
    };
    // Phase 882 — a TEMPORAL axis labels its TICKS, and the ladder applies to
    // them: same three rungs, same footprint formula, measured against the TICK
    // PITCH instead of the band pitch. A date label is not short by construction
    // the way a numeric tick is (`15 Jan 26` against `150`), so leaving it
    // always-flat would recreate exactly the overlap the ladder exists to resolve
    // — and reusing the ladder rather than adding a second rule is what keeps one
    // angle policy for the whole x axis.
    let temporal_tick_texts: Vec<String> = if is_temporal {
        x_ticks.iter().map(|&t| x_tick_text(t)).collect()
    } else {
        vec![]
    };
    // Whether the x axis draws labels the ladder governs at all — the band arms'
    // categories or a temporal axis's ticks. Scatter and Pie: no.
    let draws_x_axis_labels = draws_category_labels || is_temporal;
    // The pitch the ladder measures a label against: a band's width, or — on a
    // temporal axis — the SMALLEST pixel gap between consecutive ticks, since
    // calendar gaps are not uniform (28 to 31 days a month) and the tightest pair
    // is the one that has to fit. Computable here because it needs `plot_w` only,
    // which the left margin has already fixed: the acyclicity Phase 879
    // established survives intact, with nothing reading the bottom margin the
    // ladder is about to decide.
    let x_label_pitch = if is_temporal {
        let span = x_nice_hi - x_nice_lo;
        if x_ticks.len() < 2 {
            plot_w
        } else {
            let min_gap = x_ticks
                .windows(2)
                .fold(span, |acc, pair| acc.min(pair[1] - pair[0]));
            scale_w * min_gap / span
        }
    } else {
        band_w
    };
    // The labels the ladder decides on, AS AUTHORED (see below).
    let clock = match time_step {
        Some(step @ TimeStep::Instants(InstantStep::Clock(_))) => {
            let place = |at: f64| x_scale_raw_with(scale_x0, scale_w, x_axis, at);
            Some(spaced_ticks(step, x_ticks, tick_size, place))
        }
        _ => None,
    };
    let on_the_clock = clock.is_some();
    let (x_times, x_days) = clock.unwrap_or_default();
    let x_labels_as_authored: Vec<String> = if on_the_clock {
        x_times
    } else if is_temporal {
        temporal_tick_texts
    } else {
        categories.iter().map(|c| (*c).to_string()).collect()
    };
    // THREE RUNGS, ONE PREDICATE, applied to the WIDEST label and therefore
    // UNIFORMLY to the axis: flat while every label fits its band, 30° when it
    // does not, vertical when 30° no longer packs either. Deciding on the widest
    // label rather than per-label is what keeps an axis from mixing angles.
    //
    // Decided on the labels AS AUTHORED (`x_labels_as_authored`, not the truncated
    // `x_label_texts`): the truncation budget below is a function of the angle, so
    // reading truncated text here would be circular as well as wrong.
    let widest_x_label = widest_of(&x_labels_as_authored);
    let packs_at =
        |deg: f64| -> bool { along_axis_footprint(deg, widest_x_label) <= x_label_pitch };
    let tilt_degrees =
        if !draws_x_axis_labels || n == 0 || LABEL_TILT_DEGREES <= 0.0 || on_the_clock {
            // A zero angle is FLAT-ALWAYS, not "the ladder with a flat rung": a host
            // that zeroed it named the one rotation the ladder may use, so escalating
            // past it to vertical would override an explicit choice with a computed
            // one.
            0.0
        } else if packs_at(0.0) {
            0.0
        } else if packs_at(LABEL_TILT_DEGREES) {
            LABEL_TILT_DEGREES
        } else {
            VERTICAL_TILT_DEGREES
        };
    // ── Bottom margin ──
    // Below the plot, top to bottom: the label offset, the tilted label's drop
    // (`w·sin θ`), the padding, the x-axis title's own LINE (its offset measures
    // to its BASELINE, so the glyphs above it need reserving separately), and
    // that offset. Same ceiling-then-truncate posture as the left margin.
    let sin_tilt = tilt_degrees.to_radians().sin();
    let bottom_ceiling = MARGIN_BOTTOM_MAX_SHARE * H;
    let drop_ceiling = (bottom_ceiling
        - CATEGORY_LABEL_OFFSET_Y
        - AXIS_LABEL_PADDING
        - line_height
        - AXIS_TITLE_BOTTOM_OFFSET)
        .max(0.0);
    let category_text_budget = if sin_tilt > 0.0 {
        drop_ceiling / sin_tilt
    } else {
        f64::INFINITY
    };
    // The x labels as DRAWN — the ladder's own labels, bounded by the drop
    // ceiling. Empty on the arms that draw none, so their bottom margin is unmoved
    // (Scatter's short numeric ticks are emitted separately, flat).
    let x_label_texts: Vec<String> = if draws_x_axis_labels {
        x_labels_as_authored
            .iter()
            .map(|c| truncate_to_width(tick_size, category_text_budget, c))
            .collect()
    } else {
        vec![]
    };
    let required_bottom = CATEGORY_LABEL_OFFSET_Y
        + sin_tilt * widest_of(&x_label_texts)
        + if on_the_clock { line_height } else { 0.0 }
        + AXIS_LABEL_PADDING
        + line_height
        + AXIS_TITLE_BOTTOM_OFFSET;
    // Phase 880 — the `Bottom` legend's band is ADDED to the autosized margin
    // rather than competing inside its ceiling: the ceiling exists to stop LABELS
    // eating the plot, and the legend is not a label. So the picture shrinks by
    // the band, and the tilt escalation still sees the budget it had.
    let margin_bottom = r2(legend_band_h + MARGIN_BOTTOM.max(bottom_ceiling.min(required_bottom)));
    let plot_y0 = r2(margin_top + legend_box.legend_top_rows_h);
    let plot_y1 = H - margin_bottom;
    let plot_h = plot_y1 - plot_y0;
    PlotArea {
        plot_x1,
        plot_w,
        scale_x0,
        scale_w,
        band_w,
        tilt_degrees,
        x_labels_authored: x_labels_as_authored,
        x_label_texts,
        x_days,
        plot_y0,
        plot_y1,
        plot_h,
    }
}

// The x-scale before rounding. Split out by Phase 882 so the bar arms can
// derive an UNROUNDED slot origin from it: rounding a centre and then
// subtracting half a width would round twice, and the band arms' goldens pin
// the single-rounding form.
fn x_scale_raw_with(scale_x0: f64, scale_w: f64, x_axis: &CategoryAxis<'_>, v: f64) -> f64 {
    let (lo, hi) = (x_axis.x_nice_lo, x_axis.x_nice_hi);
    scale_x0 + (v - lo) / (hi - lo) * scale_w
}

/// What the axis-chrome stage hands to the annotation stage.
struct AxisChrome<'a> {
    range_band_rects: Vec<RangeBandRect<'a>>,
}

/// Stage 7 (`axisChrome`): range bands, gridlines, the zero line, the axes, ticks, tick labels and
/// axis names.
#[allow(clippy::too_many_arguments)]
fn axis_chrome<'a>(
    input: &ChartInput<'a>,
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    x_axis: &'a CategoryAxis<'a>,
    frm: &Frame,
    legend_box: &LegendLayout,
    plot: &PlotArea,
    shapes: &mut Vec<Shape>,
) -> AxisChrome<'a> {
    let titles = input.titles;
    let n = data.n;
    let value_bands = &data.value_bands;
    let nice_lo = v_axis.nice_lo;
    let nice_hi = v_axis.nice_hi;
    let ticks = &v_axis.ticks;
    let y_display_unit = &v_axis.y_display_unit;
    let right = v_axis.right.as_deref();
    let right_ticks = right
        .iter()
        .flat_map(|&axis| axis.ticks.iter().map(move |&t| (axis, t)));
    let is_temporal = x_axis.is_temporal;
    let x_bands = &x_axis.x_bands;
    let is_continuous_x = x_axis.is_continuous_x;
    let time_step = x_axis.time_step;
    let x_step = x_axis.x_step;
    let x_ticks = &x_axis.x_ticks;
    let tick_size = frm.tick_size;
    let x_title = &frm.x_title;
    let y_title = &frm.y_title;
    let plot_x0 = frm.plot_x0;
    let legend_band_h = legend_box.legend_band_h;
    let plot_x1 = plot.plot_x1;
    let plot_w = plot.plot_w;
    let band_w = plot.band_w;
    let tilt_degrees = plot.tilt_degrees;
    let x_label_texts = &plot.x_label_texts;
    let plot_y0 = plot.plot_y0;
    let plot_y1 = plot.plot_y1;
    let plot_h = plot.plot_h;
    let x_tick_text = |v: f64| -> String { x_tick_text_with(time_step, x_step, v) };
    let centre_x = |i: usize| -> f64 { centre_x_with(plot_x0, band_w, i) };
    let boundary_x = |i: usize| -> f64 { boundary_x_with(plot_x0, band_w, i) };
    let y_scale = |v: f64| -> f64 { plot.y_on(v_axis, v) };
    let x_scale = |v: f64| -> f64 { r2(plot.x_raw(x_axis, v)) };
    // ── Range bands (Phase 1492 — §4l rung 1) ────────────────────────────────
    //
    // FIRST OF EVERYTHING: behind the series, and behind the grid and axes with
    // it. In inline SVG z-order IS emission order, so a host that emitted a band
    // after its series would draw a tinted rectangle OVER the data: a valid
    // document, a different picture, and nothing in a schema or a validator could
    // see it. Before the GRID too, not merely before the series — a gridline is
    // chrome for reading positions off the plot, and chrome a band covered would go
    // missing exactly where the band drew attention.
    //
    // The rectangles are ordered by the per-case index both arms were numbered
    // with, so the paint order and the `annotation|band|<n>` ids agree by
    // construction rather than by the arms happening to be appended the right way
    // round.
    //
    // EACH BAND SPANS THE OTHER AXIS IN FULL, because the band's claim is about ONE
    // axis: a tolerance band that stopped short of the plot's edge would be
    // asserting something about x it was never given.
    //
    // THE X ARM TAKES PHASE 903'S BOUNDARIES, not its centres — which is where the
    // band differs from the event marker drawn from the same address. A marker is a
    // POSITION and a band is an EXTENT, so "Q2 to Q3" runs from Q2's band START to
    // Q3's band END. On a continuous temporal axis a date IS a position, so the
    // band runs between the two mapped days and there are no boundaries to take.
    let mut range_band_rects: Vec<RangeBandRect<'_>> = value_bands
        .iter()
        .map(|(i, lo, hi, label)| {
            (
                *i,
                r2(plot_x0),
                y_scale(*hi),
                r2(plot_x1),
                y_scale(*lo),
                *label,
            )
        })
        .collect();
    range_band_rects.extend(x_bands.iter().map(|(i, a, b, label)| {
        let (x0, x1) = if is_temporal {
            (x_scale(*a as f64), x_scale(*b as f64))
        } else {
            (boundary_x(*a as usize), boundary_x(*b as usize + 1))
        };
        (*i, x0, r2(plot_y0), x1, r2(plot_y1), *label)
    }));
    range_band_rects.sort_by_key(|(i, ..)| *i);
    for (i, x0, y0, x1, y1, _) in &range_band_rects {
        // The band's ink: `currentColor` as a FILL at `BAND_OPACITY`, with no
        // stroke. §4l's prohibition is what makes this one line: the wire carries
        // no colour, no opacity and no edge, so there is nothing here to read off
        // the annotation.
        let mut style = style_fill_opacity(INK, BAND_OPACITY);
        style.mark_id = Some(format!("annotation|band|{i}"));
        shapes.push(Shape::Rectangle {
            x: *x0,
            y: *y0,
            width: r2(x1 - x0),
            height: r2(y1 - y0),
            // No corner radius. A band is a region of the SPACE, and a rounded
            // region would read as an object drawn on the chart rather than as part
            // of its ground.
            corner_radius: None,
            style,
        });
    }
    // ── Gridlines (painter's order: first) ──
    for &t in ticks {
        let y = y_scale(t);
        shapes.push(Shape::Line {
            x1: r2(plot_x0),
            y1: y,
            x2: r2(plot_x1),
            y2: y,
            style: style_stroke_ink(GRID_OPACITY, 1.0),
        });
    }
    // Vertical gridlines — wherever the x axis is CONTINUOUS (Phase 875 for
    // Scatter, extended to the temporal axis by Phase 882). A continuous scale has
    // readable x positions to trace back to; a BAND x-axis has none (a category is
    // a label, not a magnitude), so a vertical rule there would be decoration.
    // Stating it as "continuous" rather than "Scatter" is what let the temporal
    // axis inherit the behaviour instead of re-deciding it — including on a
    // temporal BAR chart, where the rules read as date guides through the bars
    // rather than as chrome.
    if is_continuous_x {
        for &t in x_ticks {
            let x = x_scale(t);
            shapes.push(Shape::Line {
                x1: x,
                y1: r2(plot_y0),
                x2: x,
                y2: r2(plot_y1),
                style: style_stroke_ink(GRID_OPACITY, 1.0),
            });
        }
    }
    // Zero baseline (Phase 875) — only when the domain CROSSES zero, drawn at
    // axis strength over the ordinary gridline it shares a y with. When the
    // domain does not cross zero the axis spine already IS the baseline.
    if nice_lo < 0.0 && nice_hi > 0.0 && v_axis.shared_zero {
        let y = y_scale(0.0);
        shapes.push(Shape::Line {
            x1: r2(plot_x0),
            y1: y,
            x2: r2(plot_x1),
            y2: y,
            style: style_stroke_ink(AXIS_OPACITY, 1.0),
        });
    }
    // ── Axes ──
    shapes.push(Shape::Line {
        x1: r2(plot_x0),
        y1: r2(plot_y0),
        x2: r2(plot_x0),
        y2: r2(plot_y1),
        style: style_stroke_ink(AXIS_OPACITY, 1.0),
    });
    shapes.push(Shape::Line {
        x1: r2(plot_x0),
        y1: r2(plot_y1),
        x2: r2(plot_x1),
        y2: r2(plot_y1),
        style: style_stroke_ink(AXIS_OPACITY, 1.0),
    });
    // Phase 3126 — the right axis has a spine, ticks, labels and a title of its own, and no
    // gridline: a reader traces every mark on the left axis's, and the two sets of ticks
    // are level (`levelled_domains`).
    if right.is_some() {
        shapes.push(Shape::Line {
            x1: r2(plot_x1),
            y1: r2(plot_y0),
            x2: r2(plot_x1),
            y2: r2(plot_y1),
            style: style_stroke_ink(AXIS_OPACITY, 1.0),
        });
    }
    // Outside tick marks (Phase 875) — outside the plot on both axes, so the
    // plot area stays ink-free and the marks tie each label to its position.
    // y marks first, then x marks; suppressed entirely when the length is
    // non-positive (it never is for the shipped default, but the port keeps
    // the guard for parity with the reference's style-driven suppression).
    if TICK_MARK_LENGTH > 0.0 {
        for &t in ticks {
            let y = y_scale(t);
            shapes.push(Shape::Line {
                x1: r2(plot_x0 - TICK_MARK_LENGTH),
                y1: y,
                x2: r2(plot_x0),
                y2: y,
                style: style_stroke_ink(AXIS_OPACITY, 1.0),
            });
        }
        let x_mark = |x: f64| -> Shape {
            Shape::Line {
                x1: x,
                y1: r2(plot_y1),
                x2: x,
                y2: r2(plot_y1 + TICK_MARK_LENGTH),
                style: style_stroke_ink(AXIS_OPACITY, 1.0),
            }
        };
        // BAND vs CONTINUOUS (Phase 903). Where the axis is CONTINUOUS a tick
        // marks a VALUE and sits at it: the y axis above, and Scatter's numeric
        // x. Where it is a BAND axis a tick DELIMITS a group, so the `n+1` marks
        // land on the band BOUNDARIES and the label stays centred between two of
        // them — the category-axis convention, and the honest one: a category has
        // an extent, not a position, so a mark under its centre claims a
        // coordinate the axis does not have. Phase 882's temporal axis TAKES the
        // continuous side of this split: a date IS a position, so its marks sit at
        // their dates and its labels are centred ON them — there are no boundaries
        // to delimit, because there are no bands.
        if is_continuous_x {
            for &t in x_ticks {
                shapes.push(x_mark(x_scale(t)));
            }
        } else if n > 0 {
            for i in 0..=n {
                shapes.push(x_mark(boundary_x(i)));
            }
        }
        for (axis, t) in right_ticks.clone() {
            let y = plot.y_on(axis, t);
            shapes.push(Shape::Line {
                x1: r2(plot_x1),
                y1: y,
                x2: r2(plot_x1 + TICK_MARK_LENGTH),
                y2: y,
                style: style_stroke_ink(AXIS_OPACITY, 1.0),
            });
        }
    }
    // ── y-axis tick labels — right-anchored (End) ──
    for &t in ticks {
        shapes.push(Shape::Label {
            x: r2(plot_x0 - TICK_LABEL_GAP),
            y: r2(y_scale(t) + TICK_LABEL_BASELINE_DY),
            text: TextSource::Literal(frm.tick_label_text(v_axis, t)),
            style: text_style(
                Some(LABEL_OPACITY),
                TextAnchor::End,
                tick_size,
                Emphasis::Normal,
            ),
        });
    }
    for (axis, t) in right_ticks {
        shapes.push(Shape::Label {
            x: r2(plot_x1 + TICK_LABEL_GAP),
            y: r2(plot.y_on(axis, t) + TICK_LABEL_BASELINE_DY),
            text: TextSource::Literal(frm.y2_tick_label_text(axis, t)),
            style: text_style(
                Some(LABEL_OPACITY),
                TextAnchor::Start,
                tick_size,
                Emphasis::Normal,
            ),
        });
    }
    // ── x-axis labels — band arms label each category under its band centre;
    // Scatter labels its numeric x-ticks along the linear axis (Phase 636) ──
    if x_axis.is_numeric_x && plot.x_days.is_empty() {
        for &t in x_ticks {
            shapes.push(Shape::Label {
                x: x_scale(t),
                y: r2(plot_y1 + CATEGORY_LABEL_OFFSET_Y),
                text: TextSource::Literal(x_tick_text(t)),
                style: text_style(
                    Some(LABEL_OPACITY),
                    TextAnchor::Middle,
                    tick_size,
                    Emphasis::Normal,
                ),
            });
        }
    } else {
        // Every category label sits at its band CENTRE — including since Phase
        // 903, when the tick marks moved to the boundaries: the label names the
        // band, the marks delimit it.
        //
        // The ANCHOR follows the ladder's rung. At the FLAT rung a label is
        // `Middle`-anchored on the band centre (the pre-879 convention,
        // restored). At either ROTATED rung it is `End`-anchored at the same
        // point and rotated NEGATIVELY (counter-clockwise, against `rotation`'s
        // clockwise convention): the anchor is the pivot, so the text ENDS under
        // the band centre and runs back down-and-left, reading up-to-the-right
        // into it. The opposite sign would swing the same text up into the plot
        // area. At 90° this degenerates to reading bottom-up.
        //
        // Phase 882 — a TEMPORAL axis's labels sit at their TICKS (not at a band
        // centre, because there are no bands) and take the ladder's rung and
        // anchor exactly as the band arms do. So one style expression covers
        // "centred at the position the label names" on both, and the only thing
        // that differs is which positions those are.
        let x_label_style = if tilt_degrees > 0.0 {
            text_style_rotated(
                Some(LABEL_OPACITY),
                TextAnchor::End,
                tick_size,
                Emphasis::Normal,
                r2(-tilt_degrees),
            )
        } else {
            text_style(
                Some(LABEL_OPACITY),
                TextAnchor::Middle,
                tick_size,
                Emphasis::Normal,
            )
        };
        if is_temporal {
            let labelled = x_ticks.iter().zip(x_label_texts);
            for (&t, text) in labelled.filter(|(_, text)| !text.is_empty()) {
                shapes.push(Shape::Label {
                    x: x_scale(t),
                    y: r2(plot_y1 + CATEGORY_LABEL_OFFSET_Y),
                    text: TextSource::Literal(text.clone()),
                    style: x_label_style.clone(),
                });
            }
            for (x, day) in &plot.x_days {
                shapes.push(Shape::Label {
                    x: *x,
                    y: r2(plot_y1 + CATEGORY_LABEL_OFFSET_Y + frm.line_height),
                    text: TextSource::Literal(day.clone()),
                    style: x_label_style.clone(),
                });
            }
        } else {
            for (i, c) in x_label_texts.iter().enumerate() {
                shapes.push(Shape::Label {
                    x: centre_x(i),
                    y: r2(plot_y1 + CATEGORY_LABEL_OFFSET_Y),
                    text: TextSource::Literal(c.clone()),
                    style: x_label_style.clone(),
                });
            }
        }
    }
    // ── Axis titles + the display-unit slot (Phase 878) ──
    //
    // Three rules, and together they retire the hardcoded `"Value"`:
    //
    //   1. NAMES. The x title stays centred under the tick band (where it has
    //      always been); the y title is ROTATED by `-Y_AXIS_TITLE_DEGREES` in
    //      the left margin, centred on the plot, reading BOTTOM-UP — the
    //      conventional treatment, and the same sign convention Phase 879's
    //      vertical category labels already use. Each falls back to its
    //      capitalised field name, so an axis is never nameless.
    //
    //   2. UNITS KEEP THEIR OWN SLOT. The top-left label states the Phase-876
    //      display unit and NOTHING else: with no scaling in play it is not
    //      drawn at all, where it previously fell back to the literal `"Value"`
    //      — a word naming neither the measure nor its unit, printed on every
    //      chart in the corpus. Composing the unit INTO the rotated title
    //      ("Revenue (Millions of £)") was the alternative and was rejected:
    //      that concatenation is only expressible when the title is a
    //      `Literal`, so a bound or i18n title would silently fall back to a
    //      different layout — and a layout rule with a shape that depends on
    //      which `TextSource` arm an author reached for is not a rule. Two
    //      slots, always the same two, is what stays total.
    //
    //   3. DEDUPE. An explicit `subtitle` SUPPRESSES the unit slot. The
    //      subtitle is the author's own place to say "£m", and the machine
    //      restating it two lines away is exactly the clutter this rule exists
    //      to prevent — so the author's sentence wins. PRESENCE is the whole
    //      test: no string comparison, which is what keeps the rule total over
    //      every `TextSource` arm and identical on every host.
    //
    // A SELF-EVIDENT DATE AXIS SUPPRESSES ITS DEFAULT TITLE — an axis reading
    // "Jan Feb Mar" does not need the word "Month" beneath it. The rule is
    // recorded here and is WIRED when the temporal axis lands: nothing in the
    // lowering can currently tell a date column from a string one, and
    // inferring it from the label text would be a guess dressed as a rule. It
    // will apply to the FALLBACK only — an explicit `xTitle` is the author
    // overriding the default, and always draws.
    if let Some(t) = &x_title {
        shapes.push(Shape::Label {
            x: r2((plot_x0 + plot_x1) / 2.0),
            // Phase 880 — the x title rides ABOVE a `Bottom` legend band, keeping
            // its own inset from whatever is beneath it. `legend_band_h` is 0 on
            // every other arm, so the pre-880 baseline is unchanged.
            y: r2(H - legend_band_h - AXIS_TITLE_BOTTOM_OFFSET),
            text: bound_title(tick_size, plot_w, t, frm.x_title_suffix),
            style: text_style(None, TextAnchor::Middle, tick_size, Emphasis::Normal),
        });
    }
    if let Some(t) = &y_title {
        // `Middle`-anchored at the plot's vertical centre: the anchor is the
        // pivot, so the rotated text stays centred on the axis it names,
        // whatever its length. The x is measured from the CANVAS edge, not the
        // autosized margin, so the title does not slide as tick widths change.
        shapes.push(Shape::Label {
            x: r2(Y_AXIS_TITLE_OFFSET_X),
            y: r2((plot_y0 + plot_y1) / 2.0),
            text: bound_title(tick_size, plot_h, t, frm.y_title_suffix),
            style: text_style_rotated(
                None,
                TextAnchor::Middle,
                tick_size,
                Emphasis::Normal,
                r2(-Y_AXIS_TITLE_DEGREES),
            ),
        });
    }
    if !y_display_unit.label.is_empty() && titles.subtitle.is_none() {
        shapes.push(Shape::Label {
            x: r2(8.0),
            y: r2(plot_y0 - 12.0),
            text: TextSource::Literal(y_display_unit.label.clone()),
            style: text_style(None, TextAnchor::Start, tick_size, Emphasis::Normal),
        });
    }
    // Phase 3126 — the right axis's title and unit mirror the left's about the plot: the
    // title turned the other way, so its glyphs stand towards the canvas edge as the left's
    // do, and the unit ending where the left's begins. A subtitle does not suppress THIS
    // unit: it states the chart's one unit, and a chart with a right axis has two.
    let outer_x = match legend_box.legend_pos {
        ChartLegendPosition::Right => plot_x1 + frm.y2_band,
        _ => W,
    };
    if let Some(t) = &frm.y2_title {
        shapes.push(Shape::Label {
            x: r2(outer_x - Y_AXIS_TITLE_OFFSET_X),
            y: r2((plot_y0 + plot_y1) / 2.0),
            text: bound_title(tick_size, plot_h, t, frm.y2_title_suffix),
            style: text_style_rotated(
                None,
                TextAnchor::Middle,
                tick_size,
                Emphasis::Normal,
                r2(Y_AXIS_TITLE_DEGREES),
            ),
        });
    }
    if let Some(unit) = right
        .map(|axis| &axis.y_display_unit.label)
        .filter(|unit| !unit.is_empty())
    {
        shapes.push(Shape::Label {
            x: r2(outer_x - 8.0),
            y: r2(plot_y0 - 12.0),
            text: TextSource::Literal(unit.clone()),
            style: text_style(None, TextAnchor::End, tick_size, Emphasis::Normal),
        });
    }
    AxisChrome { range_band_rects }
}

// ── Where a datum sits along x (Phase 882) ───────────────────────────────
//
// ONE pair of expressions the series geometry reads, and the band-vs-value
// difference lives here and nowhere else. On a band axis a datum sits at its
// band's INDEX; on a temporal axis it sits at its DATE — the same datum, a
// different question asked of the axis.
//
// The temporal slot keeps `band_w` as its PITCH — `plot_w / n`, the average
// spacing — so a bar's thickness is decided by the same expression on both
// axes and a monthly bar chart looks like a bar chart rather than like a
// sequence of hairlines. With irregular dates two slots can overlap; that is
// honest, because the bars are at their true positions and the overlap is the
// data's, not the layout's. `BAR_MAX_THICKNESS` already bounds the other
// direction.

/// Where a datum's marks stand along x, stated once because the cap labels have to land
/// on the SAME caps the rectangles draw (Phase 881).
struct DatumPlaces<'a> {
    x_axis: &'a CategoryAxis<'a>,
    plot: &'a PlotArea,
    plot_x0: f64,
    band_w: f64,
    /// Whether the chart's bars are one stack to a category, which takes the band's
    /// middle rather than a slot of a group.
    one_stack: bool,
    /// The distance between two slots' centres: the band's own for `one_stack`.
    slot_pitch: f64,
    slot_w: f64,
    /// A histogram's bins, which its bars stand on in place of a band's slots.
    bins: &'a [Span],
}

impl<'a> DatumPlaces<'a> {
    /// A category's bars stand in SLOTS ([`SeriesData::slots`]), the group's width split
    /// between them; a chart whose only slot is a stack has no group to split.
    fn of(
        bins: &'a [Span],
        data: &SeriesData<'_>,
        x_axis: &'a CategoryAxis<'a>,
        frm: &Frame,
        plot: &'a PlotArea,
    ) -> DatumPlaces<'a> {
        let band_w = plot.band_w;
        let one_stack = matches!(&data.slots[..], [slot] if data.plotted[slot[0]].stacked);
        let slot_sub_w = band_w * BAR_GROUP_WIDTH_FRACTION / data.slots.len().max(1) as f64;
        let places = DatumPlaces {
            x_axis,
            plot,
            plot_x0: frm.plot_x0,
            band_w,
            one_stack,
            slot_pitch: if one_stack { band_w } else { slot_sub_w },
            slot_w: bar_thickness(slot_sub_w),
            bins,
        };
        // Phase 3127 — a histogram's bar is its bin's own width, less the gap between two.
        let Some(&(from, to)) = bins.first() else {
            return places;
        };
        let bin_w = places.x_scale_raw(to) - places.x_scale_raw(from);
        let bar_w = r2((bin_w - HISTOGRAM_BAR_GAP).max(1.0));
        DatumPlaces {
            slot_pitch: bar_w,
            slot_w: bar_w,
            ..places
        }
    }

    fn x_scale_raw(&self, v: f64) -> f64 {
        self.plot.x_raw(self.x_axis, v)
    }

    /// The x a datum's mark centres on.
    fn x_centre(&self, i: usize) -> f64 {
        if self.x_axis.is_temporal {
            r2(self.x_scale_raw(self.x_axis.x_values[i]))
        } else {
            centre_x_with(self.plot_x0, self.band_w, i)
        }
    }

    /// The left edge of a bar slot. The slot's origin is UNROUNDED, because the bars round
    /// once, at the end.
    fn slot_x(&self, i: usize, slot: usize) -> f64 {
        if let Some(&(from, _)) = self.bins.get(i) {
            return r2(self.x_scale_raw(from) + HISTOGRAM_BAR_GAP / 2.0);
        }
        let band_w = self.band_w;
        let origin = if self.x_axis.is_temporal {
            self.x_scale_raw(self.x_axis.x_values[i]) - band_w / 2.0
        } else {
            self.plot_x0 + band_w * i as f64
        };
        if self.one_stack {
            return r2(origin + (band_w - self.slot_w) / 2.0);
        }
        // Centre the (possibly capped) bar in its own sub-slot, so a cap takes air off
        // BOTH sides and the group stays symmetric about the band centre (Phase 875).
        let slot_origin = origin + (band_w - band_w * 0.7) / 2.0 + slot as f64 * self.slot_pitch;
        r2(slot_origin + (self.slot_pitch - self.slot_w) / 2.0)
    }
}

/// What a run of points is joined by (Phase 3127): straight pieces, or one cubic to each
/// point after the first.
struct Trace {
    points: Vec<DrawPoint>,
    cubics: Option<Vec<CurveCommand>>,
}

/// How `method` joins `points`. A step holds each value until the next point; a monotone
/// cubic passes none of them. Two points, or two on one x, are joined straight.
fn trace_through(method: Option<CurveMethod>, points: Vec<DrawPoint>) -> Trace {
    let straight = |points| Trace {
        points,
        cubics: None,
    };
    match method {
        Some(CurveMethod::Step) => {
            let mut held: Vec<DrawPoint> = points.first().cloned().into_iter().collect();
            for pair in points.windows(2) {
                held.push(DrawPoint {
                    x: pair[1].x,
                    y: pair[0].y,
                });
                held.push(pair[1].clone());
            }
            straight(held)
        }
        Some(CurveMethod::MonotoneCubic)
            if points.len() > 2 && points.windows(2).all(|p| p[1].x > p[0].x) =>
        {
            let knots: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
            let slopes = crate::wire::knots::curve_slopes(&knots);
            let cubic = |(pair, slope): (&[DrawPoint], &[f64])| {
                let (a, b) = (&pair[0], &pair[1]);
                let third = (b.x - a.x) / 3.0;
                CurveCommand::CubicTo {
                    control1: DrawPoint {
                        x: r2(a.x + third),
                        y: r2(a.y + slope[0] * third),
                    },
                    control2: DrawPoint {
                        x: r2(b.x - third),
                        y: r2(b.y - slope[1] * third),
                    },
                    to: b.clone(),
                }
            };
            let cubics = points.windows(2).zip(slopes.windows(2)).map(cubic);
            Trace {
                cubics: Some(cubics.collect()),
                points,
            }
        }
        _ => straight(points),
    }
}

impl Trace {
    fn line(&self, style: DrawStyle) -> Shape {
        match &self.cubics {
            None => Shape::Polyline {
                points: self.points.clone(),
                style,
            },
            Some(cubics) => Shape::Curve {
                commands: [
                    vec![CurveCommand::MoveTo(self.points[0].clone())],
                    cubics.clone(),
                ]
                .concat(),
                style,
            },
        }
    }

    /// The region between this edge and `lower`: out along the one and back along the other.
    fn band(&self, lower: &Trace, style: DrawStyle) -> Shape {
        let (Some(out), Some(under)) = (&self.cubics, &lower.cubics) else {
            let back = lower.points.iter().rev().cloned();
            return Shape::Polygon {
                points: self.points.iter().cloned().chain(back).collect(),
                style,
            };
        };
        let mut commands = vec![CurveCommand::MoveTo(self.points[0].clone())];
        commands.extend(out.iter().cloned());
        commands.push(CurveCommand::LineTo(
            lower.points[lower.points.len() - 1].clone(),
        ));
        for (cubic, start) in under.iter().zip(&lower.points).rev() {
            if let CurveCommand::CubicTo {
                control1, control2, ..
            } = cubic
            {
                commands.push(CurveCommand::CubicTo {
                    control1: control2.clone(),
                    control2: control1.clone(),
                    to: start.clone(),
                });
            }
        }
        commands.push(CurveCommand::Close);
        Shape::Curve { commands, style }
    }

    /// The region between this edge and a level baseline.
    fn band_on(&self, baseline: f64, style: DrawStyle) -> Shape {
        let on_base = |p: &DrawPoint| DrawPoint {
            x: p.x,
            y: baseline,
        };
        let start = on_base(&self.points[0]);
        let end = on_base(&self.points[self.points.len() - 1]);
        match &self.cubics {
            None => Shape::Polygon {
                points: [vec![start], self.points.clone(), vec![end]].concat(),
                style,
            },
            Some(cubics) => {
                let out = [
                    CurveCommand::MoveTo(start),
                    CurveCommand::LineTo(self.points[0].clone()),
                ];
                let back = [CurveCommand::LineTo(end), CurveCommand::Close];
                Shape::Curve {
                    commands: [&out[..], cubics, &back].concat(),
                    style,
                }
            }
        }
    }
}

/// The points a drawn line passes through, for a label looking for clear ground: a curve's
/// own, four to each cubic. A closed region is not a line and has none.
fn line_points(shape: &Shape) -> Vec<DrawPoint> {
    let commands = match shape {
        Shape::Polyline { points, .. } => return points.clone(),
        Shape::Curve { commands, .. } => commands,
        _ => return Vec::new(),
    };
    let mut points: Vec<DrawPoint> = Vec::new();
    for command in commands {
        match (command, points.last().cloned()) {
            (CurveCommand::MoveTo(start), None) => points.push(start.clone()),
            (
                CurveCommand::CubicTo {
                    control1,
                    control2,
                    to,
                },
                Some(from),
            ) => {
                for t in [0.25, 0.5, 0.75] {
                    let u = 1.0 - t;
                    let at = |a: f64, b: f64, c: f64, d: f64| {
                        u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                    };
                    points.push(DrawPoint {
                        x: at(from.x, control1.x, control2.x, to.x),
                        y: at(from.y, control1.y, control2.y, to.y),
                    });
                }
                points.push(to.clone());
            }
            _ => return Vec::new(),
        }
    }
    points
}

/// Stage 8 (`seriesMarks`): the marks of every series, for each cartesian kind.
fn series_marks(
    input: &ChartInput<'_>,
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    places: &DatumPlaces<'_>,
    plot: &PlotArea,
    shapes: &mut Vec<Shape>,
) {
    let categories = &data.categories;
    let plotted = data.plotted;
    let spans = &data.spans;
    // ── Series geometry ──
    if matches!(input.kind, ChartKind::Scatter) {
        // Fixed-radius point marks per datum (Phase 636). A row with no x or no
        // y draws no point: one at zero would be a value the row does not hold.
        let x_values = &places.x_axis.x_values;
        for (j, s) in plotted.iter().enumerate() {
            let colour = colour_for(j);
            for (i, v) in data.shown[j].iter().enumerate() {
                let Some(v) = v.filter(|_| !x_values[i].is_nan()) else {
                    continue;
                };
                let mark = with_mark(&s.field, &format_num(x_values[i]), style_fill(colour));
                shapes.push(Shape::Circle {
                    cx: r2(places.x_scale_raw(x_values[i])),
                    cy: plot.y_on(v_axis, v),
                    r: SCATTER_POINT_RADIUS,
                    // The tip's middle part is the x cell as
                    // PROJECTED (`categories[i]`), not the mark id's
                    // canonical numeric form: the id is for object
                    // constancy, the tip is for a human, and on a temporal
                    // axis the projection is the ISO date, not a day count.
                    style: v_axis.datum_tip(
                        &s.words,
                        categories[i],
                        v,
                        with_fact(input.fact(j, i), mark),
                    ),
                });
            }
        }
        shapes.extend(withheld_strips(input, data, v_axis, places, plot));
    }
    if !draws_series(input.kind) && input.kind != ChartKind::Histogram {
        return;
    }
    // Phase 3126 — ONE painter's order whatever the chart draws: areas, then bars, then
    // lines. A bar never hides a line and an area never washes over a bar, however the
    // list was written; within a kind the list's own order holds.
    let of_kind = |kind: ChartSeriesKind| {
        plotted
            .iter()
            .enumerate()
            .filter(move |(_, s)| s.kind == kind)
    };
    // One end of a run of spans on their series' axis.
    let edge_of = |j: usize, run: &std::ops::Range<usize>, end: fn(Span) -> f64| {
        let axis = v_axis.of(&plotted[j]);
        let points = run.clone().filter_map(|i| {
            spans[j][i].map(|span| DrawPoint {
                x: places.x_centre(i),
                y: plot.y_on(axis, end(span)),
            })
        });
        trace_through(input.form.curve, points.collect())
    };
    let series_line = |j: usize, edge: &Trace| {
        let s = &plotted[j];
        let style = with_series_mark(&s.field, s.line_style(colour_for(j)));
        edge.line(series_tip(&s.words, style))
    };
    // The runs of present values long enough to join; a lone one is a marker (Phase 3127).
    let drawn_runs = |j: usize| {
        let runs = present_runs(&spans[j]).into_iter();
        runs.filter(|run| run.len() > 1)
    };
    // ── Areas (Phase 637) ──
    //
    // One band per run of present values under a full-strength edge: closed on the
    // baseline, or in a stack on the boundary below it. Painted in series order, later
    // over earlier; the translucent fill keeps an overlap legible, and the edge keeps
    // each series distinct.
    for (j, s) in of_kind(ChartSeriesKind::Area) {
        for run in drawn_runs(j) {
            let edge = edge_of(j, &run, |(_, to)| to);
            let wash = with_series_mark(&s.field, s.wash_style(colour_for(j)));
            let wash = series_tip(&s.words, wash);
            shapes.push(if s.stacked {
                edge.band(&edge_of(j, &run, |(from, _)| from), wash)
            } else {
                edge.band_on(plot.baseline_on(v_axis.of(s)), wash)
            });
            shapes.push(series_line(j, &edge));
        }
    }
    // ── Bars (Phase 637, 875; by slot since Phase 3126) ──
    //
    // A bar runs from its span's start to its end: zero to the value, or a stack's running
    // sums either side of it. In a stack each segment is shortened by `STACK_SEGMENT_GAP`
    // on the side facing the next one, so the boundaries read as gaps rather than colour
    // changes (Phase 875) — and only where another DRAWN segment follows, so the stack's
    // outer tip keeps its full height and the total stays honest. A withheld category's slot
    // is split evenly between the placeholders of its series.
    for (slot, members) in data.slots.iter().enumerate() {
        for (i, category) in categories.iter().enumerate() {
            for (k, &j) in members.iter().enumerate() {
                let s = &plotted[j];
                if input.form.withheld_at(i) {
                    let width = places.slot_w / members.len() as f64;
                    let x = places.slot_x(i, slot) + k as f64 * width;
                    let y = plot.baseline_on(v_axis.of(s));
                    shapes.push(withheld_mark((x, y), width, s, category, data.names[i]));
                    continue;
                }
                let (Some((from, to)), Some(value)) = (spans[j][i], data.shown[j][i]) else {
                    continue;
                };
                let axis = v_axis.of(s);
                let (y0, y1) = (plot.y_on(axis, from), plot.y_on(axis, to));
                let followed = members[k + 1..]
                    .iter()
                    .any(|&later| spans[later][i].is_some());
                let gap = if followed { STACK_SEGMENT_GAP } else { 0.0 };
                let mark = with_mark(&s.field, category, s.fill_style(colour_for(j)));
                shapes.push(Shape::Rectangle {
                    x: places.slot_x(i, slot),
                    y: r2(y0.min(y1) + if y1 < y0 { gap } else { 0.0 }),
                    width: places.slot_w,
                    height: r2(((y1 - y0).abs() - gap).max(0.0)),
                    corner_radius: None,
                    // Phase 883 — a stack SEGMENT's tip carries its
                    // OWN series value, never the running total. This is
                    // where an interior segment gets its readout: Phase
                    // 881 prints the stack TOTAL at the cap and nothing
                    // else, and pointed here for the rest.
                    style: axis.datum_tip(
                        &s.words,
                        data.names[i],
                        value,
                        with_fact(input.fact(j, i), mark),
                    ),
                });
            }
        }
    }
    // ── Lines ── one polyline per run of present values: a gap BREAKS the line rather
    // than dropping it to zero.
    for (j, _) in of_kind(ChartSeriesKind::Line) {
        for run in drawn_runs(j) {
            shapes.push(series_line(j, &edge_of(j, &run, |(_, to)| to)));
        }
    }
    // Phase 3127 — a point on each drawn value of a line or an area where the chart asks for
    // them, and always on one with no neighbour, which no line reaches.
    for (j, s) in plotted.iter().enumerate() {
        if s.kind == ChartSeriesKind::Bar {
            continue;
        }
        let axis = v_axis.of(s);
        for i in present_runs(&spans[j])
            .into_iter()
            .filter(|run| input.form.markers || run.len() == 1)
            .flatten()
        {
            let (Some((_, to)), Some(value)) = (spans[j][i], data.shown[j][i]) else {
                continue;
            };
            let mark = with_mark(&s.field, categories[i], s.fill_style(colour_for(j)));
            shapes.push(Shape::Circle {
                cx: places.x_centre(i),
                cy: plot.y_on(axis, to),
                r: SCATTER_POINT_RADIUS,
                style: axis.datum_tip(&s.words, categories[i], value, mark),
            });
        }
    }
    shapes.extend(withheld_strips(input, data, v_axis, places, plot));
}

/// A withheld value's placeholder (D38), centred on `y` and `width` wide from `x`. It has the
/// identity its value's mark would have had, and a readout that carries no number.
fn withheld_mark(
    (x, y): (f64, f64),
    width: f64,
    s: &PlottedSeries,
    key: &str,
    name: &str,
) -> Shape {
    let tip = [s.words.as_str(), name, WITHHELD_WORD];
    Shape::Rectangle {
        x: r2(x),
        y: r2(y - WITHHELD_MARK_SIZE / 2.0),
        width: r2(width),
        height: WITHHELD_MARK_SIZE,
        corner_radius: None,
        style: marked(&[&s.field, key], &tip, None, withheld_style(1.0)),
    }
}

/// The placeholders of the series drawn at a point, a square each, side by side on the zero
/// line and centred on the row's x. Beside bars, whose own stand on that line, they stand one
/// square above it.
fn withheld_strips(
    input: &ChartInput<'_>,
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    places: &DatumPlaces<'_>,
    plot: &PlotArea,
) -> Vec<Shape> {
    let points = data.plotted.iter();
    let points: Vec<&PlottedSeries> = points.filter(|s| s.kind != ChartSeriesKind::Bar).collect();
    let mut y = plot.baseline_on(v_axis);
    if !data.slots.is_empty() {
        y -= WITHHELD_MARK_SIZE + STACK_SEGMENT_GAP;
    }
    let half = points.len() as f64 * WITHHELD_MARK_SIZE / 2.0;
    let mut shapes = Vec::new();
    for i in (0..data.n).filter(|&i| input.form.withheld_at(i)) {
        let (centre, key) = if matches!(input.kind, ChartKind::Scatter) {
            let x = places.x_axis.x_values[i];
            if x.is_nan() {
                continue;
            }
            (r2(places.x_scale_raw(x)), format_num(x))
        } else {
            (places.x_centre(i), data.categories[i].to_string())
        };
        shapes.extend(points.iter().enumerate().map(|(j, s)| {
            let x = centre - half + j as f64 * WITHHELD_MARK_SIZE;
            withheld_mark((x, y), WITHHELD_MARK_SIZE, s, &key, &key)
        }));
    }
    shapes
}

/// Every bar's cap: its series, its slot and row, and the value it ends at. A stack has
/// one, its TOTAL — the value the whole bar's height means — and a category with no drawn
/// segment has none. A stack of shares always ends at 100%, so it has no cap to write.
fn bar_caps(data: &SeriesData<'_>) -> Vec<(usize, usize, usize, f64)> {
    let mut caps = Vec::new();
    for (slot, members) in data.slots.iter().enumerate() {
        if data.normalized && data.plotted[members[0]].stacked {
            continue;
        }
        let end = |i: usize| members.iter().rev().find_map(|&j| data.spans[j][i]);
        caps.extend((0..data.n).filter_map(|i| end(i).map(|(_, to)| (members[0], slot, i, to))));
    }
    caps
}

/// Each series' name beside its last drawn point, in its colour (Phase 3127, D91): as near
/// that height as a line of text apart from the others allows, and joined to the point by a
/// leader where it was moved. `None` where the names do not all fit: they go to the legend
/// instead, all of them, and none is cut or left out.
fn series_ends(
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    frm: &Frame,
    legend_box: &LegendLayout,
    plot: &PlotArea,
    places: &DatumPlaces<'_>,
) -> Option<Vec<Shape>> {
    let pitch = frm.line_height;
    let end_of = |(j, s): (usize, &PlottedSeries)| {
        let last = data.spans[j].iter().rposition(Option::is_some)?;
        let (_, to) = data.spans[j][last]?;
        Some((plot.y_on(v_axis.of(s), to), j, places.x_centre(last)))
    };
    let mut ends: Vec<(f64, usize, f64)> =
        data.plotted.iter().enumerate().filter_map(end_of).collect();
    ends.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let names = legend_box.legend_entries.iter().map(|(_, name)| name);
    let cut = truncated_count(names, &legend_box.legend_texts) > 0;
    if cut || ends.len() < data.m || ends.len() as f64 * pitch > plot.plot_h {
        return None;
    }
    let label_x = r2(ends.iter().fold(0.0f64, |acc, end| acc.max(end.2)) + LEGEND_COLUMN_GAP);
    // The names in height order, each a line apart, as near their points as that allows:
    // names that would meet move as one, to the middle of where they ask to be.
    let mut pools: Vec<(f64, f64)> = Vec::new();
    for (k, (y, ..)) in ends.iter().enumerate() {
        let (mut total, mut size) = (y - k as f64 * pitch, 1.0);
        while let Some(&above) = pools
            .last()
            .filter(|above| above.0 / above.1 > total / size)
        {
            pools.pop();
            (total, size) = (above.0 + total, above.1 + size);
        }
        pools.push((total, size));
    }
    let heights = pools
        .iter()
        .flat_map(|(total, size)| std::iter::repeat_n(total / size, *size as usize));
    let top = plot.plot_y0 + pitch / 2.0;
    let lowest = plot.plot_y1 - pitch / 2.0 - (ends.len() - 1) as f64 * pitch;
    let mut shapes = Vec::new();
    for (k, (&(at_y, j, at_x), height)) in ends.iter().zip(heights).enumerate() {
        let y = r2(top.max(lowest.min(height)) + k as f64 * pitch);
        let colour = colour_for(j);
        if (y - at_y).abs() > pitch / 2.0 || at_x + LEGEND_COLUMN_GAP < label_x {
            shapes.push(Shape::Line {
                x1: r2(at_x + DATA_LABEL_PADDING + SCATTER_POINT_RADIUS),
                y1: at_y,
                x2: r2(label_x - SCATTER_POINT_RADIUS),
                y2: y,
                style: DrawStyle {
                    opacity: Some(static_num(SERIES_END_LEADER_OPACITY)),
                    ..style_stroke(colour, 1.0)
                },
            });
        }
        shapes.push(Shape::Label {
            x: label_x,
            y: r2(y + 4.0),
            text: legend_box.legend_labels[j].clone(),
            style: DrawStyle {
                fill: Some(static_str(colour)),
                ..text_style(None, TextAnchor::Start, TICK_FONT_SIZE, Emphasis::Normal)
            },
        });
    }
    Some(shapes)
}

/// How far right the label of each of several standing lines may run: to the next line, or
/// the plot's edge.
fn label_right_of(xs: &[f64], plot_x1: f64) -> Vec<f64> {
    let mut order: Vec<usize> = (0..xs.len()).collect();
    order.sort_by(|a, b| {
        xs[*a]
            .partial_cmp(&xs[*b])
            .unwrap_or(core::cmp::Ordering::Equal)
            .then(a.cmp(b))
    });
    let mut right = vec![plot_x1; xs.len()];
    for pair in order.windows(2) {
        right[pair[0]] = xs[pair[1]];
    }
    right
}

/// What the annotation stage hands to the data labels and to the assembly.
struct AnnotationMarks {
    event_marker_xs: Vec<f64>,
    reference_xs: Vec<f64>,
    annotation_label_shapes: Vec<Shape>,
    annotation_label_boxes: Vec<LabelBox>,
}

/// The box a drawn label occupies: `(x0, y0, x1, y1)`.
type LabelBox = (f64, f64, f64, f64);

/// Stage 9 (`annotationMarks`): the annotation labels and the boxes they occupy, which the data
/// labels avoid.
fn annotation_marks<'a>(
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    x_axis: &'a CategoryAxis<'a>,
    frm: &Frame,
    plot: &PlotArea,
    chrome: &'a AxisChrome<'a>,
) -> AnnotationMarks {
    let reference_lines = &data.reference_lines;
    let is_temporal = x_axis.is_temporal;
    let event_markers = &x_axis.event_markers;
    let plot_x0 = frm.plot_x0;
    let plot_x1 = plot.plot_x1;
    let band_w = plot.band_w;
    let plot_y0 = plot.plot_y0;
    let plot_y1 = plot.plot_y1;
    let range_band_rects = &chrome.range_band_rects;
    let centre_x = |i: usize| -> f64 { centre_x_with(plot_x0, band_w, i) };
    let y_scale = |v: f64| -> f64 { plot.y_on(v_axis, v) };
    let x_scale = |v: f64| -> f64 { r2(plot.x_raw(x_axis, v)) };
    // The x an event marker's line stands at (Phase 1491). PHASE 903'S SPLIT,
    // applied to an address rather than to a datum: a BAND axis has no positions,
    // only extents, so the marker sits at the band's CENTRE — the same place the
    // band's own label sits. A CONTINUOUS axis has positions, so the marker sits at
    // the mapped value.
    let event_marker_xs: Vec<f64> = event_markers
        .iter()
        .map(|(at, _)| {
            if is_temporal {
                x_scale(*at as f64)
            } else {
                centre_x(*at as usize)
            }
        })
        .collect();
    // ── Annotation LABELS (Phase 1490 — §4l rung 4) ──────────────────────────
    //
    // Computed HERE, before the data labels, so a data label can yield to them
    // (Phase 3194); emitted at the end of the drawing, where they always were.
    //
    // Every annotation label LAST, above all marks. Last literally, and not merely
    // after the series: the label is the only part of an annotation that carries
    // authored words, and a rung that put it under the legend column would suppress
    // it on exactly the charts that are busiest.
    //
    // `Quiet` — the vocabulary's own word for subordinate text, and the only label
    // in this lowering that takes it (the visible title is `Loud`, every other
    // label `Normal`). An annotation label NAMES a line the picture has already
    // drawn, so it should not compete with the values and the axis names that carry
    // the data; it is also what makes an annotation label identifiable in a lowered
    // drawing at all, since a `Start`-anchored muted 12px label is otherwise exactly
    // what a Phase-881 endpoint data label is.
    //
    // The fit gate is Phase 881's rule and the Phase 1143 text contract at once:
    // `text_fits_box` is the single predicate and a no-fit is a SUPPRESSION — never
    // a clip, never an overlap, never a nudge onto a mark — but it can only be
    // asked of a `Literal`, because the text behind a `Bound` or an `I18n` arm is
    // not known here and measuring text that is not the text drawn is silently
    // wrong. A suppressed label never suppresses its annotation: the line still
    // draws.
    let mut annotation_label_shapes: Vec<Shape> = Vec::new();
    // `(x0, y0, x1, y1)` of every admitted annotation label (Phase 3194): its
    // measured width, or for a non-`Literal` arm (text unknown here) the whole
    // budget it was admitted against; one line above its baseline.
    let mut annotation_label_boxes: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut push_annotation_label = |shapes: &mut Vec<Shape>,
                                     x: f64,
                                     baseline: f64,
                                     max_width: f64,
                                     max_height: f64,
                                     t: &TextSource| {
        let fits = match t {
            TextSource::Literal(s) => text_fits_box(
                ANNOTATION_LABEL_FONT_SIZE,
                TEXT_LINE_HEIGHT_FACTOR,
                max_width,
                max_height,
                s,
            ),
            _ => true,
        };
        if fits {
            let lx = r2(x);
            let lb = r2(baseline);
            let w = match t {
                TextSource::Literal(s) => text_width(ANNOTATION_LABEL_FONT_SIZE, s),
                _ => max_width,
            };
            annotation_label_boxes.push((
                lx,
                lb - text_line_height(ANNOTATION_LABEL_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR),
                lx + w,
                lb,
            ));
            shapes.push(Shape::Label {
                x: lx,
                y: lb,
                text: t.clone(),
                style: text_style(
                    Some(LABEL_OPACITY),
                    TextAnchor::Start,
                    ANNOTATION_LABEL_FONT_SIZE,
                    Emphasis::Quiet,
                ),
            });
        }
    };
    for (i, (v, label)) in reference_lines.iter().enumerate() {
        if let Some(t) = label {
            let y = y_scale(*v);
            let above = y - ANNOTATION_LABEL_NUDGE_Y;
            let room_above = (above - plot_y0 - ANNOTATION_LABEL_PADDING).max(0.0);
            // Phase 3129 — a handle's line may stand at the top of the axis, and its name
            // goes with it: below the line where no line of text fits above. A line the
            // chart states keeps Phase 1490's rule.
            let line = text_line_height(ANNOTATION_LABEL_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR);
            let (baseline, room) = if i < data.stated_lines || line <= room_above {
                (above, room_above)
            } else {
                (
                    y + ANNOTATION_LABEL_FONT_SIZE + ANNOTATION_LABEL_NUDGE_Y,
                    (plot_y1 - y - ANNOTATION_LABEL_PADDING).max(0.0),
                )
            };
            let x = plot_x0 + ANNOTATION_LABEL_OFFSET_X;
            push_annotation_label(
                &mut annotation_label_shapes,
                x,
                baseline,
                // The width budget runs to the PLOT's right edge: beyond it lies
                // the legend column or the right margin, and a label that ran into
                // either is the collision the gate exists to refuse.
                (plot_x1 - x - ANNOTATION_LABEL_PADDING).max(0.0),
                room,
                t,
            );
        }
    }
    // Phase 1491 — the event markers' labels, after the reference lines' and in
    // document order within their own case. Both families are rung 4, so this is a
    // tie inside a rung; ordering by case keeps every pre-1491 golden
    // byte-identical, and §4l's tiebreak is honoured inside each run.
    //
    // The x each label must not reach is Phase 881's rule applied ALONG X, which is
    // where this member earns its own phase. Markers close together are the normal
    // case (five shocks in a decade land within a few pixels of each other), and
    // the rule is: never overlapped, never nudged across another marker, SUPPRESSED
    // on no fit. So a label's width budget runs to its NEIGHBOUR's line rather than
    // to the plot edge, and the neighbour is the successor in `(x, document index)`
    // order — total and stable, so the goldens pin one answer. Two markers on ONE
    // position fall out of the same rule rather than needing one of their own: the
    // earlier gets a budget of zero and is suppressed, the later runs to the next
    // distinct position.
    let event_label_right = label_right_of(&event_marker_xs, plot_x1);
    for (i, (_, label)) in event_markers.iter().enumerate() {
        if let Some(t) = label {
            // AT THE TOP OF THE PLOT, beside the line. Top rather than beside the
            // mark it names, because a vertical marker names no single datum — it
            // names the whole column of the picture — and the top is the one place
            // on that column no series occupies by construction.
            let x = event_marker_xs[i] + ANNOTATION_LABEL_OFFSET_X;
            let baseline = plot_y0 + ANNOTATION_LABEL_FONT_SIZE + ANNOTATION_LABEL_NUDGE_Y;
            push_annotation_label(
                &mut annotation_label_shapes,
                x,
                baseline,
                (event_label_right[i] - x - ANNOTATION_LABEL_PADDING).max(0.0),
                // The vertical budget is the plot's own height: one line always
                // fits it, which is the honest statement — markers collide along X,
                // and that is the axis the gate is really measuring.
                (plot_y1 - plot_y0 - ANNOTATION_LABEL_PADDING).max(0.0),
                t,
            );
        }
    }
    // Phase 1492 — the range bands' labels, after the other two cases'. All three
    // are rung 4, so the case order here is a tie inside a rung and is chosen to
    // keep every pre-1492 golden byte-identical.
    for (_, bx0, by0, bx1, by1, label) in range_band_rects {
        if let Some(t) = label {
            // INSIDE THE BAND'S TOP EDGE, which is one rule serving both arms
            // rather than two placements: the top-left corner of the band's own
            // rectangle is the one point every band has, whichever axis it spans,
            // and it is where a reader looks for the name of a region. Inside and
            // not above, deliberately — a label ABOVE a value band would sit over
            // the series, and a label above an x band would leave the plot entirely.
            let x = bx0 + ANNOTATION_LABEL_OFFSET_X;
            let baseline = by0 + ANNOTATION_LABEL_FONT_SIZE + ANNOTATION_LABEL_NUDGE_Y;
            push_annotation_label(
                &mut annotation_label_shapes,
                x,
                baseline,
                // BOTH BUDGETS ARE THE BAND'S OWN, not the plot's, and that is what
                // makes this member's gate bite where the other two's do not. A
                // narrow x band is the ordinary case — a fortnight on a decade axis
                // — and its name will not fit inside it. Suppressed, per Phase 881,
                // and the band still draws.
                (bx1 - x - ANNOTATION_LABEL_PADDING).max(0.0),
                (by1 - by0 - ANNOTATION_LABEL_PADDING).max(0.0),
                t,
            );
        }
    }
    let reference_xs: Vec<f64> = data
        .reference_lines_x
        .iter()
        .map(|(v, _)| x_scale(*v))
        .collect();
    let reference_label_right = label_right_of(&reference_xs, plot_x1);
    for (i, (_, label)) in data.reference_lines_x.iter().enumerate() {
        if let Some(t) = label {
            let x = reference_xs[i] + ANNOTATION_LABEL_OFFSET_X;
            push_annotation_label(
                &mut annotation_label_shapes,
                x,
                plot_y0 + ANNOTATION_LABEL_FONT_SIZE + ANNOTATION_LABEL_NUDGE_Y,
                (reference_label_right[i] - x - ANNOTATION_LABEL_PADDING).max(0.0),
                (plot_y1 - plot_y0 - ANNOTATION_LABEL_PADDING).max(0.0),
                t,
            );
        }
    }
    AnnotationMarks {
        event_marker_xs,
        reference_xs,
        annotation_label_shapes,
        annotation_label_boxes,
    }
}

/// Stage 10 (`dataLabels`): the values written onto the picture, clear of the annotation labels.
/// `shapes` holds the series' marks from `marks_from` on.
#[allow(clippy::too_many_arguments)]
fn data_labels(
    input: &ChartInput<'_>,
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    places: &DatumPlaces<'_>,
    frm: &Frame,
    legend_box: &LegendLayout,
    plot: &PlotArea,
    annotations: &AnnotationMarks,
    marks_from: usize,
    shapes: &mut Vec<Shape>,
) {
    let title = input.title;
    let titles = input.titles;
    let n = data.n;
    let plotted = data.plotted;
    let y_display_unit = &v_axis.y_display_unit;
    let subtitle_band = frm.subtitle_band;
    let plot_x0 = frm.plot_x0;
    let legend_pos = legend_box.legend_pos;
    let plot_x1 = plot.plot_x1;
    let plot_y0 = plot.plot_y0;
    let plot_y1 = plot.plot_y1;
    let annotation_label_boxes = &annotations.annotation_label_boxes;
    // ── Data labels (Phase 881) — the values, written selectively ────────────
    //
    // Two states and no third: `Off` (the default, and what an absent field means)
    // and `Ends`. There is deliberately NO all-points mode — a number on every
    // interior point is the clutter this vocabulary exists to prevent, so the API
    // cannot express it. `Ends` names the placements that read on their own:
    //
    //   * BARS label the CAP — above a positive cap, below a negative one, the two
    //     exact mirrors about the cap.
    //   * A GROUPED bar labels every bar. A STACKED bar labels the TOTAL at the
    //     stack cap and nothing else: an interior segment's value is unreadable
    //     against the segment above it, and the legend plus the hover readout
    //     already serve it.
    //   * LINES and AREA EDGES label the LAST point of each series, right of the
    //     endpoint and nudged up off the line.
    //   * SCATTER gets nothing in v1 (recorded decision): a scatter's x IS a value
    //     axis, so its last ROW carries no meaning its first does not, and
    //     labelling by row order would present an accident of the feed as a
    //     reading of the chart.
    //   * PIE is unchanged — its legend already carries `name (NN%)`.
    //
    // Every value goes through its own axis's `tick_text`, so a label and a tick agree by
    // construction. NO LABEL EVER MOVES A MARGIN: the plot rectangle is decided
    // long before this point, so a label either fits the room the picture already
    // has or it is SUPPRESSED — never clipped, never overlapped, never relocated
    // inside the bar.
    //
    // Phase 3194 (D82) — the rooms a label is measured against:
    //   1. THE TOP BAND. Above a positive cap and above an end label the room runs
    //      to the CEILING: the lowest bottom edge of what the frame draws above
    //      the plot (title, subtitle, a top legend row, the display-unit slot; a
    //      text's bottom edge is its baseline), capped at the plot's top edge,
    //      plus the padding. The room below a negative cap is unchanged.
    //   2. THE END LABEL'S SIDE, one decision per chart.
    //   3. ONE WIDTH DECISION for a grouped bar's caps.
    // And a data label never overlaps an annotation label: one whose box, grown
    // by the padding, meets an admitted annotation label's box is suppressed.
    if titles.data_labels == Some(ChartDataLabels::Ends) && draws_series(input.kind) {
        let data_label_line = text_line_height(DATA_LABEL_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR);

        let mut top_band_edges: Vec<f64> = Vec::new();
        if title.is_some() {
            top_band_edges.push(TITLE_BASELINE_Y);
        }
        if titles.subtitle.is_some() {
            top_band_edges.push(SUBTITLE_BASELINE_Y);
        }
        if legend_pos == ChartLegendPosition::Top {
            let first_row = (LEGEND_SWATCH_Y + LEGEND_SWATCH_SIZE).max(LEGEND_LABEL_BASELINE_Y);
            top_band_edges.push(legend_box.legend_top_rows_h + subtitle_band + first_row);
        }
        let right_unit = v_axis.right.as_ref().map(|axis| &axis.y_display_unit.label);
        if (!y_display_unit.label.is_empty() && titles.subtitle.is_none())
            || right_unit.is_some_and(|unit| !unit.is_empty())
        {
            top_band_edges.push(plot_y0 - 12.0);
        }
        let top_band_bottom = top_band_edges.iter().fold(0.0f64, |acc, e| acc.max(*e));
        let ceiling = r2(top_band_bottom.min(plot_y0) + DATA_LABEL_PADDING);

        // The box a label occupies, grown by the padding.
        let padded_box = |anchor: TextAnchor, x: f64, baseline: f64, text: &str| -> LabelBox {
            let w = text_width(DATA_LABEL_FONT_SIZE, text);
            let x0 = match anchor {
                TextAnchor::Middle => x - w / 2.0,
                TextAnchor::End => x - w,
                TextAnchor::Start => x,
            };
            let pad = DATA_LABEL_PADDING;
            (
                x0 - pad,
                baseline - data_label_line - pad,
                x0 + w + pad,
                baseline + pad,
            )
        };
        let meets_any = |obstacles: &[LabelBox], (x0, y0, x1, y1): LabelBox| {
            obstacles
                .iter()
                .any(|&(bx0, by0, bx1, by1)| x0 < bx1 && bx0 < x1 && y0 < by1 && by0 < y1)
        };
        // Phase 3126 — on a chart that draws more than one kind of mark, or measures
        // against two axes, a label yields in the same way to every line, and an END label
        // to every bar and every cap label too.
        let names_at_ends = legend_pos == ChartLegendPosition::EndsWithSeries;
        let mixed = names_at_ends
            || plotted
                .iter()
                .any(|s| s.kind != plotted[0].kind || s.secondary);
        let mut segments: Vec<(DrawPoint, DrawPoint)> = Vec::new();
        let mut bars: Vec<LabelBox> = Vec::new();
        for shape in &shapes[marks_from..] {
            match shape {
                Shape::Polyline { .. } | Shape::Curve { .. } if mixed => {
                    let points = line_points(shape);
                    segments.extend(points.windows(2).map(|p| (p[0].clone(), p[1].clone())));
                }
                Shape::Rectangle {
                    x,
                    y,
                    width,
                    height,
                    ..
                } if !data.slots.is_empty() => bars.push((*x, *y, x + width, y + height)),
                _ => {}
            }
        }
        // Whether a line or an area edge runs through the box: its height at the two ends
        // of the box's width, or of its own where it is the shorter, spans it.
        let crossed = |(x0, y0, x1, y1): LabelBox| {
            segments.iter().any(|(a, b)| {
                let (lo, hi) = (a.x.min(b.x).max(x0), a.x.max(b.x).min(x1));
                let at = |x: f64| a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x);
                lo < hi && at(lo).min(at(hi)) < y1 && at(lo).max(at(hi)) > y0
            })
        };

        // The single fit gate: `text_fits_box` against the room the placement
        // actually has, no obstacle met and no line crossed. Answers the box of a label
        // drawn.
        let push_data_label = |shapes: &mut Vec<Shape>,
                               clear_of: &[LabelBox],
                               anchor: TextAnchor,
                               x: f64,
                               baseline: f64,
                               max_width: f64,
                               max_height: f64,
                               text: String|
         -> Option<LabelBox> {
            let lx = r2(x);
            let lb = r2(baseline);
            let label_box = padded_box(anchor, lx, lb, &text);
            if !text_fits_box(
                DATA_LABEL_FONT_SIZE,
                TEXT_LINE_HEIGHT_FACTOR,
                max_width,
                max_height,
                &text,
            ) || meets_any(clear_of, label_box)
                || crossed(label_box)
            {
                return None;
            }
            // Label-role ink at the chrome opacity — NEVER the series colour: a
            // value is a reading of the mark, not a second copy of its identity.
            shapes.push(Shape::Label {
                x: lx,
                y: lb,
                text: TextSource::Literal(text),
                style: text_style(
                    Some(LABEL_OPACITY),
                    anchor,
                    DATA_LABEL_FONT_SIZE,
                    Emphasis::Normal,
                ),
            });
            Some(label_box)
        };

        // Rule 3 — ONE WIDTH DECISION for the grouped caps, on the widest label of the
        // chart against the slot pitch: every cap label passes the width test, or none is
        // drawn. The height test stays per label. One stack to a category is not a group:
        // its labels are a band apart, and each is tested. The pitch is the distance to the
        // NEXT label's centre, so the budget is what separates two labels rather than what
        // fits one bar: a label may legitimately be wider than the bar it caps, and may not
        // be wider than the room beside it.
        let mut obstacles = annotation_label_boxes.clone();
        let max_width = (places.slot_pitch - 2.0 * DATA_LABEL_PADDING).max(0.0);
        let caps = bar_caps(data);
        let widest = caps.iter().fold(0.0f64, |acc, &(j, _, _, v)| {
            let text = v_axis.of(&plotted[j]).tick_text(v);
            acc.max(text_width(DATA_LABEL_FONT_SIZE, &text))
        });
        if places.one_stack || widest <= max_width {
            for (j, slot, i, v) in caps {
                let axis = v_axis.of(&plotted[j]);
                let cap_y = plot.y_on(axis, v);
                let (baseline, room) = if v < 0.0 {
                    (
                        cap_y + DATA_LABEL_OFFSET_Y + DATA_LABEL_FONT_SIZE,
                        plot_y1 - cap_y - DATA_LABEL_OFFSET_Y - DATA_LABEL_PADDING,
                    )
                } else {
                    let baseline = cap_y - DATA_LABEL_OFFSET_Y;
                    (baseline, baseline - ceiling)
                };
                obstacles.extend(push_data_label(
                    shapes,
                    annotation_label_boxes,
                    TextAnchor::Middle,
                    places.slot_x(i, slot) + places.slot_w / 2.0,
                    baseline,
                    max_width,
                    room,
                    axis.tick_text(v),
                ));
            }
        }
        obstacles.extend(bars);

        // Each line's and each area's label at the last row, on its own drawn edge, as its
        // baseline and its text. A stacked area's is the CUMULATIVE value there, because
        // that is the edge that was drawn; the series' own datum is nowhere on the picture.
        // A share's is the share itself, at the middle of its band (Phase 3126). A series
        // whose LAST value is missing has no endpoint to label.
        let ends: Vec<(f64, String)> = plotted
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind != ChartSeriesKind::Bar)
            .filter_map(|(j, s)| {
                let (from, to) = (*data.spans[j].last()?)?;
                let axis = v_axis.of(s);
                Some(if data.normalized && s.stacked {
                    let middle = plot.y_on(axis, (from + to) / 2.0);
                    (middle + 4.0, axis.tick_text((*data.shown[j].last()?)?))
                } else {
                    (
                        plot.y_on(axis, to) - DATA_LABEL_END_NUDGE_Y,
                        axis.tick_text(to),
                    )
                })
            })
            .collect();
        if ends.is_empty() {
            return;
        }
        // The series-endpoint labels, in series order. Two gates, the second the vertical
        // analogue of the cap labels' pitch: every endpoint label shares one x, so the thing
        // they collide with is each other. A label is admitted only when its line clears
        // every ALREADY-ADMITTED one — series order decides who yields, which makes the
        // outcome deterministic and identical on every host.
        let px = places.x_centre(n - 1);
        let admit_in_order = |admit: &mut dyn FnMut(f64, &str) -> bool| {
            let mut admitted: Vec<f64> = Vec::new();
            for (baseline, text) in &ends {
                if admitted
                    .iter()
                    .all(|b| (b - baseline).abs() >= data_label_line + DATA_LABEL_PADDING)
                    && admit(*baseline, text)
                {
                    admitted.push(*baseline);
                }
            }
        };
        // Rule 2 — THE SIDE, one decision per chart, on the widest label
        // the vertical gates (separation, the height to the ceiling) admit:
        // right of the last point where it fits, as before, else every
        // label LEFT of it, end-anchored, the mirror of the right-hand
        // placement. On a date axis the last point IS the plot's right
        // edge, so nothing fits to its right.
        let mut widest = 0.0f64;
        admit_in_order(&mut |baseline, text| {
            let fits = data_label_line <= baseline - ceiling;
            if fits {
                widest = widest.max(text_width(DATA_LABEL_FONT_SIZE, text));
            }
            fits
        });
        // The budget on the right runs to the PLOT's right edge, not the
        // canvas's: beyond it lies the legend column, and running into it
        // is the collision the gate refuses. On the left it runs to the
        // plot's left edge.
        let right_x = px + DATA_LABEL_END_OFFSET_X;
        let right_room = if names_at_ends {
            0.0
        } else {
            (plot_x1 - right_x - DATA_LABEL_PADDING).max(0.0)
        };
        let (anchor, label_x, max_width) = if widest <= right_room {
            (TextAnchor::Start, right_x, right_room)
        } else {
            let left_x = px - DATA_LABEL_END_OFFSET_X;
            (
                TextAnchor::End,
                left_x,
                (left_x - plot_x0 - DATA_LABEL_PADDING).max(0.0),
            )
        };
        admit_in_order(&mut |baseline, text| {
            push_data_label(
                shapes,
                &obstacles,
                anchor,
                label_x,
                baseline,
                max_width,
                baseline - ceiling,
                text.to_string(),
            )
            .is_some()
        });
    }
}

/// The annotation rules (reference lines and event markers), drawn over the data labels.
fn annotation_lines<'a>(
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    frm: &Frame,
    plot: &PlotArea,
    annotations: &AnnotationMarks,
    shapes: &mut Vec<Shape>,
) {
    let reference_lines = &data.reference_lines;
    let plot_x0 = frm.plot_x0;
    let plot_x1 = plot.plot_x1;
    let plot_y0 = plot.plot_y0;
    let plot_y1 = plot.plot_y1;
    let event_marker_xs = &annotations.event_marker_xs;
    let y_scale = |v: f64| -> f64 { plot.y_on(v_axis, v) };
    // ── Annotation MARKS (Phase 1490/1491 — §4l rung 3) ──────────────────────
    //
    // In FRONT of the series. A threshold drawn under the bars it measures is a
    // threshold the reader cannot check the bars against, and a shock drawn under
    // the line it explains is a shock the reader cannot line the data up against.
    // The labels are rung 4 and are emitted last, below.
    for (i, (v, _)) in reference_lines.iter().enumerate() {
        let y = y_scale(*v);
        // Phase 642 identity: `annotation|<case>|<n>`, with `<n>` the
        // document-order index within this case. NOT the value itself — a float has
        // no canonical string form the wire defines, and an ordinal is unique by
        // construction and moved by no data change.
        let mut style = style_stroke_ink(REFERENCE_OPACITY, REFERENCE_STROKE_WIDTH);
        style.mark_id = Some(format!("annotation|reference|{i}"));
        shapes.push(Shape::Line {
            x1: r2(plot_x0),
            y1: y,
            x2: r2(plot_x1),
            y2: y,
            style,
        });
    }
    let reference_style = style_stroke_ink(REFERENCE_OPACITY, REFERENCE_STROKE_WIDTH);
    let event_style = style_stroke_ink(EVENT_OPACITY, EVENT_STROKE_WIDTH);
    let references = annotations.reference_xs.iter().enumerate();
    let events = event_marker_xs.iter().enumerate();
    let standing = references
        .map(|(i, x)| (i, x, "referencex", &reference_style))
        .chain(events.map(|(i, x)| (i, x, "event", &event_style)));
    for (i, x, case, style) in standing {
        let mut style = style.clone();
        style.mark_id = Some(format!("annotation|{case}|{i}"));
        shapes.push(Shape::Line {
            x1: *x,
            y1: r2(plot_y0),
            x2: *x,
            y2: r2(plot_y1),
            style,
        });
    }
}

/// Bound a title to the extent it runs along. Only a `Literal` can be
/// truncated — the text behind a `Bound` or `I18n` arm is not known here —
/// and that is the honest boundary: those pass through and may overrun,
/// which is a visible fact rather than a silently wrong measurement.
fn bound_text(font_size: f64, extent: f64, t: &TextSource) -> TextSource {
    match t {
        TextSource::Literal(s) => TextSource::Literal(truncate_to_width(font_size, extent, s)),
        other => other.clone(),
    }
}

/// [`bound_text`], and what is said after the title kept whole.
fn bound_title(font_size: f64, extent: f64, t: &TextSource, suffix: &str) -> TextSource {
    let room = (extent - text_width(font_size, suffix)).max(0.0);
    match bound_text(font_size, room, t) {
        TextSource::Literal(s) => TextSource::Literal(s + suffix),
        other => other,
    }
}

/// The visible title and, under it, the subtitle (Phase 878), over a plot `width` wide from `x0`.
///
/// The subtitle is MUTED (label-role opacity, not full-strength ink) and SMALLER than the
/// title, sharing its x and its anchor, so the pair reads as one block. It draws independently
/// of the title: the top margin has already reserved the line either way.
fn title_block(
    title: Option<&TextSource>,
    subtitle: Option<&TextSource>,
    x0: f64,
    width: f64,
) -> Vec<Shape> {
    let title = title.map(|t| Shape::Label {
        x: r2(x0),
        y: TITLE_BASELINE_Y,
        text: t.clone(),
        style: text_style(None, TextAnchor::Start, TITLE_FONT_SIZE, Emphasis::Loud),
    });
    let subtitle = subtitle.map(|t| Shape::Label {
        x: r2(x0),
        y: SUBTITLE_BASELINE_Y,
        text: bound_text(SUBTITLE_FONT_SIZE, width, t),
        style: text_style(
            Some(LABEL_OPACITY),
            TextAnchor::Start,
            SUBTITLE_FONT_SIZE,
            Emphasis::Normal,
        ),
    });
    title.into_iter().chain(subtitle).collect()
}

/// Stage 11 (`legendAndTitles`): the legend, then the title, then the subtitle.
fn legend_and_titles<'a>(
    input: &ChartInput<'a>,
    frm: &Frame,
    legend_box: &LegendLayout,
    plot: &PlotArea,
    shapes: &mut Vec<Shape>,
) {
    let title = input.title;
    let titles = input.titles;
    let tick_size = frm.tick_size;
    let subtitle_band = frm.subtitle_band;
    let plot_x0 = frm.plot_x0;
    let legend_pos = legend_box.legend_pos;
    let legend_band_h = legend_box.legend_band_h;
    let plot_x1 = plot.plot_x1;
    let plot_w = plot.plot_w;
    let plot_y0 = plot.plot_y0;
    // ── Legend (Phase 880) — one entry list, four placements ──
    //
    // COLUMN (`Right`, the shipped default): one row per entry, each a swatch and
    // its label, the plot already shrunk by the column above. Rows are
    // TOP-ALIGNED with the plot rather than vertically centred, deliberately:
    // centring makes row j's y a function of the entry COUNT, so adding a series
    // moves every row that was already there — chrome sliding under a data
    // refresh is precisely what this module's mark-identity rule exists to avoid,
    // and there is no reason to reintroduce it for the legend. Reading order is
    // also series order, which is the order the rows are in.
    //
    // This is what structurally retires the overflow. A BAND's width is the SUM of
    // its entries, so it runs off the canvas once the names are long enough or
    // numerous enough, silently and with no ellipsis. A COLUMN's width is the MAX
    // of its entries — bounded by `LEGEND_COLUMN_MAX_SHARE` and truncated at it —
    // and its height is one pitch per entry into 400 px of canvas. Neither term
    // grows without limit, so the eight-slot palette's eight-series chart legends
    // itself by construction rather than by luck of naming.
    //
    // BAND (`Top` / `Bottom`): Phase 879's horizontal row, entries laid out
    // cumulatively from the plot's left edge at each entry's own natural width —
    // unchanged for `Top`, which is the pre-880 shape every pre-880 golden pins.
    // A band that cannot PACK into the plot's width no longer runs off the edge:
    // `band_overflow` above sends the whole legend to the column instead
    // (operator decision, 2026-08-18), so by the time this arm is reached the
    // entries are known to fit.
    let push_legend = |shapes: &mut Vec<Shape>| {
        // ONE row emitter for all four placements: a swatch at `x`/`swatch_y` and
        // its label one `LEGEND_LABEL_OFFSET_X` to the right on `baseline_y`.
        let legend_row =
            |shapes: &mut Vec<Shape>, x: f64, swatch_y: f64, baseline_y: f64, j: usize| {
                let (style, is_line) = legend_box.legend_swatches[j].clone();
                if is_line {
                    let middle = r2(r2(swatch_y) + LEGEND_SWATCH_SIZE / 2.0);
                    shapes.push(Shape::Line {
                        x1: r2(x),
                        y1: middle,
                        x2: r2(r2(x) + LEGEND_SWATCH_SIZE),
                        y2: middle,
                        style,
                    });
                } else {
                    shapes.push(Shape::Rectangle {
                        x: r2(x),
                        y: r2(swatch_y),
                        width: LEGEND_SWATCH_SIZE,
                        height: LEGEND_SWATCH_SIZE,
                        corner_radius: Some(LEGEND_SWATCH_CORNER_RADIUS),
                        style,
                    });
                }
                shapes.push(Shape::Label {
                    x: r2(x + LEGEND_LABEL_OFFSET_X),
                    y: r2(baseline_y),
                    text: legend_box.legend_labels[j].clone(),
                    style: text_style(
                        Some(LABEL_OPACITY),
                        TextAnchor::Start,
                        tick_size,
                        Emphasis::Normal,
                    ),
                });
            };
        match legend_pos {
            ChartLegendPosition::None | ChartLegendPosition::EndsWithSeries => {}
            ChartLegendPosition::Right => {
                let swatch_x = plot_x1 + frm.y2_band + LEGEND_COLUMN_GAP;
                for j in 0..legend_box.legend_labels.len() {
                    let row_top = plot_y0 + LEGEND_ROW_PITCH_Y * j as f64;
                    legend_row(
                        shapes,
                        swatch_x,
                        row_top,
                        row_top + LEGEND_LABEL_BASELINE_DY,
                        j,
                    );
                }
            }
            ChartLegendPosition::Top | ChartLegendPosition::Bottom => {
                // Phase 878 — the TOP band sits BELOW the subtitle, so it moves
                // down by the line the subtitle took; `subtitle_band` is 0 without
                // one, leaving the pre-878 constants exactly where they were. The
                // BOTTOM band mirrors from the canvas bottom off the band the
                // margin already reserved, so it needs no constants of its own.
                let (swatch_y, baseline_y) = match legend_pos {
                    ChartLegendPosition::Bottom => {
                        let row_top = H - legend_band_h;
                        (row_top, row_top + LEGEND_LABEL_BASELINE_DY)
                    }
                    _ => (
                        LEGEND_SWATCH_Y + subtitle_band,
                        LEGEND_LABEL_BASELINE_Y + subtitle_band,
                    ),
                };
                for (j, &(row, x)) in legend_box.band_places.iter().enumerate() {
                    let down = LEGEND_ROW_PITCH_Y * row as f64;
                    legend_row(shapes, r2(x), swatch_y + down, baseline_y + down, j);
                }
            }
        }
    };
    push_legend(shapes);
    shapes.extend(title_block(title, titles.subtitle, plot_x0, plot_w));
}

/// Why a pie's or a donut's slices cannot be drawn (Phase 3127), in words that hold for a
/// withheld value too: neither its number nor its sign is said.
fn pie_refusal_words(input: &ChartInput<'_>, data: &SeriesData<'_>, frm: &Frame) -> String {
    let negatives = frm
        .pie_values
        .iter()
        .flatten()
        .filter(|v| **v < 0.0)
        .count();
    if data.m != 1 {
        let kind = input.kind.as_str().to_lowercase();
        format!(
            "a {kind} draws one value column and this one has {}.",
            data.m
        )
    } else if negatives > 0 {
        let values = if negatives == 1 { "value" } else { "values" };
        format!(
            "{negatives} negative {values}; a slice is a share of a total, which has no \
             meaning below zero."
        )
    } else if data.n == 0 {
        "there are no rows to draw.".to_string()
    } else {
        "no value that can be shown is above zero, so there are no slices to draw.".to_string()
    }
}

/// A `Donut`'s total and what it is called, in its hole (Phase 3127, D91). The total is
/// exact where it fits, then in three figures, then smaller; the label is cut to the hole
/// and keeps its whole text as its title. `None` is a total one of whose slices is withheld:
/// subtracting the others from it would give the slice away, so it says so instead.
fn donut_centre(
    label: &TextSource,
    value_format: Option<&Format>,
    total: Option<f64>,
    (cx, cy): (f64, f64),
    inner: f64,
    shapes: &mut Vec<Shape>,
) {
    let label_size = TICK_FONT_SIZE;
    let label_y = cy - label_size * 0.6;
    let value_y = cy + CENTRE_VALUE_FONT_SIZE * 0.8;
    let room = |height: f64| {
        let chord = (inner * inner - height * height).max(0.0).sqrt();
        (2.0 * (chord - AXIS_LABEL_PADDING)).max(0.0)
    };
    let value_room = room(value_y - cy);
    let exact = total.map_or_else(
        || WITHHELD_WORD.to_string(),
        |total| exact_value_text(value_format, (total * 1e6 + 0.5).floor() / 1e6),
    );
    let width = |text: &str| text_width(CENTRE_VALUE_FONT_SIZE, text);
    let figure = match total {
        Some(total) if width(&exact) > value_room => decade_tick_text(value_format, true, total),
        _ => exact.clone(),
    };
    let shrunk = (CENTRE_VALUE_FONT_SIZE * value_room / width(&figure)).floor();
    let size = r2(label_size.max(CENTRE_VALUE_FONT_SIZE.min(shrunk)));
    let text = if text_width(size, &figure) <= value_room {
        figure
    } else {
        ELLIPSIS.to_string()
    };
    let value_style = text_style(None, TextAnchor::Middle, size, Emphasis::Loud);
    let label_room = room(cy - label_y + label_size * 0.8);
    let label_style = text_style(
        Some(LABEL_OPACITY),
        TextAnchor::Middle,
        label_size,
        Emphasis::Normal,
    );
    let (label, label_style) = match label {
        TextSource::Literal(words) => {
            let cut = truncate_to_width(label_size, label_room, words);
            let style = if cut == *words {
                label_style
            } else {
                with_tip(words.clone(), label_style)
            };
            (TextSource::Literal(cut), style)
        }
        other => (other.clone(), label_style),
    };
    shapes.push(Shape::Label {
        x: cx,
        y: r2(label_y),
        text: label,
        style: label_style,
    });
    shapes.push(Shape::Label {
        x: cx,
        y: r2(value_y),
        style: if text == exact {
            value_style
        } else {
            with_tip(exact, value_style)
        },
        text: TextSource::Literal(text),
    });
}

/// Stage 12 (`pieMarks`): the polar arm's wedges and their labels, or the refusal note.
fn pie_marks<'a>(
    input: &ChartInput<'a>,
    v_axis: &ValueAxis,
    data: &'a SeriesData<'a>,
    frm: &Frame,
    plot: &PlotArea,
    shapes: &mut Vec<Shape>,
) {
    let categories = &data.categories;
    let plot_x0 = frm.plot_x0;
    let pie_values = &frm.pie_values;
    let pie_refused = frm.pie_refused;
    let pie_fractions = &frm.pie_fractions;
    let plot_x1 = plot.plot_x1;
    let plot_y0 = plot.plot_y0;
    let plot_y1 = plot.plot_y1;
    // ── Pie (Phase 638) — the polar arm: no cartesian chrome ──
    //
    // Bounded v1: exactly ONE series (multi-series pie is a grounded-validation
    // refusal upstream, never a silent first-series truncation) and
    // non-negative values (any negative refuses the geometry — a mixed-sign
    // pie has no honest reading). Zero-value categories draw no wedge but keep
    // their legend row. Wedges start at 12 o'clock and sweep clockwise; arcs
    // are the standard <=90-degree-segment cubic-Bezier approximation (the
    // closed `CurveCommand` vocabulary has no arc case, deliberately). A lone
    // 100% category degenerates to a `Circle`. Category share reads in the
    // legend ("name (NN%)") — outside labels with leader lines are a later
    // variant.
    //
    // Phase 880 — this emits WEDGES ONLY. The pie's legend was the vertical
    // right-hand column the cartesian arms have now converged on, so it is
    // emitted by the shared `push_legend` (from the shared `legend_entries`,
    // which carry the shares) and honours the placement like any other arm. The
    // guard + the shares themselves were lifted above the margins, because the
    // legend's width is layout input.
    if pie_refused {
        let words = format!(
            "Chart not rendered: {}",
            pie_refusal_words(input, data, frm)
        );
        shapes.extend(refusal_shapes(input.title, &words));
    } else {
        let cx = r2((plot_x0 + plot_x1) / 2.0);
        let cy = r2((plot_y0 + plot_y1) / 2.0);
        let radius = 130.0;

        let pt = |radius: f64, a: f64| -> DrawPoint {
            DrawPoint {
                x: r2(cx + radius * a.cos()),
                y: r2(cy + radius * a.sin()),
            }
        };

        let arc_cubics = |radius: f64, a0: f64, a1: f64| -> Vec<CurveCommand> {
            let segments =
                (((a1 - a0).abs() / (std::f64::consts::PI / 2.0) - 1e-9).ceil() as i64).max(1);
            (0..segments)
                .map(|s| {
                    let t0 = a0 + (a1 - a0) * s as f64 / segments as f64;
                    let t1 = a0 + (a1 - a0) * (s + 1) as f64 / segments as f64;
                    let k = 4.0 / 3.0 * ((t1 - t0) / 4.0).tan();
                    let c1 = DrawPoint {
                        x: r2(cx + radius * (t0.cos() - k * t0.sin())),
                        y: r2(cy + radius * (t0.sin() + k * t0.cos())),
                    };
                    let c2 = DrawPoint {
                        x: r2(cx + radius * (t1.cos() + k * t1.sin())),
                        y: r2(cy + radius * (t1.sin() - k * t1.cos())),
                    };
                    CurveCommand::CubicTo {
                        control1: c1,
                        control2: c2,
                        to: pt(radius, t1),
                    }
                })
                .collect()
        };

        // Phase 3127 — a `Donut` is the same circle with its middle left out: each wedge runs
        // out along the rim and back along the hole.
        let inner = (input.kind == ChartKind::Donut)
            .then(|| radius * input.form.inner_radius.unwrap_or(DONUT_INNER_RATIO));
        let wedge = |a0: f64, a1: f64| -> Vec<CurveCommand> {
            let (start, back) = match inner {
                None => {
                    let centre = CurveCommand::MoveTo(DrawPoint { x: cx, y: cy });
                    let rim = CurveCommand::LineTo(pt(radius, a0));
                    (vec![centre, rim], Vec::new())
                }
                Some(inner) => {
                    let mut back = vec![CurveCommand::LineTo(pt(inner, a1))];
                    back.extend(arc_cubics(inner, a1, a0));
                    (vec![CurveCommand::MoveTo(pt(radius, a0))], back)
                }
            };
            let end = vec![CurveCommand::Close];
            [start, arc_cubics(radius, a0, a1), back, end].concat()
        };
        // A lone slice's whole ring: the rim one way round and the hole the other, so that
        // either fill rule leaves the hole open.
        let ring = |inner: f64, a0: f64| -> Vec<CurveCommand> {
            let a1 = a0 + 2.0 * std::f64::consts::PI;
            let circle = |radius: f64, from: f64, to: f64| {
                let start = vec![CurveCommand::MoveTo(pt(radius, from))];
                let end = vec![CurveCommand::Close];
                [start, arc_cubics(radius, from, to), end].concat()
            };
            [circle(radius, a0, a1), circle(inner, a1, a0)].concat()
        };
        let starts: Vec<f64> = {
            let mut acc = 0.0;
            let mut out = Vec::with_capacity(pie_fractions.len() + 1);
            out.push(0.0);
            for f in pie_fractions {
                acc += f;
                out.push(acc);
            }
            out
        };
        let top = -std::f64::consts::PI / 2.0;

        // Half the angular padding comes off each end of every wedge
        // (Phase 875), so the separation is a sliver of absent ink — no
        // surface colour is needed and the result is theme-invariant,
        // which a stroked wedge border could not be.
        let half_gap = WEDGE_GAP_DEGREES * std::f64::consts::PI / 360.0;

        let pie = &data.plotted[0];
        for (i, &f) in pie_fractions.iter().enumerate() {
            if let Some(value) = pie_values[i].filter(|_| f > 0.0) {
                // The wedge's own VALUE, not its share. The share is
                // already stated, once, in the legend entry
                // (`name (NN%)`); restating it here would leave the
                // magnitude behind the slice the one number still
                // unreachable.
                let mark = with_mark(&pie.field, categories[i], style_fill(colour_for(i)));
                let mark_style = v_axis.datum_tip(
                    &pie.words,
                    categories[i],
                    value,
                    with_fact(input.fact(0, i), mark),
                );
                if f >= 1.0 - 1e-9 {
                    // A lone 100% category is a circle — there is no
                    // neighbour to separate from, so no padding.
                    shapes.push(match inner {
                        None => Shape::Circle {
                            cx,
                            cy,
                            r: radius,
                            style: mark_style,
                        },
                        Some(inner) => Shape::Curve {
                            commands: ring(inner, top),
                            style: mark_style,
                        },
                    });
                } else {
                    let a0 = top + 2.0 * std::f64::consts::PI * starts[i] + half_gap;
                    let a1 = top + 2.0 * std::f64::consts::PI * starts[i + 1] - half_gap;
                    // A wedge narrower than the padding is DROPPED rather
                    // than drawn inverted — the alternative is a sliver
                    // sweeping the wrong way round the circle, which is a
                    // wrong picture, not a small one.
                    if a1 > a0 {
                        shapes.push(Shape::Curve {
                            commands: wedge(a0, a1),
                            style: mark_style,
                        });
                    }
                }
            }
        }
        if let (Some(inner), Some(label)) = (inner, &input.form.centre_label) {
            let told = !input.form.withheld.contains(&true);
            let total = told.then(|| pie_values.iter().flatten().sum());
            donut_centre(label, input.value_format, total, (cx, cy), inner, shapes);
        }
    }
}

/// Stage 14 (`accessibleSummaryOf`): the accessible description, or `None` for a refused pie.
fn accessible_summary_of<'a>(
    input: &ChartInput<'a>,
    data: &'a SeriesData<'a>,
    v_axis: &ValueAxis,
    x_axis: &'a CategoryAxis<'a>,
    frm: &Frame,
) -> Option<TextSource> {
    let kind = input.kind;
    let plotted = data.plotted;
    let categories = &data.categories;
    let n = data.n;
    let m = data.m;
    let reference_lines = &data.reference_lines;
    let value_bands = &data.value_bands;
    let is_temporal = x_axis.is_temporal;
    let event_markers = &x_axis.event_markers;
    let x_bands = &x_axis.x_bands;
    let is_continuous_x = x_axis.is_continuous_x;
    let time_step = x_axis.time_step;
    let x_nice_lo = x_axis.x_nice_lo;
    let x_nice_hi = x_axis.x_nice_hi;
    let x_step = x_axis.x_step;
    let pie_refused = frm.pie_refused;
    let y_tick_text = |v: f64| -> String { v_axis.tick_text(v) };
    let x_tick_text = |v: f64| -> String { x_tick_text_with(time_step, x_step, v) };
    // ── The accessible summary (Phase 921) ───────────────────────────────────
    //
    // The grammar is stated at the section head above and normatively in §4i;
    // this is its four data clauses in order, followed since Phase 1494 by one
    // clause per annotation member. Computed HERE, ahead of the pie arm's
    // early return, so both return sites carry it. A REFUSED PIE announces
    // nothing, for the reason Phase 880 gave when it stopped emitting the
    // refused pie's legend: a claim about data the drawing declined to show.
    if pie_refused {
        None
    } else {
        let named_series = plotted
            .iter()
            .take(SUMMARY_MAX_SERIES_NAMED)
            .map(|s| clamp_text(SUMMARY_MAX_NAME_CHARS, &s.words))
            .collect::<Vec<_>>()
            .join(", ");

        let series_clause = if m == 0 {
            "no series".to_string()
        } else if m > SUMMARY_MAX_SERIES_NAMED {
            format!(
                "{m} series: {named_series}, and {} more",
                m - SUMMARY_MAX_SERIES_NAMED
            )
        } else {
            format!("{m} series: {named_series}")
        };

        // The extent clause follows the X AXIS's own kind, not the chart's: a
        // band axis states its first and last category, a continuous axis its
        // domain endpoints through that axis's own tick formatter.
        let bins = &input.form.bins;
        let extent_clause = if kind == ChartKind::Histogram {
            let bins = bins.first().zip(bins.last());
            bins.map_or("no bins".to_string(), |((from, _), (_, to))| {
                let head = if n == 1 {
                    "1 bin".to_string()
                } else {
                    format!("{n} bins")
                };
                format!("{head}: {} to {}", format_num(*from), format_num(*to))
            })
        } else if is_continuous_x {
            if n == 0 {
                "no points".to_string()
            } else {
                let head = if n == 1 {
                    "1 point: ".to_string()
                } else {
                    format!("{n} points: ")
                };
                format!(
                    "{head}{} to {}",
                    x_tick_text(x_nice_lo),
                    x_tick_text(x_nice_hi)
                )
            }
        } else if n == 0 {
            "no categories".to_string()
        } else if n == 1 {
            format!(
                "1 category: {}",
                clamp_text(SUMMARY_MAX_NAME_CHARS, categories[0])
            )
        } else {
            format!(
                "{n} categories: {} to {}",
                clamp_text(SUMMARY_MAX_NAME_CHARS, categories[0]),
                clamp_text(SUMMARY_MAX_NAME_CHARS, categories[n - 1])
            )
        };

        let mut clauses = vec![
            summary_kind_words(kind, data.normalized, plotted),
            series_clause,
            extent_clause,
        ];

        // The unit suffix is hoisted out of the peak clause (Phase 1494) because
        // the annotation clauses below print numbers on the same axis and must
        // say the same thing about their magnitude.
        let unit_suffix = v_axis.unit_suffix();
        // Phase 3127 — a scale that does not start at zero, or is not linear, is said before
        // any value read on it.
        let right_scale = v_axis.right.as_ref().and_then(|right| right.scale.as_ref());
        let scales = [
            ("Value axis", v_axis.scale.as_ref()),
            ("Right axis", right_scale),
        ];
        let scales = scales.into_iter();
        clauses.extend(scales.filter_map(|(name, scale)| scale_clause(name, scale)));

        // The peak is the largest SINGLE DATUM — never a stacked total, because
        // the clause names one series at one category and a total belongs to
        // neither. Ties resolve to the earliest category then the earliest
        // series (a strict `>` scanned category-major), which is the axis's own
        // reading order. The number takes the value axis's rendering (the
        // Phase-876 formatter at the axis's step precision, plus the axis's
        // display unit in its own words); the category is the datum's OWN label,
        // verbatim, even on a temporal axis.
        //
        // Phase 3126 — one peak an AXIS: two axes measure two things, and the larger of a
        // revenue and a rate says nothing. The right axis's peak is written as that axis
        // writes a value, and a share is a share.
        let peak = |secondary: bool, axis: &ValueAxis| -> Option<String> {
            let on_axis = |j: &usize| plotted[*j].secondary == secondary;
            let (i, j, v) = (0..n)
                .flat_map(|i| (0..plotted.len()).filter(on_axis).map(move |j| (i, j)))
                .filter_map(|(i, j)| data.shown[j][i].map(|v| (i, j, v)))
                .reduce(|top, next| if next.2 > top.2 { next } else { top })?;
            Some(format!(
                "Peak {} at {}, {}{}",
                clamp_text(SUMMARY_MAX_NAME_CHARS, &plotted[j].words),
                clamp_text(SUMMARY_MAX_NAME_CHARS, data.names[i]),
                axis.tick_text(v),
                axis.unit_suffix()
            ))
        };
        clauses.extend(peak(false, v_axis));
        clauses.extend(v_axis.right.as_ref().and_then(|right| peak(true, right)));
        // Every series' value of a withheld row, counted.
        let withheld = (0..n).filter(|&i| input.form.withheld_at(i)).count();
        clauses.extend(withheld_clause(withheld * m));

        // ── The annotation clauses (Phase 1494 — §4i, extended) ──────────────
        //
        // One clause per MEMBER, appended after the four data clauses, in the
        // `ChartAnnotation` declaration order: reference lines, event markers,
        // range bands. After, because clauses 1–4 describe the DATA and an
        // annotation is the author's mark ON that data — and because appending
        // is what keeps every chart WITHOUT annotations byte-identical to its
        // pre-1494 golden.
        //
        // WHAT IS ANNOUNCED IS WHAT WAS DRAWN. These read the RESOLVED lists, so
        // a member the lowering dropped (non-finite, ungrounded key, mismatched
        // axis form, or any member at all on the polar arm) is announced by
        // nobody — §4i's refused-pie rule at the level of one annotation. And a
        // marker whose label the fit gate SUPPRESSED is still announced:
        // suppression is a decision about ink, not about meaning, and the
        // summary is where suppressed meaning goes.

        /// An annotation's label as summary words: ` (<label>)`, or "".
        ///
        /// ONLY THE `Literal` ARM CONTRIBUTES, which is the same honest boundary
        /// the fit gate draws: the text behind a `Bound` or an `I18n` arm is not
        /// known here, and announcing something that is not the text drawn is
        /// silently wrong in exactly the way measuring it would be. The ADDRESS
        /// is always stated, so the annotation is never unannounced. An empty
        /// literal contributes nothing rather than empty brackets.
        ///
        /// The brackets are the delimiter, not decoration: a label is untrusted
        /// text and may itself contain the `", "` the item list is joined with.
        fn annotation_label_words(label: Option<&TextSource>) -> String {
            match label {
                Some(TextSource::Literal(s)) if !s.is_empty() => {
                    format!(" ({})", clamp_text(SUMMARY_MAX_NAME_CHARS, s))
                }
                _ => String::new(),
            }
        }

        /// `1 <noun>: <item>` or `<k> <plural>: <item>, …[, and <k−4> more]` —
        /// Phase 921's fold exactly, the singular falling out of the arithmetic
        /// rather than being a case.
        fn annotation_clause(noun: &str, plural: &str, items: &[String]) -> Option<String> {
            if items.is_empty() {
                return None;
            }
            let k = items.len();
            let head = if k == 1 {
                format!("1 {noun}: ")
            } else {
                format!("{k} {plural}: ")
            };
            let named = items[..items.len().min(SUMMARY_MAX_ANNOTATIONS_NAMED)].join(", ");
            Some(if k > SUMMARY_MAX_ANNOTATIONS_NAMED {
                format!(
                    "{head}{named}, and {} more",
                    k - SUMMARY_MAX_ANNOTATIONS_NAMED
                )
            } else {
                format!("{head}{named}")
            })
        }

        // A resolved x address in the ADDRESS'S OWN VOCABULARY — a category key
        // on a band axis, the axis's own Phase-882 tick label on a temporal one.
        // Never the authored ISO string: clause 3 has already stated how this
        // axis writes a date, and a summary that wrote it two ways would
        // disagree with the picture about one of them.
        let x_address_words = |i: i64| -> String {
            if is_temporal {
                x_tick_text(i as f64)
            } else if i >= 0 && (i as usize) < categories.len() {
                clamp_text(SUMMARY_MAX_NAME_CHARS, categories[i as usize])
            } else {
                String::new()
            }
        };

        let reference_items: Vec<String> = reference_lines
            .iter()
            .map(|(v, label)| {
                format!(
                    "{}{unit_suffix}{}",
                    y_tick_text(*v),
                    annotation_label_words(*label)
                )
            })
            .collect();
        clauses.extend(annotation_clause(
            "reference line",
            "reference lines",
            &reference_items,
        ));

        let event_items: Vec<String> = event_markers
            .iter()
            .map(|(at, label)| {
                format!("{}{}", x_address_words(*at), annotation_label_words(*label))
            })
            .collect();
        clauses.extend(annotation_clause("event", "events", &event_items));

        // The two band arms rejoined on the per-case ordinal they were numbered
        // with, so the clause cannot disagree with the mark ids about which band
        // is which. A VALUE PAIR STATES ITS UNIT ONCE, after the second number:
        // the pair is one measurement in one unit.
        let mut band_pairs: Vec<(usize, String)> = value_bands
            .iter()
            .map(|(i, lo, hi, label)| {
                (
                    *i,
                    format!(
                        "{} to {}{unit_suffix}{}",
                        y_tick_text(*lo),
                        y_tick_text(*hi),
                        annotation_label_words(*label)
                    ),
                )
            })
            .collect();
        band_pairs.extend(x_bands.iter().map(|(i, a, b, label)| {
            (
                *i,
                format!(
                    "{} to {}{}",
                    x_address_words(*a),
                    x_address_words(*b),
                    annotation_label_words(*label)
                ),
            )
        }));
        band_pairs.sort_by_key(|(i, _)| *i);
        let band_items: Vec<String> = band_pairs.into_iter().map(|(_, s)| s).collect();
        clauses.extend(annotation_clause("band", "bands", &band_items));
        let reference_x_items: Vec<String> = data
            .reference_lines_x
            .iter()
            .map(|(v, label)| format!("{}{}", x_tick_text(*v), annotation_label_words(*label)))
            .collect();
        clauses.extend(annotation_clause(
            "x reference line",
            "x reference lines",
            &reference_x_items,
        ));

        Some(summary_of(&clauses))
    }
}

/// What a summary says of an axis scaled any other way than from zero (Phase 3127). An axis of
/// dates says so in every value read off it.
fn scale_clause(axis: &str, scale: Option<&ChartYScale>) -> Option<String> {
    match scale? {
        ChartYScale::IncludeZero | ChartYScale::Temporal | ChartYScale::Instant => None,
        ChartYScale::FitData => Some(format!("{axis} does not start at zero")),
        ChartYScale::Log10 => Some(format!("{axis} is logarithmic")),
        ChartYScale::SymLog { linear_threshold } => Some(format!(
            "{axis} is symmetric logarithmic, linear within {} of zero",
            format_num(*linear_threshold)
        )),
    }
}

/// A summary: its clauses in order, bounded.
fn summary_of(clauses: &[String]) -> TextSource {
    let words = format!("{}.", clauses.join(SUMMARY_CLAUSE_SEPARATOR));
    TextSource::Literal(clamp_text(SUMMARY_MAX_CHARS, &words))
}

/// The drawing every lowering returns: the canonical canvas, the shapes in painter's
/// order, the title and the accessible description.
fn drawing(
    title: Option<&TextSource>,
    shapes: Vec<Shape>,
    description: Option<TextSource>,
) -> DrawingSpec {
    DrawingSpec {
        view_box: ViewBox {
            min_x: 0.0,
            min_y: 0.0,
            width: W,
            height: H,
        },
        shapes,
        style: DrawStyle::default(),
        title: title.cloned(),
        description,
        handles: Vec::new(),
        manipulation: None,
    }
}

/// Lower under an explicit value-axis `Format` (a wire declaration) and an
/// explicit style (a host choice) — Phase 876; the Phase-878 axis names +
/// subtitle ride alongside.
#[allow(clippy::too_many_arguments)]
pub fn lower_chart_with(
    kind: ChartKind,
    stacked: bool,
    x_field: &str,
    y_fields: &[String],
    title: Option<&TextSource>,
    titles: &ChartTitles<'_>,
    value_format: Option<&Format>,
    style: &ChartLowerStyle,
    rows: &[LowerRow],
) -> DrawingSpec {
    let columns = y_fields.iter().map(|field| column_series(field)).collect();
    let plotted = plotted_series(kind, stacked, None, columns);
    if kind == ChartKind::Histogram {
        let words = "a histogram needs the end of each of its bins, which only a chart's own \
                     declaration names.";
        return refusal_drawing(title, words);
    }
    if kind == ChartKind::Heatmap {
        let words =
            "a heatmap's cells are read from a chart's own rows, by the two columns it names.";
        return refusal_drawing(title, words);
    }
    if draws_marks(kind) {
        let words = "a box, a span, a tile, a flow or a region is drawn from what its row holds, which only \
                     a chart's own rows say.";
        return refusal_drawing(title, words);
    }
    let titles = &ChartTitles {
        legend_position: titles
            .legend_position
            .filter(|at| *at != ChartLegendPosition::EndsWithSeries || only_lines(kind, &plotted)),
        ..*titles
    };
    let input = ChartInput {
        kind,
        x_field,
        plotted: &plotted,
        normalized: false,
        facts: &[],
        title,
        titles,
        y2_title: None,
        value_format,
        y2_format: None,
        style,
        form: &ChartForm::default(),
        handles: &[],
        rows,
    };
    lower_input(&input, false).0
}

/// The stages in order: the drawing, and — only when `measured` — what they measured
/// of its legibility (Phase 3124).
fn lower_input(input: &ChartInput<'_>, measured: bool) -> (DrawingSpec, Option<LayoutMeasures>) {
    let title = input.title;
    let data = series_data(input);
    let v_axis = value_axis(input, &data);
    let x_axis = category_axis(input, &data);
    let frm = frame(input, &data, &v_axis, &x_axis);
    let laid_out = |ends_admitted: bool| {
        let legend_box = legend_layout(input, &data, &frm, ends_admitted);
        let plot = plot_area(&data, &v_axis, &x_axis, &frm, &legend_box);
        (legend_box, plot)
    };
    let (mut legend_box, mut plot) = laid_out(true);
    // Phase 3127 — the names at the ends of the lines, or the legend where they do not fit.
    let mut names_at_ends = Vec::new();
    let mut unplaced = 0;
    if legend_box.legend_pos == ChartLegendPosition::EndsWithSeries {
        let places = DatumPlaces::of(&input.form.bins, &data, &x_axis, &frm, &plot);
        match series_ends(&data, &v_axis, &frm, &legend_box, &plot, &places) {
            Some(names) => names_at_ends = names,
            None => {
                unplaced = legend_box.legend_entries.len();
                (legend_box, plot) = laid_out(false);
            }
        }
    }
    let accessible_summary = accessible_summary_of(input, &data, &v_axis, &x_axis, &frm);
    let measure = |series_shapes: &[Shape], data_labels: usize, annotation_labels: usize| {
        measured.then(|| LayoutMeasures {
            unplaced_series_labels: unplaced,
            ..layout_measures(
                input,
                &data,
                &v_axis,
                &x_axis,
                &frm,
                &legend_box,
                &plot,
                series_shapes,
                data_labels,
                annotation_labels,
            )
        })
    };
    let mut shapes: Vec<Shape> = Vec::new();
    if data.is_pie {
        pie_marks(input, &v_axis, &data, &frm, &plot, &mut shapes);
        if frm.pie_refused {
            return (drawing(title, shapes, None), measure(&[], 0, 0));
        }
        // Painter's order on the polar arm since Phase 880: wedges, then the
        // shared legend, then the titles — the same slot the legend takes on
        // every cartesian arm.
        legend_and_titles(input, &frm, &legend_box, &plot, &mut shapes);
        return (
            drawing(title, shapes, accessible_summary),
            measure(&[], 0, 0),
        );
    }
    let chrome = axis_chrome(
        input,
        &data,
        &v_axis,
        &x_axis,
        &frm,
        &legend_box,
        &plot,
        &mut shapes,
    );
    let marks_from = shapes.len();
    let places = DatumPlaces::of(&input.form.bins, &data, &x_axis, &frm, &plot);
    series_marks(input, &data, &v_axis, &places, &plot, &mut shapes);
    let marks_to = shapes.len();
    shapes.extend(names_at_ends);
    let labels_from = shapes.len();
    let annotations = annotation_marks(&data, &v_axis, &x_axis, &frm, &plot, &chrome);
    data_labels(
        input,
        &data,
        &v_axis,
        &places,
        &frm,
        &legend_box,
        &plot,
        &annotations,
        marks_from,
        &mut shapes,
    );
    let measures = measure(
        &shapes[marks_from..marks_to],
        shapes.len() - labels_from,
        annotations.annotation_label_shapes.len(),
    );
    annotation_lines(&data, &v_axis, &frm, &plot, &annotations, &mut shapes);

    // ── Legend (Phase 880) — the shared emitter, in the slot it always had ──
    legend_and_titles(input, &frm, &legend_box, &plot, &mut shapes);

    // ── Annotation LABELS (Phase 1490 — §4l rung 4) — computed above, drawn LAST ──
    shapes.extend(annotations.annotation_label_shapes);

    let drawn = DrawingSpec {
        handles: drawing_handles(input, &data, &v_axis, &places, &plot),
        ..drawing(title, shapes, accessible_summary)
    };
    (drawn, measures)
}

/// A chart's handles as a drawing's own (Phase 3129): each stands where the value it moves is
/// drawn, and carries the scale of the axis it moves along, so a live page turns a place into
/// a value by the arithmetic that placed the marks.
fn drawing_handles(
    input: &ChartInput<'_>,
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    places: &DatumPlaces<'_>,
    plot: &PlotArea,
) -> Vec<DrawingHandle> {
    let x_axis = places.x_axis;
    let across = |h: &DrawnHandle<'_>| match h.point {
        None if h.on_x() => plot.plot_y1,
        None => plot.plot_x1,
        Some((_, row)) if x_axis.is_numeric_x && !x_axis.is_temporal => {
            places.x_scale_raw(x_axis.x_values[row])
        }
        Some((j, row)) => match data.slots.iter().position(|slot| slot.contains(&j)) {
            Some(slot) => places.slot_x(row, slot) + places.slot_w / 2.0,
            None => places.x_centre(row),
        },
    };
    let handle = |h: &DrawnHandle<'_>| {
        let axis = match &v_axis.right {
            Some(right) if secondary_of(data.plotted, h) => right,
            _ => v_axis,
        };
        let kind = h.scale_kind(input.titles.x_scale, axis.scale.as_ref());
        let step = h.handle.step.map(|step| match kind {
            crate::wire::DrawingScaleKind::Instant { .. } => step * 1000.0,
            _ => step,
        });
        let (place_from, place_to, value_from, value_to) = if h.on_x() {
            let (lo, hi) = (x_axis.x_nice_lo, x_axis.x_nice_hi);
            (places.x_scale_raw(lo), places.x_scale_raw(hi), lo, hi)
        } else {
            (plot.plot_y1, plot.plot_y0, axis.nice_lo, axis.nice_hi)
        };
        let bounds = Some(RangePair {
            max: h.most,
            min: h.least,
        });
        let scale = Some(DrawingScale {
            kind,
            place_from: r2(place_from),
            place_to: r2(place_to),
            value_from,
            value_to,
        });
        let key = Some(h.handle.state_key.clone());
        let (rest, across) = (Some(h.rest), Some(r2(across(h))));
        let still = DrawingHandle {
            hit_radius: Some(HIT_RADIUS),
            id: format!("handle-{}", h.index),
            label: h.handle.label.clone(),
            step,
            x: None,
            x_bounds: None,
            x_scale: None,
            x_state_key: None,
            y: None,
            y_bounds: None,
            y_scale: None,
            y_state_key: None,
        };
        if h.on_x() {
            DrawingHandle {
                x: rest,
                x_bounds: bounds,
                x_scale: scale,
                x_state_key: key,
                y: across,
                ..still
            }
        } else {
            DrawingHandle {
                x: across,
                y: rest,
                y_bounds: bounds,
                y_scale: scale,
                y_state_key: key,
                ..still
            }
        }
    };
    input.handles.iter().map(handle).collect()
}

/// A row's cell as text: a string as it is, a number canonicalised, a boolean as its
/// word, else empty — the reference `projectRowFieldString`.
fn text_of(row: &crate::canonical::JVal, field: &str) -> String {
    use crate::canonical::JVal;
    match row.field(field) {
        Some(JVal::Str(v)) => v.clone(),
        Some(JVal::Num(v)) => format_num(*v),
        Some(JVal::Bool(v)) => v.to_string(),
        _ => String::new(),
    }
}

/// Project a resolved data row (`JVal::Obj`) into a [`LowerRow`]: the `x_field`
/// as a category string, the x value numerically (the Scatter arm), each
/// `y_fields` slot as a number. One missing / non-numeric / non-finite is a gap:
/// NaN for the x, `None` for a slot ([`LowerRow`]).
pub fn project_row(row: &crate::canonical::JVal, x_field: &str, y_fields: &[String]) -> LowerRow {
    LowerRow {
        category: text_of(row, x_field),
        x_value: present_value_of(row, x_field).unwrap_or(f64::NAN),
        values: y_fields
            .iter()
            .map(|yf| present_value_of(row, yf))
            .collect(),
    }
}

// ─── Series read from the rows (Phase 2568, WIRE_FORMAT §3.6.29) ─────────────
//
// An EMPTY `y_fields` means the chart's series are its rows' numeric columns:
// every column other than `x_field` that at least one row carries as a number and
// no row carries as anything else, one series per column, named by the column. An
// empty cell (a `null`, or a key the row does not hold) says nothing either way,
// so a ragged feed's sparse column still plots; so does a value of no recognised
// type, as in the reference host's cell projection. A string or a boolean
// disqualifies the column: a boolean is a flag, and a date (which reaches this
// host as a string) is an axis. ORDER IS ORDINAL BY COLUMN NAME (UTF-16 code
// units, the canonical writer's member order), the one order every host derives
// alike. A non-empty `y_fields` is returned as authored, so every authored chart
// lowers to the bytes it lowered to before.

/// The reference host's series cap (`ChartLimits.defaults.MaxSeries`): more
/// derived series than this is the refusal drawing, never a truncation.
pub const MAX_SERIES: usize = 32;

/// The numeric columns of `rows` other than `x_field`, Ordinal-ordered — the
/// series an empty `y_fields` derives (Phase 2568).
pub fn derived_series_fields(x_field: &str, rows: &[crate::canonical::JVal]) -> Vec<String> {
    use crate::canonical::JVal;
    use std::collections::BTreeSet;
    let mut numeric: BTreeSet<&str> = BTreeSet::new();
    let mut disqualified: BTreeSet<&str> = BTreeSet::new();
    for row in rows {
        let JVal::Obj(members) = row else { continue };
        for (column, v) in members {
            if column == x_field {
                continue;
            }
            match v {
                JVal::Num(_) => {
                    numeric.insert(column);
                }
                JVal::Str(_) | JVal::Bool(_) => {
                    disqualified.insert(column);
                }
                _ => {}
            }
        }
    }
    let mut fields: Vec<String> = numeric
        .difference(&disqualified)
        .map(|c| (*c).to_string())
        .collect();
    fields.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    fields
}

/// The column a histogram's bins end at.
fn bin_end_of(spec: &crate::wire::ChartSpec) -> Option<&String> {
    let histogram = spec.kind == ChartKind::Histogram;
    spec.bin_end_field.as_ref().filter(|_| histogram)
}

/// The series a chart plots over `rows`: its authored `y_fields`, or — when the
/// list is empty — the columns [`derived_series_fields`] reads off the rows. A chart
/// that states its series in `series` (Phase 3126) plots those columns.
pub fn series_fields_of(
    spec: &crate::wire::ChartSpec,
    rows: &[crate::canonical::JVal],
) -> Vec<String> {
    if let Some(stated) = stated_series(spec) {
        stated.into_iter().map(|s| s.field).collect()
    } else if spec.y_fields.is_empty() {
        // A bin's end says where a value stands, as the x field does; it is not a series.
        let mut fields = derived_series_fields(&spec.x_field, rows);
        fields.retain(|field| bin_end_of(spec) != Some(field));
        fields
    } else {
        spec.y_fields.clone()
    }
}

/// The marks of a chart that is not drawn (Phase 3127, D91): its title, and under it why, in
/// the text ink and wrapped to the canvas. An empty box says nothing to a reader who can see
/// it.
fn refusal_shapes(title: Option<&TextSource>, words: &str) -> Vec<Shape> {
    let x = r2(MARGIN_RIGHT);
    let line_height = text_line_height(TICK_FONT_SIZE, TEXT_LINE_HEIGHT_FACTOR);
    let below = if title.is_some() {
        TITLE_BASELINE_Y
    } else {
        0.0
    };
    let label = |y: f64, text: TextSource, size: f64, emphasis: Emphasis| Shape::Label {
        x,
        y,
        text,
        style: text_style(None, TextAnchor::Start, size, emphasis),
    };
    let lines = wrap_to_width(TICK_FONT_SIZE, W - 2.0 * MARGIN_RIGHT, words);
    let lines = lines.into_iter().enumerate().map(|(i, line)| {
        let y = r2(below + line_height * (i + 2) as f64);
        label(
            y,
            TextSource::Literal(line),
            TICK_FONT_SIZE,
            Emphasis::Normal,
        )
    });
    title
        .map(|t| label(below, t.clone(), TITLE_FONT_SIZE, Emphasis::Loud))
        .into_iter()
        .chain(lines)
        .collect()
}

/// The drawing of a refused chart: the canvas and the refusal in words, which are its
/// accessible description too.
fn refusal_drawing(title: Option<&TextSource>, why: &str) -> DrawingSpec {
    let words = format!("Chart not rendered: {why}");
    let shapes = refusal_shapes(title, &words);
    drawing(title, shapes, Some(TextSource::Literal(words)))
}

/// Lower a wire `Chart` over its resolved rows under `style`: the series it
/// plots ([`series_fields_of`]), each row projected onto them, then
/// [`lower_chart_with`] with the spec's own declarations. A chart whose rows
/// yield more derived series than [`MAX_SERIES`] is the refusal drawing. A
/// heatmap's two fields are its row and value columns, never series, so they are
/// never derived (the reference admits a heatmap before it reads any series).
pub fn lower_spec(
    spec: &crate::wire::ChartSpec,
    rows: &[crate::canonical::JVal],
    style: &ChartLowerStyle,
) -> DrawingSpec {
    lower_read(spec, &read_chart(spec, rows), style)
}

/// Phase 3059 — a chart's rows READ ONCE: the series it plots and, when they are
/// within [`MAX_SERIES`], each row projected onto them. The drawing
/// ([`lower_read`]) and the data table ([`table_of_read`]) are both built from
/// one reading, so the server renderer reads a chart's rows once.
pub struct ChartReading {
    /// The series the chart plots (a heatmap's row and value fields as written).
    pub y_fields: Vec<String>,
    /// Each row projected onto `y_fields`; empty past the series cap.
    pub rows: Vec<LowerRow>,
    /// What is said about each of `y_fields` (Phase 3126).
    plotted: Vec<PlottedSeries>,
    /// Whether the left axis measures shares.
    normalized: bool,
    /// The members it is drawn by, and the bins of a histogram.
    form: ChartForm,
    /// Why it is not drawn, where it is not: the finding, and its words.
    refusal: Option<Refusal>,
    /// Per series and row, the fact id of a present value; empty for a series with no
    /// fact column.
    facts: Vec<Vec<Option<String>>>,
    /// Phase 3130 — what the rows of a chart drawn from its marks hold; such a chart plots no
    /// series, and is refused where this is `None`.
    marks: Option<MarkRows>,
    /// Phase 2808 — a heatmap's cells, on the same terms.
    grid: Option<heatmap::HeatmapGrid>,
}

/// Whether a row is WITHHELD (D38): its cell in the declared column is `true`. Its values are
/// never read.
fn withheld_row(spec: &crate::wire::ChartSpec, row: &crate::canonical::JVal) -> bool {
    let cell = spec.withheld_field.as_ref().and_then(|f| row.field(f));
    matches!(cell, Some(crate::canonical::JVal::Bool(true)))
}

/// Read a chart's rows once ([`ChartReading`]).
pub fn read_chart(spec: &crate::wire::ChartSpec, rows: &[crate::canonical::JVal]) -> ChartReading {
    use crate::canonical::JVal;
    if draws_marks(spec.kind) {
        return marks::read(spec, rows);
    }
    if spec.kind == ChartKind::Heatmap {
        return heatmap::read(spec, rows);
    }
    let stated = stated_series(spec);
    let series = stated.unwrap_or_else(|| {
        let y_fields = if is_promoted_kind(spec.kind) {
            spec.y_fields.clone()
        } else {
            series_fields_of(spec, rows)
        };
        y_fields.iter().map(|field| column_series(field)).collect()
    });
    let y_fields: Vec<String> = series.iter().map(|s| s.field.clone()).collect();
    let mut plotted = plotted_series(spec.kind, spec.stacked, spec.fact_field.as_ref(), series);
    let one_series_kind = draws_series(spec.kind) || spec.kind == ChartKind::Scatter;
    if let ([s], true, None) = (&mut plotted[..], one_series_kind, &spec.series) {
        s.interval = spec.interval.as_deref().cloned();
    }
    let normalized = normalized_applies(spec, &plotted);
    let withheld = |row: &JVal| withheld_row(spec, row);
    let released =
        |row: &JVal, field: &str| present_value_of(row, field).filter(|_| !withheld(row));
    let within_cap = y_fields.len() <= MAX_SERIES;
    let rows = if within_cap { rows } else { &[] };
    let read: Vec<LowerRow> = rows
        .iter()
        .map(|row| LowerRow {
            values: y_fields.iter().map(|f| released(row, f)).collect(),
            ..project_row(row, &spec.x_field, &[])
        })
        .collect();
    let mut form = chart_form(spec, &plotted, normalized);
    form.withheld = rows.iter().map(withheld).collect();
    let refusal = if within_cap {
        unordered_bins(spec, &y_fields, rows)
            .or_else(|| unplaced_instants(spec, &read))
            .or_else(|| shares_below_zero(&plotted, normalized, &read))
            .or_else(|| {
                non_positive_logarithms(spec, &form, &plotted, &read, |i, column| {
                    released(&rows[i], column)
                })
            })
    } else {
        Some(too_many_series(y_fields.len(), MAX_SERIES))
    };
    if let (Some(end), None) = (bin_end_of(spec), &refusal) {
        let bound = |row: &JVal, column: &str| present_value_of(row, column).unwrap_or(0.0);
        let bins = rows
            .iter()
            .map(|row| (bound(row, &spec.x_field), bound(row, end)));
        form.bins = bins.collect();
        let name = |(row, read): (&JVal, &LowerRow)| {
            format!("{}{INTERVAL_DASH}{}", read.category, text_of(row, end))
        };
        form.bin_names = rows.iter().zip(&read).map(name).collect();
    }
    let facts = plotted
        .iter()
        .map(|s| {
            let Some(fact_field) = &s.fact_field else {
                return Vec::new();
            };
            let fact = |row: &JVal| {
                released(row, &s.field)
                    .map(|_| text_of(row, fact_field))
                    .filter(|id| !id.is_empty())
            };
            rows.iter().map(fact).collect()
        })
        .collect();
    ChartReading {
        y_fields,
        rows: read,
        plotted,
        normalized,
        form,
        refusal,
        facts,
        marks: None,
        grid: None,
    }
}

/// The drawing of a chart read once, under `style`: [`lower_spec`]'s bytes.
pub fn lower_read(
    spec: &crate::wire::ChartSpec,
    reading: &ChartReading,
    style: &ChartLowerStyle,
) -> DrawingSpec {
    match &reading.refusal {
        Some((_, why)) => refusal_drawing(spec.title.as_ref(), why),
        None => lower_admitted(spec, reading, style, false).0,
    }
}

/// Why a chart is not drawn: the finding as data, and its words to follow "Chart not
/// rendered: ". No drawing may say a withheld value, and neither may these.
type Refusal = (ChartRefusal, String);

fn refused(code: &'static str, limit: usize, observed: usize, why: String) -> Refusal {
    let refusal = ChartRefusal {
        code,
        limit,
        observed,
    };
    (refusal, why)
}

fn too_many_series(observed: usize, limit: usize) -> Refusal {
    let why = format!("{observed} series exceeds the limit of {limit}.");
    refused("too-many-series", limit, observed, why)
}

/// ` (n such values)`, where there is more than the one named.
fn and_others(count: usize) -> String {
    if count == 1 {
        String::new()
    } else {
        format!(" ({count} such values)")
    }
}

/// The first bin that is wrong, by its place in the rows, with the refusal's code and what
/// is wrong with it, to follow "bin 3" (Phase 3127, D91). A bin holds its start and not its
/// end; the bins come in ascending order, do not overlap, and are all one width, so a bar's
/// height alone says how many a bin holds. Two bounds that differ by a millionth of a bin
/// are the same bound: adding a width up leaves `0.30000000000000004` beside `0.3`.
fn first_bin_problem(
    bins: &[(Option<f64>, Option<f64>)],
) -> Option<(usize, &'static str, &'static str)> {
    let whole = |bin: &(Option<f64>, Option<f64>)| bin.0.zip(bin.1).filter(|(a, b)| b > a);
    let width = bins.iter().find_map(whole).map(|(a, b)| b - a);
    let slack = 0.000001 * width.unwrap_or(0.0);
    let mut before: (Option<f64>, Option<f64>) = (None, None);
    for (at, bin) in bins.iter().enumerate() {
        let (Some(a), Some(b)) = *bin else {
            return Some((at, "bin-unbounded", "has a bound that is not a number"));
        };
        if b <= a {
            return Some((at, "bin-empty", "ends at or before its start"));
        }
        if before.0.is_some_and(|start| a < start) {
            return Some((at, "bin-out-of-order", "starts before the bin ahead of it"));
        }
        if before.1.is_some_and(|end| a < end - slack) {
            return Some((at, "bin-overlapping", "overlaps the bin ahead of it"));
        }
        if width.is_some_and(|width| (b - a - width).abs() > slack) {
            return Some((at, "bin-unequal", "is not as wide as the first bin"));
        }
        before = *bin;
    }
    None
}

fn unordered_bins(
    spec: &crate::wire::ChartSpec,
    y_fields: &[String],
    rows: &[crate::canonical::JVal],
) -> Option<Refusal> {
    if spec.kind != ChartKind::Histogram {
        return None;
    }
    if y_fields.len() != 1 {
        return Some(too_many_series(y_fields.len(), 1));
    }
    let end = |row| bin_end_of(spec).and_then(|end| present_value_of(row, end));
    let bins: Vec<_> = rows
        .iter()
        .map(|row| (present_value_of(row, &spec.x_field), end(row)))
        .collect();
    let (at, code, problem) = first_bin_problem(&bins)?;
    let (bin, count) = (at + 1, rows.len());
    let why = format!(
        "bin {bin} of {count} {problem}; a histogram's bins are in order, do not overlap and \
         are all one width."
    );
    Some(refused(code, count, bin, why))
}

fn unplaced_instants(spec: &crate::wire::ChartSpec, read: &[LowerRow]) -> Option<Refusal> {
    if spec.x_scale != Some(ChartXScale::Instant) || !draws_time_axis(spec.kind, spec.x_scale) {
        return None;
    }
    let texts = read.iter().map(|r| r.category.as_str());
    let unplaced: Vec<&str> = texts
        .filter(|text| time_place(spec.x_scale, text).is_none())
        .collect();
    let first = match *unplaced.first()? {
        "" => "an empty cell".to_string(),
        text => format!("'{}'", clamp_text(SUMMARY_MAX_NAME_CHARS, text)),
    };
    let why = format!(
        "{first} is not a timestamp the time axis can place{}; write one as 2026-03-01T09:30Z.",
        and_others(unplaced.len())
    );
    Some(refused("not-an-instant", 0, unplaced.len(), why))
}

fn shares_below_zero(
    plotted: &[PlottedSeries],
    normalized: bool,
    read: &[LowerRow],
) -> Option<Refusal> {
    let shares = |r: &LowerRow| {
        let stacked = plotted.iter().zip(&r.values).filter(|(s, _)| s.stacked);
        stacked.filter(|(_, v)| v.is_some_and(|v| v < 0.0)).count()
    };
    let count: usize = read.iter().filter(|_| normalized).map(shares).sum();
    let values = match count {
        0 => return None,
        1 => "1 negative value".to_string(),
        _ => format!("{count} negative values"),
    };
    let why = format!("{values}; a share of a total has no meaning below zero.");
    Some(refused("negative-shares", 0, count, why))
}

/// A value at or below zero has no place on a logarithmic axis, and dropping it or drawing
/// it at the axis's foot would say something it does not.
fn non_positive_logarithms(
    spec: &crate::wire::ChartSpec,
    form: &ChartForm,
    plotted: &[PlottedSeries],
    read: &[LowerRow],
    released: impl Fn(usize, &str) -> Option<f64>,
) -> Option<Refusal> {
    let mut first: Option<String> = None;
    let mut count = 0;
    for s in plotted {
        let (scale, format) = if s.secondary {
            (&form.y2_scale, spec.y2_format.as_deref())
        } else {
            (&form.y_scale, spec.value_format.as_ref())
        };
        if !matches!(scale, Some(ChartYScale::Log10)) {
            continue;
        }
        let ends = s.interval.iter().flat_map(|i| [&i.low, &i.high]);
        let columns: Vec<&String> = [&s.field].into_iter().chain(ends).collect();
        for (i, row) in read.iter().enumerate() {
            for v in columns.iter().filter_map(|column| released(i, column)) {
                if v > 0.0 {
                    continue;
                }
                count += 1;
                first.get_or_insert_with(|| {
                    format!(
                        "'{}' holds {} at '{}'",
                        clamp_text(SUMMARY_MAX_NAME_CHARS, &s.words),
                        exact_value_text(format, v),
                        clamp_text(SUMMARY_MAX_NAME_CHARS, &row.category)
                    )
                });
            }
        }
    }
    let why = format!(
        "{}, and a logarithmic axis has no place for a value at or below zero{}.",
        first?,
        and_others(count)
    );
    Some(refused("non-positive-on-log", 0, count, why))
}

/// A chart within the caps, lowered with its spec's own declarations.
fn lower_admitted(
    spec: &crate::wire::ChartSpec,
    reading: &ChartReading,
    style: &ChartLowerStyle,
    measured: bool,
) -> (DrawingSpec, Option<LayoutMeasures>) {
    if let Some(read) = &reading.marks {
        let (drawing, measures) = marks::lower(spec, &reading.form, read, style);
        return (drawing, measured.then_some(measures));
    }
    if let Some(grid) = &reading.grid {
        let (drawing, measures) = heatmap::lower(spec, grid, style);
        return (drawing, measured.then_some(measures));
    }
    // The author's axis names, subtitle, legend placement, data labels, x
    // scale and annotations travel with the spec; each label crosses
    // UNRESOLVED, and every fallback is the lowering's.
    let scales = ValueScales {
        left: reading.form.y_scale.as_ref(),
        right: reading.form.y2_scale.as_ref(),
    };
    let categories: Vec<&str> = reading.rows.iter().map(|r| r.category.as_str()).collect();
    let handles = drawn_handles(spec, scales, &categories, |column, row| {
        let j = reading.y_fields.iter().position(|field| field == column)?;
        let read = &reading.rows[row];
        // A scatter's point stands at its x, and one with none is not drawn.
        let placed = spec.kind != ChartKind::Scatter || !read.x_value.is_nan();
        read.values[j].filter(|_| placed).map(|value| (j, value))
    });
    // Phase 3129 — a handle's own line is an annotation from here on.
    let mut annotations = spec.annotations.clone().unwrap_or_default();
    annotations.extend(handle_lines(&handles));
    let titles = ChartTitles {
        x_title: spec.x_title.as_ref(),
        y_title: spec.y_title.as_ref(),
        subtitle: spec.subtitle.as_deref(),
        legend_position: reading.form.legend_position,
        data_labels: spec.data_labels,
        x_scale: reading.form.x_scale,
        annotations: Some(&annotations),
    };
    let input = ChartInput {
        kind: spec.kind,
        x_field: &spec.x_field,
        plotted: &reading.plotted,
        normalized: reading.normalized,
        facts: &reading.facts,
        title: spec.title.as_ref(),
        titles: &titles,
        y2_title: spec.y2_title.as_deref(),
        value_format: spec.value_format.as_ref(),
        y2_format: spec.y2_format.as_deref(),
        style,
        form: &reading.form,
        handles: &handles,
        rows: &reading.rows,
    };
    lower_input(&input, measured)
}

// ═══ The layout diagnostics (Phase 3124) ════════════════════════════════════
//
// WIRE_FORMAT §3.6.46: each metric's formula, unit and rounding, and each
// threshold, reproduced from the reference host. The diagnostics OBSERVE: no mark
// moves for them, and none is computed unless `try_lower_with_diagnostics` asks.
// They are read from the records of the one pass that draws the chart, so the two
// cannot disagree.
//
// THEY DESCRIBE THE DRAWING THE CHART DECLARES. This host does not yet lower a
// horizontal bar or a facet grid, nor read the fields the data table
// below declines for the same reason; it draws such a chart without them. The
// measures of that drawing would be read as the chart's, so none are given: the
// answer is `NotLowered`.

/// The share of the canvas below which a plot is reported as starved.
const MINIMUM_PLOT_AREA_FRACTION: f64 = 0.2;

/// The degree of overplotting above which a scatter's marks are reported.
const MAXIMUM_OVERPLOT_RATIO: f64 = 0.25;

/// One breached threshold of a chart's layout: what a caller repairs from.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartLayoutFinding {
    /// The stable code naming what was breached, e.g. `x-labels-vertical`.
    pub code: &'static str,
    /// The threshold breached.
    pub threshold: f64,
    /// The value that breached it.
    pub value: f64,
}

/// What a chart's lowering measured of its own legibility.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartLayoutDiagnostics {
    /// Every breached threshold, in a fixed order; empty for a clean chart.
    pub findings: Vec<ChartLayoutFinding>,
    /// Legend entries below the canvas's bottom edge, where they are clipped.
    pub hidden_legend_entries: usize,
    /// Whether a declared top or bottom legend did not fit its band and is drawn
    /// as the right-hand column instead.
    pub legend_band_overflowed: bool,
    /// Where the legend is drawn; `None` when there is none.
    pub legend_placement: ChartLegendPosition,
    /// The share of a scatter's marks drawn in a square another mark already holds.
    pub overplot_ratio: f64,
    /// The plot rectangle's share of the canvas.
    pub plot_area_fraction: f64,
    /// Declared annotation labels that did not fit and are not drawn.
    pub suppressed_annotation_labels: usize,
    /// Declared data labels that did not fit and are not drawn.
    pub suppressed_data_labels: usize,
    /// Category labels drawn cut short.
    pub truncated_category_labels: usize,
    /// Legend labels drawn cut short.
    pub truncated_legend_labels: usize,
    /// Value and date tick labels drawn cut short.
    pub truncated_tick_labels: usize,
    /// The x labels' turn from horizontal, in degrees.
    pub x_label_degrees: f64,
    /// How the x labels are set: `horizontal`, `tilted`, `vertical`, or `none`
    /// when none is drawn.
    pub x_label_rung: &'static str,
    /// The data's x positions to one drawn label, rounded up.
    pub x_label_stride: usize,
}

/// Why a lowering refused: the cap's stable code, the limit it breached and the
/// magnitude observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartRefusal {
    /// The stable code of the refusal: `too-many-series`, or `negative-shares`.
    pub code: &'static str,
    /// The cap; 0 where the refusal is of the values themselves.
    pub limit: usize,
    /// What the chart held.
    pub observed: usize,
}

/// What [`try_lower_with_diagnostics`] answers. Every arm carries the drawing
/// [`lower_spec`] gives.
#[derive(Debug, Clone, PartialEq)]
pub enum ChartLowering {
    /// The chart lowered, and what the lowering measured.
    Lowered {
        /// The drawing.
        drawing: DrawingSpec,
        /// Its diagnostics.
        diagnostics: ChartLayoutDiagnostics,
    },
    /// A chart past a cost cap, or of shares holding a negative value: it has no layout
    /// to measure.
    Refused {
        /// The refusal drawing.
        drawing: DrawingSpec,
        /// Why.
        refusal: ChartRefusal,
    },
    /// A chart declaring something this host does not lower, drawn without it: a
    /// horizontal bar, a facet grid, or a field the lowering does not
    /// read. It carries no diagnostics.
    NotLowered {
        /// The drawing.
        drawing: DrawingSpec,
    },
}

/// A record of this section as canonical JSON.
fn canonical_record(members: Vec<(&str, crate::canonical::JVal)>) -> crate::canonical::JVal {
    crate::canonical::JVal::Obj(
        members
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

impl ChartLayoutDiagnostics {
    /// The diagnostics as canonical JSON, identical on every host.
    pub fn to_json(&self) -> String {
        use crate::canonical::JVal;
        let count = |n: usize| JVal::Num(n as f64);
        let word = |s: &str| JVal::Str(s.to_string());
        let findings = self
            .findings
            .iter()
            .map(|f| {
                canonical_record(vec![
                    ("code", word(f.code)),
                    ("threshold", JVal::Num(f.threshold)),
                    ("value", JVal::Num(f.value)),
                ])
            })
            .collect();
        crate::canonical::render_canonical(&canonical_record(vec![
            ("findings", JVal::Arr(findings)),
            ("hiddenLegendEntries", count(self.hidden_legend_entries)),
            (
                "legendBandOverflowed",
                JVal::Bool(self.legend_band_overflowed),
            ),
            ("legendPlacement", word(self.legend_placement.as_str())),
            ("overplotRatio", JVal::Num(self.overplot_ratio)),
            ("plotAreaFraction", JVal::Num(self.plot_area_fraction)),
            (
                "suppressedAnnotationLabels",
                count(self.suppressed_annotation_labels),
            ),
            ("suppressedDataLabels", count(self.suppressed_data_labels)),
            (
                "truncatedCategoryLabels",
                count(self.truncated_category_labels),
            ),
            ("truncatedLegendLabels", count(self.truncated_legend_labels)),
            ("truncatedTickLabels", count(self.truncated_tick_labels)),
            ("xLabelDegrees", JVal::Num(self.x_label_degrees)),
            ("xLabelRung", word(self.x_label_rung)),
            ("xLabelStride", count(self.x_label_stride)),
        ]))
    }
}

impl ChartRefusal {
    /// The refusal as canonical JSON, identical on every host.
    pub fn to_json(&self) -> String {
        use crate::canonical::JVal;
        let refusal = canonical_record(vec![
            ("code", JVal::Str(self.code.to_string())),
            ("limit", JVal::Num(self.limit as f64)),
            ("observed", JVal::Num(self.observed as f64)),
        ]);
        crate::canonical::render_canonical(&canonical_record(vec![("refusal", refusal)]))
    }
}

/// [`lower_spec`], and what that lowering measured of its own legibility
/// ([`ChartLowering`]): the same drawing from the same one pass.
pub fn try_lower_with_diagnostics(
    spec: &crate::wire::ChartSpec,
    rows: &[crate::canonical::JVal],
    style: &ChartLowerStyle,
) -> ChartLowering {
    let reading = read_chart(spec, rows);
    if let Some((refusal, why)) = &reading.refusal {
        return ChartLowering::Refused {
            drawing: refusal_drawing(spec.title.as_ref(), why),
            refusal: refusal.clone(),
        };
    }
    let lowers_all_of_it =
        !declares_an_unread_field(spec, &reading) && !declares_an_unread_layout(spec, &reading);
    match lower_admitted(spec, &reading, style, lowers_all_of_it) {
        (drawing, Some(measures)) => ChartLowering::Lowered {
            drawing,
            diagnostics: diagnostics_of(&measures),
        },
        (drawing, None) => ChartLowering::NotLowered { drawing },
    }
}

/// Whether a chart declares, where it applies, a layout this host does not lower: a
/// horizontal Bar over a category axis whose every series is a bar on the left axis, or a
/// facet grid (WIRE_FORMAT §3.6.43, §3.6.47).
fn declares_an_unread_layout(spec: &crate::wire::ChartSpec, reading: &ChartReading) -> bool {
    let bar = matches!(spec.kind, ChartKind::Bar);
    let all_bars = reading
        .plotted
        .iter()
        .all(|s| s.kind == ChartSeriesKind::Bar && !s.secondary);
    let horizontal = matches!(spec.orientation, crate::wire::Orientation::Horizontal);
    let faceting_kind = bar
        || matches!(
            spec.kind,
            ChartKind::Line | ChartKind::Area | ChartKind::Scatter
        );
    (bar && horizontal && all_bars && !is_time_scale(spec.x_scale))
        || (faceting_kind && spec.facet_field.is_some())
}

/// What one lowering measured of its own picture, before any threshold.
#[derive(Debug, Clone, Default)]
struct LayoutMeasures {
    /// The turn of the x labels, or `None` when none is drawn.
    x_label_degrees: Option<f64>,
    x_label_stride: usize,
    truncated_category_labels: usize,
    truncated_tick_labels: usize,
    truncated_legend_labels: usize,
    suppressed_data_labels: usize,
    suppressed_annotation_labels: usize,
    /// The series whose names were to stand at the ends of their lines and are in the
    /// legend instead.
    unplaced_series_labels: usize,
    legend_placement: Option<ChartLegendPosition>,
    legend_band_overflow: Option<(f64, f64)>,
    hidden_legend_entries: usize,
    /// The plot rectangle's area, in square canvas units.
    plot_units: f64,
    scatter_marks: usize,
    scatter_cells: usize,
    /// The rows that name no region of a map.
    unmatched_rows: usize,
}

/// The data labels `Ends` declares: a value per bar, a total per stack (none for a stack
/// of shares, which ends at 100%), the last value of each line or area.
fn declared_data_labels(input: &ChartInput<'_>, data: &SeriesData<'_>) -> usize {
    if input.titles.data_labels != Some(ChartDataLabels::Ends) || !draws_series(input.kind) {
        return 0;
    }
    let ends = data.plotted.iter().zip(&data.spans).filter(|(s, spans)| {
        s.kind != ChartSeriesKind::Bar && matches!(spans.last(), Some(Some(_)))
    });
    bar_caps(data).len() + ends.count()
}

/// The annotation labels a chart declares: one per labelled annotation that
/// resolves to a place on it.
fn declared_annotation_labels(data: &SeriesData<'_>, x_axis: &CategoryAxis<'_>) -> usize {
    let lines = data.reference_lines.iter().map(|(_, label)| label);
    let value_bands = data.value_bands.iter().map(|(_, _, _, label)| label);
    let markers = x_axis.event_markers.iter().map(|(_, label)| label);
    let x_bands = x_axis.x_bands.iter().map(|(_, _, _, label)| label);
    let lines_x = data.reference_lines_x.iter().map(|(_, label)| label);
    lines
        .chain(lines_x)
        .chain(value_bands)
        .chain(markers)
        .chain(x_bands)
        .filter(|label| label.is_some())
        .count()
}

/// The scatter marks and the squares they occupy: the canvas is divided into
/// squares one point across, and each mark is counted in the square its centre is
/// in, so the cost is one step a mark.
fn scatter_occupancy(shapes: &[Shape]) -> (usize, usize) {
    let side = 2.0 * SCATTER_POINT_RADIUS;
    let squares: Vec<(i64, i64)> = shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::Circle { cx, cy, .. } => {
                Some(((cx / side).floor() as i64, (cy / side).floor() as i64))
            }
            _ => None,
        })
        .collect();
    let occupied: std::collections::HashSet<(i64, i64)> = squares.iter().copied().collect();
    (squares.len(), occupied.len())
}

/// How many labels are drawn as something other than their text.
fn truncated_count<A: AsRef<str>, D: AsRef<str>>(
    authored: impl IntoIterator<Item = A>,
    drawn: impl IntoIterator<Item = D>,
) -> usize {
    authored
        .into_iter()
        .zip(drawn)
        .filter(|(a, d)| a.as_ref() != d.as_ref())
        .count()
}

/// What the stages measured. Read only when the caller asked.
#[allow(clippy::too_many_arguments)]
fn layout_measures(
    input: &ChartInput<'_>,
    data: &SeriesData<'_>,
    v_axis: &ValueAxis,
    x_axis: &CategoryAxis<'_>,
    frm: &Frame,
    legend_box: &LegendLayout,
    plot: &PlotArea,
    series_shapes: &[Shape],
    data_labels: usize,
    annotation_labels: usize,
) -> LayoutMeasures {
    let hidden = (0..legend_box.legend_texts.len())
        .filter(|&j| {
            legend_box.legend_pos == ChartLegendPosition::Right
                && plot.plot_y0 + LEGEND_ROW_PITCH_Y * j as f64 + LEGEND_SWATCH_SIZE > H
        })
        .count();
    let shared = LayoutMeasures {
        truncated_legend_labels: truncated_count(
            legend_box.legend_entries.iter().map(|(_, t)| t),
            &legend_box.legend_texts,
        ),
        suppressed_data_labels: declared_data_labels(input, data) - data_labels,
        suppressed_annotation_labels: declared_annotation_labels(data, x_axis) - annotation_labels,
        legend_placement: Some(legend_box.legend_pos),
        legend_band_overflow: legend_box.band_overflow,
        hidden_legend_entries: hidden,
        plot_units: plot.plot_w.max(0.0) * plot.plot_h.max(0.0),
        ..LayoutMeasures::default()
    };
    // Polar: no axis is drawn, and its categories are its legend's entries.
    if data.is_pie {
        return shared;
    }
    let left_ticks = truncated_count(
        v_axis.ticks.iter().map(|&t| v_axis.tick_text(t)),
        v_axis.ticks.iter().map(|&t| frm.tick_label_text(v_axis, t)),
    );
    let right_ticks = v_axis.right.as_ref().map_or(0, |right| {
        truncated_count(
            right.ticks.iter().map(|&t| right.tick_text(t)),
            right
                .ticks
                .iter()
                .map(|&t| frm.y2_tick_label_text(right, t)),
        )
    });
    let value_ticks = left_ticks + right_ticks;
    if !x_axis.is_continuous_x {
        return LayoutMeasures {
            x_label_degrees: (data.n > 0).then_some(plot.tilt_degrees),
            x_label_stride: data.n.min(1),
            truncated_category_labels: truncated_count(&data.categories, &plot.x_label_texts),
            truncated_tick_labels: value_ticks,
            ..shared
        };
    }
    let ticks = if plot.x_days.is_empty() {
        x_axis.x_ticks.len()
    } else {
        let labels = plot.x_label_texts.iter();
        labels.filter(|text| !text.is_empty()).count()
    };
    let positions: std::collections::HashSet<u64> = x_axis
        .x_values
        .iter()
        .filter(|x| !x.is_nan())
        // `+ 0.0` so that the two zeros are one position.
        .map(|x| (x + 0.0).to_bits())
        .collect();
    let (scatter_marks, scatter_cells) = if matches!(input.kind, ChartKind::Scatter) {
        scatter_occupancy(series_shapes)
    } else {
        (0, 0)
    };
    LayoutMeasures {
        x_label_degrees: (ticks > 0).then_some(plot.tilt_degrees),
        x_label_stride: match ticks {
            0 => 0,
            _ if x_axis.is_temporal => positions.len().div_ceil(ticks).max(1),
            _ => 1,
        },
        truncated_tick_labels: value_ticks
            + truncated_count(&plot.x_labels_authored, &plot.x_label_texts),
        scatter_marks,
        scatter_cells,
        ..shared
    }
}

/// Round to four decimals, half up: the rounding of the two ratios.
fn r4(x: f64) -> f64 {
    (x * 10000.0 + 0.5).floor() / 10000.0
}

/// The diagnostics of a chart measured on the shipped canvas.
fn diagnostics_of(m: &LayoutMeasures) -> ChartLayoutDiagnostics {
    let degrees = m.x_label_degrees.unwrap_or(0.0);
    let plot_area_fraction = r4(m.plot_units / (W * H));
    let overplot_ratio = if m.scatter_marks == 0 {
        0.0
    } else {
        r4((m.scatter_marks - m.scatter_cells) as f64 / m.scatter_marks as f64)
    };

    let counted = |code, n: usize| (code, 0.0, n as f64);
    let above = [
        ("x-labels-vertical", LABEL_TILT_DEGREES, degrees),
        counted("category-labels-truncated", m.truncated_category_labels),
        counted("tick-labels-truncated", m.truncated_tick_labels),
        counted("legend-labels-truncated", m.truncated_legend_labels),
        counted("data-labels-suppressed", m.suppressed_data_labels),
        counted(
            "annotation-labels-suppressed",
            m.suppressed_annotation_labels,
        ),
    ];
    let finding = |(code, threshold, value)| ChartLayoutFinding {
        code,
        threshold,
        value,
    };
    let mut findings: Vec<ChartLayoutFinding> = above
        .into_iter()
        .filter(|(_, threshold, value)| value > threshold)
        .map(finding)
        .collect();
    if let Some((packed, available)) = m.legend_band_overflow {
        findings.push(finding((
            "legend-band-overflowed",
            r2(available),
            r2(packed),
        )));
    }
    if m.hidden_legend_entries > 0 {
        findings.push(finding(counted(
            "legend-entries-hidden",
            m.hidden_legend_entries,
        )));
    }
    if m.unplaced_series_labels > 0 {
        findings.push(finding(counted(
            "series-labels-unplaced",
            m.unplaced_series_labels,
        )));
    }
    if plot_area_fraction < MINIMUM_PLOT_AREA_FRACTION {
        findings.push(finding((
            "plot-area-starved",
            MINIMUM_PLOT_AREA_FRACTION,
            plot_area_fraction,
        )));
    }
    if overplot_ratio > MAXIMUM_OVERPLOT_RATIO {
        findings.push(finding((
            "scatter-overplotted",
            MAXIMUM_OVERPLOT_RATIO,
            overplot_ratio,
        )));
    }
    if m.unmatched_rows > 0 {
        findings.push(finding(counted("rows-unmatched", m.unmatched_rows)));
    }

    ChartLayoutDiagnostics {
        findings,
        hidden_legend_entries: m.hidden_legend_entries,
        legend_band_overflowed: m.legend_band_overflow.is_some(),
        legend_placement: m.legend_placement.unwrap_or(ChartLegendPosition::None),
        overplot_ratio,
        plot_area_fraction,
        suppressed_annotation_labels: m.suppressed_annotation_labels,
        suppressed_data_labels: m.suppressed_data_labels,
        truncated_category_labels: m.truncated_category_labels,
        truncated_legend_labels: m.truncated_legend_labels,
        truncated_tick_labels: m.truncated_tick_labels,
        x_label_degrees: degrees,
        x_label_rung: match m.x_label_degrees {
            None => "none",
            Some(d) if d <= 0.0 => "horizontal",
            Some(d) if d < VERTICAL_TILT_DEGREES => "tilted",
            Some(_) => "vertical",
        },
        x_label_stride: m.x_label_stride,
    }
}

// ═══ The data-table alternative (Phase 2804) ════════════════════════════════
//
// The Rust twin of the reference host's `Charts.tableModel` (Phase 2776). A
// lowered chart is an image to assistive technology: `role="img"` with a title
// and a summary. The summary is not the data. This is the data: beside the
// drawing, the values its marks were drawn from as a table, which the server
// renderer offers behind a "View as table" disclosure the drawing names in
// `aria-details`.
//
// WHAT A TABLE HOLDS — the reference's lowering rule, pinned for every host by
// the corpus's `chart-lowering/table-model/` goldens: the caption is the chart's
// `title`, carried unresolved, or a `Literal` minted from its kind ("Bar chart
// data"); one column per plotted field under its declared name, the x field
// first; one row per plotted row; each value cell the hover tip's exact readout
// through the declared `value_format`, a missing value an empty cell (never a
// zero for a value that is not there). The cost caps apply: a chart with too many
// rows or too many series offers no table, nor does a chart with no rows; past
// `TABLE_ROW_LIMIT` rows the table holds the first that many and states how many
// there were. A chart refused for what its rows hold keeps its table (Phase 3130,
// D95): there is no picture, so the values are all the reader has.
//
// THE TABLE IS THE DRAWING'S VALUES, so this host offers one only for a chart
// whose every plotted field this lowering reads. It does not yet read the
// interval, size, path and sort channels (Phase 2654). A chart declaring one of
// those where it applies is drawn here without it, and a table built by the
// reference's rule would then state values, or an order, that this host's drawing
// does not. Such a chart offers no table.

/// The most rows a chart's data table holds: the bound grid's limit.
pub const TABLE_ROW_LIMIT: usize = 1000;

/// The reference host's point cap (`ChartLimits.defaults`); its series cap is
/// [`MAX_SERIES`].
const TABLE_MAX_POINTS: usize = 10_000;

/// A chart's data table: what the server renderer draws behind the disclosure.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartTable {
    /// The chart's `title`, unresolved, or a `Literal` minted from its kind.
    pub caption: TextSource,
    /// One header per plotted field, in its declared name.
    pub columns: Vec<String>,
    /// One row per plotted row, in draw order; at most [`TABLE_ROW_LIMIT`].
    pub rows: Vec<Vec<String>>,
    /// How many rows the chart plotted — more than `rows` holds past the limit.
    pub row_count: usize,
}

/// Whether a chart declares, where it applies, a field this lowering does not
/// read (see the section comment): such a chart offers no table.
fn declares_an_unread_field(spec: &crate::wire::ChartSpec, reading: &ChartReading) -> bool {
    let sortable_kind = matches!(
        spec.kind,
        ChartKind::Bar | ChartKind::Line | ChartKind::Area | ChartKind::Pie | ChartKind::Donut
    );
    let scatter = matches!(spec.kind, ChartKind::Scatter);
    is_promoted_kind(spec.kind)
        || (reading.refusal.is_none() && reading.plotted.iter().any(|s| s.interval.is_some()))
        || (scatter && (spec.size_field.is_some() || spec.path_field.is_some()))
        || (spec.sort_by.is_some() && sortable_kind && !is_time_scale(spec.x_scale))
}

/// A row's PRESENT value at `field`: a finite number, a boolean as 1 or 0, else
/// none — the reference's `presentValueOf`.
fn present_value_of(row: &crate::canonical::JVal, field: &str) -> Option<f64> {
    use crate::canonical::JVal;
    match row.field(field) {
        Some(JVal::Num(v)) if v.is_finite() => Some(*v),
        Some(JVal::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// The data-table alternative of a chart over its resolved rows, or `None` when
/// there are none to read: no rows, more rows or series than the caps allow, or one
/// whose plotted fields this lowering does not all read.
pub fn table_model(
    spec: &crate::wire::ChartSpec,
    rows: &[crate::canonical::JVal],
) -> Option<ChartTable> {
    table_of_read(spec, rows, &read_chart(spec, rows))
}

/// The data table of a chart read once ([`read_chart`]) over the same `rows`:
/// [`table_model`]'s value.
pub fn table_of_read(
    spec: &crate::wire::ChartSpec,
    rows: &[crate::canonical::JVal],
    reading: &ChartReading,
) -> Option<ChartTable> {
    if rows.is_empty() || rows.len() > TABLE_MAX_POINTS {
        return None;
    }
    if reading.y_fields.len() > MAX_SERIES || declares_an_unread_field(spec, reading) {
        return None;
    }
    let plotted = &reading.plotted;
    let caption = spec.title.clone().unwrap_or_else(|| {
        let words = summary_kind_words(spec.kind, reading.normalized, plotted);
        TextSource::Literal(format!("{words} data"))
    });
    if draws_marks(spec.kind) {
        return Some(marks::table(spec, rows, caption));
    }
    if let Some(grid) = &reading.grid {
        return Some(heatmap::table(spec, grid, caption));
    }
    let bin_end = bin_end_of(spec);
    let mut columns = Vec::with_capacity(plotted.len() + 2);
    columns.push(spec.x_field.clone());
    columns.extend(bin_end.cloned());
    // Phase 3126 — each series is headed in the words the legend uses, and its values are
    // the rows' own (never a share of a total) in its own axis's format; a series' interval
    // follows it, under its columns' names.
    let mut values: Vec<(&str, Option<&Format>)> = Vec::with_capacity(plotted.len());
    for s in plotted {
        let format = if s.secondary {
            spec.y2_format.as_deref()
        } else {
            spec.value_format.as_ref()
        };
        columns.push(s.words.clone());
        values.push((&s.field, format));
        for end in s.interval.iter().flat_map(|i| [&i.low, &i.high]) {
            columns.push(end.clone());
            values.push((end, format));
        }
    }
    let table_rows = rows
        .iter()
        .zip(&reading.rows)
        .take(TABLE_ROW_LIMIT)
        .map(|(row, read)| {
            let mut cells = Vec::with_capacity(columns.len());
            cells.push(read.category.clone());
            cells.extend(bin_end.map(|end| text_of(row, end)));
            let withheld = withheld_row(spec, row);
            cells.extend(values.iter().map(|&(column, format)| {
                if withheld {
                    return WITHHELD_WORD.to_string();
                }
                present_value_of(row, column)
                    .map_or_else(String::new, |v| exact_value_text(format, v))
            }));
            cells
        })
        .collect();
    Some(ChartTable {
        caption,
        columns,
        rows: table_rows,
        row_count: rows.len(),
    })
}

#[cfg(test)]
mod extent_tests {
    use super::{reference_max, reference_min};

    /// The reference host computes a chart's value extent with `List.min` /
    /// `List.max`, whose float comparisons make every test against NaN false. This
    /// file used `fold(f64::INFINITY, f64::min)`, which does neither of those
    /// things, and the two agree on every series that carries no NaN — which is
    /// why nothing caught it.
    ///
    /// These pin the three cases that separate them.
    #[test]
    fn a_nan_at_the_head_survives_as_the_extent() {
        // `f64::min` would have DISCARDED it and answered 1.0.
        assert!(reference_min(&[f64::NAN, 1.0, 3.0]).unwrap().is_nan());
        assert!(reference_max(&[f64::NAN, 1.0, 3.0]).unwrap().is_nan());
    }

    #[test]
    fn a_nan_after_the_head_does_not_displace_what_is_there() {
        // Both readings agree here — recorded so a "fix" that propagated every NaN
        // is seen to be a different behaviour rather than a tidier one.
        assert_eq!(reference_min(&[1.0, f64::NAN, 3.0]), Some(1.0));
        assert_eq!(reference_max(&[1.0, f64::NAN, 3.0]), Some(3.0));
    }

    #[test]
    fn an_all_nan_series_does_not_lower_to_an_inverted_infinite_domain() {
        // The seeded fold answered +inf for the minimum and -inf for the maximum:
        // an inverted domain nothing downstream refuses, which then renders.
        assert!(reference_min(&[f64::NAN, f64::NAN]).unwrap().is_nan());
        assert!(reference_max(&[f64::NAN, f64::NAN]).unwrap().is_nan());
    }

    #[test]
    fn an_empty_series_has_no_extent_rather_than_an_infinite_one() {
        // The reference throws here; both call sites guard emptiness with their own
        // value before asking, so `None` is what keeps that guard the only one.
        assert_eq!(reference_min(&[]), None);
        assert_eq!(reference_max(&[]), None);
    }

    #[test]
    fn an_ordinary_series_is_unaffected() {
        // Verify the probe: the three tests above would pass on a function that
        // answered NaN for everything.
        assert_eq!(reference_min(&[3.0, -1.0, 2.0]), Some(-1.0));
        assert_eq!(reference_max(&[3.0, -1.0, 2.0]), Some(3.0));
        assert_eq!(reference_min(&[7.5]), Some(7.5));
        assert_eq!(reference_max(&[7.5]), Some(7.5));
    }
}
