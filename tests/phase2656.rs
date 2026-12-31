//! Phase 2656 (D106) — six statistical and comparison chart kinds (`Fan`, `NestedFunnel`,
//! `Dumbbell`, `Waterfall`, `Slope`, `CorrespondenceMap`): codec round-trip, `NotLowered`
//! declaration, `FUARAN217` handle refusal, `FUARAN089` stacking warning, `FUARAN087` numeric
//! Dimension 1 check on `CorrespondenceMap`, and `FUARAN218` parity against every `mark-shape`
//! refusal in `chart-lowering/promoted/`.

mod common;

use fuaran_rs::canonical::{JVal, parse, render_canonical};
use fuaran_rs::render::chart_lowering::{
    ChartLowerStyle, ChartLowering, table_model, try_lower_with_diagnostics,
};
use fuaran_rs::validator::validate;
use fuaran_rs::wire::{Node, NodeKind, decode_node, encode_node};

fn chart(members: &str, rows: &str) -> Node {
    let json = format!(
        r#"{{"id":"c","kind":{{"$type":"Chart",{members},"source":{{"$type":"Static","value":{rows}}}}}}}"#
    );
    decode_node(&render_canonical(&parse(&json).expect("parses")))
        .unwrap_or_else(|e| panic!("{json}: {e:?}"))
}

fn findings(node: &Node) -> Vec<(&'static str, String)> {
    validate(node)
        .into_iter()
        .map(|f| (f.code, f.message))
        .collect()
}

#[test]
fn promoted_chart_kinds_round_trip_and_declare_not_lowered() {
    for (members, rows) in [
        (
            r#""kind":"Fan","xField":"seg","yFields":["a"],"series2":"b""#,
            r#"[{"seg":"Core","a":0.4,"b":0.35}]"#,
        ),
        (
            r#""kind":"NestedFunnel","xField":"stage","yFields":["v"],"stages":["Top","Mid"],"funnelBase":"Conversion""#,
            r#"[{"stage":"Top","v":100},{"stage":"Mid","v":60}]"#,
        ),
        (
            r#""kind":"Dumbbell","xField":"item","yFields":["a"],"series2":"b""#,
            r#"[{"item":"North","a":10,"b":14}]"#,
        ),
        (
            r#""kind":"Waterfall","xField":"step","yFields":["v"],"steps":[{"key":"Start","kind":"Delta"},{"key":"End","kind":"Total"}]"#,
            r#"[{"step":"Start","v":100},{"step":"End","v":100}]"#,
        ),
        (
            r#""kind":"Slope","xField":"item","yFields":["p1"],"series2":"p2","moverThreshold":5"#,
            r#"[{"item":"North","p1":10,"p2":18}]"#,
        ),
        (
            r#""kind":"CorrespondenceMap","xField":"d1","yFields":["d2"],"rowField":"item","columnField":"trait","inertia":[0.62,0.24]"#,
            r#"[{"item":"North","d1":0.4,"d2":0.2},{"trait":"Fast","d1":0.35,"d2":0.18}]"#,
        ),
    ] {
        let node = chart(members, rows);
        let wire = encode_node(&node);
        let again = decode_node(&wire).expect("decodes");
        assert_eq!(encode_node(&again), wire);
        assert_eq!(findings(&node), []);

        let NodeKind::Chart(spec) = &node.kind else {
            panic!("not a Chart");
        };
        let JVal::Arr(parsed_rows) = parse(rows).expect("rows parse") else {
            panic!("rows not array");
        };
        assert!(matches!(
            try_lower_with_diagnostics(spec, &parsed_rows, &ChartLowerStyle::default()),
            ChartLowering::NotLowered { .. }
        ));
        assert!(table_model(spec, &parsed_rows).is_none());
    }
}

#[test]
fn promoted_chart_kinds_refuse_handles_stacking_and_non_numeric_biplot_x() {
    let handle = r#""handles":[{"label":"T","moves":{"$type":"ReferenceLine","max":10,"min":0,"value":5},"stateKey":"k"}]"#;
    for (noun, members) in [
        (
            "fan",
            r#""kind":"Fan","xField":"seg","yFields":["a"],"series2":"b""#,
        ),
        (
            "funnel",
            r#""kind":"NestedFunnel","xField":"s","yFields":["v"],"stages":["A","B"]"#,
        ),
        (
            "dumbbell",
            r#""kind":"Dumbbell","xField":"item","yFields":["a"],"series2":"b""#,
        ),
        (
            "waterfall",
            r#""kind":"Waterfall","xField":"step","yFields":["v"]"#,
        ),
        (
            "slope chart",
            r#""kind":"Slope","xField":"item","yFields":["p1"],"series2":"p2""#,
        ),
        (
            "correspondence map",
            r#""kind":"CorrespondenceMap","xField":"d1","yFields":["d2"],"rowField":"r","columnField":"c""#,
        ),
    ] {
        let with_handle = chart(&format!("{members},{handle}"), "[]");
        let found = findings(&with_handle);
        assert!(
            matches!(&found[..], [("FUARAN217", said)] if said.contains(&format!("nothing to move on a {noun}"))),
            "{noun}: {found:?}"
        );

        let stacked = chart(&format!("{members},\"stacked\":true"), "[]");
        assert_eq!(findings(&stacked)[0].0, "FUARAN089");
    }

    let biplot_bad_x = r#"{"id":"c","kind":{"$type":"Chart","kind":"CorrespondenceMap","xField":"d1","yFields":["d2"],"rowField":"r","columnField":"c","source":{"$type":"Transform","pipeline":[],"source":{"columns":{"d1":[],"d2":[],"r":[],"c":[]},"schema":[{"name":"d1","type":"string"},{"name":"d2","type":"float"},{"name":"r","type":"string"},{"name":"c","type":"string"}]}}}}"#;
    let node = decode_node(&render_canonical(&parse(biplot_bad_x).expect("parses"))).unwrap();
    let codes: Vec<_> = findings(&node).into_iter().map(|(c, _)| c).collect();
    assert_eq!(codes, ["FUARAN087"]);
}

#[test]
fn fuaran218_agrees_with_every_promoted_corpus_drawing() {
    let dir = common::corpus_root()
        .join("chart-lowering")
        .join("promoted");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("promoted dir")
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".input.json").map(str::to_string)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 24, "found {} cases", names.len());

    let mut refused = 0;
    for name in &names {
        let read = |part: &str| {
            std::fs::read_to_string(dir.join(format!("{name}.{part}.json"))).expect("file")
        };
        let root = parse(&read("input")).expect("input");
        let data = root.field("data").expect("data").clone();
        let JVal::Obj(mut node) = root.field("node").expect("node").clone() else {
            panic!("node");
        };
        let Some((_, JVal::Obj(kind))) = node.iter_mut().find(|(k, _)| k == "kind") else {
            panic!("kind");
        };
        let source = JVal::Obj(vec![
            ("$type".to_string(), JVal::Str("Static".to_string())),
            ("value".to_string(), data),
        ]);
        if let Some((_, slot)) = kind.iter_mut().find(|(k, _)| k == "source") {
            *slot = source;
        } else {
            kind.push(("source".to_string(), source));
        }
        let decoded = decode_node(&render_canonical(&JVal::Obj(node))).expect("decodes");
        let found: Vec<_> = findings(&decoded)
            .into_iter()
            .filter(|(c, _)| *c == "FUARAN218")
            .collect();
        let diag = read("diagnostics");
        if diag.contains(r#""mark-shape""#) {
            refused += 1;
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            let (_, msg) = &found[0];
            let words = msg
                .strip_prefix(&format!("chart '{}' ", decoded.id))
                .and_then(|s| s.strip_suffix(" (Phase 2656)"))
                .unwrap_or_else(|| panic!("{name}: unexpected message {msg}"));
            assert!(
                read("expected").contains(words),
                "{name}: '{words}' not in expected drawing"
            );
        } else {
            assert!(found.is_empty(), "{name}: {found:?}");
        }
    }
    assert!(refused >= 4, "refused={refused}");
}
