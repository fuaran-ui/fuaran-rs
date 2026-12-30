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
use fuaran_rs::wire::{KeptMembers, KeptOp, Node, NodeKind, TreeOp, decode_node, encode_node};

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
        "AppendText"
            if matches!(
                &n.kind,
                NodeKind::Text(s) if matches!(s.text, fuaran_rs::wire::TextSource::Literal(_))
            ) || matches!(
                &n.kind,
                NodeKind::Markdown(s) if matches!(s.text, fuaran_rs::wire::TextSource::Literal(_))
            ) =>
        {
            vec![Case {
                op: op_json(&format!(
                    r#"{{"$type":"AppendText","delta":" more","target":"{t}"}}"#
                )),
                written: None,
                brought: vec![],
                replaces_subtree: false,
            }]
        }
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
            op: TreeOp::RemoveNode {
                kept: KeptMembers::empty(),
                target: t.clone(),
            }
            .into(),
            written: None,
            brought: vec![],
            replaces_subtree: false,
        }],
        "MoveNode" if !is_root && box_children(tree).is_some() => vec![Case {
            op: TreeOp::MoveNode {
                kept: KeptMembers::empty(),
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
                        kept: KeptMembers::empty(),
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
    "AppendText",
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
            kept: KeptMembers::empty(),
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
            kept: KeptMembers::empty(),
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
            kept: KeptMembers::empty(),
            target: "a".to_string(),
            slot: "Zzz".to_string(),
            binding: fuaran_rs::wire::Binding::Computed,
        },
    )
    .expect_err("a ReplaceBinding naming a kept member is refused");
    assert_eq!(slot.code.as_str(), "SlotNotFound");
}

// ─── Every position keeps its member (Phase 2909) ────────────────────────────
//
// For every object of every node fixture, one undeclared member is placed on it
// (A: the fixture as it stands) and, where the object is not the root, on the
// object reduced to its minimal form (B: `{}` or its `$type` alone, the form the
// encoder omits at a default), as WIRE_FORMAT §15.8 rules (2026-11-28 and
// 2026-11-29). A decode that keeps the member re-encodes it exactly once, ON the
// object it was read from, at a fixed point, and moves nothing else: the output
// with the member taken out re-encodes to the control's bytes (the fixture for A,
// the minimal form without the member for B).
//
// The exceptions are §15.8's, each named by `Exception`:
//
// - the hosted slot (`HostedSlot`);
// - the `Print` arm, an enumerated refusal (`PrintArm`);
// - an object the IDL types as a map (`MapEntry`): every member of it is an
//   entry, so the probe is an entry of the wrong type and is refused; such an
//   object is not decoded against a closed table, so it is no position (§15.8
//   scope).
//
// The other §15.8 classes cannot arise for this probe and the test checks why:
// the probe's name appears nowhere in `idl.json` and in no node fixture, so it is
// no declared alias or shorthand, no declared normalisation, no retired member,
// no `hostOnly` row, no member of an enumerated near-miss set and no member of a
// closed artefact. A minimal form the decoder refuses is no position either (B
// is then not run): its own control does not decode.

/// The probe member. No shape declares it.
const PROBE: &str = "zzProbe";

/// The §15.8 exceptions the every-position test meets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Exception {
    /// The hosted slot: a `Transform` binding whole (its columnar source and
    /// schema, its pipeline and every stage in it) and every expression (an
    /// `Expr` binding's `expr`, every `Expr` node and cell value inside a stage
    /// or a parameter). Decoded by the column codec that owns it (§3.6.26),
    /// which keeps that codec's rule: an object that is, or lies inside, a
    /// `Transform` or `Expr` binding case.
    HostedSlot,
    /// The `Print` arm (§3.6.14), an enumerated refusal: it refuses every member
    /// beside `$type`.
    PrintArm,
    /// An entry of an object the IDL types as a map: refused as an ill-typed
    /// entry, never an undeclared member.
    MapEntry,
}

#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
}

fn where_of(at: &[Step]) -> String {
    let mut p = "$".to_string();
    for s in at {
        match s {
            Step::Key(k) => p.push_str(&format!(".{k}")),
            Step::Index(i) => p.push_str(&format!("[{i}]")),
        }
    }
    p
}

/// Every object of `v`, by its steps from the root, the root first.
fn objects(v: &JVal, at: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
    match v {
        JVal::Obj(fields) => {
            out.push(at.clone());
            for (k, x) in fields {
                at.push(Step::Key(k.clone()));
                objects(x, at, out);
                at.pop();
            }
        }
        JVal::Arr(items) => {
            for (i, x) in items.iter().enumerate() {
                at.push(Step::Index(i));
                objects(x, at, out);
                at.pop();
            }
        }
        _ => {}
    }
}

fn value_at<'a>(v: &'a JVal, at: &[Step]) -> Option<&'a JVal> {
    at.iter().try_fold(v, |v, s| match (v, s) {
        (JVal::Obj(_), Step::Key(k)) => v.field(k),
        (JVal::Arr(items), Step::Index(i)) => items.get(*i),
        _ => None,
    })
}

/// `v` with the object at `at` replaced by `f` of its members.
/// An object's members, as the JSON layer holds them.
type Members = Vec<(String, JVal)>;

/// A rewrite of one object's members.
type Rewrite = dyn Fn(&[(String, JVal)]) -> Members;

fn replaced(v: &JVal, at: &[Step], f: &Rewrite) -> JVal {
    match (v, at.split_first()) {
        (JVal::Obj(fields), None) => JVal::Obj(f(fields)),
        (JVal::Obj(fields), Some((Step::Key(k), rest))) => JVal::Obj(
            fields
                .iter()
                .map(|(n, x)| {
                    let x = if n == k {
                        replaced(x, rest, f)
                    } else {
                        x.clone()
                    };
                    (n.clone(), x)
                })
                .collect(),
        ),
        (JVal::Arr(items), Some((Step::Index(i), rest))) => JVal::Arr(
            items
                .iter()
                .enumerate()
                .map(|(j, x)| {
                    if j == *i {
                        replaced(x, rest, f)
                    } else {
                        x.clone()
                    }
                })
                .collect(),
        ),
        _ => panic!("no object at {}", where_of(at)),
    }
}

fn with_probe(fields: &[(String, JVal)]) -> Members {
    let mut out = fields.to_vec();
    out.push((PROBE.to_string(), JVal::Num(1.0)));
    out
}

fn without_probe(fields: &[(String, JVal)]) -> Members {
    fields.iter().filter(|(k, _)| k != PROBE).cloned().collect()
}

fn minimal(fields: &[(String, JVal)]) -> Members {
    fields
        .iter()
        .filter(|(k, _)| k == "$type")
        .cloned()
        .collect()
}

fn type_of(v: Option<&JVal>) -> Option<&str> {
    match v.and_then(|o| o.field("$type")) {
        Some(JVal::Str(t)) => Some(t),
        _ => None,
    }
}

/// The exception the object at `at` falls under before any decode: the hosted
/// slot, when it is or lies inside a `Transform` or `Expr` binding case.
fn hosted(doc: &JVal, at: &[Step]) -> bool {
    (0..=at.len()).any(|n| matches!(type_of(value_at(doc, &at[..n])), Some("Transform" | "Expr")))
}

/// The exception a refusal of the probed document is: the `Print` arm, or an
/// entry of a map. Anything else is no exception.
fn refusal_exception(
    doc: &JVal,
    at: &[Step],
    maps: &BTreeSet<String>,
    err: &fuaran_rs::wire::DecodeError,
) -> Option<Exception> {
    if err.path != format!("{}.{PROBE}", where_of(at)) {
        return None;
    }
    if type_of(value_at(doc, at)) == Some("Print") {
        return Some(Exception::PrintArm);
    }
    match at.last() {
        Some(Step::Key(holder)) if maps.contains(holder) => Some(Exception::MapEntry),
        _ => None,
    }
}

fn reencoded(json: &str) -> Option<String> {
    decode_node(json).ok().map(|n| encode_node(&n))
}

/// Why the encoding `out` of the probed document (the probe on the object at
/// `at` of `control`) does not keep the probe; `None` when it keeps it.
fn lost(control: &JVal, at: &[Step], out: &str) -> Option<String> {
    let count = out.matches(&format!("\"{PROBE}\":1")).count();
    if count != 1 {
        return Some(format!("the member is written {count} times: {out}"));
    }
    let doc = parse(out).expect("an encoding parses");
    if value_at(&doc, at).and_then(|o| o.field(PROBE)) != Some(&JVal::Num(1.0)) {
        return Some(format!("the member is not on its object: {out}"));
    }
    if reencoded(out).as_deref() != Some(out) {
        return Some(format!("the encoding is no fixed point: {out}"));
    }
    let taken_out = render_canonical(&replaced(&doc, at, &without_probe));
    let want = reencoded(&render_canonical(control));
    if reencoded(&taken_out) != want {
        return Some(format!(
            "it moves more than the member: {out} (control {})",
            want.unwrap_or_default()
        ));
    }
    None
}

/// What the every-position test met: `(fixture variant $-path, why)` for each
/// position that loses its member, and how many positions it checked and
/// excused, by exception.
fn every_position() -> (Vec<String>, usize, BTreeMap<Exception, usize>) {
    let maps = map_member_names();
    let mut lost_at = Vec::new();
    let mut checked = 0;
    let mut excused: BTreeMap<Exception, usize> = BTreeMap::new();
    for (id, text) in node_fixtures() {
        let doc = parse(&text).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let mut all = Vec::new();
        objects(&doc, &mut Vec::new(), &mut all);
        for at in all {
            if hosted(&doc, &at) {
                *excused.entry(Exception::HostedSlot).or_default() += 1;
                continue;
            }
            let mut variants = vec![("A", doc.clone())];
            if !at.is_empty() {
                let control = replaced(&doc, &at, &minimal);
                if decode_node(&render_canonical(&control)).is_ok() {
                    variants.push(("B", control));
                }
            }
            for (variant, control) in variants {
                checked += 1;
                let probed = replaced(&control, &at, &with_probe);
                let place = format!("{id} {variant} {}", where_of(&at));
                match decode_node(&render_canonical(&probed)) {
                    Err(e) => match refusal_exception(&probed, &at, &maps, &e) {
                        Some(x) => *excused.entry(x).or_default() += 1,
                        None => {
                            lost_at.push(format!("{place}: refused ({:?} at {})", e.code, e.path))
                        }
                    },
                    Ok(n) => {
                        if let Some(why) = lost(&control, &at, &encode_node(&n)) {
                            lost_at.push(format!("{place}: {why}"));
                        }
                    }
                }
            }
        }
    }
    (lost_at, checked, excused)
}

/// Every object of every node fixture keeps an undeclared member, outside the
/// §15.8 exceptions.
#[test]
fn every_position_of_the_node_fixtures_keeps_an_undeclared_member() {
    let corpus = common::corpus_root();
    let idl = std::fs::read_to_string(corpus.join("idl.json")).expect("reading idl.json");
    assert!(!idl.contains(PROBE), "idl.json declares the probe member");
    for (id, text) in node_fixtures() {
        assert!(!text.contains(PROBE), "{id} carries the probe member");
    }
    let (lost_at, checked, excused) = every_position();
    assert!(checked > 1000, "only {checked} positions were checked");
    assert!(
        excused.contains_key(&Exception::HostedSlot),
        "the corpus no longer reaches the hosted slot: {excused:?}"
    );
    assert!(
        lost_at.is_empty(),
        "{} of {checked} positions lose an undeclared member outside the 15.8 exceptions ({excused:?}):\n{}",
        lost_at.len(),
        lost_at.join("\n")
    );
}

// ─── The ruled positions, one named case each (Phase 2909) ───────────────────

fn round_trip(json: &str) -> String {
    encode_node(&decode_node(json).unwrap_or_else(|e| panic!("{json}: {e:?}")))
}

/// A node holding one form field `id` of the given control kind.
fn form(id: &str, kind: &str) -> String {
    format!(
        r#"{{"id":"n","kind":{{"$type":"Form","fields":[{{"id":"{id}","kind":{kind},"label":"F"}}],"onSubmit":{{"$type":"Chain","ops":[]}},"submitLabel":"Go"}}}}"#
    )
}

/// A node holding one filter chip `name` of the given control kind.
fn filters(name: &str, kind: &str) -> String {
    format!(
        r#"{{"id":"n","kind":{{"$type":"Filters","items":[{{"kind":{kind},"label":"F","name":"{name}"}}]}}}}"#
    )
}

fn boxed(layout: &str) -> String {
    format!(r#"{{"id":"n","kind":{{"$type":"Box","children":[],"layout":{layout}}}}}"#)
}

/// A bare `Grid` with no column spec is canonicalised to `Auto`, the same object
/// re-spelled: it keeps its member on the `Auto`, and `Grid`'s own members, which
/// have no place on `Auto`, go (§15.8 carriage, ruled 2026-11-29).
#[test]
fn a_bare_grid_canonicalised_to_auto_keeps_its_member() {
    assert_eq!(
        round_trip(&boxed(r#"{"$type":"Grid","zzProbe":1}"#)),
        boxed(r#"{"$type":"Auto","zzProbe":1}"#)
    );
    assert_eq!(
        round_trip(&boxed(r#"{"$type":"Grid","gap":4,"zzProbe":{"a":[1]}}"#)),
        boxed(r#"{"$type":"Auto","zzProbe":{"a":[1]}}"#)
    );
    // Unchanged: no member, and a Grid that names its columns.
    assert_eq!(
        round_trip(&boxed(r#"{"$type":"Grid","gap":4}"#)),
        boxed(r#"{"$type":"Auto"}"#)
    );
    assert_eq!(
        round_trip(&boxed(r#"{"$type":"Grid","cols":2,"zzProbe":1}"#)),
        boxed(r#"{"$type":"Grid","cols":2,"zzProbe":1}"#)
    );
}

/// A `Range` value, the bare `{max, min}` pair, keeps its member, on a filter
/// chip and on a form field.
#[test]
fn a_range_value_keeps_its_member() {
    let chip = filters(
        "age",
        r#"{"$type":"Range","value":{"max":100,"min":0,"zzProbe":1}}"#,
    );
    assert_eq!(round_trip(&chip), chip);
    let field = form(
        "age",
        r#"{"$type":"Range","value":{"max":10,"min":2,"zzProbe":1}}"#,
    );
    assert_eq!(round_trip(&field), field);
}

/// A `DateTimeRange` value keeps its member, bare and bound: in the bare
/// `{from, to}` pair, and in the pair a `State` binding holds as its default.
#[test]
fn a_date_time_range_value_keeps_its_member_bare_and_bound() {
    let bare = form(
        "stay",
        r#"{"$type":"DateTimeRange","value":{"from":"2026-03-01","to":"2026-03-08","zzProbe":1},"variant":"Date"}"#,
    );
    assert_eq!(round_trip(&bare), bare);
    for key in ["shift", "other"] {
        let bound = form(
            "shift",
            &format!(
                r#"{{"$type":"DateTimeRange","value":{{"$type":"State","defaultValue":{{"from":"08:00","to":"17:00","zzProbe":1}},"key":"{key}"}},"variant":"Time"}}"#
            ),
        );
        assert_eq!(round_trip(&bound), bound);
    }
}

/// A State default pair that holds only an undeclared member keeps it, and so
/// does the empty pair: a default the slot cannot read is a VALUE, written back
/// as the document carried it (§5, ruled 2026-11-30, Phase 2911), so the binding
/// is not the field's auto-binding and the value is written, at either key.
#[test]
fn a_date_time_range_default_holding_only_a_member_keeps_it() {
    let dtr = |default: &str, key: &str| {
        form(
            "shift",
            &format!(
                r#"{{"$type":"DateTimeRange","value":{{"$type":"State","defaultValue":{default},"key":"{key}"}},"variant":"Time"}}"#
            ),
        )
    };
    for key in ["shift", "other"] {
        let kept = dtr(r#"{"zzProbe":1}"#, key);
        assert_eq!(round_trip(&kept), kept);
    }
    for key in ["shift", "other"] {
        for default in ["{}", r#"{"from":"08:00"}"#] {
            let carried = dtr(default, key);
            assert_eq!(round_trip(&carried), carried, "{default} at {key}");
        }
    }
}

/// An unreadable default at every typed slot is written back as carried, on each
/// binding arm that declares one, and never replaced by the slot's placeholder:
/// a number where options are typed, an object where text is, an array where a
/// switch reads a string (§5, ruled 2026-11-30, Phase 2911).
#[test]
fn an_unreadable_default_is_written_back_as_carried() {
    for doc in [
        form(
            "c",
            r#"{"$type":"Choice","options":{"$type":"State","defaultValue":5,"key":"opts"}}"#,
        ),
        form(
            "f",
            r#"{"$type":"Text","value":{"$type":"Selection","defaultValue":{"a":1},"field":"id","nodeId":"g"}}"#,
        ),
        r#"{"id":"f","kind":{"$type":"Fact","label":"L","value":{"$type":"Bound","binding":{"$type":"Selection","defaultValue":{"zzProbe":1},"field":"id","nodeId":"g"}}}}"#.to_string(),
        r#"{"id":"w","kind":{"$type":"Switch","cases":[{"child":{"id":"a","kind":{"$type":"Markdown","text":"A"}},"match":"a"}],"default":{"id":"b","kind":{"$type":"Markdown","text":"B"}},"on":{"$type":"Selection","defaultValue":[1],"field":"status","nodeId":"g"}}}"#.to_string(),
        filters(
            "stay",
            r#"{"$type":"DateTimeRange","value":{"$type":"Filter","defaultValue":{},"name":"stay"},"variant":"Date"}"#,
        ),
    ] {
        assert_eq!(round_trip(&doc), doc);
    }
    // Rule 3 inside a carried default: a member that is or holds null goes; a
    // default still holding a null element is not written at all.
    let text = |value: &str| form("f", &format!(r#"{{"$type":"Text","value":{value}}}"#));
    assert_eq!(
        round_trip(&text(
            r#"{"$type":"State","defaultValue":{"a":null,"b":1,"c":{"q":[null]}},"key":"other"}"#
        )),
        text(r#"{"$type":"State","defaultValue":{"b":1},"key":"other"}"#)
    );
    assert_eq!(
        round_trip(&text(
            r#"{"$type":"State","defaultValue":[1,null],"key":"other"}"#
        )),
        text(r#"{"$type":"State","key":"other"}"#)
    );
}

/// A control `value` the encoder omits as its context's auto-binding is written
/// with the object when it holds a kept member (§15.8 rule 5), on a form field
/// and on a filter chip, never as a bare object holding the member alone.
#[test]
fn an_auto_binding_holding_a_kept_member_is_written_with_it() {
    let text = form(
        "f",
        r#"{"$type":"Text","value":{"$type":"State","key":"f","zzProbe":1}}"#,
    );
    assert_eq!(round_trip(&text), text);
    // The auto-binding spelled in full, its default the slot's placeholder, is
    // the auto-binding: written to hold its kept member, its declared members at
    // their defaults are not written, as a default `style` holding a kept member
    // is written holding it alone (`kept-style-otherwise-default`).
    let range = |default: &str| {
        form(
            "f",
            &format!(
                r#"{{"$type":"Range","value":{{"$type":"State","defaultValue":{default},"key":"f"}}}}"#
            ),
        )
    };
    // Phase 2911 (ruled 2026-11-30): the auto-binding is written as the object it
    // is, its declared default with it; a pair holding only the member is an
    // unreadable default, carried.
    for default in [r#"{"max":0,"min":0,"zzProbe":1}"#, r#"{"zzProbe":1}"#] {
        assert_eq!(round_trip(&range(default)), range(default));
    }
    let placeholder = form(
        "f",
        r#"{"$type":"Text","value":{"$type":"State","defaultValue":"","key":"f","zzProbe":1}}"#,
    );
    assert_eq!(round_trip(&placeholder), placeholder);
    let chip = filters(
        "q",
        r#"{"$type":"Text","value":{"$type":"Filter","name":"q","zzProbe":1}}"#,
    );
    assert_eq!(round_trip(&chip), chip);
    // Without a kept member the auto-binding is omitted, as it always was; a bare
    // `State` at the field's own key is not the auto-binding and is written as
    // itself (§5).
    assert_eq!(
        round_trip(&form(
            "f",
            r#"{"$type":"Text","value":{"$type":"State","defaultValue":"","key":"f"}}"#
        )),
        form("f", r#"{"$type":"Text"}"#)
    );
    let bare = form(
        "f",
        r#"{"$type":"Text","value":{"$type":"State","key":"f"}}"#,
    );
    assert_eq!(round_trip(&bare), bare);
}

/// A lenient wrapper the encoder strips re-spells the object it wraps: the
/// wrapped object's member is kept on the canonical object, never on a member
/// the output does not have. The `Static` envelope round a range pair, and the
/// `Bound` wrapper round a binding.
#[test]
fn a_member_inside_a_stripped_wrapper_is_kept_on_the_object_it_wraps() {
    assert_eq!(
        round_trip(&filters(
            "age",
            r#"{"$type":"Range","value":{"$type":"Static","value":{"max":1,"min":0,"zzProbe":1}}}"#
        )),
        filters(
            "age",
            r#"{"$type":"Range","value":{"max":1,"min":0,"zzProbe":1}}"#
        )
    );
    assert_eq!(
        round_trip(&form(
            "w",
            r#"{"$type":"DateTimeRange","value":{"$type":"Static","value":{"from":"a","to":"b","zzProbe":1}},"variant":"Date"}"#
        )),
        form(
            "w",
            r#"{"$type":"DateTimeRange","value":{"from":"a","to":"b","zzProbe":1},"variant":"Date"}"#
        )
    );
    assert_eq!(
        round_trip(&filters(
            "age",
            r#"{"$type":"Range","value":{"$type":"Bound","binding":{"$type":"State","key":"k","zzProbe":1}}}"#
        )),
        filters(
            "age",
            r#"{"$type":"Range","value":{"$type":"State","key":"k","zzProbe":1}}"#
        )
    );
}

/// A member whose value holds a null at any depth is dropped at each of the
/// ruled positions (§15.8 canonical form, rule 3), and the output holds no null.
#[test]
fn a_member_holding_a_null_is_dropped_at_the_ruled_positions() {
    type Doc = Box<dyn Fn(&str) -> String>;
    let positions: [(&str, Doc); 4] = [
        (
            "Grid to Auto",
            Box::new(|m| boxed(&format!(r#"{{"$type":"Grid"{m}}}"#))),
        ),
        (
            "Range value",
            Box::new(|m| {
                filters(
                    "age",
                    &format!(r#"{{"$type":"Range","value":{{"max":1,"min":0{m}}}}}"#),
                )
            }),
        ),
        (
            "DateTimeRange value",
            Box::new(|m| {
                form(
                    "d",
                    &format!(
                        r#"{{"$type":"DateTimeRange","value":{{"from":"a","to":"b"{m}}},"variant":"Date"}}"#
                    ),
                )
            }),
        ),
        (
            "DateTimeRange State default",
            Box::new(|m| {
                form(
                    "d",
                    &format!(
                        r#"{{"$type":"DateTimeRange","value":{{"$type":"State","defaultValue":{{"from":"a","to":"b"{m}}},"key":"d"}},"variant":"Date"}}"#
                    ),
                )
            }),
        ),
    ];
    for (name, doc) in &positions {
        let plain = round_trip(&doc(""));
        for null in [r#","zzProbe":null"#, r#","zzProbe":{"a":[1,null]}"#] {
            let out = round_trip(&doc(null));
            assert_eq!(out, plain, "{name}: a member holding a null is dropped");
            assert!(!out.contains("null"), "{name}: {out}");
        }
        assert!(
            round_trip(&doc(r#","zzProbe":1"#)).contains(r#""zzProbe":1"#),
            "{name}: the control keeps a member that holds no null"
        );
    }
}

// ─── A Switch.on State's carried default (Phase 2946) ──────────────────────

/// A `Switch` around the selector member `on`.
fn switch_with(on: &str) -> String {
    format!(
        r#"{{"id":"w","kind":{{"$type":"Switch","cases":[{{"child":{{"id":"a","kind":{{"$type":"Markdown","text":"A"}}}},"match":"a"}}],"default":{{"id":"b","kind":{{"$type":"Markdown","text":"B"}}}},{on}}}}}"#
    )
}

fn switch_round_trip(on: &str) -> String {
    let doc = switch_with(on);
    encode_node(&decode_node(&doc).unwrap_or_else(|e| panic!("{doc}: {e:?}")))
}

/// WIRE_FORMAT §5 at the `Switch` selector: an object or array default the
/// string selector cannot read is carried, so `on` is written as the binding
/// with it (it was a bare `{"defaultValue":…}` beside `stateKey`, which does not
/// decode as a binding). The corpus pins these shapes too.
#[test]
fn a_switch_on_state_writes_a_structured_default_as_the_binding() {
    for dv in ["{\"a\":\"x\",\"b\":1}", "{}", "[1,2]", "[]"] {
        let on = format!(r#""on":{{"$type":"State","defaultValue":{dv},"key":"k"}}"#);
        assert_eq!(switch_round_trip(&on), switch_with(&on), "default {dv}");
    }
}

/// A string default, a `null` one, one holding only a `null`, and none
/// re-encode as they did before Phase 2946.
#[test]
fn a_switch_on_state_without_a_carried_default_is_unchanged() {
    let string = r#""on":{"$type":"State","defaultValue":"a","key":"k"}"#;
    assert_eq!(switch_round_trip(string), switch_with(string));
    for on in [
        r#""on":{"$type":"State","defaultValue":null,"key":"k"}"#,
        r#""on":{"$type":"State","defaultValue":[1,null],"key":"k"}"#,
        r#""on":{"$type":"State","key":"k"}"#,
        r#""stateKey":"k""#,
    ] {
        assert_eq!(
            switch_round_trip(on),
            switch_with(r#""stateKey":"k""#),
            "{on}"
        );
    }
}

/// An `EditNode`'s new `Switch` kind carries an object default with the op.
#[test]
fn an_editnode_switch_kind_carries_a_structured_default() {
    let op = r#"{"$type":"EditNode","newKind":{"$type":"Switch","cases":[{"child":{"id":"a","kind":{"$type":"Markdown","text":"A"}},"match":"a"}],"default":{"id":"b","kind":{"$type":"Markdown","text":"B"}},"on":{"$type":"State","defaultValue":{"a":1},"key":"k"}},"target":"w"}"#;
    assert_eq!(op_json(op).encode(), op);
}
