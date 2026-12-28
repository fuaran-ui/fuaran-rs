//! Phase 3288: the names of a `params` map, the option values a `Select` refusal
//! lists, and the kept members of a node or an op stand in the order of their
//! UTF-16 units. A character above U+FFFF is two units, the first below U+E000,
//! so it stands before U+E000 and U+FF21.

use fuaran_rs::wire::{DecodeError, KeptMembers, KeptOp, decode_node, encode_node};

const ORDERS: [&[&str]; 3] = [
    &["a", "\u{1F600}", "\u{E000}", "\u{FF21}"],
    &["col", "col\u{1F600}", "col\u{E000}", "col\u{FF21}"],
    &["B", "a", "a!", "é", "\u{E000}", "\u{FF21}"],
];
const STATE: &str = r#"{"$type":"State","key":"k"}"#;

fn joined(names: &[&str], each: impl Fn(&str) -> String) -> String {
    names.iter().map(|n| each(n)).collect::<Vec<_>>().join(",")
}

fn reversed<'a>(names: &[&'a str]) -> Vec<&'a str> {
    names.iter().rev().copied().collect()
}

fn metric(value: &str) -> String {
    format!(r#"{{"id":"m","kind":{{"$type":"Metric","label":"L","value":{value}}}}}"#)
}

fn transform(params: &str) -> String {
    metric(&format!(
        r#"{{"$type":"Transform","params":{{{params}}},"pipeline":[],"source":{{"columns":{{"x":[1]}}}}}}"#
    ))
}

fn expr(params: &str) -> String {
    metric(&format!(
        r#"{{"$type":"Expr","expr":{{"$type":"lit","cell":{{"$type":"Int","value":1}}}},"params":{{{params}}}}}"#
    ))
}

fn select(options: &[&str], groups: &str) -> DecodeError {
    let options = joined(options, |v| format!(r#"{{"label":"l","value":"{v}"}}"#));
    decode_node(&format!(
        r#"{{"id":"s","kind":{{"$type":"Select","groups":[{groups}],"label":"c","source":{{"$type":"Static","value":[{options}]}},"value":{{"$type":"Static","value":"a"}}}}}}"#
    ))
    .expect_err("the group names no option, or one twice")
}

#[test]
fn a_params_map_is_read_in_unit_order() {
    for want in ORDERS {
        let written = joined(&reversed(want), |n| format!(r#""{n}":{STATE}"#));
        let listed = joined(want, |n| format!(r#"{{"from":{STATE},"name":"{n}"}}"#));
        for document in [transform(&written), expr(&written)] {
            let got = encode_node(&decode_node(&document).unwrap());
            assert!(
                got.contains(&format!(r#""params":[{listed}]"#)),
                "{want:?}: {got}"
            );
        }
    }
}

#[test]
fn the_first_refused_param_is_the_first_in_unit_order() {
    let written = joined(&["\u{FF21}", "\u{1F600}"], |n| {
        format!(r#""{n}":{{"$type":"Nope"}}"#)
    });
    let refused = decode_node(&transform(&written)).unwrap_err();
    assert!(refused.path.contains('\u{1F600}'), "{refused:?}");
}

#[test]
fn a_select_refusal_lists_each_option_once_in_unit_order() {
    for want in ORDERS.into_iter().chain([&[][..]]) {
        let mut options = reversed(want);
        options.extend(want.first()); // one value is given twice
        let refused = select(&options, r#"{"label":"g","values":["none"]}"#);
        let listed: Vec<String> = want.iter().map(|v| format!("'{v}'")).collect();
        assert_eq!(
            refused.expected_shape.unwrap(),
            format!(
                "the value of one of this Select's options: {}",
                listed.join(", ")
            )
        );
    }
}

#[test]
fn a_select_refusal_has_one_space_between_its_words() {
    assert_eq!(
        select(&["a"], r#"{"label":"g","values":["none"]}"#).message,
        "option value 'none' names no option of this Select: a group can only gather the options its Select carries"
    );
    assert_eq!(
        select(&["a"], r#"{"label":"g","values":["a","a"]}"#).message,
        "option value 'a' is already named by group 0 ('g'): an option belongs to at most one group"
    );
}

fn paths(kept: &KeptMembers) -> Vec<String> {
    kept.iter().map(|m| m.path()).collect()
}

#[test]
fn the_kept_members_of_one_object_stand_in_unit_order() {
    for want in ORDERS {
        let written = joined(&reversed(want), |n| format!(r#""{n}":1"#));
        let node = decode_node(&format!(
            r#"{{"id":"n","kind":{{"$type":"Markdown","text":"x",{written}}}}}"#
        ))
        .unwrap();
        let listed: Vec<String> = want.iter().map(|n| format!("$.kind.{n}")).collect();
        assert_eq!(paths(&node.kept_members), listed);
    }
}

/// The whole path decides, step by step: a member of the envelope does not
/// stand before every member inside `kind`, and an index is a number.
#[test]
fn kept_members_stand_in_the_order_of_their_whole_paths() {
    let groups: Vec<String> = (0..11)
        .map(|i| match i {
            2 | 10 => format!(r#"{{"label":"{i}","values":[],"y":1}}"#),
            _ => format!(r#"{{"label":"{i}","values":[]}}"#),
        })
        .collect();
    let node = decode_node(&format!(
        r#"{{"zz":1,"a":1,"id":"n","kind":{{"zz":1,"h":1,"$type":"Select","groups":[{}],"label":"c","source":{{"$type":"Static","value":[]}},"value":{{"$type":"Static","value":"a","x":1}}}}}}"#,
        groups.join(",")
    ))
    .unwrap();
    let want = [
        "$.a",
        "$.kind.groups[2].y",
        "$.kind.groups[10].y",
        "$.kind.h",
        "$.kind.value.x",
        "$.kind.zz",
        "$.zz",
    ];
    assert_eq!(paths(&node.kept_members), want);
}

#[test]
fn the_kept_members_of_an_op_stand_in_the_order_of_their_whole_paths() {
    let op = KeptOp::decode(
        r#"{"$type":"Batch","z":1,"ops":[{"$type":"RemoveNode","target":"a","Ａ":1,"😀":1}]}"#,
    )
    .unwrap();
    assert_eq!(
        paths(op.kept_members()),
        ["$.ops[0].\u{1F600}", "$.ops[0].\u{FF21}", "$.z"]
    );
}
