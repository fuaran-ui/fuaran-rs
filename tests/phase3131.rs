//! Phase 3131 — a map of regions (`chart-lowering/marks/map*`, WIRE_FORMAT §3.6.52, D96): what
//! the goldens, which `tests/chart_lowering.rs` holds this host to, do not say.

use fuaran_rs::canonical::{JVal, parse, render_canonical};
use fuaran_rs::render::BindingSources;
use fuaran_rs::render::chart_lowering::{
    ChartLowerStyle, ChartLowering, lower_spec, table_model, try_lower_with_diagnostics,
};
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::validator::validate;
use fuaran_rs::wire::{ChartSpec, Node, NodeKind, decode_node, encode_node};

const SQUARE: &str = "[0,0,4,0,4,4,0,4]";

fn region(key: &str, rings: &str) -> String {
    format!(r#"{{"key":"{key}","outline":[{rings}]}}"#)
}

fn map(regions: &[String]) -> String {
    let regions = regions.join(",");
    format!(r#""kind":"Choropleth","xField":"ward","yFields":["rate"],"regions":[{regions}]"#)
}

fn chart(members: &str, rows: &str) -> Node {
    let json = format!(
        r#"{{"id":"c","kind":{{"$type":"Chart",{members},"source":{{"$type":"Static","value":{rows}}}}}}}"#
    );
    let canonical = render_canonical(&parse(&json).expect("json parses"));
    decode_node(&canonical).unwrap_or_else(|e| panic!("{e:?}"))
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
    let style = ChartLowerStyle::default();
    node.kind = NodeKind::Drawing(lower_spec(&spec(members), &rows_of(rows), &style));
    encode_node(&node)
}

fn findings(node: &Node) -> Vec<(&'static str, String)> {
    let found = validate(node).into_iter();
    found.map(|f| (f.code, f.message)).collect()
}

#[test]
fn a_map_that_cannot_be_drawn_is_refused_by_name_and_keeps_its_table() {
    let one = r#"[{"ward":"A","rate":1}]"#;
    let a = region("A", SQUARE);
    let many = |count: usize| -> Vec<String> {
        (0..count).map(|i| region(&i.to_string(), SQUARE)).collect()
    };
    let points = vec!["1,2"; 30_001].join(",");
    let cases = [
        ("has no regions;", map(&[]), one),
        ("has a region with no key", map(&[region("", SQUARE)]), one),
        ("region 'A' with no outline", map(&[region("A", "")]), one),
        ("a ring of 3 numbers", map(&[region("A", "[0,0,1]")]), one),
        ("a ring of 2 points", map(&[region("A", "[0,0,1,1]")]), one),
        (
            "a coordinate that is no finite",
            map(&[region("A", "[0,0,1e200,0,1,1]")]),
            one,
        ),
        (
            "whose outline has no area",
            map(&[region("A", "[0,0,1,0,2,0]")]),
            one,
        ),
        (
            "with an outline of 501 rings",
            map(&[region("A", &vec![SQUARE; 501].join(","))]),
            one,
        ),
        (
            "has 2 regions with the key 'A'",
            map(&[a.clone(), region("B", SQUARE), a.clone()]),
            one,
        ),
        ("a map holds at most 2000", map(&many(2_001)), one),
        (
            "has outlines of 30001 points",
            map(&[region("A", &format!("[{points}]"))]),
            one,
        ),
        (
            "has 2 rows for the region 'A'",
            map(&[a]),
            r#"[{"ward":"A","rate":1},{"ward":"A","rate":2}]"#,
        ),
    ];
    for (words, members, rows) in cases {
        let found = findings(&chart(&members, rows));
        assert!(
            matches!(&found[..], [("FUARAN218", said)] if said.contains(words)),
            "{words}: {found:?}"
        );
        let (spec, rows) = (spec(&members), rows_of(rows));
        let lowered = try_lower_with_diagnostics(&spec, &rows, &ChartLowerStyle::default());
        assert!(
            matches!(lowered, ChartLowering::Refused { refusal, .. } if refusal.code == "mark-shape"),
            "{words}"
        );
        let table = table_model(&spec, &rows).expect(words);
        assert_eq!(table.row_count, rows.len(), "{words}");
    }
}

#[test]
fn a_withheld_region_changes_nothing_that_is_drawn() {
    let regions = [region("A", SQUARE), region("B", "[4,0,8,0,8,4,4,4]")];
    let members = format!(r#"{},"withheldField":"gone""#, map(&regions));
    let told = ["7001", "-7001", r#""x""#, "null"].map(|held| {
        let rows = format!(r#"[{{"ward":"A","rate":1}},{{"ward":"B","rate":{held},"gone":true}}]"#);
        let table = table_model(&spec(&members), &rows_of(&rows)).expect("a table");
        (drawn(&members, &rows), table.rows)
    });
    assert!(told.iter().all(|one| *one == told[0]));
    let (picture, table) = &told[0];
    assert!(picture.contains("withheld") && !picture.contains("7001"));
    assert_eq!(table[1], ["B", "withheld"]);
}

#[test]
fn a_map_is_drawn_on_the_page_and_reads_nothing_an_axis_would() {
    let named =
        format!(r#"{{"key":"A","label":"Ash","labelAt":{{"x":2,"y":2}},"outline":[{SQUARE}]}}"#);
    let members = map(&[named]);
    let rows = r#"[{"ward":"A","rate":2}]"#;
    let node = chart(&members, rows);
    assert_eq!(findings(&node), []);
    let html = render_to_html(&node, &BindingSources::default());
    assert!(html.contains(r#"data-fuaran-mark="rate|A""#), "{html}");
    assert!(html.contains("fuaran-chart-table"), "{html}");

    let unread = r#""facetField":"q","legendPosition":"Top","normalized":true,"stacked":true,"xScale":"Temporal""#;
    assert_eq!(
        drawn(&format!("{members},{unread}"), rows),
        drawn(&members, rows)
    );
    let stacked = format!(r#"{members},"stacked":true"#);
    assert_eq!(findings(&chart(&stacked, rows))[0].0, "FUARAN089");
    let handle = r#""handles":[{"label":"T","moves":{"$type":"ReferenceLine","max":10,"min":0,"value":5},"stateKey":"k"}]"#;
    let found = findings(&chart(&format!("{members},{handle}"), rows));
    assert!(
        matches!(&found[..], [("FUARAN217", said)] if said.contains("nothing to move on a map")),
        "{found:?}"
    );
}
