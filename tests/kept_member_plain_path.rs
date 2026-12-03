//! Phase 2957 — the PLAIN path from op bytes to a tree carries what the kept
//! path carries (WIRE_FORMAT §15.8, §5). The `kept-member` corpus family is
//! certified through `KeptOp::decode` + `ops::apply_kept` in `conformance.rs`;
//! this suite runs the same `apply` and `ops` vectors through `wire::decode_op`
//! then `ops::apply`, and `wire::decode_op` then `wire::encode_op`: the path a
//! caller of the plain public API (and `ClientSession`, which the C ABI wraps)
//! takes.
//!
//! Before the op carried its own kept slot, the plain path passed 17 of the 24
//! apply vectors and 26 of the 38 op round-trips: every member an op's own
//! objects carried undeclared, an unreadable default included, was dropped at
//! `decode_op`. Both counts are asserted in full here.
//!
//! The corpus is required: it is located by `common::corpus_root`.

mod common;

use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::ops::{apply, apply_kept};
use fuaran_rs::wire::{KeptOp, decode_node, decode_op, encode_node, encode_op};

fn vectors() -> JVal {
    let path = common::corpus_root().join("kept-member/kept-member-vectors.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    parse(&raw).expect("kept-member-vectors.json parses")
}

fn section<'a>(doc: &'a JVal, key: &str) -> &'a [JVal] {
    match doc.field(key) {
        Some(JVal::Arr(v)) if !v.is_empty() => v,
        other => panic!("kept-member-vectors.json: section `{key}` is missing or empty: {other:?}"),
    }
}

fn text(v: &JVal, key: &str) -> String {
    match v.field(key) {
        Some(JVal::Str(s)) => s.clone(),
        other => panic!("`{key}`: expected a string, got {other:?}"),
    }
}

/// The outcome of applying an op, as the corpus states it: the encoded tree, or
/// `refused <code>`.
fn outcome(r: Result<fuaran_rs::ops::ApplyOutcome, fuaran_rs::ops::ApplyError>) -> String {
    match r {
        Ok(out) => encode_node(&out.new_tree),
        Err(e) => format!("refused {}", e.code.as_str()),
    }
}

fn report(section: &str, total: usize, failures: &[String]) {
    assert!(
        failures.is_empty(),
        "kept-member `{section}` through the plain path: {} of {total} vector(s) fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn every_kept_member_apply_vector_passes_through_the_plain_path() {
    let doc = vectors();
    let vs = section(&doc, "apply");
    let mut failures = Vec::new();
    for v in vs {
        let id = text(v, "id");
        let tree = decode_node(&text(v, "tree"))
            .unwrap_or_else(|e| panic!("{id}: the tree does not decode: {e:?}"));
        let expected = v
            .field("expected")
            .expect("an apply vector carries `expected`");
        let want = match text(expected, "verdict").as_str() {
            "accept" => text(expected, "tree"),
            _ => format!("refused {}", text(expected, "code")),
        };
        let op = decode_op(&text(v, "op")).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let got = outcome(apply(&tree, &op));
        // The two paths are one path: the kept path's tree is the plain path's.
        let kept = KeptOp::decode(&text(v, "op")).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let via_kept = outcome(apply_kept(&tree, &kept));
        if got != want || via_kept != got {
            failures.push(format!(
                "{id}:\n   want  {want}\n   plain {got}\n   kept  {via_kept}"
            ));
        }
    }
    report("apply", vs.len(), &failures);
}

#[test]
fn every_kept_member_op_vector_round_trips_through_the_plain_path() {
    let doc = vectors();
    let vs = section(&doc, "ops");
    let mut failures = Vec::new();
    for v in vs {
        let id = text(v, "id");
        let want = text(v, "canonical");
        match decode_op(&text(v, "input")) {
            Ok(op) => {
                let got = encode_op(&op);
                if got != want {
                    failures.push(format!("{id}:\n   want {want}\n   got  {got}"));
                }
            }
            Err(e) => failures.push(format!("{id}: refused {e:?}")),
        }
    }
    report("ops", vs.len(), &failures);
}
