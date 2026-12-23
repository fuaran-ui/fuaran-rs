//! Where a treemap's tiles and a flow diagram's nodes and ribbons stand (Phase 3130, D95), the
//! twin of the reference host's `ChartGeometry`.
//!
//! Every host draws these to the byte, so nothing here but adds, subtracts, multiplies and
//! divides, in the order it is written, and every sort is stable: what is equal keeps the order
//! it came in. Nothing is rounded here; the lowering rounds once, as it draws.

use std::cmp::Ordering;

// ── Tiles ────────────────────────────────────────────────────────────────────

/// A rectangle by its edges, so that two that touch share one number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub(super) fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    pub(super) fn height(&self) -> f64 {
        self.y1 - self.y0
    }

    pub(super) fn meets(&self, other: &Rect) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }
}

/// Values added up in the order they come.
pub(super) fn sum_of(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(0.0, |total, v| total + v)
}

fn ascending(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// The places of `values` in ascending order.
pub(super) fn from_least(values: &[f64]) -> Vec<usize> {
    let mut places: Vec<(usize, f64)> = values.iter().copied().enumerate().collect();
    places.sort_by(|a, b| ascending(a.1, b.1));
    places.into_iter().map(|(place, _)| place).collect()
}

/// The places of `values` in descending order.
pub(super) fn from_greatest(values: &[f64]) -> Vec<usize> {
    let mut places: Vec<(usize, f64)> = values.iter().copied().enumerate().collect();
    places.sort_by(|a, b| ascending(b.1, a.1));
    places.into_iter().map(|(place, _)| place).collect()
}

/// The worst of a strip's shapes: the greater of the long side over the short, over its tiles,
/// given the strip's areas' sum, least and greatest, and its length.
fn worst(length: f64, total: f64, least: f64, greatest: f64) -> f64 {
    let side = length * length;
    // Areas too small to square leave nothing to divide by.
    let over = |a: f64, b: f64| if b == 0.0 { f64::INFINITY } else { a / b };
    over(side * greatest, total * total).max(over(total * total, side * least))
}

/// Tiles filling a box, each with its share of the area. `values` are above zero; the answer is
/// in their order. The largest is laid first, in strips along the box's shorter side, and a
/// strip takes the next tile while its worst shape is no worse for it. The last strip takes
/// what is left of the box and the last tile what is left of its strip, so the tiles leave no
/// gap and never overlap.
pub(super) fn tiles_in(area: &Rect, values: &[f64]) -> Vec<Rect> {
    let mut placed = vec![*area; values.len()];
    let total = sum_of(values.iter().copied());
    let whole = area.width().max(0.0) * area.height().max(0.0);
    let areas: Vec<(usize, f64)> = from_greatest(values)
        .into_iter()
        .map(|i| (i, values[i] / total * whole))
        .collect();
    let mut left = *area;
    let mut waiting = &areas[..];
    while let [(_, greatest), after @ ..] = waiting {
        let across = left.width() >= left.height();
        let length = if across { left.height() } else { left.width() };
        let mut held = *greatest;
        let mut least = *greatest;
        let mut count = 1;
        for &(_, next) in after {
            let now = worst(length, held, least, *greatest);
            let joins =
                length > 0.0 && next > 0.0 && worst(length, held + next, next, *greatest) <= now;
            if !joins {
                break;
            }
            held += next;
            least = next;
            count += 1;
        }
        let (strip, rest) = waiting.split_at(count);
        let thickness = match (rest.is_empty(), across) {
            (true, true) => left.width(),
            (true, false) => left.height(),
            (false, _) if length > 0.0 => held / length,
            (false, _) => 0.0,
        };
        let (mut at, ends) = if across {
            (left.y0, left.y1)
        } else {
            (left.x0, left.x1)
        };
        for (k, &(place, own)) in strip.iter().enumerate() {
            let till = if k + 1 == count {
                ends
            } else if held > 0.0 {
                ends.min(at + own / held * length)
            } else {
                at
            };
            placed[place] = if across {
                Rect {
                    x0: left.x0,
                    y0: at,
                    x1: left.x0 + thickness,
                    y1: till,
                }
            } else {
                Rect {
                    x0: at,
                    y0: left.y0,
                    x1: till,
                    y1: left.y0 + thickness,
                }
            };
            at = till;
        }
        if across {
            left.x0 += thickness;
        } else {
            left.y0 += thickness;
        }
        waiting = rest;
    }
    placed
}

// ── Flows ────────────────────────────────────────────────────────────────────

/// A flow between two nodes, by their places in the list of nodes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Link {
    pub source: usize,
    pub target: usize,
    pub value: f64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct FlowNode {
    /// Its column, from 0 at the left.
    pub column: usize,
    /// The greater of what enters and what leaves: what it is drawn at.
    pub size: f64,
    pub entering: f64,
    pub leaving: f64,
    pub y0: f64,
    tall: f64,
    /// The links that enter it and that leave it, in the order they came.
    from: Vec<usize>,
    onward: Vec<usize>,
}

impl FlowNode {
    pub(super) fn y1(&self) -> f64 {
        self.y0 + self.tall
    }

    fn middle(&self) -> f64 {
        self.y0 + self.tall / 2.0
    }
}

/// Where a ribbon's upper edge leaves one node and enters the other, and how thick it is.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FlowRibbon {
    pub from_y: f64,
    pub into_y: f64,
    pub thickness: f64,
}

pub(super) struct FlowLayout {
    pub columns: usize,
    pub nodes: Vec<FlowNode>,
    pub ribbons: Vec<FlowRibbon>,
}

/// How many times the columns are gone over, left to right and back, to bring what is joined
/// level.
const FLOW_PASSES: usize = 6;

/// The most of a column's height its gaps may take.
const FLOW_GAP_SHARE: f64 = 0.4;

/// Sets each node's column: one after the furthest that flows into it, and the last where
/// nothing leaves it. Answers how many there are.
fn set_columns(nodes: &mut [FlowNode], links: &[Link]) -> usize {
    let mut waits: Vec<usize> = nodes.iter().map(|node| node.from.len()).collect();
    let mut ready: Vec<usize> = Vec::with_capacity(nodes.len());
    ready.extend(
        waits
            .iter()
            .enumerate()
            .filter(|(_, n)| **n == 0)
            .map(|(i, _)| i),
    );
    let mut next = 0;
    while let Some(&node) = ready.get(next) {
        next += 1;
        for k in nodes[node].onward.clone() {
            let following = links[k].target;
            nodes[following].column = nodes[following].column.max(nodes[node].column + 1);
            waits[following] -= 1;
            if waits[following] == 0 {
                ready.push(following);
            }
        }
    }
    let last = nodes.iter().map(|node| node.column).max().unwrap_or(0);
    for node in nodes.iter_mut().filter(|node| node.onward.is_empty()) {
        node.column = last;
    }
    last + 1
}

/// The height the nodes of a flow diagram stand in, and the gap between two of a column where
/// there is room for it.
#[derive(Clone, Copy)]
pub(super) struct FlowRoom {
    pub top: f64,
    pub bottom: f64,
    pub gap: f64,
}

impl FlowRoom {
    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    fn gap_in(&self, count: usize) -> f64 {
        if count > 1 {
            self.gap
                .min(self.height() * FLOW_GAP_SHARE / (count - 1) as f64)
        } else {
            0.0
        }
    }

    /// Sets a column's nodes in the order given, none over another and none outside: down from
    /// the top, then up from the bottom.
    fn settle(&self, nodes: &mut [FlowNode], column: &[usize]) {
        let apart = self.gap_in(column.len());
        let mut least = self.top;
        for &node in column {
            let node = &mut nodes[node];
            node.y0 = least.max(node.y0);
            least = node.y0 + node.tall + apart;
        }
        let mut most = self.bottom;
        for &node in column.iter().rev() {
            let node = &mut nodes[node];
            node.y0 = most.min(node.y0 + node.tall) - node.tall;
            most = node.y0 - apart;
        }
    }
}

/// The two sides of a node a flow can be on.
#[derive(Clone, Copy)]
enum Side {
    Entering,
    Leaving,
}

impl Side {
    fn links_of(self, node: &FlowNode) -> &[usize] {
        match self {
            Side::Entering => &node.from,
            Side::Leaving => &node.onward,
        }
    }

    /// The node at a link's other end.
    fn other(self, link: &Link) -> usize {
        match self {
            Side::Entering => link.source,
            Side::Leaving => link.target,
        }
    }
}

/// Brings a column level with what it is joined to on one side, the thicker counting for more.
fn level(
    nodes: &mut [FlowNode],
    links: &[Link],
    room: FlowRoom,
    column: &mut Vec<usize>,
    side: Side,
) {
    for &node in column.iter() {
        let (mut pulled, mut weight) = (0.0, 0.0);
        for &k in side.links_of(&nodes[node]) {
            pulled += links[k].value * nodes[side.other(&links[k])].middle();
            weight += links[k].value;
        }
        if !side.links_of(&nodes[node]).is_empty() {
            nodes[node].y0 = pulled / weight - nodes[node].tall / 2.0;
        }
    }
    let middles: Vec<f64> = column.iter().map(|&node| nodes[node].middle()).collect();
    *column = from_least(&middles)
        .into_iter()
        .map(|at| column[at])
        .collect();
    room.settle(nodes, column);
}

/// Nodes in columns and ribbons between them, in the height of `room`. The links hold no circle
/// and no value at or below zero, and every node is an end of one.
///
/// Thickness is one scale throughout: the largest at which every column fits with its gaps. The
/// columns start in the order the nodes came, and each pass brings every node level with the
/// middle of what it is joined to on one side, and then moves apart what overlaps.
pub(super) fn flow_in(room: FlowRoom, node_count: usize, links: &[Link]) -> FlowLayout {
    let mut nodes = vec![FlowNode::default(); node_count];
    if node_count == 0 {
        return FlowLayout {
            columns: 0,
            nodes,
            ribbons: Vec::new(),
        };
    }
    for (k, link) in links.iter().enumerate() {
        nodes[link.source].onward.push(k);
        nodes[link.target].from.push(k);
    }
    for node in &mut nodes {
        node.entering = sum_of(node.from.iter().map(|&k| links[k].value));
        node.leaving = sum_of(node.onward.iter().map(|&k| links[k].value));
        node.size = node.entering.max(node.leaving);
    }
    let columns = set_columns(&mut nodes, links);
    let mut held: Vec<Vec<usize>> = vec![Vec::new(); columns];
    for (i, node) in nodes.iter().enumerate() {
        held[node.column].push(i);
    }

    // ── One scale ──
    let scale = held
        .iter()
        .map(|column| {
            let gaps = room.gap_in(column.len()) * (column.len() - 1) as f64;
            (room.height() - gaps) / sum_of(column.iter().map(|&node| nodes[node].size))
        })
        .fold(f64::INFINITY, f64::min);
    for node in &mut nodes {
        node.y0 = room.top;
        node.tall = node.size * scale;
    }
    for column in &held {
        room.settle(&mut nodes, column);
    }
    for _ in 0..FLOW_PASSES {
        for column in held.iter_mut().skip(1) {
            level(&mut nodes, links, room, column, Side::Entering);
        }
        for column in held.iter_mut().rev().skip(1) {
            level(&mut nodes, links, room, column, Side::Leaving);
        }
    }

    // ── Ribbons: at each end in the order of what they lead to ──
    let stacked = |side: Side| -> Vec<f64> {
        let mut at = vec![0.0; links.len()];
        for node in &nodes {
            let own = side.links_of(node);
            let leads: Vec<f64> = own
                .iter()
                .map(|&k| nodes[side.other(&links[k])].middle())
                .collect();
            let mut y = node.y0;
            for k in from_least(&leads).into_iter().map(|at| own[at]) {
                at[k] = y;
                y += links[k].value * scale;
            }
        }
        at
    };
    let ends = stacked(Side::Leaving)
        .into_iter()
        .zip(stacked(Side::Entering));
    let ribbons = links
        .iter()
        .zip(ends)
        .map(|(link, (from_y, into_y))| FlowRibbon {
            from_y,
            into_y,
            thickness: link.value * scale,
        });
    FlowLayout {
        columns,
        ribbons: ribbons.collect(),
        nodes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small generator, so that the shapes are many and the run is the same every time.
    fn draws(seed: u64) -> impl FnMut() -> f64 {
        let mut state = seed;
        move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 11) as f64 / (1_u64 << 53) as f64
        }
    }

    #[test]
    fn tiles_fill_their_box_each_with_its_share() {
        let mut draw = draws(3130);
        for _ in 0..200 {
            let count = 1 + (draw() * 60.0) as usize;
            let values: Vec<f64> = (0..count)
                .map(|i| if i % 3 == 0 { 1.0 } else { draw() * 1e4 + 1e-3 })
                .collect();
            let area = Rect {
                x0: 16.0,
                y0: 32.0,
                x1: 17.0 + draw() * 700.0,
                y1: 33.0 + draw() * 400.0,
            };
            let whole = area.width() * area.height();
            let total = sum_of(values.iter().copied());
            for (tile, value) in tiles_in(&area, &values).iter().zip(&values) {
                let share = value / total * whole;
                assert!((tile.width() * tile.height() - share).abs() <= 1e-6 * whole);
                assert!(tile.x0 >= area.x0 && tile.x1 <= area.x1 + 1e-9);
                assert!(tile.y0 >= area.y0 && tile.y1 <= area.y1 + 1e-9);
            }
        }
    }

    #[test]
    fn values_too_far_apart_to_square_are_still_placed() {
        for values in [
            vec![5e-324, 1e308, 1e308],
            vec![1e-200; 3],
            vec![1e308; 3],
            vec![1.0, 1e-300],
        ] {
            for side in [600.0, 1e-200, 0.0] {
                let area = Rect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: side,
                    y1: side,
                };
                assert_eq!(tiles_in(&area, &values).len(), values.len());
            }
        }
    }

    #[test]
    fn flows_run_one_way_and_no_node_stands_on_another() {
        let mut draw = draws(95);
        for _ in 0..100 {
            let count = 2 + (draw() * 38.0) as usize;
            let mut links = Vec::new();
            for source in 0..count {
                for target in source + 1..count {
                    if target == source + 1 || draw() < 0.15 {
                        links.push(Link {
                            source,
                            target,
                            value: 0.01 + draw() * 100.0,
                        });
                    }
                }
            }
            let room = FlowRoom {
                top: 32.0,
                bottom: 330.0,
                gap: 12.0,
            };
            let layout = flow_in(room, count, &links);
            for link in &links {
                assert!(layout.nodes[link.source].column < layout.nodes[link.target].column);
            }
            for column in 0..layout.columns {
                let mut stood: Vec<(f64, f64)> = layout
                    .nodes
                    .iter()
                    .filter(|n| n.column == column)
                    .map(|n| (n.y0, n.y1()))
                    .collect();
                stood.sort_by(|a, b| ascending(a.0, b.0));
                assert!(stood[0].0 >= 32.0 - 1e-6 && stood[stood.len() - 1].1 <= 330.0 + 1e-6);
                assert!(stood.windows(2).all(|pair| pair[1].0 >= pair[0].1 - 1e-6));
            }
        }
    }
}
