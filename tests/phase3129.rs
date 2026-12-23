//! Phase 3129 — what a reader may drag on a chart (`chart-lowering/handles/`, WIRE_FORMAT
//! §3.6.50, D94).
//!
//! Each golden holds the chart at rest and as state holds it. This host's pages are static,
//! so it certifies against the first.

mod common;

use fuaran_rs::canonical::{JVal, parse, render_canonical};
use fuaran_rs::render::BindingSources;
use fuaran_rs::render::chart_lowering::{ChartLowerStyle, lower_spec};
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::validator::{Severity, validate};
use fuaran_rs::wire::{ChartSpec, Node, NodeKind, decode_node, encode_node};

fn decoded(json: &str) -> Node {
    let canonical = render_canonical(&parse(json).expect("json parses"));
    decode_node(&canonical).unwrap_or_else(|e| panic!("{json}: {e:?}"))
}

fn chart_of(node: &Node) -> &ChartSpec {
    match &node.kind {
        NodeKind::Chart(spec) => spec,
        _ => panic!("not a Chart"),
    }
}

fn drawn(node: &Node, rows: &[JVal]) -> String {
    let drawing = lower_spec(chart_of(node), rows, &ChartLowerStyle::default());
    let mut painted = node.clone();
    painted.kind = NodeKind::Drawing(drawing);
    painted.accessibility = None;
    encode_node(&painted)
}

/// What this host does not draw (tests/chart_lowering.rs, `SERIES_NOT_LOWERED`): a withheld
/// row's placeholder, an interval, bars in a stated order, and bars along the page.
const NOT_LOWERED: &[&str] = &["bar-cap", "forecast", "horizontal", "not-drawn", "repeated"];

#[test]
fn a_chart_with_handles_is_drawn_at_rest() {
    let dir = common::corpus_root().join("chart-lowering").join("handles");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("the family is readable")
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".input.json").map(str::to_string)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 11, "handles/ holds {} cases", names.len());
    let read = |name: &str| {
        let text = std::fs::read_to_string(dir.join(name)).expect("readable");
        parse(text.trim()).expect("json parses")
    };
    let mut otherwise = Vec::new();
    for name in &names {
        let input = read(&format!("{name}.input.json"));
        let golden = read(&format!("{name}.expected.json"));
        let rest = golden.field("rest").and_then(|r| r.field("drawing"));
        let rest = render_canonical(rest.expect("a drawing at rest"));
        let node = decoded(&render_canonical(input.field("node").expect("a node")));
        let Some(JVal::Arr(rows)) = input.field("data") else {
            panic!("{name}: no rows");
        };
        let got = drawn(&node, rows);
        if NOT_LOWERED.contains(&name.as_str()) {
            // The marks differ; what can be dragged does not, but where the bars run or are
            // sorted.
            let handles = |text: &str| {
                let kind = parse(text).expect("parses");
                let of = kind.field("kind").and_then(|k| k.field("handles"));
                of.map(render_canonical)
            };
            if !["horizontal", "bar-cap", "repeated"].contains(&name.as_str()) {
                assert_eq!(handles(&got), handles(&rest), "{name}: handles");
            }
            if got != rest {
                otherwise.push(name.as_str());
            }
        } else {
            assert_eq!(got, rest, "{name}");
        }
    }
    assert_eq!(otherwise, NOT_LOWERED, "the absences of handles/ are stale");
}

fn chart(members: &str) -> Node {
    decoded(&format!(
        r#"{{"id":"c","kind":{{"$type":"Chart","source":{{"$type":"Static","value":[{{"day":"Mon","orders":12}},{{"day":"Tue","orders":30}}]}},{members}}}}}"#
    ))
}

const BARE: &str = r#""kind":"Line","xField":"day","yFields":["orders"],"viewportStateKey":"win""#;

fn target(key: &str) -> String {
    format!(
        r#"{{"label":"Target","moves":{{"$type":"ReferenceLine","value":25,"min":0,"max":60}},"stateKey":"{key}"}}"#
    )
}

fn monday(key: &str) -> String {
    format!(
        r#"{{"label":"Monday","moves":{{"$type":"Point","series":"orders","x":"Mon","min":0,"max":60}},"stateKey":"{key}"}}"#
    )
}

#[test]
fn a_handles_line_keeps_its_name_at_the_top_and_a_stated_line_does_not() {
    let names = |members: &str| {
        let text = drawn(&chart(&format!("{BARE},{members}")), &[]);
        let kind = parse(&text).expect("parses");
        let shapes = kind.field("kind").and_then(|k| k.field("shapes"));
        let Some(JVal::Arr(shapes)) = shapes else {
            panic!("no shapes: {text}");
        };
        let said = |shape: &&JVal| render_canonical(shape).contains(r#""text":"Top""#);
        shapes.iter().filter(said).count()
    };
    let moves = r#"{"$type":"ReferenceLine","value":60,"min":0,"max":60}"#;
    let handle = format!(r#""handles":[{{"label":"Top","moves":{moves},"stateKey":"top"}}]"#);
    let stated = r#""annotations":[{"$type":"ReferenceLine","label":"Top","value":60}]"#;
    assert_eq!((names(&handle), names(stated)), (1, 0));
}

const JANUARY: &str = r#"{"label":"M","moves":{"$type":"EventMarker","at":"2026-01-15","min":"2026-01-01","max":"2026-02-01"},"stateKey":"m"}"#;

fn findings(node: &Node, code: &str) -> Vec<String> {
    let found = validate(node).into_iter().filter(|f| f.code == code);
    found
        .map(|f| {
            assert_eq!(f.severity, Severity::Error);
            f.message
        })
        .collect()
}

#[test]
fn fuaran217_names_what_a_handle_lacks() {
    let t = target("target");
    let m = monday("monday");
    let moving = |moves: &str| format!(r#"{{"label":"L","moves":{moves},"stateKey":"k"}}"#);
    let line = |value: f64, min: f64, max: f64| {
        moving(&format!(
            r#"{{"$type":"ReferenceLine","value":{value},"min":{min},"max":{max}}}"#
        ))
    };
    let stepped = |handle: &str, step: f64| {
        format!(
            r#"{},"step":{step}}}"#,
            handle.strip_suffix('}').expect("an object")
        )
    };
    let bars = r#""kind":"Bar","xField":"day","yFields":["orders"]"#;
    let point = |series: &str| {
        moving(&format!(
            r#"{{"$type":"Point","series":"{series}","x":"0","min":0,"max":1}}"#
        ))
    };
    let on_x = moving(r#"{"$type":"ReferenceLineX","value":0.5,"min":0,"max":1}"#);
    let cases: Vec<(&str, String, String)> = vec![
        (
            "nothing to move on a pie",
            BARE.replace("Line", "Pie"),
            t.clone(),
        ),
        (
            "nothing to move on a donut",
            BARE.replace("Line", "Donut"),
            t.clone(),
        ),
        (
            "nothing to move on a heatmap",
            BARE.replace("Line", "Heatmap"),
            t.clone(),
        ),
        (
            "in every panel",
            format!(r#"{BARE},"facetField":"region""#),
            t.clone(),
        ),
        ("no series", BARE.into(), point("away")),
        (
            "histogram",
            r#""kind":"Histogram","xField":"from","yFields":["people"],"binEndField":"to""#.into(),
            point("people"),
        ),
        ("numeric x axis", BARE.into(), on_x),
        ("dates or instants", BARE.into(), JANUARY.into()),
        (
            "dates or instants",
            format!(r#"{bars},"orientation":"Horizontal","xScale":"Temporal""#),
            JANUARY.into(),
        ),
        (
            "part of a stack",
            format!(r#"{bars},"stacked":true"#),
            m.clone(),
        ),
        ("in order", BARE.into(), line(25.0, 60.0, 0.0)),
        ("in order", BARE.into(), line(5.0, 5.0, 5.0)),
        ("rests outside", BARE.into(), line(90.0, 0.0, 60.0)),
        (
            "logarithmic",
            format!(r#"{BARE},"yScale":{{"$type":"Log10"}}"#),
            t.clone(),
        ),
        ("above zero", BARE.into(), stepped(&t, 0.0)),
        (
            "whole number of days",
            format!(r#"{BARE},"xScale":"Temporal""#),
            stepped(JANUARY, 0.5),
        ),
        ("empty stateKey", BARE.into(), target(" ")),
        ("'host.t'", BARE.into(), target("host.t")),
        ("stretch of its x axis", BARE.into(), target("win")),
        (
            "handles[0] does",
            BARE.into(),
            format!("{t},{}", monday("target")),
        ),
        (
            "handles[0] moves",
            BARE.into(),
            format!("{m},{}", monday("again")),
        ),
        ("empty label", BARE.into(), t.replace("Target", " ")),
    ];
    for (words, members, handles) in cases {
        let found = findings(
            &chart(&format!(r#"{members},"handles":[{handles}]"#)),
            "FUARAN217",
        );
        assert!(
            matches!(&found[..], [one] if one.contains(words) && one.starts_with("chart 'c' handles[")),
            "{words}: {found:?}"
        );
    }
    for (members, handles) in [
        (BARE.to_string(), format!("{t},{m}")),
        (format!(r#"{BARE},"xScale":"Temporal""#), JANUARY.into()),
        // A line is never part of a stack, whatever the chart says.
        (format!(r#"{BARE},"stacked":true"#), m.clone()),
    ] {
        let node = chart(&format!(r#"{members},"handles":[{handles}]"#));
        assert!(findings(&node, "FUARAN217").is_empty(), "{handles}");
    }
}

#[test]
fn a_handle_that_cannot_be_dragged_draws_no_line_either() {
    let Ok(JVal::Arr(rows)) = parse(r#"[{"day":"Mon","orders":12}]"#) else {
        panic!("rows");
    };
    let with = |handles: &str| drawn(&chart(&format!("{BARE}{handles}")), &rows);
    let plain = with("");
    assert_ne!(
        with(&format!(r#","handles":[{}]"#, target("target"))),
        plain
    );
    assert_eq!(
        with(&format!(r#","handles":[{}]"#, target("host.t"))),
        plain
    );
}

#[test]
fn an_empty_list_of_handles_is_an_absent_one() {
    let node = chart(&format!(r#"{BARE},"handles":[]"#));
    assert!(!encode_node(&node).contains("handles"));
}

#[test]
fn a_number_a_place_cannot_be_read_from_is_refused_on_decode() {
    let handles = |moves: &str| {
        format!(
            r#"{{"id":"c","kind":{{"$type":"Chart","handles":[{{"label":"L","moves":{moves},"stateKey":"k"}}],"kind":"Line","source":{{"$type":"Static","value":[]}},"xField":"day","yFields":[]}}}}"#
        )
    };
    let refused = |json: String| {
        let error = decode_node(&json).expect_err("refused");
        format!("{error:?}")
    };
    let day = |at: &str| {
        format!(r#"{{"$type":"EventMarker","at":"{at}","max":"2026-02-01","min":"2026-01-01"}}"#)
    };
    assert!(decode_node(&handles(&day("2026-01-15"))).is_ok());
    assert!(refused(handles(&day("2026-02-30"))).contains("moves.at"));
    let nowhere = r#"{"$type":"ReferenceLine","max":"NaN","min":0,"value":5}"#;
    assert!(refused(handles(nowhere)).contains("handles[0].moves.max"));
}

fn drawing(kind: &str, places: (f64, f64), values: (f64, f64), bounds: &str) -> Node {
    decoded(&format!(
        r#"{{"id":"d","kind":{{"$type":"Drawing","handles":[{{"id":"h","label":"H","yStateKey":"h"{bounds},"yScale":{{"kind":{kind},"placeFrom":{},"placeTo":{},"valueFrom":{},"valueTo":{}}}}}],"shapes":[],"style":{{}},"viewBox":{{"height":100,"minX":0,"minY":0,"width":100}}}}}}"#,
        places.0, places.1, values.0, values.1
    ))
}

#[test]
fn fuaran216_a_scale_with_no_way_back() {
    let said = "drawing 'd' handles[0] ('h') yScale cannot be turned back into a value: ";
    let no_way_back = format!(
        "{said}it needs two different values, each of which it can place, at two different places (Phase 3129)"
    );
    let (linear, log) = (r#"{"$type":"Linear"}"#, r#"{"$type":"Log10"}"#);
    let flat = r#"{"$type":"SymLog","linearThreshold":0}"#;
    for (kind, places, values) in [
        (linear, (10.0, 10.0), (0.0, 5.0)),
        (linear, (90.0, 10.0), (5.0, 5.0)),
        (log, (90.0, 10.0), (0.0, 5.0)),
        (flat, (90.0, 10.0), (0.0, 5.0)),
    ] {
        let found = findings(&drawing(kind, places, values, ""), "FUARAN216");
        assert_eq!(found, std::slice::from_ref(&no_way_back), "{kind}");
    }
    let decades = |least: &str| {
        let bounds = format!(r#","yBounds":{{"max":10,"min":{least}}}"#);
        findings(
            &drawing(log, (90.0, 10.0), (1.0, 1000.0), &bounds),
            "FUARAN216",
        )
    };
    assert!(decades("1").is_empty());
    let nowhere = format!("{said}it has no place for the lower of its yBounds (Phase 3129)");
    assert_eq!(decades("0"), [nowhere]);
}

#[test]
fn a_page_with_handles_draws_no_control_and_names_no_key() {
    let handles = format!("{},{}", target("secret.target"), monday("monday"));
    let node = chart(&format!(r#"{BARE},"handles":[{handles}]"#));
    let html = render_to_html(&node, &BindingSources::default());
    assert!(html.contains("Target"), "{html}");
    for absent in [
        "secret.target",
        "monday",
        "slider",
        "tabindex",
        "fuaran-drawing-handle",
    ] {
        assert!(!html.contains(absent), "{absent}");
    }
}
