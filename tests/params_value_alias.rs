//! `value` aliases `from` at a `params` entry (WIRE_FORMAT §3.6, the `Transform.params` row of the
//! lenient-ingest shape table). The slot is shared by `Binding.Transform` and `Binding.Expr`, so
//! both accept `{"name":…,"value":<Binding>}`, re-encode it under the canonical `from`, and locate a
//! defect inside the aliased binding at the entry's index, `params[i].from`, as the reference
//! host does (§29.3).

use fuaran_rs::wire::{decode_node, encode_node};

fn grid(source: &str) -> String {
    format!(
        r#"{{"id":"g","kind":{{"$type":"DataGrid","columns":[],"rowKey":"<closure>","source":{source}}}}}"#
    )
}

const EMBEDDED: &str = r#"{"columns":{"sku":{"validity":[true],"values":["A-1"]}},"schema":[{"name":"sku","type":"string"}]}"#;

fn transform(params: &str) -> String {
    grid(&format!(
        r#"{{"$type":"Transform","params":{params},"pipeline":[],"source":{EMBEDDED}}}"#
    ))
}

fn expr(params: &str) -> String {
    grid(&format!(
        r#"{{"$type":"Expr","expr":{{"$type":"param","name":"region"}},"params":{params}}}"#
    ))
}

const ALIASED: &str = r#"[{"name":"region","value":{"$type":"Filter","name":"region"}}]"#;
const CANONICAL: &str = r#"[{"from":{"$type":"Filter","name":"region"},"name":"region"}]"#;
const DEFECTIVE: &str = r#"[{"name":"region","value":{"$type":"Filter"}}]"#;

#[test]
fn a_transform_param_reads_value_as_from_and_re_encodes_canonically() {
    let node = decode_node(&transform(ALIASED)).expect("the aliased entry decodes");
    assert_eq!(encode_node(&node), transform(CANONICAL));
}

#[test]
fn an_expr_param_reads_value_as_from_and_re_encodes_canonically() {
    let node = decode_node(&expr(ALIASED)).expect("the aliased entry decodes");
    assert_eq!(encode_node(&node), expr(CANONICAL));
}

#[test]
fn a_defect_under_the_alias_is_located_at_the_entry_index() {
    for doc in [transform(DEFECTIVE), expr(DEFECTIVE)] {
        let e = decode_node(&doc).expect_err("a Filter without a name refuses");
        assert_eq!(e.code.to_string(), "MISSING_FIELD", "{doc}");
        assert_eq!(e.path, "$.kind.source.params[0].from.name", "{doc}");
    }
}

#[test]
fn the_canonical_name_wins_when_both_are_present() {
    let both = r#"[{"from":{"$type":"Filter","name":"region"},"name":"region","value":{"$type":"Filter","name":"other"}}]"#;
    let node = decode_node(&transform(both)).expect("both spellings decode");
    assert_eq!(encode_node(&node), transform(CANONICAL));
}
