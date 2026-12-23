//! What the rows of a `BoxPlot`, a `RangeBar`, a `Treemap`, a `Sankey` (Phase 3130, D95) and a
//! `Choropleth` (Phase 3131, D96) hold, the twin of the reference host's `ChartMarks`.
//!
//! The pre-emit validator reads the rows it can see and the lowering every row it is given, so a
//! chart is refused in the same words before emission and at the drawing. A refusal's words
//! follow "the chart". A withheld row's values are read by nothing here: it says that it is
//! there.

use super::{
    SUMMARY_MAX_NAME_CHARS, clamp_text,
    geometry::{ring_box, sum_of},
    present_value_of, temporal, text_of, withheld_row,
};
use crate::canonical::{JVal, ordinal_cmp};
use crate::wire::{ChartKind, ChartRegion, ChartSpec, ChartYScale, TextSource};
use std::collections::HashMap;

// ── The columns a chart names ────────────────────────────────────────────────

/// Whether a kind is drawn from what its rows hold rather than a value a category.
pub(crate) const fn draws_marks(kind: ChartKind) -> bool {
    matches!(
        kind,
        ChartKind::BoxPlot
            | ChartKind::RangeBar
            | ChartKind::Treemap
            | ChartKind::Sankey
            | ChartKind::Choropleth
    )
}

/// Whether a range bar's two ends are dates or instants: its value axis is declared so, as an x
/// axis is by `xScale`.
pub(crate) fn ends_on_time(spec: &ChartSpec) -> bool {
    spec.kind == ChartKind::RangeBar
        && matches!(
            spec.y_scale,
            Some(ChartYScale::Temporal | ChartYScale::Instant)
        )
}

/// The columns that say which mark a row is, in the order a table reads them: a withheld row
/// still says these.
pub(super) fn mark_names(spec: &ChartSpec) -> Vec<&String> {
    match spec.kind {
        ChartKind::Treemap => spec.group_field.iter().chain([&spec.x_field]).collect(),
        ChartKind::Sankey => [&spec.x_field]
            .into_iter()
            .chain(spec.y_fields.first())
            .collect(),
        _ => vec![&spec.x_field],
    }
}

/// The columns that hold what a mark is worth, in the same order.
pub(super) fn mark_values(spec: &ChartSpec) -> Vec<&String> {
    match spec.kind {
        ChartKind::Sankey => spec.y_fields.iter().skip(1).collect(),
        ChartKind::BoxPlot => spec.y_fields.iter().chain(&spec.outlier_field).collect(),
        _ => spec.y_fields.iter().collect(),
    }
}

/// What is wrong with the columns one of the five names, or `None`. A chart that states
/// `series` before emission is refused for those, and may name any number of columns.
pub(crate) fn mark_field_problem(spec: &ChartSpec) -> Option<String> {
    columns_problem(spec).filter(|_| spec.series.is_none())
}

fn columns_problem(spec: &ChartSpec) -> Option<String> {
    let (reads, what) = match spec.kind {
        ChartKind::BoxPlot => (
            5,
            "a box is five numbers, so name the columns of its lowest value, first quartile, \
             median, third quartile and highest, in that order",
        ),
        ChartKind::RangeBar => (
            2,
            "a span has two ends, so name the columns of its start and its end, in that order",
        ),
        ChartKind::Treemap => (
            1,
            "a tile has one size, so name the one column that holds its value",
        ),
        ChartKind::Sankey => (
            2,
            "a flow has an end and a size, so name the columns of its target and its value, in \
             that order",
        ),
        ChartKind::Choropleth => (
            1,
            "a region has one fill, so name the one column that holds its value",
        ),
        _ => return None,
    };
    let named = spec.y_fields.len();
    let columns = if named == 1 { "column" } else { "columns" };
    (named != reads).then(|| format!("names {named} value {columns}; {what}"))
}

// ── What the rows hold ───────────────────────────────────────────────────────

/// What a mark says of the row it is drawn from.
#[derive(Debug, Clone)]
pub(super) struct Outlier {
    pub value: f64,
    pub text: String,
    /// The fact of its row, unless the group's box has said it.
    pub fact: Option<String>,
}

/// One of a box plot's groups: its five numbers, lowest to highest, and its outliers.
#[derive(Debug, Clone)]
pub(super) struct Group {
    pub name: String,
    pub five: Option<[f64; 5]>,
    pub fact: Option<String>,
    pub outliers: Vec<Outlier>,
    /// A row of the group is withheld, so nothing of the group is drawn: what is left of it
    /// would say something of what is not.
    pub withheld: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Span {
    pub start: f64,
    pub end: f64,
    pub start_text: String,
    pub end_text: String,
    pub fact: Option<String>,
}

/// One name's spans, in the order the rows give them, and how many of its rows are withheld.
#[derive(Debug, Clone)]
pub(super) struct Lane {
    pub name: String,
    pub spans: Vec<Span>,
    pub withheld: usize,
}

#[derive(Debug, Clone)]
pub(super) struct Tile {
    pub group: String,
    pub label: String,
    pub value: f64,
    pub fact: Option<String>,
}

/// Every row from one node to another, as the one ribbon they are. It is a fact where it is
/// one row's.
#[derive(Debug, Clone)]
pub(super) struct Flow {
    pub source: String,
    pub target: String,
    pub value: f64,
    pub fact: Option<String>,
}

/// What a map's row says of one of its regions, which `ChartSpec::regions` holds at the same
/// place.
#[derive(Debug, Clone)]
pub(super) struct Place {
    /// The region in words: its label where that is literal text, else its key.
    pub name: String,
    /// The row's value; `None` where there is no row, or it holds none or is withheld.
    pub value: Option<f64>,
    pub fact: Option<String>,
    pub withheld: bool,
}

#[derive(Debug, Clone)]
pub(super) enum MarkRows {
    /// A box plot's groups, and how many rows hold too little to draw.
    Groups {
        groups: Vec<Group>,
        incomplete: usize,
    },
    /// A range bar's lanes, and how many rows are missing an end.
    Lanes { lanes: Vec<Lane>, incomplete: usize },
    /// A treemap's tiles; its withheld rows; and its rows of zero or of no value, which are
    /// tiles of no size.
    Tiles {
        tiles: Vec<Tile>,
        withheld: usize,
        empty: usize,
    },
    /// A flow diagram's ribbons; the flows a withheld row belongs to, which are not drawn; and
    /// its rows of no size.
    Flows {
        flows: Vec<Flow>,
        withheld: Vec<(String, String)>,
        empty: usize,
    },
    /// A map's regions, in the document's order, and how many rows name none of them.
    Places {
        places: Vec<Place>,
        unmatched: usize,
    },
}

fn quoted(name: &str) -> String {
    format!("'{}'", clamp_text(SUMMARY_MAX_NAME_CHARS, name))
}

/// Rows under their keys, the keys in the order they first appear.
fn grouped<'a, K: std::hash::Hash + Eq + Clone>(
    rows: &[&'a JVal],
    key: impl Fn(&JVal) -> K,
) -> Vec<(K, Vec<&'a JVal>)> {
    let mut places: HashMap<K, usize> = HashMap::new();
    let mut groups: Vec<(K, Vec<&JVal>)> = Vec::new();
    for &row in rows {
        let own = key(row);
        let place = *places.entry(own.clone()).or_insert(groups.len());
        match groups.get_mut(place) {
            Some((_, held)) => held.push(row),
            None => groups.push((own, vec![row])),
        }
    }
    groups
}

/// The fact a row's mark is drawn from: its cell in the fact column, and none where that is
/// empty.
fn fact_of(spec: &ChartSpec, row: &JVal) -> Option<String> {
    let fact = text_of(row, spec.fact_field.as_ref()?);
    (!fact.is_empty()).then_some(fact)
}

fn groups_of(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    let five_of = |row: &JVal| -> Option<[f64; 5]> {
        let five = spec.y_fields.iter().map(|f| present_value_of(row, f));
        five.collect::<Option<Vec<f64>>>()?.try_into().ok()
    };
    let mut groups = Vec::new();
    let mut incomplete = 0;
    for (name, held) in grouped(rows, |row| text_of(row, &spec.x_field)) {
        let mut boxes: Vec<([f64; 5], Option<String>)> = Vec::new();
        let mut outliers = Vec::new();
        let mut withheld = false;
        for row in held {
            if withheld_row(spec, row) {
                withheld = true;
                continue;
            }
            let five = five_of(row);
            let far = spec.outlier_field.as_ref().and_then(|column| {
                let value = present_value_of(row, column)?;
                Some(Outlier {
                    value,
                    text: text_of(row, column),
                    fact: fact_of(spec, row).filter(|_| five.is_none()),
                })
            });
            incomplete += usize::from(five.is_none() && far.is_none());
            boxes.extend(five.map(|five| (five, fact_of(spec, row))));
            outliers.extend(far);
        }
        if boxes.len() > 1 {
            return Err(format!(
                "has {} boxes for {}; a group has one, so give each its own name",
                boxes.len(),
                quoted(&name)
            ));
        }
        let (five, fact) = boxes.pop().unzip();
        if five.is_some_and(|five| five.windows(2).any(|pair| pair[0] > pair[1])) {
            return Err(format!(
                "has a box for {} whose five numbers are not in order; they run from lowest to \
                 highest",
                quoted(&name)
            ));
        }
        groups.push(Group {
            name,
            five: five.filter(|_| !withheld),
            fact: fact.flatten(),
            outliers: if withheld { Vec::new() } else { outliers },
            withheld,
        });
    }
    Ok(MarkRows::Groups { groups, incomplete })
}

/// Where a range bar's end stands on its axis: a number, a day, or a millisecond.
fn end_of(spec: &ChartSpec, row: &JVal, column: &str) -> Option<f64> {
    match spec.y_scale {
        Some(ChartYScale::Instant) => {
            temporal::try_parse_instant(&text_of(row, column)).map(|at| at as f64)
        }
        Some(ChartYScale::Temporal) => {
            temporal::try_parse_day(&text_of(row, column)).map(|at| at as f64)
        }
        _ => present_value_of(row, column),
    }
}

/// A row's span, or `None` where it is missing an end.
fn span_of(
    spec: &ChartSpec,
    row: &JVal,
    [from, till]: [&String; 2],
) -> Result<Option<Span>, String> {
    let (start_text, end_text) = (text_of(row, from), text_of(row, till));
    let (start, end) = (end_of(spec, row, from), end_of(spec, row, till));
    let name = || quoted(&text_of(row, &spec.x_field));
    for (at, cell) in [(start, &start_text), (end, &end_text)] {
        if at.is_none() && !cell.is_empty() && ends_on_time(spec) {
            let example = if spec.y_scale == Some(ChartYScale::Instant) {
                "a timestamp such as 2026-03-01T09:30Z"
            } else {
                "a date such as 2026-03-01"
            };
            return Err(format!(
                "has a span for {} with an end at {}, which is not {example}",
                name(),
                quoted(cell)
            ));
        }
    }
    let Some((start, end)) = start.zip(end) else {
        return Ok(None);
    };
    if start > end {
        return Err(format!(
            "has a span for {} that ends at {end_text}, before it starts at {start_text}",
            name()
        ));
    }
    Ok(Some(Span {
        start,
        end,
        start_text,
        end_text,
        fact: fact_of(spec, row),
    }))
}

fn lanes_of(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    let [from, till] = &spec.y_fields[..] else {
        return Ok(MarkRows::Lanes {
            lanes: Vec::new(),
            incomplete: 0,
        });
    };
    // The first wrong row is said, whichever lane it is in.
    let mut spans = Vec::with_capacity(rows.len());
    for row in rows {
        spans.push(match withheld_row(spec, row) {
            true => None,
            false => Some(span_of(spec, row, [from, till])?),
        });
    }
    let incomplete = spans
        .iter()
        .filter(|span| matches!(span, Some(None)))
        .count();
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut lanes: Vec<Lane> = Vec::new();
    for (row, span) in rows.iter().zip(spans) {
        let name = text_of(row, &spec.x_field);
        let place = *places.entry(name.clone()).or_insert(lanes.len());
        if place == lanes.len() {
            lanes.push(Lane {
                name,
                spans: Vec::new(),
                withheld: 0,
            });
        }
        match span {
            None => lanes[place].withheld += 1,
            Some(span) => lanes[place].spans.extend(span),
        }
    }
    Ok(MarkRows::Lanes { lanes, incomplete })
}

fn tiles_of(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    let value_field = spec.y_fields.first().map_or("", String::as_str);
    let (mut withheld, mut empty) = (0, 0);
    let mut tiles = Vec::new();
    for row in rows {
        if withheld_row(spec, row) {
            withheld += 1;
            continue;
        }
        let label = text_of(row, &spec.x_field);
        let value = present_value_of(row, value_field).unwrap_or(0.0);
        if value < 0.0 {
            return Err(format!(
                "holds the negative value {} for {}; a tile's area has no meaning below zero",
                text_of(row, value_field),
                quoted(&label)
            ));
        }
        if value > 0.0 {
            let group = spec.group_field.as_ref();
            tiles.push(Tile {
                group: group.map_or_else(String::new, |column| text_of(row, column)),
                label,
                value,
                fact: fact_of(spec, row),
            });
        } else {
            empty += 1;
        }
    }
    Ok(MarkRows::Tiles {
        tiles,
        withheld,
        empty,
    })
}

/// The most nodes of a circle a refusal names.
const CIRCLE_NAMES: usize = 8;

/// The nodes flows run between, in the order the flows first name them, and each flow's two
/// ends among them.
pub(super) fn flow_nodes<'a>(flows: &'a [Flow]) -> (Vec<&'a str>, Vec<(usize, usize)>) {
    let mut places: HashMap<&str, usize> = HashMap::new();
    let mut names: Vec<&str> = Vec::new();
    let mut ends = Vec::with_capacity(flows.len());
    for flow in flows {
        let mut place = |name: &'a str| {
            *places.entry(name).or_insert_with(|| {
                names.push(name);
                names.len() - 1
            })
        };
        ends.push((place(&flow.source), place(&flow.target)));
    }
    (names, ends)
}

/// Takes away every node no flow of what is left enters: `onward` leads out of each node, and
/// `entered` counts the flows into it that are left.
fn peel(left: &mut [bool], onward: &[Vec<usize>], back: &[Vec<usize>]) {
    let mut enters: Vec<usize> = back
        .iter()
        .map(|from| from.iter().filter(|&&n| left[n]).count())
        .collect();
    let mut waiting: Vec<usize> = Vec::new();
    for (node, count) in enters.iter().enumerate() {
        if left[node] && *count == 0 {
            waiting.push(node);
        }
    }
    while let Some(node) = waiting.pop() {
        left[node] = false;
        for &following in &onward[node] {
            if left[following] {
                enters[following] -= 1;
                if enters[following] == 0 {
                    waiting.push(following);
                }
            }
        }
    }
}

/// The nodes of one circle of flows, in the order they are gone round, or none. It is the same
/// circle whatever order the flows come in: of the nodes that lie on one or between two, the
/// walk starts at the first by name and takes the first by name at every step. In time linear
/// in the flows.
fn circle_of(flows: &[Flow]) -> Vec<&str> {
    let (names, ends) = flow_nodes(flows);
    let mut onward: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
    let mut back: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
    for &(source, target) in &ends {
        onward[source].push(target);
        back[target].push(source);
    }
    let mut left = vec![true; names.len()];
    peel(&mut left, &onward, &back);
    peel(&mut left, &back, &onward);
    let first = |nodes: &mut dyn Iterator<Item = usize>| {
        nodes
            .filter(|&node| left[node])
            .min_by(|&a, &b| ordinal_cmp(names[a], names[b]))
    };
    let mut walked: Vec<usize> = Vec::new();
    let mut seen: Vec<Option<usize>> = vec![None; names.len()];
    let mut at = first(&mut (0..names.len()));
    while let Some(node) = at {
        if let Some(from) = seen[node] {
            let mut circle = walked.split_off(from);
            let start = first(&mut circle.iter().copied());
            let turn = circle.iter().position(|&node| Some(node) == start);
            circle.rotate_left(turn.unwrap_or(0));
            return circle.into_iter().map(|node| names[node]).collect();
        }
        seen[node] = Some(walked.len());
        walked.push(node);
        at = first(&mut onward[node].iter().copied());
    }
    Vec::new()
}

fn flows_of(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    let [target_field, value_field] = &spec.y_fields[..] else {
        return Ok(MarkRows::Flows {
            flows: Vec::new(),
            withheld: Vec::new(),
            empty: 0,
        });
    };
    let ends = |row: &JVal| (text_of(row, &spec.x_field), text_of(row, target_field));
    let value_of = |row: &JVal| present_value_of(row, value_field).unwrap_or(0.0);
    let below = |row: &&&JVal| !withheld_row(spec, row) && value_of(row) < 0.0;
    if let Some(row) = rows.iter().find(below) {
        let (source, target) = ends(row);
        return Err(format!(
            "holds the negative value {} from {} to {}; a flow's thickness has no meaning below \
             zero",
            text_of(row, value_field),
            quoted(&source),
            quoted(&target)
        ));
    }
    let mut flows = Vec::new();
    let mut withheld = Vec::new();
    let mut empty = 0;
    for ((source, target), held) in grouped(rows, ends) {
        if held.iter().any(|row| withheld_row(spec, row)) {
            withheld.push((source, target));
            continue;
        }
        let named = !source.is_empty() && !target.is_empty();
        let drawn: Vec<&JVal> = held
            .iter()
            .copied()
            .filter(|row| named && value_of(row) > 0.0)
            .collect();
        empty += held.len() - drawn.len();
        if let [first, others @ ..] = &drawn[..] {
            flows.push(Flow {
                source,
                target,
                value: sum_of(drawn.iter().map(|row| value_of(row))),
                fact: fact_of(spec, first).filter(|_| others.is_empty()),
            });
        }
    }
    let circle = circle_of(&flows);
    if let Some(first) = circle.first() {
        let more = match circle.len().saturating_sub(CIRCLE_NAMES) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let named: Vec<String> = circle
            .iter()
            .take(CIRCLE_NAMES)
            .map(|n| quoted(n))
            .collect();
        return Err(format!(
            "flows in a circle, {}{more} to {}; a flow diagram runs one way, so take one of them \
             out",
            named.join(" to "),
            quoted(first)
        ));
    }
    Ok(MarkRows::Flows {
        flows,
        withheld,
        empty,
    })
}

// ── Regions (Phase 3131, D96) ────────────────────────────────────────────────

/// The most regions a map holds, and the most points their outlines hold between them. The two
/// keep a map inside what a drawing may be as text, so that a reader without a script has it too.
const MAX_REGIONS: usize = 2_000;
const MAX_REGION_POINTS: usize = 30_000;

/// The most rings one region holds, each of which is looked for inside the others.
const MAX_REGION_RINGS: usize = 500;

/// Whether a number is one a map can place: finite, and far enough from the largest a float
/// holds that two of them can be subtracted.
fn placed(v: f64) -> bool {
    v.abs() < 1e100
}

/// What is wrong with one region's outline.
fn outline_problem(region: &ChartRegion) -> Option<String> {
    if region.key.is_empty() {
        return Some("has a region with no key, which no row can name".to_string());
    }
    let outline = &region.outline;
    let misshapen = |ring: &Vec<f64>| match ring.len() {
        odd if odd % 2 != 0 => Some(format!(
            "with a ring of {odd} numbers; a ring is points, so each needs an x and a y"
        )),
        few if few < 6 => Some(format!(
            "with a ring of {} points; a ring needs at least 3",
            few / 2
        )),
        _ => None,
    };
    let problem = if outline.is_empty() {
        "with no outline; give it at least one ring".to_string()
    } else if outline.len() > MAX_REGION_RINGS {
        let rings = outline.len();
        format!("with an outline of {rings} rings, and a region holds at most {MAX_REGION_RINGS}")
    } else if let Some(problem) = outline.iter().find_map(misshapen) {
        problem
    } else if !outline.iter().flatten().copied().all(placed) {
        "with a coordinate that is no finite number".to_string()
    } else if region
        .label_at
        .as_ref()
        .is_some_and(|at| !(placed(at.x) && placed(at.y)))
    {
        "with a place for its label that is no finite number".to_string()
    } else {
        let own = ring_box(outline);
        if own.width() > 1e-100 && own.height() > 1e-100 {
            return None;
        }
        "whose outline has no area".to_string()
    };
    Some(format!("has a region {} {problem}", quoted(&region.key)))
}

/// What is wrong with the regions a `Choropleth` states, whatever its rows hold, or `None`.
pub(crate) fn region_problem(spec: &ChartSpec) -> Option<String> {
    if spec.kind != ChartKind::Choropleth {
        return None;
    }
    let regions = &spec.regions;
    if regions.is_empty() {
        return Some(
            "has no regions; a map colours the outlines it is given, so state them in regions"
                .to_string(),
        );
    }
    if regions.len() > MAX_REGIONS {
        let count = regions.len();
        return Some(format!(
            "has {count} regions, and a map holds at most {MAX_REGIONS}"
        ));
    }
    let rings = regions.iter().flat_map(|region| &region.outline);
    let points: usize = rings.map(|ring| ring.len() / 2).sum();
    if points > MAX_REGION_POINTS {
        return Some(format!(
            "has outlines of {points} points between them, and a map holds at most \
             {MAX_REGION_POINTS}; simplify them"
        ));
    }
    if let Some(problem) = regions.iter().find_map(outline_problem) {
        return Some(problem);
    }
    let mut held: HashMap<&str, usize> = HashMap::new();
    for region in regions {
        *held.entry(&region.key).or_default() += 1;
    }
    let twice = regions
        .iter()
        .find(|region| held[region.key.as_str()] > 1)?;
    Some(format!(
        "has {} regions with the key {}; each needs its own",
        held[twice.key.as_str()],
        quoted(&twice.key)
    ))
}

fn places_of(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    if let Some(problem) = region_problem(spec) {
        return Err(problem);
    }
    let value_field = spec.y_fields.first().map_or("", String::as_str);
    let regions = &spec.regions;
    let keys: HashMap<&str, usize> = regions.iter().zip(0..).map(|(r, i)| (&*r.key, i)).collect();
    let mut about: Vec<Vec<&JVal>> = vec![Vec::new(); regions.len()];
    let mut said_first: Vec<usize> = Vec::new();
    let mut unmatched = 0;
    for row in rows {
        match keys.get(text_of(row, &spec.x_field).as_str()) {
            Some(&at) => {
                about[at].push(row);
                said_first.push(at);
            }
            None => unmatched += 1,
        }
    }
    if let Some(&at) = said_first.iter().find(|&&at| about[at].len() > 1) {
        return Err(format!(
            "has {} rows for the region {}; a region has one fill, so give it one row",
            about[at].len(),
            quoted(&regions[at].key)
        ));
    }
    let places = regions.iter().zip(about).map(|(region, held)| {
        let row = held.first().copied();
        let released = row.filter(|row| !withheld_row(spec, row));
        let value = released.and_then(|row| present_value_of(row, value_field));
        Place {
            name: match &region.label {
                Some(TextSource::Literal(label)) if !label.is_empty() => label.clone(),
                _ => region.key.clone(),
            },
            value,
            fact: value.and(row).and_then(|row| fact_of(spec, row)),
            withheld: row.is_some() && released.is_none(),
        }
    });
    Ok(MarkRows::Places {
        places: places.collect(),
        unmatched,
    })
}

/// The rows of one of the five kinds as what the kind draws, or what is wrong with them or with
/// the columns it names.
pub(super) fn read_mark_rows(spec: &ChartSpec, rows: &[&JVal]) -> Result<MarkRows, String> {
    if let Some(problem) = columns_problem(spec) {
        return Err(problem);
    }
    match spec.kind {
        ChartKind::BoxPlot => groups_of(spec, rows),
        ChartKind::RangeBar => lanes_of(spec, rows),
        ChartKind::Treemap => tiles_of(spec, rows),
        ChartKind::Choropleth => places_of(spec, rows),
        _ => flows_of(spec, rows),
    }
}

/// What is wrong with the rows of a chart, or `None`; the rows of one that does not name what
/// they are read by say nothing.
pub(crate) fn mark_rows_problem(spec: &ChartSpec, rows: &[&JVal]) -> Option<String> {
    match columns_problem(spec) {
        Some(_) => None,
        None => read_mark_rows(spec, rows).err(),
    }
}
