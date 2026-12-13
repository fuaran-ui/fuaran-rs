//! `WIRE_FORMAT.md` §21 resource limits.
//!
//! This host was the worst case of the five, and the tests are shaped by that.
//! Its hand-rolled parser and its structural decoder were unbounded recursion,
//! and a Rust stack overflow **aborts the process** — not a catchable condition,
//! so no `Result` could ever be returned (§21.2 rule 3's exact prohibition).
//!
//! Worse, it could not decode a document rule 1 requires every conformant host
//! to ACCEPT: measured on the default main-thread stack, the deepest surviving
//! node decode was **7** unoptimised against a limit of 24, and nested `Batch`
//! **22**. A depth guard alone could not fix that — a guard at 24 is never
//! reached when the process is already gone at 9 — so the dispatch was split
//! into small sequential groups first (see `decode_node_kind`'s note) and
//! guarded second. After both, the same measurement clears 90 levels on both
//! axes in an unoptimised build.
//!
//! Every bound is therefore asserted from BOTH sides of its boundary. The
//! at-the-limit cases are not padding: they are the half this host actually
//! failed, and a refusal-only suite would have passed throughout.

use fuaran_rs::limits::{
    MAX_ARRAY_LENGTH, MAX_DOCUMENT_BYTES, MAX_JSON_DEPTH, MAX_NODE_DEPTH, MAX_STRING_LENGTH,
};
use fuaran_rs::wire::{decode_node, decode_op};

const BOX_OPEN: &str = r#"{"id":"n","kind":{"$type":"Box","role":"Group","layout":{"$type":"Flex","direction":"Vertical","wrap":false},"children":["#;
const BOX_LEAF: &str = r#"{"id":"leaf","kind":{"$type":"Box","role":"Group","layout":{"$type":"Flex","direction":"Vertical","wrap":false},"children":[]}}"#;

/// A chain of `n` nested Box nodes, innermost an empty Box.
fn nested_nodes(n: usize) -> String {
    let mut s = String::new();
    for _ in 0..n - 1 {
        s.push_str(BOX_OPEN);
    }
    s.push_str(BOX_LEAF);
    for _ in 0..n - 1 {
        s.push_str("]}}");
    }
    s
}

/// A chain of `n` nested `Batch` ops, innermost a `RemoveNode`.
fn nested_batch(n: usize) -> String {
    let mut s = String::new();
    for _ in 0..n - 1 {
        s.push_str(r#"{"$type":"Batch","ops":["#);
    }
    s.push_str(r#"{"$type":"RemoveNode","target":"x"}"#);
    for _ in 0..n - 1 {
        s.push_str("]}");
    }
    s
}

// ── the node-depth bound ────────────────────────────────────────────────────

#[test]
fn accepts_a_tree_at_exactly_max_node_depth() {
    // Rule 1 — refusing a conformant document is non-conformance, not caution.
    // This is the assertion this host used to fail by ABORTING, three times
    // under the limit.
    let r = decode_node(&nested_nodes(MAX_NODE_DEPTH));
    assert!(r.is_ok(), "a tree at exactly the limit must decode: {r:?}");
}

#[test]
fn refuses_a_tree_one_level_past_max_node_depth() {
    let e = decode_node(&nested_nodes(MAX_NODE_DEPTH + 1)).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
    // Rule 2 — a limit breach is not a syntax error.
    assert_ne!(e.code.as_str(), "INVALID_JSON");
    assert!(
        e.message.contains(&MAX_NODE_DEPTH.to_string()),
        "the message should name the bound: {}",
        e.message
    );
}

#[test]
fn a_far_over_limit_tree_returns_rather_than_aborting() {
    // The original defect in one line. Reaching this assertion at all is the
    // result: before the fix the process died and no assertion ran.
    let e = decode_node(&nested_nodes(400)).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
}

// ── the op-decoder axis ─────────────────────────────────────────────────────

#[test]
fn accepts_nested_batch_at_exactly_max_node_depth() {
    let r = decode_op(&nested_batch(MAX_NODE_DEPTH));
    assert!(r.is_ok(), "nested Batch at the limit must decode: {r:?}");
}

#[test]
fn refuses_nested_batch_one_level_past_the_limit() {
    let e = decode_op(&nested_batch(MAX_NODE_DEPTH + 1)).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn the_op_axis_is_counted_separately_from_the_node_axis() {
    // A Batch chain at the op limit whose payload node is at the node limit
    // must decode. If the two shared one counter this would breach at the sum —
    // the plausible wrong implementation every other assertion here still
    // passes.
    let inner = format!(
        r#"{{"$type":"ReplaceRoot","node":{}}}"#,
        nested_nodes(MAX_NODE_DEPTH)
    );
    let mut doc = String::new();
    for _ in 0..MAX_NODE_DEPTH - 1 {
        doc.push_str(r#"{"$type":"Batch","ops":["#);
    }
    doc.push_str(&inner);
    for _ in 0..MAX_NODE_DEPTH - 1 {
        doc.push_str("]}");
    }
    let r = decode_op(&doc);
    assert!(r.is_ok(), "the two axes must be counted separately: {r:?}");
}

// ── the syntactic bound ─────────────────────────────────────────────────────

#[test]
fn refuses_bare_nesting_past_max_json_depth() {
    let n = MAX_JSON_DEPTH + 1;
    let doc = "[".repeat(n) + &"]".repeat(n);
    let e = decode_node(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn bare_nesting_at_exactly_max_json_depth_fails_on_shape_not_on_the_limit() {
    // Not a valid node, so it must fail — but on SHAPE. This is what stops the
    // syntactic guard sitting one level too tight, which a refusal-only test
    // could never detect.
    let n = MAX_JSON_DEPTH;
    let doc = "[".repeat(n) + &"]".repeat(n);
    let e = decode_node(&doc).unwrap_err();
    assert_ne!(e.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn still_calls_genuinely_malformed_input_invalid_json() {
    // Non-vacuity for the classification: it must distinguish, not relabel.
    let e = decode_node("}{ not json").unwrap_err();
    assert_eq!(e.code.as_str(), "INVALID_JSON");
}

// ── the counters do not leak between calls ──────────────────────────────────

#[test]
fn a_refused_decode_does_not_poison_the_next() {
    // The counters are thread-locals popped in `Drop`, which is what makes them
    // correct on the error paths — and the error paths are most of them, since
    // the decoder is a long chain of `?` early returns.
    assert!(decode_node(&nested_nodes(MAX_NODE_DEPTH + 1)).is_err());
    assert!(decode_node(&nested_nodes(MAX_NODE_DEPTH)).is_ok());
}

#[test]
fn a_shape_failure_does_not_poison_the_next_decode() {
    assert!(decode_node(r#"{"id":"x","kind":{"$type":"NoSuchKind"}}"#).is_err());
    assert!(decode_node(&nested_nodes(MAX_NODE_DEPTH)).is_ok());
}

#[test]
fn concurrent_decodes_do_not_share_counters() {
    // `decode_node` is public API and nothing stops two threads calling it at
    // once, which is why the counters are thread-locals rather than statics.
    // Half the threads decode a conformant tree and must succeed; half decode an
    // over-limit one and must be refused. Shared state makes the two interfere
    // in both directions, so this asserts on the RESULTS rather than relying on
    // a race detector being available.
    let handles: Vec<_> = (0..32)
        .map(|i| {
            std::thread::spawn(move || {
                if i % 2 == 0 {
                    decode_node(&nested_nodes(MAX_NODE_DEPTH)).is_ok()
                } else {
                    decode_node(&nested_nodes(MAX_NODE_DEPTH + 1)).is_err()
                }
            })
        })
        .collect();
    for h in handles {
        assert!(h.join().unwrap(), "a concurrent decode saw the wrong bound");
    }
}

// ── the linear bounds: string length and container width ────────────────────
//
// Declared since §21 landed and never READ — the constants existed, nothing
// consulted them, so this host accepted a string and an array of any size while
// its own limits module named a ceiling for each. That is the shape of gap a
// conformance suite cannot see from the outside: the numbers are right, and
// there is no code path that reaches them.
//
// The vectors are host-local by design: a megabyte of padding committed to the
// shared corpus to assert one integer comparison is a poor trade (§21.6).

fn markdown_node(text: &str) -> String {
    format!(r#"{{"id":"markdown-1","kind":{{"$type":"Markdown","text":"{text}"}}}}"#)
}

#[test]
fn accepts_a_bmp_string_at_exactly_the_limit() {
    let doc = markdown_node(&"a".repeat(MAX_STRING_LENGTH));
    let r = decode_node(&doc);
    assert!(
        r.is_ok(),
        "a string at exactly the limit must decode: {r:?}"
    );
}

#[test]
fn refuses_a_bmp_string_one_code_point_past_the_limit() {
    let doc = markdown_node(&"a".repeat(MAX_STRING_LENGTH + 1));
    let e = decode_node(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
    assert_ne!(e.code.as_str(), "INVALID_JSON");
}

#[test]
fn accepts_an_astral_string_at_exactly_the_limit() {
    // MAX_STRING_LENGTH astral characters: that many CODE POINTS, twice as many
    // UTF-16 units, four times as many UTF-8 bytes. §21.6 pins the unit as code
    // points, so this document is conformant and rule 1 requires it to decode —
    // and it is the case a byte-counting or UTF-16-counting host fails. A suite
    // carrying only the BMP pair above would not notice the unit was wrong.
    let doc = markdown_node(&"\u{1D11E}".repeat(MAX_STRING_LENGTH));
    let r = decode_node(&doc);
    assert!(
        r.is_ok(),
        "an astral string at the limit must decode: {r:?}"
    );
}

#[test]
fn refuses_an_astral_string_one_code_point_past_the_limit() {
    let doc = markdown_node(&"\u{1D11E}".repeat(MAX_STRING_LENGTH + 1));
    let e = decode_node(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn refuses_an_array_past_max_array_length() {
    // A bare array is not a node, so the SHAPE failure would mask a missing
    // limit — which is exactly why the assertion is on the code rather than on
    // failure alone.
    let items = vec!["1"; MAX_ARRAY_LENGTH + 1].join(",");
    let doc = format!("[{items}]");
    let e = decode_node(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn an_array_at_exactly_max_array_length_fails_on_shape_not_on_the_limit() {
    let items = vec!["1"; MAX_ARRAY_LENGTH].join(",");
    let doc = format!("[{items}]");
    let e = decode_node(&doc).unwrap_err();
    assert_ne!(e.code.as_str(), "LIMIT_EXCEEDED");
}

// ── §21.7 max document bytes ────────────────────────────────────────────────
//
// The vector is HOST-LOCAL by design and not a corpus fixture: committing
// 32 MiB of padding to a shared repository to assert one integer comparison is
// a poor trade, and unlike the depth bounds this is not a recursion hazard. So
// this pair IS the conformance evidence for §21.7 on this host, which is why
// both halves are here rather than only the refusal.

/// A syntactically valid document padded to exactly `bytes` UTF-8 bytes.
///
/// Padding inside a STRING literal rather than with whitespace, deliberately:
/// the check runs before the parser, so whitespace would test the same
/// comparison, but a string keeps the document one a parser would otherwise
/// have to walk — which is the cost §21.7 exists to refuse up front.
fn document_of_bytes(bytes: usize) -> String {
    let prefix = r#"{"id":"n","kind":{"$type":"Markdown","text":""#;
    let suffix = r#""}}"#;
    let pad = bytes - prefix.len() - suffix.len();
    format!("{prefix}{}{suffix}", "a".repeat(pad))
}

#[test]
fn refuses_a_document_one_byte_past_the_ceiling() {
    let doc = document_of_bytes(MAX_DOCUMENT_BYTES + 1);
    assert_eq!(doc.len(), MAX_DOCUMENT_BYTES + 1);
    let e = decode_node(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
    // The breach is a property of the DOCUMENT, so the path is the root — not
    // a position inside it, which there is no meaningful way to name.
    assert_eq!(e.path, "$");
}

#[test]
fn refuses_an_over_ceiling_op_document_too() {
    // Both public entry points, because both allocate. A ceiling on one of
    // them is a ceiling on neither in practice.
    let doc = document_of_bytes(MAX_DOCUMENT_BYTES + 1);
    let e = decode_op(&doc).unwrap_err();
    assert_eq!(e.code.as_str(), "LIMIT_EXCEEDED");
    assert_eq!(e.path, "$");
}

#[test]
fn a_document_at_exactly_the_ceiling_is_not_refused_for_its_size() {
    // The at-the-limit half, which is the half a refusal-only suite passes
    // while enforcing the ceiling one byte too tightly. This document's string
    // is far past §21.6, so it IS refused — but by the string bound, not by
    // the size ceiling, and the two are told apart by the message rather than
    // by the path: both report at `$`, because the parser reaches its own
    // bound before it has a position to name. What is asserted is that the
    // size check did not fire, which is the statement about the boundary the
    // refusal test above cannot make.
    let doc = document_of_bytes(MAX_DOCUMENT_BYTES);
    assert_eq!(doc.len(), MAX_DOCUMENT_BYTES);
    let e = decode_node(&doc).unwrap_err();
    assert!(
        !e.message.contains("UTF-8 bytes"),
        "a document AT the ceiling was refused as an over-size document: {e:?}"
    );
    // ...and it did reach the parser, which is what "the size check did not
    // fire" means operationally.
    assert!(
        e.message.contains("MAX_STRING_LENGTH"),
        "expected the string bound to be the refusal that fired: {e:?}"
    );
}

#[test]
fn an_ordinary_document_is_unaffected() {
    // Verify the probe: the ceiling must not be reachable by an ordinary tree,
    // or the two tests above would pass on a host that refused everything.
    let doc = r#"{"id":"n","kind":{"$type":"Markdown","text":"hello"}}"#;
    assert!(decode_node(doc).is_ok());
}

fn nested_shape_groups(n: usize) -> String {
    format!(
        r#"{{"id":"sg","kind":{{"$type":"Drawing","shapes":[{}{{"$type":"Circle","cx":10,"cy":10,"r":5,"style":{{}}}}{}],"style":{{}},"viewBox":{{"height":100,"minX":0,"minY":0,"width":100}}}}}}"#,
        r#"{"$type":"Group","children":["#.repeat(n - 1),
        r#"],"style":{}}"#.repeat(n - 1)
    )
}

fn nested_local_bindings(n: usize) -> String {
    format!(
        r#"{{"id":"lb","kind":{{"$type":"Markdown","text":{{"$type":"Bound","binding":{}{{"$type":"Static","value":"ok"}}{}}}}}}}"#,
        r#"{"$type":"Local","flushOn":{"$type":"OnBlur"},"format":"<closure>","initialFrom":"#
            .repeat(n - 1),
        r#","parse":"<closure>"}"#.repeat(n - 1)
    )
}

#[test]
fn accepts_and_refuses_shape_group_at_depth_boundary() {
    let at_max = decode_node(&nested_shape_groups(MAX_NODE_DEPTH));
    assert!(
        at_max.is_ok(),
        "Shape.Group at MAX_NODE_DEPTH must decode: {at_max:?}"
    );
    let over = decode_node(&nested_shape_groups(MAX_NODE_DEPTH + 1)).unwrap_err();
    assert_eq!(over.code.as_str(), "LIMIT_EXCEEDED");
}

#[test]
fn accepts_and_refuses_binding_chain_at_depth_boundary() {
    let at_max = decode_node(&nested_local_bindings(MAX_NODE_DEPTH));
    assert!(
        at_max.is_ok(),
        "Binding chain at MAX_NODE_DEPTH must decode: {at_max:?}"
    );
    let over = decode_node(&nested_local_bindings(MAX_NODE_DEPTH + 1)).unwrap_err();
    assert_eq!(over.code.as_str(), "LIMIT_EXCEEDED");
}
