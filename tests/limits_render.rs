//! WIRE_FORMAT.md §21 render, markdown, drawing, fragment, and binding recursion limits.

mod common;

use std::time::Instant;

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::limits::MAX_NODE_DEPTH;
use fuaran_rs::render::bindings::{BindingSources, Resolution, resolve};
use fuaran_rs::render::markdown::to_html;
use fuaran_rs::render::render_to_html;
use fuaran_rs::wire::{
    Binding, DecodeErrorCode, DrawStyle, Node, NodeKind, Shape, StaticValue, decode_node,
};

fn str_field(v: &JVal, key: &str) -> Option<String> {
    match v.field(key) {
        Some(JVal::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn num_field(v: &JVal, key: &str) -> Option<usize> {
    match v.field(key) {
        Some(JVal::Num(n)) => Some(*n as usize),
        _ => None,
    }
}

fn make_in_memory_chain(levels: usize) -> Node {
    let mut cur = decode_node(r#"{"id":"leaf","kind":{"$type":"Markdown","text":"ok"}}"#)
        .expect("leaf markdown node decodes");
    let template = decode_node(
        r#"{"id":"n","kind":{"$type":"Box","role":"Group","layout":{"$type":"Flex","direction":"Vertical","wrap":false},"children":[]}}"#,
    )
    .expect("box template decodes");
    for _ in 1..levels {
        let mut parent = template.clone();
        if let NodeKind::Box(ref mut spec) = parent.kind {
            spec.children = vec![cur];
        }
        cur = parent;
    }
    cur
}

fn make_local_chain(levels: usize) -> Binding {
    let mut cur = Binding::Static {
        value: StaticValue::Ast(JVal::Str("at-max".to_string())),
    };
    for _ in 1..levels {
        cur = Binding::Local {
            codec: None,
            commit_to: None,
            flush_on: fuaran_rs::wire::LocalFlushTrigger::OnBlur,
            initial_from: Box::new(cur),
            on_commit: None,
        };
    }
    cur
}

fn make_shape_chain(levels: usize) -> Shape {
    let mut cur = Shape::Circle {
        cx: 5.0,
        cy: 5.0,
        r: 3.0,
        style: DrawStyle::default(),
    };
    for _ in 1..levels {
        cur = Shape::Group {
            children: vec![cur],
            style: DrawStyle::default(),
        };
    }
    cur
}

#[test]
fn render_node_caps_in_memory_depth_past_max_node_depth() {
    let at_max = make_in_memory_chain(MAX_NODE_DEPTH);
    let html_max = render_to_html(&at_max, &BindingSources::default());
    assert!(!html_max.contains("data-fuaran-depth-exceeded"));

    let over = make_in_memory_chain(MAX_NODE_DEPTH + 1);
    let html_over = render_to_html(&over, &BindingSources::default());
    assert!(html_over.contains("data-fuaran-depth-exceeded=\"24\""));
}

#[test]
fn fragment_ref_namespaces_and_stops_cycles() {
    let ns_doc = r#"{"id":"root","kind":{"$type":"Box","role":"Group","layout":{"$type":"Flex","direction":"Vertical","wrap":false},"children":[{"id":"d1","kind":{"$type":"FragmentDecl","name":"inner","body":{"id":"leaf","kind":{"$type":"Markdown","text":"hi"}}}},{"id":"d2","kind":{"$type":"FragmentDecl","name":"outer","body":{"id":"r2","kind":{"$type":"FragmentRef","name":"inner"}}}},{"id":"r1","kind":{"$type":"FragmentRef","name":"outer"}}]}}"#;
    let tree = decode_node(ns_doc).expect("valid tree");
    let html = render_to_html(&tree, &BindingSources::default());
    assert!(
        html.contains(r#"id="r1.r2.leaf""#),
        "expected r1.r2.leaf in {html}"
    );

    let cycle_doc = r#"{"id":"root","kind":{"$type":"Box","role":"Group","layout":{"$type":"Flex","direction":"Vertical","wrap":false},"children":[{"id":"d","kind":{"$type":"FragmentDecl","name":"self","body":{"id":"r","kind":{"$type":"FragmentRef","name":"self"}}}},{"id":"entry","kind":{"$type":"FragmentRef","name":"self"}}]}}"#;
    let cycle_tree = decode_node(cycle_doc).expect("valid cycle doc");
    let cycle_html = render_to_html(&cycle_tree, &BindingSources::default());
    assert!(cycle_html.contains("fuaran-fragment-cycle-placeholder"));
}

#[test]
fn binding_chain_eval_caps_at_max_node_depth() {
    let sources = BindingSources::default();
    let max_b = make_local_chain(MAX_NODE_DEPTH);
    assert!(matches!(resolve(&sources, &max_b), Resolution::Resolved(_)));

    let over_b = make_local_chain(MAX_NODE_DEPTH + 1);
    match resolve(&sources, &over_b) {
        Resolution::Errored(msg) => assert!(msg.contains("MAX_NODE_DEPTH"), "{msg}"),
        other => panic!("expected Resolution::Errored, got {other:?}"),
    }
}

#[test]
fn shape_group_render_caps_svg_depth() {
    let mut tree = decode_node(
        r#"{"id":"svg","kind":{"$type":"Drawing","shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
    )
    .expect("drawing template decodes");
    if let NodeKind::Drawing(ref mut spec) = tree.kind {
        spec.shapes = vec![make_shape_chain(MAX_NODE_DEPTH + 1)];
    }
    let html = render_to_html(&tree, &BindingSources::default());
    assert!(html.contains(r#"data-fuaran-drawing-depth="exceeded""#));
}

#[test]
fn markdown_deep_nesting_renders_iteratively_and_linearly() {
    let mut md = String::new();
    for _ in 0..15_000 {
        md.push_str("*x ");
    }
    md.push_str("core");
    for _ in 0..15_000 {
        md.push_str(" y*");
    }
    let start = Instant::now();
    let html = to_html(&md);
    assert!(start.elapsed().as_secs_f64() < 2.0);
    assert!(html.contains("core"));
}

#[test]
fn limits_corpus_manifest_vectors_pass() {
    let corpus = common::corpus_root();
    let manifest_raw =
        std::fs::read_to_string(corpus.join("limits").join("manifest.json")).expect("manifest");
    let manifest = parse(&manifest_raw).expect("valid manifest");
    let Some(JVal::Arr(groups)) = manifest.field("groups") else {
        panic!("manifest groups missing");
    };
    for group in groups {
        let id = str_field(group, "id").expect("group id");
        if id == "markdown-adversarial"
            && let Some(file) = str_field(group, "file")
        {
            let md_raw =
                std::fs::read_to_string(corpus.join("limits").join(&file)).expect("markdown file");
            let md_json = parse(&md_raw).expect("valid md json");
            let Some(JVal::Arr(cases)) = md_json.field("cases") else {
                panic!("md cases");
            };
            for c in cases {
                let cid = str_field(c, "id").expect("case id");
                let src = str_field(c, "source").expect("case source");
                let start = Instant::now();
                let html = to_html(&src);
                assert!(
                    start.elapsed().as_secs_f64() < 2.0,
                    "markdown case {cid} took {:?}",
                    start.elapsed()
                );
                if let Some(needle) = str_field(c, "mustContain") {
                    assert!(
                        html.contains(&needle),
                        "markdown case {cid} missing {needle}"
                    );
                }
            }
            continue;
        }
        let Some(JVal::Arr(cases)) = group.field("cases") else {
            continue;
        };
        for c in cases {
            let cid = str_field(c, "id").expect("case id");
            if cid.starts_with("theme-") {
                continue;
            }
            let file = str_field(c, "file").expect("case file");
            let invariant = str_field(c, "invariant").expect("case invariant");
            let raw =
                std::fs::read_to_string(corpus.join("limits").join(&file)).expect("case file");
            match invariant.as_str() {
                "budget-capped" | "untruncated" | "cycle-stopped" | "skeleton-capped"
                | "skeleton-complete" => {
                    let node = decode_node(&raw).unwrap_or_else(|e| panic!("{cid}: {e}"));
                    let html = render_to_html(&node, &BindingSources::default());
                    if let Some(m) = str_field(c, "requiredMarker") {
                        assert!(html.contains(&m), "{cid} missing requiredMarker {m}");
                    }
                    if let Some(m) = str_field(c, "forbiddenMarker") {
                        assert!(!html.contains(&m), "{cid} has forbiddenMarker {m}");
                    }
                    if let Some(a) = str_field(c, "requiredAttribute") {
                        assert!(html.contains(&a), "{cid} missing requiredAttribute {a}");
                    }
                    if let Some(a) = str_field(c, "forbiddenAttribute") {
                        assert!(!html.contains(&a), "{cid} has forbiddenAttribute {a}");
                    }
                    if let Some(m) = str_field(c, "mustContain") {
                        assert!(html.contains(&m), "{cid} missing mustContain {m}");
                    }
                    if let Some(max_rows) = num_field(c, "maxSkeletonRows") {
                        let count = html.matches(r#"class="fuaran-skeleton-row""#).count();
                        assert!(
                            count > 0 && count <= max_rows,
                            "{cid}: got {count} rows, expected 1..={max_rows}"
                        );
                    }
                    if let Some(exp_rows) = num_field(c, "expectedSkeletonRows") {
                        let count = html.matches(r#"class="fuaran-skeleton-row""#).count();
                        assert_eq!(count, exp_rows, "{cid}: got {count} rows");
                    }
                }
                "reject-decode-and-cap-render" | "reject-decode-and-cap-eval" => {
                    let err = decode_node(&raw).expect_err(&format!("{cid} must fail decode"));
                    assert_eq!(err.code, DecodeErrorCode::LimitExceeded, "{cid}: {err}");
                }
                other => panic!("unhandled invariant {other} in {cid}"),
            }
        }
    }
}
