//! fuaran#2949 finding — a `ReplaceBinding` whose binding is a `Static` holding
//! a list (or an object) is written into the tree as its value, not as the
//! `"<opaque>"` sentinel. The op carries the value as read from the wire, and
//! a value decoded from the wire is not an `obj`-typed value (WIRE_FORMAT §2
//! rule 11), so the applied tree re-encodes it as the other hosts do.

use fuaran_rs::ops::apply;
use fuaran_rs::wire::{decode_node, decode_op, encode_node};

fn applied(tree: &str, op: &str) -> String {
    let tree = decode_node(tree).expect("test tree decodes");
    let op = decode_op(op).expect("test op decodes");
    encode_node(&apply(&tree, &op).expect("applies").new_tree)
}

#[test]
fn a_static_float_list_is_written_as_the_list() {
    let out = applied(
        r#"{"id":"spark-1","kind":{"$type":"Sparkline","source":{"$type":"Static","value":[1,2]}}}"#,
        r#"{"$type":"ReplaceBinding","binding":{"$type":"Static","value":[0.5]},"slot":"Source","target":"spark-1"}"#,
    );
    assert!(!out.contains("<opaque>"), "{out}");
    assert!(
        out.contains(r#""source":{"$type":"Static","value":[0.5]}"#),
        "{out}"
    );
}

#[test]
fn a_static_string_list_is_written_as_the_list() {
    let out = applied(
        r#"{"id":"multiselect-1","kind":{"$type":"Select","label":"Tags","multiple":true,"onChange":"<closure>","source":{"$type":"Static","value":[{"label":"Red","value":"red"}]},"values":{"$type":"Static","value":["red"]}}}"#,
        r#"{"$type":"ReplaceBinding","binding":{"$type":"Static","value":["probe"]},"slot":"Values","target":"multiselect-1"}"#,
    );
    assert!(!out.contains("<opaque>"), "{out}");
    assert!(
        out.contains(r#""values":{"$type":"Static","value":["probe"]}"#),
        "{out}"
    );
}
