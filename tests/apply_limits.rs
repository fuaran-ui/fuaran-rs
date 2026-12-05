//! The apply-time §21 tree limits (Phase 2141): every op that can grow the
//! tree is checked on its RESULT, and one that takes it past `MAX_NODE_DEPTH`
//! or `MAX_NODES` is refused with `LimitExceeded`.
//!
//! `EditNode` can give a node a kind that holds children and `UpdateState` can
//! attach `onLoading` / `onEmpty` subtrees, so both put nodes into the tree;
//! `MoveNode` adds none, but moving one legal branch under the leaf of another
//! stacks two depths that each passed. All three were accepted past the limit.
//! The last tests certify this host against the shared
//! `apply/limits-apply.json`, `apply/duplicate-ids-apply.json`,
//! `apply/style-normalise-apply.json`, `apply/update-prop-apply.json`,
//! `apply/slot-reach-apply.json` and `apply/replace-binding-value-apply.json`
//! corpus families.

mod common;

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::limits::{MAX_NODE_DEPTH, MAX_NODES};
use fuaran_rs::ops::{ApplyErrorCode, apply, apply_kept};
use fuaran_rs::wire::{
    Binding, KeptMembers, KeptOp, Node, NodeKind, StateBehaviour, StaticValue, TreeOp, decode_node,
    decode_op, encode_node,
};

const FLEX: &str =
    r#""layout":{"$type":"Flex","direction":"Vertical","wrap":false},"role":"Group""#;

fn box_json(id: &str, children: &[String]) -> String {
    format!(
        r#"{{"id":"{id}","kind":{{"$type":"Box","children":[{}],{FLEX}}}}}"#,
        children.join(",")
    )
}

/// A Box chain `depth` levels deep: top `<prefix><depth>`, deepest `<prefix>1`.
fn chain_json(prefix: &str, depth: usize) -> String {
    let mut node = box_json(&format!("{prefix}1"), &[]);
    for d in 2..=depth {
        node = box_json(&format!("{prefix}{d}"), &[node]);
    }
    node
}

fn node(json: &str) -> Node {
    decode_node(json).expect("test tree decodes")
}

fn chain(depth: usize) -> Node {
    node(&chain_json("n", depth))
}

/// The kind of a Box holding `children` (wire JSON) — what an EditNode installs.
fn box_kind(children: &[String]) -> NodeKind {
    node(&box_json("carrier", children)).kind
}

/// A Box holding `n` leaves, built in memory: a document this wide would be
/// refused by the decoder before it reached apply.
fn wide(id: &str, n: usize) -> Node {
    let mut wide = node(&box_json(id, &[]));
    let leaf = node(&box_json("leaf", &[]));
    if let NodeKind::Box(spec) = &mut wide.kind {
        spec.children = (0..n)
            .map(|i| {
                let mut l = leaf.clone();
                l.id = format!("m{i}");
                l
            })
            .collect();
    }
    wide
}

fn edit(target: &str, new_kind: NodeKind) -> TreeOp {
    TreeOp::EditNode {
        kept: KeptMembers::empty(),
        target: target.into(),
        new_kind,
    }
}

fn loading(target: &str, n: Node) -> TreeOp {
    TreeOp::UpdateState {
        kept: KeptMembers::empty(),
        target: target.into(),
        state: StateBehaviour {
            on_loading: Some(Box::new(n)),
            on_empty: None,
            on_error: None,
        },
    }
}

fn mv(target: &str, new_parent_id: &str) -> TreeOp {
    TreeOp::MoveNode {
        kept: KeptMembers::empty(),
        target: target.into(),
        new_parent_id: new_parent_id.into(),
    }
}

fn forked(a: usize, b: usize) -> Node {
    node(&box_json("root", &[chain_json("a", a), chain_json("b", b)]))
}

fn assert_limit_exceeded(tree: &Node, op: &TreeOp, what: &str) {
    match apply(tree, op) {
        Ok(_) => panic!("{what}: applied past the limit"),
        Err(e) => assert_eq!(
            e.code,
            ApplyErrorCode::LimitExceeded,
            "{what}: {}",
            e.message
        ),
    }
}

#[test]
fn growing_ops_are_refused_past_the_limits() {
    let half = MAX_NODE_DEPTH / 2;
    let over = vec![box_json("over", &[])];
    let cases: Vec<(&str, Node, TreeOp)> = vec![
        (
            "EditNode past MAX_NODE_DEPTH",
            chain(MAX_NODE_DEPTH),
            edit("n1", box_kind(&over)),
        ),
        (
            "EditNode past MAX_NODES",
            chain(2),
            edit("n1", wide("carrier", MAX_NODES).kind),
        ),
        (
            "UpdateState past MAX_NODE_DEPTH",
            chain(MAX_NODE_DEPTH),
            loading("n1", node(&box_json("loading", &[]))),
        ),
        (
            "UpdateState past MAX_NODES",
            chain(2),
            loading("n1", wide("loading", MAX_NODES)),
        ),
        (
            "MoveNode stacking two legal branches",
            forked(half, half),
            mv(&format!("b{half}"), "a1"),
        ),
        (
            "Batch carrying a growing EditNode",
            chain(MAX_NODE_DEPTH),
            TreeOp::Batch(vec![edit("n1", box_kind(&over))], KeptMembers::empty()),
        ),
    ];
    for (what, tree, op) in &cases {
        assert_limit_exceeded(tree, op, what);
    }
}

#[test]
fn repeated_ids_do_not_hide_an_over_deep_payload() {
    // The guard reads the NODES an op carries, not their ids: a chain whose
    // every id is "x" has one id and many levels. Built in memory — the decoder
    // would refuse a document this deep.
    let mut deep = node(&box_json("x", &[]));
    for _ in 1..(MAX_NODE_DEPTH + 6) {
        let mut parent = node(&box_json("x", &[]));
        if let NodeKind::Box(spec) = &mut parent.kind {
            spec.children = vec![deep];
        }
        deep = parent;
    }
    assert_limit_exceeded(
        &node(&box_json("root", &[])),
        &TreeOp::ReplaceRoot {
            kept: KeptMembers::empty(),
            node: deep.clone(),
        },
        "ReplaceRoot",
    );
    let mut carrier = node(&box_json("carrier", &[]));
    if let NodeKind::Box(spec) = &mut carrier.kind {
        spec.children = vec![deep];
    }
    assert_limit_exceeded(&chain(2), &edit("n1", carrier.kind), "EditNode");
    // The decodable shape - a child repeating the edited id, one level past the
    // limit - is pinned by the corpus family below.
}

#[test]
fn growing_ops_landing_exactly_at_the_limit_apply() {
    let half = MAX_NODE_DEPTH / 2;
    let at = vec![box_json("at-the-limit", &[])];
    let cases: Vec<(&str, Node, TreeOp)> = vec![
        (
            "EditNode",
            chain(MAX_NODE_DEPTH - 1),
            edit("n1", box_kind(&at)),
        ),
        (
            "UpdateState",
            chain(MAX_NODE_DEPTH - 1),
            loading("n1", node(&box_json("loading", &[]))),
        ),
        (
            "MoveNode",
            forked(half, half - 1),
            mv(&format!("b{}", half - 1), "a1"),
        ),
    ];
    for (what, tree, op) in &cases {
        if let Err(e) = apply(tree, op) {
            panic!(
                "{what} reaching exactly MAX_NODE_DEPTH was refused: {}",
                e.message
            );
        }
    }
}

#[test]
fn an_edit_to_a_childless_kind_on_an_over_limit_tree_applies() {
    // An edit that puts no subtree in cannot grow the tree, so it is not
    // charged the walk, and refusing it would strand a tree it did not create.
    let mut over = chain(MAX_NODE_DEPTH);
    // Deepen past the decoder's ceiling in memory.
    for d in 0..5 {
        let mut parent = node(&box_json(&format!("top{d}"), &[]));
        if let NodeKind::Box(spec) = &mut parent.kind {
            spec.children = vec![over];
        }
        over = parent;
    }
    if let Err(e) = apply(&over, &edit("n1", box_kind(&[]))) {
        panic!("a non-growing EditNode was refused: {}", e.message);
    }
}

// ── The shared corpus family ────────────────────────────────────────────────

fn field<'a>(v: &'a JVal, key: &str) -> &'a JVal {
    match v {
        JVal::Obj(members) => members
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .unwrap_or_else(|| panic!("missing member {key}")),
        _ => panic!("expected an object holding {key}"),
    }
}

fn text(v: &JVal) -> &str {
    match v {
        JVal::Str(s) => s,
        _ => panic!("expected a string"),
    }
}

#[test]
fn limits_apply_corpus_holds_on_this_host() {
    certify_apply_family("limitsApply");
}

/// The `apply/duplicate-ids-apply.json` family (Phase 2172): an op that leaves
/// an id it installed held twice is refused with `DuplicateNodeId`. Certified
/// by the same runner, so the two families cannot be read two ways.
#[test]
fn duplicate_ids_apply_corpus_holds_on_this_host() {
    certify_apply_family("duplicateIdsApply");
}

/// The `apply/style-normalise-apply.json` family (Phase 2313): a style result
/// equal to the default record is stored as the absent slot, so the applied
/// tree encodes with no `style` member. Its vectors pin the result bytes.
#[test]
fn style_normalise_apply_corpus_holds_on_this_host() {
    certify_apply_family("styleNormaliseApply");
}

/// The `apply/update-prop-apply.json` family (Phase 1925): an `UpdateProp`
/// value is read through the decoder's own field rules — the §7.1 integer
/// slot, the §21.9 row bound, omission at a declared default.
#[test]
fn update_prop_apply_corpus_holds_on_this_host() {
    certify_apply_family("updatePropApply");
}

/// The `apply/slot-reach-apply.json` family (Phase 2942): `ReplaceBinding`
/// reaches every binding-typed field of a kind and refuses any other name with
/// `SlotNotFound`. Its accepting vectors pin the result bytes.
#[test]
fn slot_reach_apply_corpus_holds_on_this_host() {
    certify_apply_family("slotReachApply");
}

/// The `apply/replace-binding-value-apply.json` family (Phase 2943): a
/// `ReplaceBinding` whose `Static` value the slot's own decode rule cannot read
/// is refused with `KindMismatch`, while the same value as a `State` default is
/// carried; and one it can read is applied and written as the value it reads
/// (Phase 2955).
#[test]
fn replace_binding_value_apply_corpus_holds_on_this_host() {
    certify_apply_family("replaceBindingValueApply");
}

/// Phase 2955 — a `ReplaceBinding`'s `Static` value the slot can read is read by
/// the slot's own decode rule, so the typed tree holds the typed value the node
/// decoder makes of it, never the op's untyped `StaticValue::Ast`: a
/// `Sparkline.Source` holds a `FloatSeq`, a `Map.Source` its `Markers`, a
/// `Select.Source` its `Options` (a bare option string read as the option), a
/// `Select.Values` its `StringList`, and a rows slot its `Rows`. The wire bytes
/// of the first four already matched (encoder fix 8016109); the typed value did not.
#[test]
fn replace_binding_writes_a_readable_static_as_the_typed_value() {
    /// A tree, the slot, the op's `Static` value, and what the typed slot must hold.
    type TypedCase = (
        &'static str,
        &'static str,
        &'static str,
        fn(&StaticValue) -> bool,
    );
    let cases: [TypedCase; 6] = [
        (
            r#"{"id":"s","kind":{"$type":"Sparkline","source":{"$type":"Static","value":[1,2,3]}}}"#,
            "Source",
            r#"[1,2.5,"NaN"]"#,
            |v| matches!(v, StaticValue::FloatSeq(xs) if xs.len() == 3 && xs[2].is_nan()),
        ),
        (
            r#"{"id":"s","kind":{"$type":"Map","centreLatitude":51.5,"centreLongitude":-0.12,"source":{"$type":"State","key":"depots"},"zoom":6}}"#,
            "Source",
            r#"[{"label":"Depot","latitude":51.5,"longitude":-0.12}]"#,
            |v| matches!(v, StaticValue::Markers(ms) if ms.len() == 1),
        ),
        (
            r#"{"id":"s","kind":{"$type":"Select","label":"Region","source":{"$type":"State","key":"o"},"value":{"$type":"State","key":"r"}}}"#,
            "Source",
            r#"[{"label":"North","value":"n"}]"#,
            |v| matches!(v, StaticValue::Options(os) if os.len() == 1),
        ),
        (
            r#"{"id":"s","kind":{"$type":"Select","label":"Region","source":{"$type":"State","key":"o"},"value":{"$type":"State","key":"r"}}}"#,
            "Source",
            r#"["a"]"#,
            |v| matches!(v, StaticValue::Options(os) if os.len() == 1 && os[0].value == "a"),
        ),
        (
            r#"{"id":"s","kind":{"$type":"Select","label":"Tags","multiple":true,"source":{"$type":"State","key":"o"},"values":{"$type":"State","key":"t"}}}"#,
            "Values",
            r#"["north","south"]"#,
            |v| matches!(v, StaticValue::StringList(xs) if xs.len() == 2),
        ),
        (
            r#"{"id":"s","kind":{"$type":"DataGrid","columns":[{"field":"line","kind":{"$type":"Text"},"label":"Line"}],"rowKeyField":"line","source":{"$type":"Query","name":"lines"}}}"#,
            "Source",
            r#"[{"line":"a"}]"#,
            |v| matches!(v, StaticValue::Rows(rs) if rs.len() == 1),
        ),
    ];
    for (tree, slot, value, typed) in cases {
        let op = decode_op(&format!(
            r#"{{"$type":"ReplaceBinding","binding":{{"$type":"Static","value":{value}}},"slot":"{slot}","target":"s"}}"#
        ))
        .expect("the op decodes");
        let applied = apply(&node(tree), &op)
            .unwrap_or_else(|e| panic!("{slot} {value}: refused with {:?}", e.code))
            .new_tree;
        let binding = match &applied.kind {
            NodeKind::Sparkline(s) => Some(&s.source),
            NodeKind::Map(s) => Some(&s.source),
            NodeKind::Select(s) if slot == "Values" => s.values.as_ref(),
            NodeKind::Select(s) => Some(&s.source),
            NodeKind::DataGrid(s) => Some(&s.source),
            _ => None,
        };
        match binding {
            Some(Binding::Static { value: v }) => {
                assert!(
                    typed(v),
                    "{slot} {value}: the slot holds {v:?}, not the typed value"
                )
            }
            other => panic!("{slot} {value}: the slot holds {other:?}"),
        }
    }
}

/// The `apply/update-prop-reach-apply.json` family (Phase 2949): `UpdateProp`
/// reaches every declared member but a closure-typed or node-holding one, a
/// binding-typed member applies as `ReplaceBinding`, and the retired `Box`
/// names stay reached. Its refusals name no code: only the refusal is asserted.
#[test]
fn update_prop_reach_apply_corpus_holds_on_this_host() {
    certify_apply_family("updatePropReachApply");
}

/// Decode and apply every vector of one `apply/` family. The op is decoded and
/// applied on the kept path, so a value the op carries (an unreadable default,
/// Phase 2926) reaches the tree as the specification says. An accepting vector
/// that pins `expected.tree` also requires the applied tree to re-encode to
/// exactly those bytes; a rejecting vector naming no `expected.code` requires a
/// refusal, whatever its code.
fn certify_apply_family(family_id: &str) {
    let root = common::corpus_root();
    let read = |rel: &str| {
        let raw = std::fs::read_to_string(root.join(rel)).expect("corpus file reads");
        parse(&raw).expect("corpus file parses")
    };
    let manifest = read("apply/manifest.json");
    let JVal::Arr(families) = field(&manifest, "families") else {
        panic!("families is not an array")
    };
    let family = families
        .iter()
        .find(|f| text(field(f, "id")) == family_id)
        .unwrap_or_else(|| panic!("apply/manifest.json declares {family_id}"));
    let declared = match field(family, "vectors") {
        JVal::Num(n) => *n as usize,
        _ => panic!("vectors is not a number"),
    };
    let doc = read(&format!("apply/{}", text(field(family, "file"))));
    let JVal::Arr(vectors) = field(&doc, "vectors") else {
        panic!("vectors is not an array")
    };
    assert_eq!(
        vectors.len(),
        declared,
        "the manifest's vector count matches the family file"
    );

    for v in vectors {
        let id = text(field(v, "id"));
        let input = field(v, "input");
        let expected = field(v, "expected");
        let tree = decode_node(text(field(input, "tree")))
            .unwrap_or_else(|e| panic!("{id}: the tree did not decode: {e:?}"));
        let op = KeptOp::decode(text(field(input, "op")))
            .unwrap_or_else(|e| panic!("{id}: the op did not decode: {e:?}"));
        match (text(field(expected, "verdict")), apply_kept(&tree, &op)) {
            ("accept", Ok(outcome)) => {
                if let JVal::Obj(members) = expected
                    && let Some((_, want)) = members.iter().find(|(k, _)| k == "tree")
                {
                    assert_eq!(
                        encode_node(&outcome.new_tree),
                        text(want),
                        "{id}: the applied tree's canonical bytes"
                    );
                }
            }
            ("accept", Err(e)) => panic!("{id}: expected accept, refused with {:?}", e.code),
            ("reject", Err(e)) => {
                if expected.field("code").is_some() {
                    assert_eq!(
                        e.code.as_str(),
                        text(field(expected, "code")),
                        "{id}: the refusal code"
                    )
                }
            }
            ("reject", Ok(_)) => panic!("{id}: expected a refusal, the op applied"),
            (other, _) => panic!("{id}: unknown verdict {other}"),
        }
    }
}
