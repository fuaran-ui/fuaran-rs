//! Phase 3130 — boxes, spans, tiles and flows (`chart-lowering/marks/`, WIRE_FORMAT §3.6.51,
//! D95): what the goldens, which `tests/chart_lowering.rs` holds this host to, do not say.

use fuaran_rs::canonical::{JVal, parse, render_canonical};
use fuaran_rs::render::BindingSources;
use fuaran_rs::render::chart_lowering::{
    ChartLowerStyle, ChartLowering, ChartRefusal, lower_spec, table_model,
    try_lower_with_diagnostics,
};
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::validator::validate;
use fuaran_rs::wire::{ChartSpec, Node, NodeKind, decode_node, encode_node};

const BOX: &str = r#""kind":"BoxPlot","xField":"team","yFields":["a","b","c","d","e"]"#;
const SPAN: &str = r#""kind":"RangeBar","xField":"task","yFields":["start","end"]"#;
const DATED: &str =
    r#""kind":"RangeBar","xField":"task","yFields":["start","end"],"yScale":{"$type":"Temporal"}"#;
const TILE: &str = r#""kind":"Treemap","xField":"product","yFields":["sales"]"#;
const FLOW: &str = r#""kind":"Sankey","xField":"from","yFields":["to","amount"]"#;

fn chart(members: &str, rows: &str) -> Node {
    let json = format!(
        r#"{{"id":"c","kind":{{"$type":"Chart",{members},"source":{{"$type":"Static","value":{rows}}}}}}}"#
    );
    let canonical = render_canonical(&parse(&json).expect("json parses"));
    decode_node(&canonical).unwrap_or_else(|e| panic!("{json}: {e:?}"))
}

fn spec(members: &str) -> ChartSpec {
    match chart(members, "[]").kind {
        NodeKind::Chart(spec) => spec,
        _ => unreachable!(),
    }
}

fn rows_of(json: &str) -> Vec<JVal> {
    match parse(json) {
        Ok(JVal::Arr(rows)) => rows,
        other => panic!("{json}: {other:?}"),
    }
}

fn drawn(members: &str, rows: &str) -> String {
    let mut node = chart(members, "[]");
    node.kind = NodeKind::Drawing(lower_spec(
        &spec(members),
        &rows_of(rows),
        &ChartLowerStyle::default(),
    ));
    encode_node(&node)
}

fn flow(source: &str, target: &str, amount: &str) -> String {
    format!(r#"{{"from":"{source}","to":"{target}","amount":{amount}}}"#)
}

fn all(rows: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", rows.into_iter().collect::<Vec<_>>().join(","))
}

fn refusal(members: &str, rows: &str) -> ChartRefusal {
    let style = ChartLowerStyle::default();
    match try_lower_with_diagnostics(&spec(members), &rows_of(rows), &style) {
        ChartLowering::Refused { refusal, .. } => refusal,
        _ => panic!("{members}: not refused"),
    }
}

fn findings(node: &Node) -> Vec<(&'static str, String)> {
    let found = validate(node).into_iter();
    found.map(|f| (f.code, f.message)).collect()
}

// ── What is refused, and in what words ───────────────────────────────────────

#[test]
fn rows_that_cannot_be_drawn_are_refused_by_name_and_keep_their_table() {
    let boxed = r#"{"team":"A","a":1,"b":2,"c":3,"d":4,"e":5}"#;
    let one_column = FLOW.replace(r#"["to","amount"]"#, r#"["to"]"#);
    let cases = [
        (
            "not in order",
            BOX,
            r#"[{"team":"A","a":1,"b":3,"c":2,"d":4,"e":5}]"#.to_string(),
        ),
        ("has 2 boxes for 'A'", BOX, format!("[{boxed},{boxed}]")),
        (
            "ends at 2, before it starts at 5",
            SPAN,
            r#"[{"task":"A","start":5,"end":2}]"#.to_string(),
        ),
        (
            "'soon', which is not a date",
            DATED,
            r#"[{"task":"A","start":"soon","end":"2026-03-01"}]"#.to_string(),
        ),
        (
            "negative value -1 for 'A'",
            TILE,
            r#"[{"product":"A","sales":-1}]"#.to_string(),
        ),
        (
            "negative value -1 from 'A' to 'B'",
            FLOW,
            all([flow("A", "B", "-1")]),
        ),
        ("in a circle, 'A' to 'A'", FLOW, all([flow("A", "A", "1")])),
        (
            "names 1 value column;",
            &one_column,
            all([flow("A", "B", "1")]),
        ),
    ];
    for (words, members, rows) in cases {
        let found = findings(&chart(members, &rows));
        assert!(
            matches!(&found[..], [("FUARAN218", said)] if said.contains(words)),
            "{words}: {found:?}"
        );
        assert_eq!(refusal(members, &rows).code, "mark-shape", "{words}");
        assert!(
            drawn(members, &rows).contains("mark-shape") || drawn(members, &rows).contains(words)
        );
        let table = table_model(&spec(members), &rows_of(&rows)).expect(words);
        assert_eq!(table.row_count, rows_of(&rows).len(), "{words}");
    }
}

#[test]
fn a_circle_is_named_the_same_whatever_order_the_rows_come_in() {
    let mut rows: Vec<String> = [
        ("X", "B"),
        ("B", "C"),
        ("C", "D"),
        ("D", "B"),
        ("D", "Y"),
        ("C", "B"),
        ("Y", "Z"),
    ]
    .map(|(a, b)| flow(a, b, "1"))
    .into();
    for turn in 0..40 {
        // Every rotation, each with two of its rows changed over.
        rows.rotate_left(1);
        rows.swap(turn % 7, turn * 3 % 7);
        let found = findings(&chart(FLOW, &all(rows.clone())));
        assert!(
            matches!(&found[..], [(_, said)] if said.contains("in a circle, 'B' to 'C' to 'B';")),
            "{found:?}"
        );
    }
}

#[test]
fn the_first_by_name_is_the_first_by_utf_16_code_unit() {
    // The second name is above the first by code point and below it by code unit, which is how
    // the other hosts compare.
    let (low, high) = ("\u{1f600}", "\u{fb01}");
    let rows = all([flow(high, low, "1"), flow(low, high, "1")]);
    let found = findings(&chart(FLOW, &rows));
    let words = format!("in a circle, '{low}' to '{high}'");
    assert!(found[0].1.contains(&words), "{found:?}");
}

#[test]
fn each_kind_has_a_bound_and_says_the_number() {
    let said = |members: &str, rows: String| {
        let refusal = refusal(members, &rows);
        (refusal.code, refusal.limit, refusal.observed)
    };
    let over = all((0..10_001).map(|i| format!(r#"{{"product":"{i}","sales":1}}"#)));
    assert_eq!(said(TILE, over), ("too-many-points", 10_000, 10_001));
    // A thousand and one flows between few enough nodes, and one node too many.
    let dense = (0..1_001).map(|i| flow(&format!("a{}", i % 40), &format!("b{}", i / 40), "1"));
    assert_eq!(said(FLOW, all(dense)), ("too-many-flows", 1_000, 1_001));
    let wide = (0..200).map(|i| flow(&format!("a{i}"), "b", "1"));
    assert_eq!(said(FLOW, all(wide)), ("too-many-flow-nodes", 200, 201));
}

#[test]
fn values_too_far_apart_to_square_are_still_placed() {
    for values in [["5e-324", "1e308", "1e308"], ["1e-200"; 3], ["1e308"; 3]] {
        let each = || values.iter().enumerate();
        drawn(
            TILE,
            &all(each().map(|(i, v)| format!(r#"{{"product":"{i}","sales":{v}}}"#))),
        );
        drawn(
            FLOW,
            &all(each().map(|(i, v)| flow(&i.to_string(), "t", v))),
        );
    }
}

// ── What a withheld row may not tell ─────────────────────────────────────────

#[test]
fn a_withheld_value_changes_nothing_that_is_drawn() {
    let cases = [
        (
            BOX,
            r#"{"team":"A","a":10,"b":20,"c":30,"d":40,"e":50}"#,
            r#"{"team":"B","a":#,"b":#,"c":#,"d":#,"e":#,"gone":true}"#,
        ),
        (
            SPAN,
            r#"{"task":"A","start":10,"end":20}"#,
            r#"{"task":"B","start":#,"end":#,"gone":true}"#,
        ),
        (
            TILE,
            r#"{"product":"A","sales":10}"#,
            r#"{"product":"B","sales":#,"gone":true}"#,
        ),
        (
            FLOW,
            r#"{"from":"A","to":"C","amount":10}"#,
            r#"{"from":"B","to":"C","amount":#,"gone":true}"#,
        ),
    ];
    for (members, shown, hidden) in cases {
        let members = format!(r#"{members},"withheldField":"gone""#);
        let told = ["7001", "-7001", r#""x""#, "null"].map(|held| {
            let rows = format!("[{shown},{}]", hidden.replace('#', held));
            let table = table_model(&spec(&members), &rows_of(&rows)).expect("a table");
            (drawn(&members, &rows), table.columns, table.rows)
        });
        assert!(told.iter().all(|one| *one == told[0]), "{members}");
        let (picture, _, table) = &told[0];
        assert!(picture.contains("withheld"), "{picture}");
        assert!(!picture.contains("7001") && !picture.contains("7,001"));
        assert!(table[1].contains(&"withheld".to_string()), "{table:?}");
    }
}

// ── The page and the validator ───────────────────────────────────────────────

#[test]
fn each_kind_is_drawn_on_the_page() {
    let across = format!(r#"{DATED},"orientation":"Horizontal""#);
    let grouped = format!(r#"{TILE},"groupField":"area""#);
    for (mark, members, rows) in [
        ("c|A", BOX, r#"{"team":"A","a":1,"b":2,"c":3,"d":4,"e":5}"#),
        (
            "start|Build|2026-03-01|2026-03-09",
            &across,
            r#"{"task":"Build","start":"2026-03-01","end":"2026-03-09"}"#,
        ),
        (
            "sales|North|Tea",
            &grouped,
            r#"{"product":"Tea","area":"North","sales":3}"#,
        ),
        ("amount|A|B", FLOW, r#"{"from":"A","to":"B","amount":2}"#),
    ] {
        let node = chart(members, &format!("[{rows}]"));
        assert_eq!(findings(&node), [], "{mark}");
        let html = render_to_html(&node, &BindingSources::default());
        assert!(
            html.contains(&format!(r#"data-fuaran-mark="{mark}""#)),
            "{html}"
        );
        assert!(html.contains("fuaran-chart-table"), "{html}");
    }
}

#[test]
fn the_validator_refuses_what_none_of_the_four_reads() {
    let percent = format!(r#"{DATED},"valueFormat":{{"$type":"Percent"}}"#);
    let found = findings(&chart(&percent, "[]"));
    assert!(
        matches!(&found[..], [("FUARAN218", said)] if said.contains("drop valueFormat")),
        "{found:?}"
    );
    let stacked = format!(r#"{TILE},"stacked":true"#);
    assert_eq!(findings(&chart(&stacked, "[]"))[0].0, "FUARAN089");
    for (kind, members) in [
        ("box plot", BOX),
        ("range bar", SPAN),
        ("treemap", TILE),
        ("flow diagram", FLOW),
    ] {
        let handle = r#""handles":[{"label":"T","moves":{"$type":"ReferenceLine","max":10,"min":0,"value":5},"stateKey":"k"}]"#;
        let found = findings(&chart(&format!("{members},{handle}"), "[]"));
        assert!(
            matches!(&found[..], [("FUARAN217", said)] if said.contains(kind)),
            "{kind}: {found:?}"
        );
    }
    // Stated series are another rule's finding, and leave the columns to be any number.
    let stated = r#""kind":"Treemap","xField":"product","yFields":[],"series":[{"field":"sales"}]"#;
    let rows = r#"[{"product":"A","sales":2}]"#;
    assert_eq!(findings(&chart(stated, rows)), []);
    assert_eq!(refusal(stated, rows).code, "mark-shape");
}

#[test]
fn a_column_is_held_to_what_the_chart_reads_it_for() {
    let grounded = |members: &str, held: &[(&str, &str)]| {
        let all = |write: &dyn Fn(&str, &str) -> String| {
            let each = held.iter().map(|(name, holds)| write(name, holds));
            each.collect::<Vec<_>>().join(",")
        };
        let schema = all(&|name, holds| format!(r#"{{"name":"{name}","type":"{holds}"}}"#));
        let columns = all(&|name, _| format!(r#""{name}":[]"#));
        let json = format!(
            r#"{{"id":"c","kind":{{"$type":"Chart",{members},"source":{{"$type":"Transform","pipeline":[],"source":{{"columns":{{{columns}}},"schema":[{schema}]}}}}}}}}"#
        );
        let node = decode_node(&render_canonical(&parse(&json).expect("parses")));
        let codes = findings(&node.unwrap_or_else(|e| panic!("{json}: {e:?}")));
        codes.into_iter().map(|(code, _)| code).collect::<Vec<_>>()
    };
    // The node a flow goes to is a name.
    let flows = [("from", "string"), ("to", "string"), ("amount", "float")];
    assert_eq!(grounded(FLOW, &flows), [""; 0]);
    let spans = |held| [("task", "string"), ("start", "date"), ("end", held)];
    assert_eq!(grounded(DATED, &spans("date")), [""; 0]);
    assert_eq!(grounded(DATED, &spans("string")), ["FUARAN218"]);
    assert_eq!(grounded(SPAN, &spans("float")), ["FUARAN087"]);
}

#[test]
fn a_member_none_of_the_four_reads_draws_nothing() {
    let boxed = r#"[{"team":"A","a":1,"b":2,"c":3,"d":4,"e":5}]"#;
    let unread = r#""facetField":"q","legendPosition":"Top","normalized":true,"stacked":true,"xScale":"Temporal""#;
    for (members, rows) in [
        (BOX, boxed),
        (SPAN, r#"[{"task":"A","start":1,"end":2}]"#),
        (TILE, r#"[{"product":"A","sales":2}]"#),
        (FLOW, r#"[{"from":"A","to":"B","amount":2}]"#),
    ] {
        assert_eq!(
            drawn(&format!("{members},{unread}"), rows),
            drawn(members, rows),
            "{members}"
        );
    }
}
