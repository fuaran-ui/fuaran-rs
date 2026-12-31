//! Phase 2808 — missing and withheld values and the heatmap grid: what the goldens, which
//! `tests/chart_lowering.rs` holds this host to, do not say.

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::render::chart_lowering::{
    ChartLowerStyle, ChartLowering, ChartRamps, RampFinding, lower_chart, lower_spec, table_model,
    try_lower_with_diagnostics,
};
use fuaran_rs::wire::{ChartKind, ChartSpec, DrawingSpec, NodeKind, decode_node, encode_node};

fn chart(members: &str) -> ChartSpec {
    let node = decode_node(&format!(
        r#"{{"id":"c","kind":{{"$type":"Chart","source":{{"$type":"Static","value":[]}},{members}}}}}"#
    ));
    match node.expect("decodes").kind {
        NodeKind::Chart(spec) => spec,
        other => panic!("not a chart: {other:?}"),
    }
}

fn rows(text: &str) -> Vec<JVal> {
    match parse(text).expect("json parses") {
        JVal::Arr(rows) => rows,
        other => panic!("not rows: {other:?}"),
    }
}

fn json(drawing: DrawingSpec) -> String {
    let mut node = decode_node(
        r#"{"id":"c","kind":{"$type":"Drawing","shapes":[],"style":{},"viewBox":{"height":1,"minX":0,"minY":0,"width":1}}}"#,
    )
    .expect("decodes");
    node.kind = NodeKind::Drawing(drawing);
    encode_node(&node)
}

fn drawn(spec: &ChartSpec, rows: &[JVal]) -> String {
    json(lower_spec(spec, rows, &ChartLowerStyle::default()))
}

const GRID: &str = r#""kind":"Heatmap","xField":"month","yFields":["team","score"]"#;

// ── The ramp gate ────────────────────────────────────────────────────────────

const SEQUENTIAL: &[&str] = &["#e8f2f7", "#bcdae8", "#8ec2da", "#5caacb", "#2c92b9"];
const DIVERGING: &[&str] = &["#2c92b9", "#f2f2f0", "#b47803"];

#[test]
fn the_shipped_ramps_pass_the_gate() {
    let shipped: &[&str] = &[
        "#2c92b9", "#7ab2cc", "#b9d2df", "#f2f2f0", "#ddcbb2", "#c9a26c", "#b47803",
    ];
    assert_eq!(
        ChartRamps::install(SEQUENTIAL, shipped),
        Ok(ChartRamps::default())
    );
}

#[test]
fn a_ramp_that_fails_is_refused_by_name() {
    let told = |sequential, diverging| -> Vec<String> {
        let findings = ChartRamps::install(sequential, diverging).expect_err("refused");
        findings.iter().map(RampFinding::to_string).collect()
    };
    // Neighbours nobody can tell apart.
    let close = told(&["#e8f2f7", "#e6f1f6", "#8ec2da"], DIVERGING);
    assert_eq!(close.len(), 2, "{close:?}");
    assert!(close[0].starts_with(
        "adjacent sequential ramp stops 1 #e8f2f7 and 2 #e6f1f6 are too close under full colour vision"
    ));
    // A red and a green of one lightness: apart in full vision, one colour without it.
    let merged = told(&["#d98080", "#97a35c"], DIVERGING);
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert!(
        merged[0].contains("under protanopia") || merged[0].contains("under deuteranopia"),
        "{merged:?}"
    );
    // A stop too dark to read a value on.
    let dark = told(&["#e8f2f7", "#204060"], DIVERGING);
    assert_eq!(dark.len(), 1, "{dark:?}");
    assert!(dark[0].starts_with(
        "sequential ramp stop 2 #204060 does not carry a #1a1a19 value label: contrast "
    ));
    // The wrong shape, and a stop that is no colour.
    assert_eq!(
        told(SEQUENTIAL, &["#2c92b9", "#b47803"]),
        [
            "the diverging chart ramp has 2 stops; a ramp needs an odd number of stops, so the \
             midpoint has a centre stop"
        ]
    );
    assert_eq!(
        told(&["#e8f2f7"], DIVERGING),
        ["the sequential chart ramp has 1 stops; a ramp needs at least 2 stops"]
    );
    assert_eq!(
        told(&["#e8f2f7", "steelblue"], DIVERGING),
        [
            "chart sequential-ramp-2 is 'steelblue', not a #rrggbb literal: the gate measures, and \
             the lowering draws, literal colour"
        ]
    );
}

#[test]
fn an_installed_ramp_colours_the_cells_and_its_stops_are_the_bins() {
    let ramps = ChartRamps::install(&["#ffffff", "#a0a0a0"], DIVERGING).expect("passes");
    let style = ChartLowerStyle {
        ramps,
        ..ChartLowerStyle::default()
    };
    let data = rows(
        r#"[{"month":"Jan","team":"A","score":0},{"month":"Feb","team":"A","score":4},
            {"month":"Mar","team":"A","score":5},{"month":"Apr","team":"A","score":10}]"#,
    );
    let spec = chart(GRID);
    let drawing = json(lower_spec(&spec, &data, &style));
    // Two cells and a swatch each.
    for stop in ["#ffffff", "#a0a0a0"] {
        assert_eq!(drawing.matches(stop).count(), 3, "{stop}");
    }
    assert!(!drawing.contains(SEQUENTIAL[0]));
}

// ── The grid ─────────────────────────────────────────────────────────────────

#[test]
fn the_first_row_of_a_pair_wins_whatever_it_holds() {
    let spec = chart(&format!(r#"{GRID},"withheldField":"hidden""#));
    let first = |cells: &str| {
        let data = rows(&format!(
            r#"[{{"month":"Jan","team":"A",{cells}}},{{"month":"Jan","team":"A","score":77}}]"#
        ));
        assert!(!drawn(&spec, &data).contains("77"), "{cells}");
        table_model(&spec, &data).expect("a table").rows
    };
    assert_eq!(first(r#""score":5"#), [["Jan", "A", "5"]]);
    assert_eq!(first(r#""score":null"#), [["Jan", "A", ""]]);
    assert_eq!(
        first(r#""score":5,"hidden":true"#),
        [["Jan", "A", "withheld"]]
    );
    // Only the boolean withholds.
    assert_eq!(first(r#""score":5,"hidden":"true""#), [["Jan", "A", "5"]]);
}

#[test]
fn a_heatmap_past_a_cap_is_refused_before_its_grid_is_drawn() {
    let spec = chart(GRID);
    let diagonal = |count: usize| -> Vec<JVal> {
        let row = |i| format!(r#"{{"month":"m{i}","team":"t{i}","score":{i}}}"#);
        let text: Vec<String> = (0..count).map(row).collect();
        rows(&format!("[{}]", text.join(",")))
    };
    let refused = |count: usize| match try_lower_with_diagnostics(
        &spec,
        &diagonal(count),
        &ChartLowerStyle::default(),
    ) {
        ChartLowering::Refused { refusal, .. } => Some((refusal.code, refusal.observed)),
        _ => None,
    };
    assert_eq!(refused(100), None);
    assert_eq!(refused(101), Some(("too-many-points", 10_201)));
    // Past the row cap the rows are not read, so the count is only a bound.
    assert_eq!(refused(10_002), Some(("too-many-points", 10_001)));
    assert_eq!(table_model(&spec, &diagonal(10_002)), None);
    // The bare lowering has no rows to read cells from, and says so.
    let bare = lower_chart(ChartKind::Heatmap, false, "x", &[], None, &[]);
    assert!(json(bare).contains("Chart not rendered: a heatmap's cells"));
}

// ── Nothing withheld is shown ────────────────────────────────────────────────

#[test]
fn a_withheld_value_changes_nothing_that_is_drawn_or_tabled() {
    let kinds = [
        r#""kind":"Bar","xField":"month","yFields":["score","other"]"#,
        r#""kind":"Bar","xField":"month","yFields":["score","other"],"stacked":true"#,
        r#""kind":"Line","xField":"month","yFields":["score"],"dataLabels":"Ends""#,
        r#""kind":"Area","xField":"month","yFields":["score","other"],"stacked":true"#,
        r#""kind":"Scatter","xField":"other","yFields":["score"]"#,
        r#""kind":"Pie","xField":"month","yFields":["score"]"#,
        r#""kind":"Donut","xField":"month","yFields":["score"],"centreLabel":"All""#,
        r#""kind":"Heatmap","xField":"month","yFields":["team","score"],"dataLabels":"Ends""#,
    ];
    for kind in kinds {
        let spec = chart(&format!(r#"{kind},"withheldField":"hidden""#));
        let with = |hidden: &str| {
            rows(&format!(
                r#"[{{"month":"Jan","team":"A","score":4,"other":1}},
                    {{"month":"Feb","team":"A","score":{hidden},"other":2,"hidden":true}},
                    {{"month":"Mar","team":"B","score":9,"other":3}}]"#
            ))
        };
        let (low, high) = (with("1"), with("98765"));
        let drawing = drawn(&spec, &low);
        assert_eq!(drawing, drawn(&spec, &high), "{kind}");
        assert!(drawing.contains(" withheld."), "{kind}: not counted");
        assert_eq!(
            table_model(&spec, &low).expect("a table"),
            table_model(&spec, &high).expect("a table"),
            "{kind}"
        );
    }
}

#[test]
fn a_scatter_row_with_no_x_is_nowhere_and_widens_nothing() {
    let spec = chart(r#""kind":"Scatter","xField":"x","yFields":["y"],"withheldField":"hidden""#);
    let kept = r#"{"x":50,"y":1},{"x":60,"y":2}"#;
    let with = drawn(&spec, &rows(&format!(r#"[{kept},{{"y":1}}]"#)));
    assert!(!with.contains("y|0"), "a point at a zero it does not hold");
    assert_eq!(with.matches("\"Circle\"").count(), 2);
    // A withheld one has no place for a placeholder, and is still counted.
    let hidden = drawn(
        &spec,
        &rows(&format!(r#"[{kept},{{"y":1,"hidden":true}}]"#)),
    );
    assert!(!hidden.contains("· withheld"));
    assert!(hidden.contains("1 value withheld"));
}
