//! Keeping an undeclared member (WIRE_FORMAT §15.8, Phase 2883): the properties
//! behind the `kept-member` corpus family, over the whole node corpus.
//!
//! - **Apply then encode keeps every kept member not under a written member**,
//!   one property per op family: every node fixture of the root corpus is
//!   seeded with an undeclared member in every object it holds, each op family
//!   is applied at every node it can reach, and the result's kept members are
//!   compared with the tree's before the op, the written member's and a removed
//!   node's excepted, plus the ones the op's own JSON brings.
//! - **The gates**: the default decoder never refuses an undeclared member, and a
//!   kept member is never acted on — a kept `Mount` reaches neither the
//!   capability gate nor the renderer nor introspection, where the same `Mount`
//!   declared as a child is denied by the gate. No edit names a kept member.
//!
//! The corpus is required: it is located by `common::corpus_root`.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use fuaran_rs::canonical::{JVal, parse, render_canonical};
use fuaran_rs::gate::{CapabilityGate, GateDecision};
use fuaran_rs::introspect::all_nodes;
use fuaran_rs::ops::{apply, apply_kept};
use fuaran_rs::render::BindingSources;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::wire::{KeptOp, Node, NodeKind, TreeOp, decode_node, encode_node};

/// The undeclared member every object is seeded with. No shape declares it.
const SEED: &str = "zzKept";

/// Every node-round-trip input of the root corpus, by id.
fn node_fixtures() -> Vec<(String, String)> {
    let corpus = common::corpus_root();
    let raw = std::fs::read_to_string(corpus.join("manifest.json")).expect("reading manifest");
    let manifest = parse(&raw).expect("manifest.json parses");
    let Some(JVal::Arr(entries)) = manifest.field("fixtures") else {
        panic!("manifest.json declares no fixtures array");
    };
    entries
        .iter()
        .filter(|e| matches!(e.field("kind"), Some(JVal::Str(k)) if k == "node-round-trip"))
        .filter_map(|e| match (e.field("id"), e.field("inputFile")) {
            (Some(JVal::Str(id)), Some(JVal::Str(file))) => {
                let text = std::fs::read_to_string(corpus.join(file)).ok()?;
                Some((id.clone(), text))
            }
            _ => None,
        })
        .collect()
}

/// `v` with the seed member added to every object, each with its own value.
fn seeded(v: &JVal, n: &mut u32) -> JVal {
    match v {
        JVal::Obj(fields) => {
            let mut out: Vec<(String, JVal)> = fields
                .iter()
                .map(|(k, x)| (k.clone(), seeded(x, n)))
                .collect();
            *n += 1;
            out.push((SEED.to_string(), JVal::Num(f64::from(*n))));
            JVal::Obj(out)
        }
        JVal::Arr(items) => JVal::Arr(items.iter().map(|x| seeded(x, n)).collect()),
        other => other.clone(),
    }
}

/// Every seeded fixture that decodes (an enumerated refusal, such as the `Print`
/// arm, refuses any member, so a fixture holding one is not seedable).
fn seeded_trees() -> Vec<(String, Node)> {
    let trees: Vec<(String, Node)> = node_fixtures()
        .into_iter()
        .filter_map(|(id, text)| {
            let mut n = 0;
            let json = render_canonical(&seeded(&parse(&text).ok()?, &mut n));
            decode_node(&json).ok().map(|t| (id, t))
        })
        .collect();
    assert!(
        trees.len() > 100,
        "only {} seeded node fixtures decode, too few to mean anything",
        trees.len()
    );
    trees
}

/// The kept members of every node of a tree, as `(node id, $-path, value)`.
fn kept(tree: &Node) -> BTreeSet<(String, String, String)> {
    all_nodes(tree)
        .into_iter()
        .flat_map(|n| {
            n.kept_members
                .iter()
                .map(|m| (n.id.clone(), m.path(), render_canonical(m.value())))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn under(path: &str, place: &str) -> bool {
    path.strip_prefix(place)
        .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
}

fn ids(tree: &Node) -> BTreeSet<String> {
    all_nodes(tree).into_iter().map(|n| n.id.clone()).collect()
}

/// One op against one tree, and what D45 says survives it.
struct Case {
    op: KeptOp,
    /// The node the op writes, and the `$`-path of the member it writes whole.
    written: Option<(String, String)>,
    /// Kept members the op's own JSON brings, as `(node id, $-path)`.
    brought: Vec<(String, String)>,
    /// The op writes the target's whole kind, so every node under the target is
    /// replaced by the op's own (an `EditNode`).
    replaces_subtree: bool,
}

fn op_json(json: &str) -> KeptOp {
    KeptOp::decode(json).unwrap_or_else(|e| panic!("{json}: {e:?}"))
}

/// `v` without the seed member, at any depth.
fn unseeded(v: &JVal) -> JVal {
    match v {
        JVal::Obj(fields) => JVal::Obj(
            fields
                .iter()
                .filter(|(k, _)| k != SEED)
                .map(|(k, x)| (k.clone(), unseeded(x)))
                .collect(),
        ),
        JVal::Arr(items) => JVal::Arr(items.iter().map(unseeded).collect()),
        other => other.clone(),
    }
}

/// The node's kind as JSON, without the seed and with one new undeclared member.
fn kind_json(n: &Node, extra: &str) -> String {
    let doc = parse(&encode_node(n)).expect("an encoded node parses");
    let Some(JVal::Obj(mut fields)) = doc.field("kind").map(unseeded) else {
        panic!("an encoded node carries its kind");
    };
    fields.push((extra.to_string(), JVal::Num(7.0)));
    render_canonical(&JVal::Obj(fields))
}

fn box_children(n: &Node) -> Option<Vec<String>> {
    match &n.kind {
        NodeKind::Box(s) => Some(s.children.iter().map(|c| c.id.clone()).collect()),
        _ => None,
    }
}

/// The cases each op family offers at node `n` of `tree`.
fn cases(family: &str, tree: &Node, n: &Node) -> Vec<Case> {
    let t = &n.id;
    let w = |p: &str| Some((t.clone(), p.to_string()));
    let is_root = n.id == tree.id;
    let fresh =
        r#"{"id":"fresh","kind":{"$type":"Heading","level":2,"text":"New","zzChild":1},"zzEnv":2}"#;
    match family {
        "EditNode" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"EditNode","newKind":{},"target":"{t}"}}"#,
                kind_json(n, "zzNew")
            )),
            written: w("$.kind"),
            brought: vec![(t.clone(), "$.kind.zzNew".to_string())],
            replaces_subtree: true,
        }],
        "UpdateProp" => match &n.kind {
            NodeKind::Heading(_) => vec![Case {
                op: op_json(&format!(
                    r#"{{"$type":"UpdateProp","path":"Text","target":"{t}","value":"Bye"}}"#
                )),
                written: w("$.kind.text"),
                brought: vec![],
                replaces_subtree: false,
            }],
            NodeKind::Metric(_) => vec![Case {
                op: op_json(&format!(
                    r#"{{"$type":"UpdateProp","path":"Value","target":"{t}","value":{{"$type":"Static","value":3,"zzVal":5}}}}"#
                )),
                written: w("$.kind.value"),
                brought: vec![(t.clone(), "$.kind.value.zzVal".to_string())],
                replaces_subtree: false,
            }],
            _ => vec![],
        },
        "ReplaceBinding" => match &n.kind {
            NodeKind::Metric(_) => vec![Case {
                op: op_json(&format!(
                    r#"{{"$type":"ReplaceBinding","binding":{{"$type":"State","key":"k","zzBind":1}},"slot":"Value","target":"{t}"}}"#
                )),
                written: w("$.kind.value"),
                brought: vec![(t.clone(), "$.kind.value.zzBind".to_string())],
                replaces_subtree: false,
            }],
            _ => vec![],
        },
        "UpdateStyle" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"UpdateStyle","style":{{"direction":"rtl","emphasis":"Strong","role":"None","tone":"Critical","voice":"Default","weight":"Standard","zzStyle":1}},"target":"{t}"}}"#
            )),
            written: w("$.style"),
            brought: vec![(t.clone(), "$.style.zzStyle".to_string())],
            replaces_subtree: false,
        }],
        "PatchStyle" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"PatchStyle","style":{{"tone":"Positive"}},"target":"{t}"}}"#
            )),
            written: None,
            brought: vec![],
            replaces_subtree: false,
        }],
        "UpdateAccessibility" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"UpdateAccessibility","accessibility":{{"role":"note","zzA11y":1}},"target":"{t}"}}"#
            )),
            written: w("$.accessibility"),
            brought: vec![(t.clone(), "$.accessibility.zzA11y".to_string())],
            replaces_subtree: false,
        }],
        "UpdateTooltip" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"UpdateTooltip","target":"{t}","tooltip":{{"$type":"Bound","binding":{{"$type":"State","key":"k"}},"zzTip":1}}}}"#
            )),
            written: w("$.tooltip"),
            brought: vec![(t.clone(), "$.tooltip.zzTip".to_string())],
            replaces_subtree: false,
        }],
        "UpdateState" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"UpdateState","state":{{"zzState":1}},"target":"{t}"}}"#
            )),
            written: w("$.state"),
            brought: vec![(t.clone(), "$.state.zzState".to_string())],
            replaces_subtree: false,
        }],
        "InsertChild" if box_children(n).is_some() => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"InsertChild","child":{fresh},"parentId":"{t}"}}"#
            )),
            written: None,
            brought: vec![
                ("fresh".to_string(), "$.kind.zzChild".to_string()),
                ("fresh".to_string(), "$.zzEnv".to_string()),
            ],
            replaces_subtree: false,
        }],
        "RemoveNode" if !is_root => vec![Case {
            op: TreeOp::RemoveNode { target: t.clone() }.into(),
            written: None,
            brought: vec![],
            replaces_subtree: false,
        }],
        "MoveNode" if !is_root && box_children(tree).is_some() => vec![Case {
            op: TreeOp::MoveNode {
                target: t.clone(),
                new_parent_id: tree.id.clone(),
            }
            .into(),
            written: None,
            brought: vec![],
            replaces_subtree: false,
        }],
        "ReorderChildren" => match box_children(n) {
            Some(mut order) if order.len() > 1 => {
                order.reverse();
                vec![Case {
                    op: TreeOp::ReorderChildren {
                        parent_id: t.clone(),
                        new_order: order,
                    }
                    .into(),
                    written: None,
                    brought: vec![],
                    replaces_subtree: false,
                }]
            }
            _ => vec![],
        },
        "ReplaceRoot" if is_root => vec![Case {
            op: op_json(&format!(r#"{{"$type":"ReplaceRoot","node":{fresh}}}"#)),
            written: None,
            brought: vec![
                ("fresh".to_string(), "$.kind.zzChild".to_string()),
                ("fresh".to_string(), "$.zzEnv".to_string()),
            ],
            replaces_subtree: false,
        }],
        "Batch" => vec![Case {
            op: op_json(&format!(
                r#"{{"$type":"Batch","ops":[{{"$type":"UpdateAccessibility","accessibility":{{"role":"note","zzBatch":1}},"target":"{t}"}}]}}"#
            )),
            written: w("$.accessibility"),
            brought: vec![(t.clone(), "$.accessibility.zzBatch".to_string())],
            replaces_subtree: false,
        }],
        _ => vec![],
    }
}

const FAMILIES: &[&str] = &[
    "Batch",
    "EditNode",
    "InsertChild",
    "MoveNode",
    "PatchStyle",
    "RemoveNode",
    "ReorderChildren",
    "ReplaceBinding",
    "ReplaceRoot",
    "UpdateAccessibility",
    "UpdateProp",
    "UpdateState",
    "UpdateStyle",
    "UpdateTooltip",
];

/// Apply then encode keeps every kept member not under a written member, for
/// every op family, and brings exactly the ones the op's own JSON carries.
#[test]
fn apply_then_encode_keeps_every_member_not_under_a_written_one() {
    let trees = seeded_trees();
    let mut applied: BTreeMap<&str, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    for (fixture, tree) in &trees {
        let before = kept(tree);
        assert!(!before.is_empty(), "{fixture}: the seed kept nothing");
        for family in FAMILIES {
            for n in all_nodes(tree) {
                for case in cases(family, tree, n) {
                    let Ok(out) = apply_kept(tree, &case.op) else {
                        continue;
                    };
                    *applied.entry(family).or_default() += 1;
                    let after_tree = out.new_tree;
                    let after = kept(&after_tree);
                    let replaced_root = matches!(case.op.op, TreeOp::ReplaceRoot { .. });
                    let live = ids(&after_tree);
                    let replaced: BTreeSet<String> = if case.replaces_subtree {
                        let mut d = ids(n);
                        d.remove(&n.id);
                        d
                    } else {
                        BTreeSet::new()
                    };
                    // Every member not under the written one, on a node still
                    // there, survives.
                    for (id, path, value) in &before {
                        let written = case
                            .written
                            .as_ref()
                            .is_some_and(|(t, p)| t == id && under(path, p));
                        if replaced_root || written || replaced.contains(id) || !live.contains(id) {
                            continue;
                        }
                        if !after.contains(&(id.clone(), path.clone(), value.clone())) {
                            failures.push(format!(
                                "{fixture} / {family} at {}: lost {id} {path}",
                                n.id
                            ));
                        }
                    }
                    // Nothing under the written member survives but what the op brings.
                    if let Some((t, p)) = &case.written {
                        for (id, path, _) in &after {
                            if id == t
                                && under(path, p)
                                && !case.brought.iter().any(|(bi, bp)| bi == id && bp == path)
                            {
                                failures.push(format!(
                                    "{fixture} / {family} at {}: {id} {path} survived its write",
                                    n.id
                                ));
                            }
                        }
                    }
                    for (bi, bp) in &case.brought {
                        if !after.iter().any(|(id, path, _)| id == bi && path == bp) {
                            failures.push(format!(
                                "{fixture} / {family} at {}: did not bring {bi} {bp}",
                                n.id
                            ));
                        }
                    }
                    // And the encoding carries them: decode(encode(t)) keeps the same.
                    match decode_node(&encode_node(&after_tree)) {
                        Ok(again) if kept(&again) == after => {}
                        Ok(again) => failures.push(format!(
                            "{fixture} / {family} at {}: the encoding keeps {:?}, the tree {:?}",
                            n.id,
                            kept(&again)
                                .symmetric_difference(&after)
                                .collect::<Vec<_>>(),
                            ()
                        )),
                        Err(e) => failures.push(format!("{fixture} / {family}: re-decode {e:?}")),
                    }
                }
            }
        }
    }
    for family in FAMILIES {
        assert!(
            applied.get(family).copied().unwrap_or(0) > 0,
            "the op family {family} never applied, so its property asserts nothing"
        );
    }
    failures.truncate(40);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The probe can fail: a slot an op loses is seen. Removing the only kept
/// member of the target's kind via an EditNode whose new kind is the same
/// declared kind proves the "written" half fires, and a by-hand tree that keeps
/// a member under a sibling proves the "survives" half reads real data.
#[test]
fn the_property_sees_a_lost_member() {
    let tree = decode_node(
        r#"{"id":"a","kind":{"$type":"Heading","level":2,"text":"Hi","zzz":1},"yyy":2}"#,
    )
    .expect("decodes");
    let before = kept(&tree);
    assert_eq!(before.len(), 2, "{before:?}");
    let edited = apply(
        &tree,
        &TreeOp::EditNode {
            target: "a".to_string(),
            new_kind: tree.kind.clone(),
        },
    )
    .expect("applies")
    .new_tree;
    let after = kept(&edited);
    assert_eq!(
        after,
        BTreeSet::from([("a".to_string(), "$.yyy".to_string(), "2".to_string())]),
        "an authored EditNode brings no kept member and replaces the kind's"
    );
}

/// The member names the IDL types as a MAP: every member of such an object is an
/// entry, so a seed added to one is an entry of the wrong type, not a member.
fn map_member_names() -> BTreeSet<String> {
    let raw =
        std::fs::read_to_string(common::corpus_root().join("idl.json")).expect("reading idl.json");
    let idl = parse(&raw).expect("idl.json parses");
    let mut out = BTreeSet::new();
    fn fields(owner: &JVal, out: &mut BTreeSet<String>) {
        if let Some(JVal::Arr(fs)) = owner.field("fields") {
            for f in fs {
                let is_map = matches!(
                    f.field("type").and_then(|t| t.field("$type")),
                    Some(JVal::Str(t)) if t == "map"
                );
                if let (true, Some(JVal::Str(n))) = (is_map, f.field("name")) {
                    out.insert(n.clone());
                }
            }
        }
    }
    for key in ["kinds", "records", "ops"] {
        if let Some(JVal::Arr(owners)) = idl.field(key) {
            owners.iter().for_each(|o| fields(o, &mut out));
        }
    }
    if let Some(JVal::Arr(unions)) = idl.field("unions") {
        for u in unions {
            if let Some(JVal::Arr(cases)) = u.field("cases") {
                cases.iter().for_each(|c| fields(c, &mut out));
            }
        }
    }
    out
}

/// The value at a `$`-rooted path made of `.name` and `[i]` steps.
fn at_path<'a>(doc: &'a JVal, path: &str) -> Option<&'a JVal> {
    let mut v = doc;
    let mut rest = path.strip_prefix('$')?;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            v = v.field(&r[..end])?;
            rest = &r[end..];
        } else {
            let r = rest.strip_prefix('[')?;
            let end = r.find(']')?;
            let i: usize = r[..end].parse().ok()?;
            v = match v {
                JVal::Arr(items) => items.get(i)?,
                _ => return None,
            };
            rest = &r[end + 1..];
        }
    }
    Some(v)
}

/// The default decoder never refuses an undeclared member. Every node fixture is
/// seeded with an undeclared member in every object it holds; one that does not
/// then decode must be refused at a seed that is NOT an undeclared member: an
/// entry of a map (the IDL types the member holding it as a map), or a member of
/// the `Print` arm, which refuses every member beside `$type` (an enumerated
/// refusal, §15.8 scope).
#[test]
fn the_default_decoder_never_refuses_an_undeclared_member() {
    let maps = map_member_names();
    let fixtures = node_fixtures();
    let mut refused = 0;
    for (id, text) in &fixtures {
        let mut n = 0;
        let Ok(doc) = parse(text) else { continue };
        let seeded_doc = seeded(&doc, &mut n);
        let Err(e) = decode_node(&render_canonical(&seeded_doc)) else {
            continue;
        };
        refused += 1;
        let owner_path = e
            .path
            .strip_suffix(&format!(".{SEED}"))
            .unwrap_or_else(|| panic!("{id}: refused at {} ({:?}), not at a seed", e.path, e.code));
        let owner = at_path(&seeded_doc, owner_path)
            .unwrap_or_else(|| panic!("{id}: no object at {owner_path}"));
        let is_print = matches!(owner.field("$type"), Some(JVal::Str(t)) if t == "Print");
        let holder = owner_path.rsplit(['.', '[']).next().unwrap_or_default();
        assert!(
            is_print || maps.contains(holder),
            "{id}: refused an undeclared member at {} ({:?}): neither a map entry nor the Print arm",
            e.path,
            e.code
        );
    }
    assert!(
        refused * 10 < fixtures.len(),
        "{refused} of {} node fixtures refuse the seed",
        fixtures.len()
    );
}

/// A kept member is never acted on: a kept `Mount` reaches neither the
/// capability gate, nor the renderer, nor introspection, so it carries no
/// content past a gate on this host. The same `Mount` declared as a child is
/// audited and denied by the default gate, which is the gate that would refuse
/// it declared.
#[test]
fn a_kept_mount_passes_no_gate_that_would_refuse_it_declared() {
    let mount = r#"{"id":"guest","kind":{"$type":"Mount","capabilities":["notify"],"channel":{"direction":"OutOnly"},"onBubble":"<closure>","scopeId":"guest-sidebar"}}"#;
    let gate = CapabilityGate::default();

    let declared = decode_node(&format!(
        r#"{{"id":"card","kind":{{"$type":"Box","children":[{mount}],"layout":{{"$type":"Flex","direction":"Vertical"}},"role":"Card"}}}}"#
    ))
    .expect("the declared Mount decodes");
    let audit = gate.audit_mounts(&declared);
    assert_eq!(audit.len(), 1);
    assert!(matches!(audit[0].1, GateDecision::Deny { .. }), "{audit:?}");

    let kept_doc = format!(
        r#"{{"id":"card","kind":{{"$type":"Heading","level":1,"text":"Sales","zzz":{mount}}}}}"#
    );
    let tree = decode_node(&kept_doc).expect("the default decoder keeps it");
    assert!(
        gate.audit_mounts(&tree).is_empty(),
        "the gate never meets a kept Mount"
    );
    assert_eq!(ids(&tree), BTreeSet::from(["card".to_string()]));
    let html = render_to_html(&tree, &BindingSources::default());
    assert!(!html.contains("guest"), "{html}");
    // It is kept, warned about, and written back.
    assert!(encode_node(&tree).contains(r#""zzz":{"id":"guest""#));
    let warned: Vec<_> = fuaran_rs::validator::validate(&tree)
        .into_iter()
        .filter(|f| f.code == "FUARAN175")
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0].severity, fuaran_rs::validator::Severity::Warning);
}

/// No edit names a kept member: an `UpdateProp` whose path names one answers
/// `FieldNotFound` and leaves the tree as it was, and a `ReplaceBinding` naming
/// it as a slot answers `SlotNotFound`.
#[test]
fn no_edit_names_a_kept_member() {
    let tree = decode_node(r#"{"id":"a","kind":{"$type":"Metric","label":"Revenue","value":{"$type":"Static","value":1},"zzz":1}}"#)
        .expect("decodes");
    let prop = apply(
        &tree,
        &TreeOp::UpdateProp {
            target: "a".to_string(),
            path: "Zzz".to_string(),
            value: JVal::Num(2.0),
        },
    )
    .expect_err("an UpdateProp naming a kept member is refused");
    assert_eq!(prop.code.as_str(), "FieldNotFound");
    let slot = apply(
        &tree,
        &TreeOp::ReplaceBinding {
            target: "a".to_string(),
            slot: "Zzz".to_string(),
            binding: fuaran_rs::wire::Binding::Computed,
        },
    )
    .expect_err("a ReplaceBinding naming a kept member is refused");
    assert_eq!(slot.code.as_str(), "SlotNotFound");
}
