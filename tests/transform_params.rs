//! The `transform-params/` family (WIRE_FORMAT.md §3.3, Phase 3255): what one
//! parameter of a `Transform` or an `Expr` takes from its source under a `field`,
//! and the two ends of the pair a range control's slot holds.
//!
//! Each vector's `input` is decoded, the binding at its grid's `source` or its
//! metric's `value` is resolved over the vector's stores with nothing seeded, and the
//! rows left, the number or the error's words are compared.

mod common;

use std::collections::HashMap;

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::render::bindings::{
    NumberResolution, ResolvedRows, resolve_rows, resolve_scalar_number,
};
use fuaran_rs::render::{BindingSources, render_to_html};
use fuaran_rs::wire::{Binding, NodeKind, decode_node, encode_node};

fn text<'a>(v: &'a JVal, name: &str) -> &'a str {
    match v.field(name) {
        Some(JVal::Str(s)) => s,
        other => panic!("`{name}` is {other:?}"),
    }
}

fn store(v: &JVal, name: &str) -> HashMap<String, JVal> {
    match v.field(name) {
        Some(JVal::Obj(fields)) => fields.iter().map(|(k, x)| (k.clone(), x.clone())).collect(),
        _ => HashMap::new(),
    }
}

/// What the binding resolved to, spelt as the vector's `expected` is.
fn answered(sources: &BindingSources, binding: &Binding) -> String {
    if let ResolvedRows::Rows(rows) = resolve_rows(sources, binding) {
        let days: Vec<&str> = rows.iter().map(|row| text(row, "day")).collect();
        return days.join(" ");
    }
    match resolve_scalar_number(sources, binding) {
        NumberResolution::Resolved(n) => n.to_string(),
        NumberResolution::Errored(message) => format!("error {message}"),
        NumberResolution::NotResolved | NumberResolution::I18nUnresolved(_) => {
            "unresolved".to_string()
        }
    }
}

fn failure(v: &JVal) -> Option<String> {
    let input = text(v, "input");
    let node = match decode_node(input) {
        Ok(node) => node,
        Err(e) => return Some(format!("refused {e:?}")),
    };
    if encode_node(&node) != input {
        return Some("not written back as it was read".to_string());
    }
    let binding = match &node.kind {
        NodeKind::DataGrid(grid) => &grid.source,
        NodeKind::Metric(metric) => &metric.value,
        other => return Some(format!("no binding to resolve in {other:?}")),
    };
    let sources = BindingSources {
        state: store(v, "state"),
        filters: store(v, "filters"),
        ..BindingSources::default()
    };
    let got = answered(&sources, binding);
    let expected = v.field("expected").expect("a vector expects something");
    let (want, holds) = match (expected.field("days"), expected.field("value")) {
        (Some(JVal::Arr(days)), _) => {
            let days: Vec<&str> = days
                .iter()
                .map(|d| match d {
                    JVal::Str(s) => s.as_str(),
                    other => panic!("a day is {other:?}"),
                })
                .collect();
            let want = days.join(" ");
            let holds = got == want;
            (want, holds)
        }
        (_, Some(JVal::Num(n))) => (n.to_string(), got == n.to_string()),
        _ => {
            let words = text(expected, "error");
            let holds = got.starts_with("error ") && got.contains(words);
            (format!("error {words}"), holds)
        }
    };
    (!holds).then(|| format!("{got}, not {want}"))
}

#[test]
fn every_vector_takes_the_member_it_says() {
    let path = common::corpus_root().join("transform-params/transform-params-vectors.json");
    let raw = std::fs::read_to_string(&path).expect("the transform-params family is there");
    let doc = parse(&raw).expect("the transform-params vectors parse");
    let Some(JVal::Arr(vectors)) = doc.field("vectors") else {
        panic!("the transform-params family holds no vectors");
    };
    assert!(!vectors.is_empty());
    let failures: Vec<String> = vectors
        .iter()
        .filter_map(|v| failure(v).map(|why| format!("{}: {why}", text(v, "id"))))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ─── a range control shows the ends it has ───────────────────────────────────

fn values(kind: &str, held: &str) -> Vec<String> {
    let input = format!(
        r#"{{"id":"f","kind":{{"$type":"Form","fields":[{{"id":"fld","kind":{kind},"label":"Range"}}],"onSubmit":{{"$type":"Chain","ops":[]}},"submitLabel":"Go"}}}}"#
    );
    let node = decode_node(&input).expect("the form decodes");
    let state = parse(held).expect("the state parses");
    let sources = BindingSources {
        state: HashMap::from([("k".to_string(), state)]),
        ..BindingSources::default()
    };
    render_to_html(&node, &sources)
        .split(r#" value=""#)
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn an_end_nobody_has_given_is_blank() {
    let dates = r#"{"$type":"DateTimeRange","value":{"$type":"State","key":"k"},"variant":"Date"}"#;
    let numbers = r#"{"$type":"Range","value":{"$type":"State","key":"k"}}"#;
    for (kind, held, want) in [
        (dates, r#"{"from":"2026-03-01"}"#, ["2026-03-01", ""]),
        (
            dates,
            r#"{"from":"a","to":"b","values":["a","b"]}"#,
            ["a", "b"],
        ),
        (dates, "{}", ["", ""]),
        (dates, "3", ["", ""]),
        (numbers, r#"{"max":9}"#, ["", "9"]),
        (numbers, r#"{"max":9,"min":0}"#, ["0", "9"]),
        (numbers, r#"{"from":1,"to":2}"#, ["", ""]),
    ] {
        assert_eq!(values(kind, held), want, "{kind} over {held}");
    }
    // A control with no slot of its own shows the pair it is bound to.
    assert_eq!(values(r#"{"$type":"Range"}"#, "{}"), ["0", "0"]);
}
