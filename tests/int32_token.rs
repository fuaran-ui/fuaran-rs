//! Phase 3287: a whole number past int32 is refused wherever a 32-bit integer
//! is meant. Every place is read at both bounds, which are kept, and past each,
//! which is refused with the error the place already gave for a value of the
//! wrong kind.

use fuaran_rs::canonical::parse;
use fuaran_rs::elicitation::{decode_elicitation, encode_elicitation};
use fuaran_rs::wire::grid_edit::{decode_column_op_json, encode_column_op};
use fuaran_rs::wire::{decode_node, encode_node};

const KEPT: [&str; 3] = ["-2147483648", "0", "2147483647"];
const PAST: [&str; 6] = [
    "-2147483649",
    "2147483648",
    "2147483648.0",
    "4294967301",
    "-9007199254740992",
    "10000000000000000",
];
const INT: &str = r##"{"$type":"lit","cell":{"$type":"Int","value":#}}"##;

fn metric(value: &str) -> String {
    format!(r#"{{"id":"m","kind":{{"$type":"Metric","label":"L","value":{value}}}}}"#)
}

fn transform(step: &str) -> String {
    metric(&format!(
        r#"{{"$type":"Transform","pipeline":[{step}],"source":{{"columns":{{"x":[1]}}}}}}"#
    ))
}

#[test]
fn a_literal_keeps_the_bounds_and_refuses_past_them() {
    let decimal = INT.replace("Int", "Decimal");
    let pipeline = "$.kind.value.pipeline";
    let mut wrong = Vec::new();
    for (place, document, path) in [
        (
            "Int literal",
            transform(&format!(r#"{{"$type":"derive","name":"y","expr":{INT}}}"#)),
            pipeline,
        ),
        (
            "in-list item",
            transform(&format!(
                r#"{{"$type":"filter","pred":{{"$type":"in","expr":{{"$type":"col","name":"x"}},"items":[{INT}]}}}}"#
            )),
            pipeline,
        ),
        (
            "Decimal literal",
            transform(&format!(
                r#"{{"$type":"derive","name":"y","expr":{decimal}}}"#
            )),
            pipeline,
        ),
        (
            "Expr literal",
            metric(&format!(r#"{{"$type":"Expr","expr":{INT}}}"#)),
            "$.kind.value.expr",
        ),
        (
            "limit n",
            transform(r##"{"$type":"limit","n":#}"##),
            pipeline,
        ),
        (
            "limit offset",
            transform(r##"{"$type":"limit","n":1,"offset":#}"##),
            pipeline,
        ),
    ] {
        for n in KEPT {
            let node = decode_node(&document.replace('#', n))
                .unwrap_or_else(|e| panic!("{place} {n} refused: {e:?}"));
            assert!(encode_node(&node).contains(n), "{place} {n}");
        }
        for n in PAST {
            let read =
                decode_node(&document.replace('#', n)).map_err(|e| (e.code.to_string(), e.path));
            if read.as_ref().err() != Some(&("WRONG_TYPE".to_string(), path.to_string())) {
                wrong.push(format!("{place} {n}: {read:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_int_literal_with_a_fraction_is_refused_and_never_cut_short() {
    let document = transform(&format!(r#"{{"$type":"derive","name":"y","expr":{INT}}}"#));
    let e = decode_node(&document.replace('#', "2.5")).expect_err("2.5 is read");
    assert_eq!(e.code.to_string(), "WRONG_TYPE");
}

#[test]
fn a_flat_filter_value_past_int32_is_a_float_and_reads_back() {
    let document = transform(r##"{"$type":"filter","column":"x","op":"lt","value":#}"##);
    let kinds = KEPT.map(|n| (n, "Int")).into_iter();
    let past = PAST.map(|n| (n, "Float")).into_iter();
    for (n, kind) in kinds.chain(past) {
        let node =
            decode_node(&document.replace('#', n)).unwrap_or_else(|e| panic!("{n} refused: {e:?}"));
        let text = encode_node(&node);
        let whole = n.trim_end_matches(".0");
        let literal = format!(r#""cell":{{"$type":"{kind}","value":{whole}}}"#);
        assert!(text.contains(&literal), "{n}: {text}");
        let again = decode_node(&text).unwrap_or_else(|e| panic!("{n} does not read back: {e:?}"));
        assert_eq!(encode_node(&again), text, "{n}");
    }
}

#[test]
fn a_grid_edit_keeps_the_bounds_and_refuses_past_them() {
    let mut wrong = Vec::new();
    for (op, refusal) in [
        (
            r##"{"$type":"setCell","col":"x","row":0,"value":{"$type":"Int","v":#}}"##,
            "cell: a Int cell carries the wrong value type",
        ),
        (
            r##"{"$type":"setCell","col":"x","row":0,"value":{"$type":"Decimal","v":#}}"##,
            "cell: a Decimal cell carries the wrong value type",
        ),
        (
            r##"{"$type":"setCell","col":"x","row":#,"value":{"$type":"Null"}}"##,
            "setCell: expected {col, row, value}",
        ),
        (
            r##"{"$type":"insertColumn","column":{"cells":[],"name":"y","type":"int"},"index":#}"##,
            "insertColumn: expected an int index",
        ),
    ] {
        for n in KEPT {
            let decoded = decode_column_op_json(&parse(&op.replace('#', n)).unwrap())
                .unwrap_or_else(|e| panic!("{op} {n} refused: {e}"));
            assert!(encode_column_op(&decoded).contains(n), "{op} {n}");
        }
        for n in PAST {
            let read = decode_column_op_json(&parse(&op.replace('#', n)).unwrap());
            if read != Err(refusal.to_string()) {
                wrong.push(format!("{op} {n}: {read:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn elicitation(kind: &str, lo: &str, hi: &str, timeout: &str) -> String {
    let tree = metric(r#"{"$type":"Static","value":1}"#);
    format!(
        r#"{{"$elicitation":"1","contract":{{"fields":[{{"name":"a","nodeId":"m","required":false,"space":{{"$type":"{kind}","max":{hi},"min":{lo}}},"stateKey":"a"}}]}},"id":"e","timeoutMs":{timeout},"tree":{tree}}}"#
    )
}

#[test]
fn an_elicitation_keeps_the_bounds_and_refuses_past_them() {
    for text in [
        elicitation("intRange", "-2147483648", "2147483647", "2147483647"),
        elicitation("stringLen", "-2147483648", "2147483647", "1"),
        elicitation("floatRange", "-2147483649", "2147483648", "1"),
    ] {
        let read = decode_elicitation(&text).unwrap_or_else(|e| panic!("{text} refused: {e:?}"));
        assert_eq!(encode_elicitation(&read), text);
    }
    let mut wrong = Vec::new();
    const SPACE: &str = "$.contract.fields[0].space";
    for (text, path) in [
        (
            elicitation("intRange", "0", "2147483648", "1"),
            format!("{SPACE}.max"),
        ),
        (
            elicitation("intRange", "-2147483649", "0", "1"),
            format!("{SPACE}.min"),
        ),
        (
            elicitation("stringLen", "0", "2147483648", "1"),
            format!("{SPACE}.max"),
        ),
        (
            elicitation("stringLen", "-2147483649", "0", "1"),
            format!("{SPACE}.min"),
        ),
        (
            elicitation("intRange", "0", "1", "2147483648"),
            "$.timeoutMs".to_string(),
        ),
    ] {
        let read = decode_elicitation(&text).map_err(|e| (e.code.as_str(), e.path));
        if read.as_ref().err() != Some(&("WRONG_TYPE", path)) {
            wrong.push(format!("{text}: {read:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
