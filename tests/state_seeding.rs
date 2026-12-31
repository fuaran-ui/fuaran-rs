//! `Binding.State` slot seeding — `WIRE_FORMAT.md` §24.4, and its §24.6
//! conformance leg.
//!
//! §24.6 is a RENDER-parity obligation, not a codec one: the bytes round-trip
//! identically with or without the rule, so every codec family in
//! `tests/conformance.rs` passes on a host that has not adopted it — this host
//! decoded `nodes/shared-source-seeded-pair` green throughout and rendered the
//! wrong value. That is why this file asserts a DERIVED VALUE rather than
//! bytes: it is the only leg that can tell an adopting host from a
//! non-adopting one.
//!
//! Measured here before the pass landed: the badge rendered EMPTY, because its
//! own `Transform` source declares `"defaultValue": []` and nothing filled the
//! slot the grid beside it carries the rows for. After: `2`, the value the two
//! reference tiers pin.
//!
//! Every rule carries its deliberately mis-seeded case alongside the correct
//! one: a rule asserted only in its passing direction cannot tell a working
//! implementation from an absent one.

mod common;

use std::collections::HashMap;

use fuaran_rs::canonical::JVal;
use fuaran_rs::client::ClientSession;
use fuaran_rs::render::{
    BindingSources, collect_state_seeds, render_to_html, render_with_islands, with_state_seeds,
};
use fuaran_rs::wire::{Node, decode_node};

const BADGE_OPEN: &str = "class=\"fuaran-badge fuaran-badge-info\">";

/// The Info badge's rendered text. Narrow on purpose: it matches the emitted
/// element and nothing else, so a renderer that stopped emitting the badge
/// panics here rather than matching some other span.
fn badge_text(html: &str) -> String {
    let i = html
        .find(BADGE_OPEN)
        .unwrap_or_else(|| panic!("no Info badge in the rendered fragment: {html}"));
    let rest = &html[i + BADGE_OPEN.len()..];
    rest[..rest.find('<').expect("unterminated badge element")].to_string()
}

fn tree(doc: &str) -> Node {
    decode_node(doc).expect("fixture should decode")
}

/// A DECLARING reader: a `Metric` whose value carries a `defaultValue`.
fn metric(id: &str, key: &str, declaration: &str) -> String {
    format!(
        r#"{{"id":"{id}","kind":{{"$type":"Metric","label":"L","value":{{"$type":"State",{declaration}"key":"{key}"}}}}}}"#
    )
}

/// A reader that declares NOTHING: a `Badge` label bound to a bare
/// `{"$type":"State","key":k}`.
///
/// A `Badge` label rather than the obvious `Metric` value, and the choice was
/// FORCED until Phase 1499 rather than stylistic: this host could not represent
/// an ABSENT `State.defaultValue`, so at a NUMERIC slot the typed placeholder
/// (`0`) was re-encoded as a real `"defaultValue":0` — a declaration to
/// anything reading the document, including this walk — while a text-shaped
/// slot's placeholder IS the absent sentinel and survived intact.
///
/// The case now carries the declaration as its own wire fact, so either slot
/// would do. The `Badge` is kept because it is the shape every OTHER test in
/// this file was written against, and rewriting them to prove the fix would
/// have deleted the evidence that the rules hold at a text slot too.
fn badge_bound(id: &str, key: &str) -> String {
    format!(
        r#"{{"id":"{id}","kind":{{"$type":"Badge","label":{{"$type":"Bound","binding":{{"$type":"State","key":"{key}"}}}}}},"style":{{"tone":"Info"}}}}"#
    )
}

fn boxed(children: &[String]) -> String {
    format!(
        r#"{{"id":"root","kind":{{"$type":"Box","children":[{}],"layout":{{"$type":"Auto"}},"role":"Dashboard"}}}}"#,
        children.join(",")
    )
}

fn seeds_of(doc: &str) -> HashMap<String, JVal> {
    collect_state_seeds(&tree(doc))
}

fn rows(teams: &[&str]) -> JVal {
    JVal::Arr(
        teams
            .iter()
            .map(|t| JVal::Obj(vec![("team".to_string(), JVal::Str((*t).to_string()))]))
            .collect(),
    )
}

fn seeded_pair() -> Node {
    let raw =
        std::fs::read_to_string(common::corpus_root().join("nodes/shared-source-seeded-pair.json"))
            .expect("fixture should be readable");
    tree(&raw)
}

// ── §24.6 — the render-parity assertion ──────────────────────────────────────

/// One declared table under `$state.members`, read by a grid's `source` and by
/// a badge's `Transform`, resolves the badge's derivation over the grid's two
/// rows.
///
/// The VALUE is the assertion, not the markup: `2` is what the reference tiers
/// render for this fixture, so a host that agrees on the bytes and disagrees
/// here is exactly the divergence §24.4 was written to close.
#[test]
fn the_seeded_pair_renders_the_declared_count() {
    let pair = seeded_pair();
    let sources = BindingSources::default();
    assert_eq!(badge_text(&render_to_html(&pair, &sources)), "2");

    // The islands surface must not differ: one document would otherwise render
    // two values depending only on whether a region was marked an island.
    assert_eq!(
        badge_text(&render_with_islands(&pair, &sources, &["member-grid"])),
        "2"
    );
}

/// The go-red half of the assertion above. An assertion nobody has watched fail
/// is a claim about the author's confidence, not about the renderer — so the
/// same badge is measured under a HOST value that makes the derivation say
/// something else, and it must move. Both perturbations are legitimate
/// documents; neither changes a byte of the tree.
#[test]
fn the_parity_assertion_is_sensitive_to_the_derived_value() {
    let pair = seeded_pair();
    let mut one = BindingSources::default();
    one.state.insert("members".to_string(), rows(&["Solo"]));
    assert_eq!(badge_text(&render_to_html(&pair, &one)), "1");

    let mut none = BindingSources::default();
    none.state.insert("members".to_string(), JVal::Arr(vec![]));
    assert_ne!(
        badge_text(&render_to_html(&pair, &none)),
        "2",
        "an EMPTY host value still derived 2 — the assertion above would pass on a host that ignores the slot"
    );
}

/// The native surfaces over this core (`fuaran-swift`, `fuaran-kt`) obtain a
/// derived value ONLY through the session's projections — they carry no
/// evaluator of their own — so their §24.4 adoption is inherited from here.
/// This is the assertion that makes the inheritance a fact rather than an
/// assumption: it exercises the same two entry points those bindings call.
#[test]
fn the_session_projections_carry_the_seed_to_a_decode_only_consumer() {
    let corpus = common::corpus_root();
    let raw = std::fs::read_to_string(corpus.join("nodes/shared-source-seeded-pair.json"))
        .expect("fixture should be readable");
    let session = ClientSession::new(&raw).expect("fixture should decode");

    // `project_resolved` folds the badge's scalar Transform to a literal.
    let projected = session.project_resolved();
    assert!(
        projected.contains("\"label\":\"2\""),
        "the resolved projection did not carry the seeded derivation: {projected}"
    );

    // `resolved_rows` hands over the grid's rows, which come from the SAME slot.
    match session.resolved_rows("member-grid") {
        fuaran_rs::client::RowsOutcome::Rows(rows) => assert_eq!(rows.len(), 2),
        other => panic!("expected the grid's two declared rows, got {other:?}"),
    }

    // And a WRITE still wins over the seed, through the session's own channel.
    let mut written = ClientSession::new(&raw).expect("fixture should decode");
    written
        .set_state("members", r#"[{"team":"Only"}]"#)
        .expect("a write to an ordinary key should be accepted");
    assert!(
        written.project_resolved().contains("\"label\":\"1\""),
        "a written value did not override the seed"
    );
}

// ── §24.4 — the five rules ───────────────────────────────────────────────────

/// Rule 1 — WHO DECLARES: any `Binding.State` with a PRESENT `defaultValue`, in
/// any slot.
#[test]
fn rule1_a_present_default_declares_and_an_absent_one_does_not() {
    let declared = seeds_of(&metric("m", "users", r#""defaultValue":7,"#));
    assert_eq!(declared.get("users"), Some(&JVal::Num(7.0)));

    let silent = seeds_of(&badge_bound("b", "users"));
    assert!(
        !silent.contains_key("users"),
        "a State carrying NO defaultValue seeded its slot"
    );
}

/// Rule 2 — PRECEDENCE: host value > written value > seed. A seed is the value
/// before anything else has said anything, never an override.
#[test]
fn rule2_the_host_value_wins_over_the_seed() {
    let t = tree(&metric("m", "users", r#""defaultValue":7,"#));

    let mut host = BindingSources::default();
    host.state.insert("users".to_string(), JVal::Num(99.0));
    let merged = with_state_seeds(&t, &host);
    assert_eq!(
        merged.state.get("users"),
        Some(&JVal::Num(99.0)),
        "the seed overrode the host's own value"
    );

    let empty = BindingSources::default();
    assert_eq!(
        with_state_seeds(&t, &empty).state.get("users"),
        Some(&JVal::Num(7.0)),
        "the seed did not reach a caller that named nothing"
    );

    // The caller's own sources are never mutated: a host may reuse one across
    // renders, and a pass that wrote into it would leak the first tree's
    // declarations into the second tree's render. The borrow checker enforces
    // this here, which is why the assertion is on the ABSENCE of a clone
    // instead: an unseeded tree must not pay for one.
    let bare = tree(&badge_bound("b", "users"));
    assert!(
        matches!(
            with_state_seeds(&bare, &empty),
            std::borrow::Cow::Borrowed(_)
        ),
        "a tree that declares nothing still cloned the caller's sources"
    );
}

/// Rule 3 — ORDER-INDEPENDENCE: seeding runs over the WHOLE tree before any
/// binding resolves, so a reader that appears before the declaration is not a
/// special case.
#[test]
fn rule3_document_order_carries_no_meaning() {
    let declaring = metric("declares", "users", r#""defaultValue":7,"#);
    let reading = badge_bound("reads", "users");

    let after = seeds_of(&boxed(&[declaring.clone(), reading.clone()]));
    let before = seeds_of(&boxed(&[reading, declaring]));
    assert_eq!(after, before, "the seed depended on document order");
    assert_eq!(before.get("users"), Some(&JVal::Num(7.0)));
}

/// Rule 4 — TWO DECLARATIONS OF ONE KEY. A disagreement is `FUARAN106`'s to
/// name; a renderer must still be deterministic and takes the FIRST in tree
/// order.
#[test]
fn rule4_the_first_declaration_wins() {
    let first = metric("first", "k", r#""defaultValue":1,"#);
    let second = metric("second", "k", r#""defaultValue":2,"#);

    assert_eq!(
        seeds_of(&boxed(&[first.clone(), second.clone()])).get("k"),
        Some(&JVal::Num(1.0))
    );
    assert_eq!(
        seeds_of(&boxed(&[second, first])).get("k"),
        Some(&JVal::Num(2.0)),
        "reversing the pair did not reverse the winner — the walk is not order-following"
    );
}

/// Rule 4, second half. The empty declaration must not WIN the race, or a badge
/// spelling `"defaultValue": []` before the grid that carries the rows would
/// seed the slot EMPTY and make rule 3 false — and it must not CONFLICT, or
/// that same pair would raise `FUARAN106` on the very document the seeding rule
/// exists to make work.
#[test]
fn rule4_an_empty_declaration_declares_nothing() {
    // Both readers are ROW-shaped, which is where the empty declaration is
    // actually written: `"defaultValue": []` is how a rows slot says "I read
    // this key and carry no data of my own".
    let grid = |id: &str, default: &str| {
        format!(
            r#"{{"id":"{id}","kind":{{"$type":"DataGrid","columns":[{{"field":"team","kind":{{"$type":"Text"}},"label":"Team"}}],"rowKeyField":"team","source":{{"$type":"State","defaultValue":{default},"key":"rows"}}}}}}"#
        )
    };
    let empty = grid("empty", "[]");
    let carrying = grid("carrying", r#"[{"team":"Ops"}]"#);

    let both = seeds_of(&boxed(&[empty.clone(), carrying]));
    assert_eq!(
        both.get("rows"),
        Some(&rows(&["Ops"])),
        "an empty declaration ahead of a carrying one won a race it must not enter"
    );

    assert!(
        !seeds_of(&boxed(&[empty])).contains_key("rows"),
        "an empty declaration seeded its slot on its own"
    );
}

/// Rule 5 — a seed is a tree-originated write, and §12's reserved `host.`
/// namespace refuses those on every path; the wire must not gain a way around a
/// deliberate floor.
#[test]
fn rule5_a_host_reserved_key_is_never_seeded() {
    assert!(
        !seeds_of(&metric("m", "host.users", r#""defaultValue":7,"#)).contains_key("host.users"),
        "a host-reserved key was seeded from the tree"
    );

    // The identical declaration on an ordinary key DOES seed, so the assertion
    // above is measuring the prefix rather than a broken walk.
    assert!(
        seeds_of(&metric("m", "users", r#""defaultValue":7,"#)).contains_key("users"),
        "the control declaration did not seed — rule 5's evidence is vacuous"
    );
}

// ── The defect this pass surfaced, and the property that closed it ──────────

/// A bare `State.defaultValue` survives its round trip at a NUMERIC slot, and
/// the seeding walk still sees the typed default. Both halves, because the
/// second is what the first had to be closed WITHOUT breaking.
///
/// This was a named pinned defect until Phase 1499. `Binding::State` held a
/// plain `StaticValue`, so an absent `defaultValue` decoded to the slot's typed
/// placeholder. Where that placeholder is the absent sentinel
/// (`StringOpt(None)` / `Ast(Null)`) the encoder omitted it again and the round
/// trip was faithful, which is why the corpus was green — its bare-`State`
/// occurrences all sat at such slots. At a `Float` / `Int` slot the placeholder
/// is `0` and the encoder emitted it, so `{"$type":"State","key":k}` re-encoded
/// as `{"$type":"State","defaultValue":0,"key":k}`.
///
/// The corpus reached it in the end — `nodes/node-visible` and
/// `nodes/switch-predicate` carry a bare `State` at a BOOL slot, where the
/// placeholder is `false` and the same fabrication appears — which is what
/// forced the fix the pin named: the case now carries the resolution default
/// AND a separate `default_declared` wire fact.
///
/// The second assertion is the SEEDING half, and the pin named it as the cost:
/// "a bare `State` at a numeric slot seeds `0` here and seeds nothing on the
/// hosts that model absence." It now seeds nothing, which is §24.4 rule 1 — a
/// reader that declares nothing declares nothing — and this host in agreement
/// with the rest of the roster. The walk reads the canonical re-encode, so it
/// stopped seeing a declaration the moment the encoder stopped writing one.
///
/// RESOLUTION MOVED TOO, at Phase 1690, and the paragraph that used to stand
/// here is kept in view because its reasoning is what §24.8 corrects. It read:
/// "an unwritten numeric state slot still resolves to `0` and an unwritten bool
/// one to `false`, which is what keeps §3.6's `visible` rule removing a node
/// whose unwritten predicate resolves `false`."
///
/// That has the removal rule backwards. A node is removed ONLY on a resolved
/// `false`, because content that vanishes for want of a source is the one
/// failure a reader can neither see nor report — so a FABRICATED `false` is the
/// hazard the rule exists to avoid, not the mechanism it depends on. §24.8 rules
/// the undeclared case UNRESOLVED at every slot, so the numeric slot below shows
/// its absence placeholder and an unwritten predicate leaves its node rendered.
///
/// What the 1656 separation bought is unchanged and is what makes this
/// expressible: `default_value` carries the resolution placeholder the decoder
/// synthesises, `default_declared` carries what the DOCUMENT said, and the
/// resolver reads the second.
#[test]
fn a_bare_state_round_trips_and_declares_nothing_to_seed() {
    let doc = metric("m", "users", "");
    let t = tree(&doc);
    assert_eq!(
        fuaran_rs::wire::encode_node(&t),
        doc,
        "a bare State at a numeric slot must not gain a fabricated defaultValue"
    );
    assert_eq!(
        seeds_of(&doc).get("users"),
        None,
        "rule 1 — a reader that declares nothing declares nothing; the fabricated default is gone"
    );
    // RESOLUTION yields ABSENCE (§24.8) — asserted end to end through the render
    // rather than through an accessor, because it is the rendered figure a reader
    // sees that the parity argument is about, and the fabricated `0` was only a
    // defect because it reached the page.
    let html = fuaran_rs::render::render_to_html(&t, &fuaran_rs::render::BindingSources::default());
    assert!(
        html.contains(r#"<div class="fuaran-metric-value">—</div>"#),
        "§24.8 — an unwritten, undeclared numeric state slot resolves to nothing:\n{html}"
    );
    assert!(
        !html.contains(r#"<div class="fuaran-metric-value">0</div>"#),
        "the fabricated zero must not reach the page:\n{html}"
    );

    // The text-shaped slot the rule tests use, faithful before and after.
    let bare = badge_bound("b", "users");
    assert_eq!(fuaran_rs::wire::encode_node(&tree(&bare)), bare);
}

// ─── Phase 2945: an unreadable scalar default seeds nothing (§5 rule 2, §24.9) ───
//
// One row per typed scalar `Binding` position the premise probe measured: a
// document whose one `State` default is the placeholder `"@D@"`, the defaults
// the slot reads (each seeds `k` with itself), and the defaults it cannot read
// (each seeds nothing). The answers are the reference host's, measured on all
// five codec hosts. A TEST table: seeding consults the decoder's own typed
// reading, never a slot list.

struct Position {
    position: &'static str,
    template: &'static str,
    seeds: &'static [&'static str],
    nothing: &'static [&'static str],
}

const SCALAR_POSITIONS: &[Position] = &[
    Position {
        position: "Checkbox.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"Checkbox","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","name":"n"}]}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Checkbox",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Checkbox","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Color.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"Color","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","name":"n"}]}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Color",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Color","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##, r#""red""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "DateTime.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"DateTime","value":{"$type":"State","defaultValue":"@D@","key":"k"},"variant":"Date"},"label":"L","name":"n"}]}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "DateTime",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"DateTime","value":{"$type":"State","defaultValue":"@D@","key":"k"},"variant":"Date"},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##, r#""zzz""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Switch.on",
        template: r#"{"id":"w","kind":{"$type":"Switch","cases":[{"child":{"id":"a","kind":{"$type":"Markdown","text":"A"}},"match":"a"}],"default":{"id":"b","kind":{"$type":"Markdown","text":"B"}},"on":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Text.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"Text","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","name":"n"}]}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Text",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Text","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "TextArea.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"TextArea","rows":3,"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","name":"n"}]}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "TextArea",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"TextArea","rows":3,"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Toggle.chip-state",
        template: r#"{"id":"t","kind":{"$type":"Filters","items":[{"kind":{"$type":"Toggle","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","name":"n"}]}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Toggle",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Toggle","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Button.disabled",
        template: r#"{"id":"s","kind":{"$type":"Button","disabled":{"$type":"State","defaultValue":"@D@","key":"k"},"label":"B","onClick":{"$type":"Chain","ops":[]}}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Disclosure.open",
        template: r#"{"id":"s","kind":{"$type":"Disclosure","children":[{"id":"m","kind":{"$type":"Markdown","text":"A"}}],"defaultOpen":false,"heading":"H","open":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Image.src",
        template: r#"{"id":"s","kind":{"$type":"Image","alt":"A","src":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Link.href",
        template: r#"{"id":"s","kind":{"$type":"Link","href":{"$type":"State","defaultValue":"@D@","key":"k"},"label":"L"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Metric.value",
        template: r#"{"id":"s","kind":{"$type":"Metric","label":"L","value":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Modal.open",
        template: r#"{"id":"s","kind":{"$type":"Modal","children":[{"id":"m","kind":{"$type":"Markdown","text":"A"}}],"open":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Progress.fraction",
        template: r#"{"id":"s","kind":{"$type":"Progress","fraction":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "RangedNumber",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"RangedNumber","max":12,"min":1,"step":1,"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Rating",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Rating","max":5,"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "SegmentedChoice",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"SegmentedChoice","options":{"$type":"Static","value":[{"label":"A","value":"a"}]},"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Select.value",
        template: r#"{"id":"s","kind":{"$type":"Select","label":"L","source":{"$type":"Static","value":[{"label":"A","value":"a"}]},"value":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Stepper.activeStep",
        template: r#"{"id":"s","kind":{"$type":"Stepper","activeStep":{"$type":"State","defaultValue":"@D@","key":"k"},"children":[{"id":"m","kind":{"$type":"Markdown","text":"A"}}]}}"#,
        seeds: &[r#"1"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Tabs.activeIndex",
        template: r#"{"id":"s","kind":{"$type":"Tabs","activeIndex":{"$type":"State","defaultValue":"@D@","key":"k"},"children":[{"id":"m","kind":{"$type":"Markdown","text":"A"}}]}}"#,
        seeds: &[r#"1"#, r#"2147483647"#, r#"-1"#],
        nothing: &[
            r#"{"b":1,"a":"x"}"#,
            r#"true"#,
            r#""x""#,
            r#"2.5"#,
            r#"2147483648"#,
            r#"3000000000"#,
            r#"1e+20"#,
            r#"-3000000000"#,
        ],
    },
    Position {
        position: "Tabs.activeTag",
        template: r#"{"id":"s","kind":{"$type":"Tabs","activeTag":{"$type":"State","defaultValue":"@D@","key":"k"},"children":[{"id":"m","kind":{"$type":"Markdown","text":"A"}}]}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Toast.open",
        template: r#"{"id":"s","kind":{"$type":"Toast","message":"M","open":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Metric.Format",
        template: r#"{"id":"s","kind":{"$type":"Metric","label":"L","value":{"$type":"Format","format":{"$type":"Number","decimals":0},"locale":{"$type":"Ambient"},"source":{"$type":"State","defaultValue":"@D@","key":"k"}}}}"#,
        seeds: &[r#"5"#, r#"2"#],
        nothing: &[
            r#"[1]"#,
            r#""a""#,
            r#"[1,2]"#,
            r#"{"b":1,"a":"x"}"#,
            r#"true"#,
            r#""x""#,
        ],
    },
    Position {
        position: "Number",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Number","value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"-2.5"#, r#"2"#],
        nothing: &[r#""2""#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Select.disabled",
        template: r#"{"id":"s","kind":{"$type":"Select","disabled":{"$type":"State","defaultValue":"@D@","key":"k"},"label":"L","source":{"$type":"Static","value":[{"label":"A","value":"a"}]},"value":{"$type":"Static","value":"a"}}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"a":1}"#, r#""yes""#],
    },
    Position {
        position: "SwitchCase.when",
        template: r#"{"id":"w","kind":{"$type":"Switch","cases":[{"child":{"id":"m","kind":{"$type":"Markdown","text":"A"}},"when":{"$type":"State","defaultValue":"@D@","key":"k"}}],"default":{"id":"m","kind":{"$type":"Markdown","text":"A"}},"stateKey":"s"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"a":1}"#, r#""yes""#],
    },
    Position {
        position: "Text.BoundWrap",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Text","value":{"$type":"Bound","binding":{"$type":"State","defaultValue":"@D@","key":"k"}}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1]"#, r#"5"#],
    },
    Position {
        position: "Text.Local",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Text","value":{"$type":"Local","flushOn":{"$type":"OnBlur"},"format":"<closure>","initialFrom":{"$type":"State","defaultValue":"@D@","key":"k"},"parse":"<closure>"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1]"#, r#"5"#],
    },
    Position {
        position: "Text.alias-initialValue",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Text","value":{"$type":"State","initialValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1]"#, r#"5"#],
    },
    Position {
        position: "TextSource.Bound",
        template: r#"{"id":"s","kind":{"$type":"Button","label":{"$type":"Bound","binding":{"$type":"State","defaultValue":"@D@","key":"k"}},"onClick":{"$type":"Chain","ops":[]}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1]"#, r#"5"#],
    },
    Position {
        position: "a11y.hidden",
        template: r#"{"accessibility":{"hidden":{"$type":"State","defaultValue":"@D@","key":"k"}},"id":"s","kind":{"$type":"Markdown","text":"A"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"{"a":1}"#, r#""yes""#],
    },
    Position {
        position: "a11y.label",
        template: r#"{"accessibility":{"label":{"$type":"State","defaultValue":"@D@","key":"k"}},"id":"s","kind":{"$type":"Markdown","text":"A"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1]"#, r#"5"#],
    },
    Position {
        position: "DataGrid.rowTotal",
        template: r#"{"id":"s","kind":{"$type":"DataGrid","columns":[],"rowTotal":{"$type":"State","defaultValue":"@D@","key":"k"},"source":{"$type":"Static","value":[]}}}"#,
        seeds: &[r#"1"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"2.5"#, r#""x""#],
    },
    Position {
        position: "DrawStyle.fill",
        template: r#"{"id":"s","kind":{"$type":"Drawing","shapes":[{"$type":"Rectangle","height":4,"style":{"fill":{"$type":"State","defaultValue":"@D@","key":"k"}},"width":8,"x":1,"y":1}],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "DrawStyle.opacity",
        template: r#"{"id":"s","kind":{"$type":"Drawing","shapes":[],"style":{"opacity":{"$type":"State","defaultValue":"@D@","key":"k"}},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Embed.src",
        template: r#"{"id":"s","kind":{"$type":"Embed","src":{"$type":"State","defaultValue":"@D@","key":"k"},"title":"T"}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "FileUpload.disabled",
        template: r#"{"id":"s","kind":{"$type":"FileUpload","accept":[".csv"],"disabled":{"$type":"State","defaultValue":"@D@","key":"k"},"label":"U"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "Form.disabled",
        template: r#"{"id":"t","kind":{"$type":"Form","disabled":{"$type":"State","defaultValue":"@D@","key":"k"},"fields":[{"id":"f","kind":{"$type":"Text"},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "LabelValueRow.value",
        template: r#"{"id":"s","kind":{"$type":"LabelValueRow","label":"L","value":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Media.src",
        template: r#"{"id":"s","kind":{"$type":"Media","kind":{"$type":"Video"},"label":"L","src":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Metric.trend",
        template: r#"{"id":"s","kind":{"$type":"Metric","label":"L","trend":{"$type":"State","defaultValue":"@D@","key":"k"},"value":{"$type":"Static","value":1}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "MetricComparison.value",
        template: r#"{"id":"s","kind":{"$type":"Metric","comparisons":[{"label":"vs","value":{"$type":"State","defaultValue":"@D@","key":"k"}}],"label":"L","value":{"$type":"Static","value":1}}}"#,
        seeds: &[r#"2"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"true"#, r#""x""#],
    },
    Position {
        position: "Node.visible",
        template: r#"{"id":"s","kind":{"$type":"Markdown","text":"A"},"visible":{"$type":"State","defaultValue":"@D@","key":"k"}}"#,
        seeds: &[r#"true"#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"1"#, r#""yes""#],
    },
    Position {
        position: "SrcSetEntry.src",
        template: r#"{"id":"s","kind":{"$type":"Image","alt":"A","src":{"$type":"Static","value":"/a.jpg"},"srcSet":[{"src":{"$type":"State","defaultValue":"@D@","key":"k"},"width":800}]}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "TrackEntry.src",
        template: r#"{"id":"s","kind":{"$type":"Media","kind":{"$type":"Video"},"label":"L","src":{"$type":"Static","value":"/v.mp4"},"tracks":[{"kind":"Captions","label":"E","src":{"$type":"State","defaultValue":"@D@","key":"k"},"srcLang":"en"}]}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Video.poster",
        template: r#"{"id":"s","kind":{"$type":"Media","kind":{"$type":"Video","poster":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"L","src":{"$type":"Static","value":"/v.mp4"}}}"#,
        seeds: &[r#""a""#],
        nothing: &[r#"[1,2]"#, r#"{"b":1,"a":"x"}"#, r#"5"#, r#"true"#],
    },
    Position {
        position: "Choice",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Choice","options":["a","b"],"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"5"#, r#"true"#],
    },
    Position {
        position: "Combobox",
        template: r#"{"id":"t","kind":{"$type":"Form","fields":[{"id":"f","kind":{"$type":"Combobox","options":["a","b"],"value":{"$type":"State","defaultValue":"@D@","key":"k"}},"label":"F"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
        seeds: &[r##""#a0b0c0""##],
        nothing: &[r#"5"#, r#"true"#],
    },
];

fn at(template: &str, default: &str) -> Node {
    tree(&template.replacen("\"@D@\"", default, 1))
}

#[test]
fn an_unreadable_scalar_default_seeds_nothing() {
    let mut seeded = Vec::new();
    for p in SCALAR_POSITIONS {
        for d in p.nothing {
            let seeds = collect_state_seeds(&at(p.template, d));
            if !seeds.is_empty() {
                seeded.push(format!("{}: {d} seeded {seeds:?}", p.position));
            }
        }
    }
    assert!(
        seeded.is_empty(),
        "{} unreadable defaults seeded:
{}",
        seeded.len(),
        seeded.join(
            "
"
        )
    );
}

#[test]
fn a_readable_scalar_default_seeds_itself() {
    for p in SCALAR_POSITIONS {
        for d in p.seeds {
            let seeds = collect_state_seeds(&at(p.template, d));
            assert_eq!(seeds.len(), 1, "{}: {d} seeded {seeds:?}", p.position);
            let got = fuaran_rs::canonical::render_canonical(&seeds["k"]);
            assert_eq!(&got, d, "{}: {d}", p.position);
        }
    }
}

/// An unreadable default is no declaration, so a readable one after it on the
/// same key is the first (§24.4 rule 4).
#[test]
fn an_unreadable_declaration_does_not_win_its_key() {
    let doc = concat!(
        r#"{"id":"t","kind":{"$type":"Form","fields":["#,
        r#"{"id":"a","kind":{"$type":"Checkbox","value":{"$type":"State","defaultValue":"yes","key":"k"}},"label":"A"},"#,
        r#"{"id":"b","kind":{"$type":"Text","value":{"$type":"State","defaultValue":"hello","key":"k"}},"label":"B"}],"#,
        r#""onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#
    );
    let seeds = collect_state_seeds(&tree(doc));
    assert_eq!(seeds.get("k"), Some(&JVal::Str("hello".into())));
}

/// The control's own reader at `Switch.on`: a default the string selector
/// cannot read resolves to nothing (ruled 2026-12-03, point 4).
#[test]
fn a_switch_does_not_select_on_its_unreadable_default() {
    let doc = concat!(
        r#"{"id":"w","kind":{"$type":"Switch","cases":[{"child":{"id":"a","kind":{"$type":"Markdown","text":"FIVE"}},"#,
        r#""match":"5"}],"default":{"id":"b","kind":{"$type":"Markdown","text":"OTHER"}},"#,
        r#""on":{"$type":"State","defaultValue":5,"key":"k"}}}"#
    );
    let html = render_to_html(&tree(doc), &BindingSources::default());
    assert!(!html.contains("FIVE") && html.contains("OTHER"), "{html}");
}

/// Phase 2960 — a `State` default written as a `Static` envelope seeds the
/// value it wraps where the slot can read that value, and nothing otherwise, at
/// every position, the options slot and `Switch.on` included; the envelope
/// object is never a seed (§24.9, ruled 2026-12-03). At the options slot the
/// wrapped list is read as the same list written bare is, so a bare-string row
/// is the option object.
#[test]
fn a_static_envelope_default_seeds_the_value_it_wraps() {
    const SELECT_VALUE: &str = r#"{"id":"s","kind":{"$type":"Select","label":"L","source":{"$type":"Static","value":[{"label":"A","value":"a"}]},"value":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#;
    const OPTIONS: &str = r#"{"id":"s","kind":{"$type":"Select","label":"L","source":{"$type":"State","defaultValue":"@D@","key":"k"},"value":{"$type":"State","key":"v"}}}"#;
    const SWITCH_ON: &str = r#"{"id":"w","kind":{"$type":"Switch","cases":[{"child":{"id":"a","kind":{"$type":"Markdown","text":"A"}},"match":"a"}],"default":{"id":"b","kind":{"$type":"Markdown","text":"B"}},"on":{"$type":"State","defaultValue":"@D@","key":"k"}}}"#;
    let cases: &[(&str, &str, &str, Option<&str>)] = &[
        ("Select.value", SELECT_VALUE, r#""a""#, Some(r#""a""#)),
        ("Select.value", SELECT_VALUE, "5", None),
        (
            "options",
            OPTIONS,
            r#"[{"label":"A","value":"a"}]"#,
            Some(r#"[{"label":"A","value":"a"}]"#),
        ),
        (
            "options",
            OPTIONS,
            r#"["a","b"]"#,
            Some(r#"[{"label":"a","value":"a"},{"label":"b","value":"b"}]"#),
        ),
        ("options", OPTIONS, r#""x""#, None),
        ("options", OPTIONS, "5", None),
        ("options", OPTIONS, "true", None),
        ("options", OPTIONS, r#"{"a":"x"}"#, None),
        ("Switch.on", SWITCH_ON, r#""a""#, Some(r#""a""#)),
        ("Switch.on", SWITCH_ON, r#"{"a":"x"}"#, None),
    ];
    for (position, template, wrapped, seed) in cases {
        let envelope = format!(r#"{{"$type":"Static","value":{wrapped}}}"#);
        let seeds = collect_state_seeds(&at(template, &envelope));
        match seed {
            None => assert!(seeds.is_empty(), "{position}: {envelope} seeded {seeds:?}"),
            Some(want) => {
                assert_eq!(seeds.len(), 1, "{position}: {envelope} seeded {seeds:?}");
                let got = fuaran_rs::canonical::render_canonical(&seeds["k"]);
                assert_eq!(&got, want, "{position}: {envelope}");
            }
        }
    }
}

// Phase 3290 — only a binding declares a slot. An object spelled as a State where
// the schema types the value as plain JSON, or in a member the schema does not
// declare, is data (WIRE_FORMAT §24.4). "@S@" marks where the declaration stands.
const DECLARATION: &str = r#"{"$type":"State","key":"s","defaultValue":"SEEDED"}"#;

const LITERAL_POSITIONS: &[(&str, &str)] = &[
    (
        "Custom.props value",
        r##"{"id":"c","kind":{"$type":"Custom","componentId":"c","moduleId":"m","props":{"x":"@S@"}}}"##,
    ),
    (
        "Custom.props nested",
        r##"{"id":"c","kind":{"$type":"Custom","componentId":"c","moduleId":"m","props":{"x":{"y":["@S@"]}}}}"##,
    ),
    (
        "Action.Call payload, undeclared",
        r##"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Call","endpoint":"e","payload":"@S@"}}}"##,
    ),
    (
        "Action.Notify payload",
        r##"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Notify","channel":"e","payload":"@S@"}}}"##,
    ),
    (
        "Action.SetState value",
        r##"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"SetState","key":"t","value":"@S@"}}}"##,
    ),
    (
        "Action.SetState Chain nested value",
        r##"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Chain","ops":[{"$type":"SetState","key":"t","value":{"a":"@S@"}}]}}}"##,
    ),
    (
        "Action.AiTool args",
        r##"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"AiTool","toolName":"t","args":{"q":"@S@"}}}}"##,
    ),
    (
        "Binding.I18n arg Static holding",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"I18n","key":"k","args":{"a":{"$type":"Static","value":{"x":"@S@"}}}}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "Binding.I18n arg State default holding",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"I18n","key":"k","args":{"a":{"$type":"State","key":"q","defaultValue":{"x":"@S@"}}}}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "TextSource.I18n arg literal object",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"I18n","key":"k","args":{"a":{"x":"@S@"}}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "Node undeclared member",
        r##"{"id":"d","kind":{"$type":"Badge","label":"D","style":{"tone":"Info"}},"zz":"@S@"}"##,
    ),
    (
        "Transform undeclared member",
        r##"{"id":"g","kind":{"$type":"DataGrid","columns":[{"field":"team","kind":{"$type":"Text"},"label":"Team"}],"rowKeyField":"team","source":{"$type":"Transform","source":{"columns":{"n":{"validity":[true],"values":[1]}},"schema":[{"name":"n","type":"int"}]},"pipeline":[],"zz":"@S@"}}}"##,
    ),
    (
        "Options Static extra member",
        r##"{"id":"f","kind":{"$type":"Form","fields":[{"id":"x","label":"X","required":false,"kind":{"$type":"Choice","options":{"$type":"Static","value":[{"value":"a","label":"A","z":"@S@"}]}}}],"onSubmit":{"$type":"Print"},"submitLabel":"S"}}"##,
    ),
];

const BINDING_POSITIONS: &[(&str, &str)] = &[
    (
        "Options Static label",
        r##"{"id":"f","kind":{"$type":"Form","fields":[{"id":"x","label":"X","required":false,"kind":{"$type":"Choice","options":{"$type":"Static","value":[{"value":"a","label":{"$type":"Bound","binding":"@S@"}}]}}}],"onSubmit":{"$type":"Print"},"submitLabel":"S"}}"##,
    ),
    (
        "Map Static label",
        r##"{"id":"m","kind":{"$type":"Map","centreLatitude":1.0,"centreLongitude":1.0,"zoom":3,"source":{"$type":"Static","value":[{"label":{"$type":"Bound","binding":"@S@"},"latitude":1.0,"longitude":2.0}]}}}"##,
    ),
    (
        "Binding.I18n arg State",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"I18n","key":"k","args":{"a":"@S@"}}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "TextSource.I18n arg State",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"I18n","key":"k","args":{"a":"@S@"}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "Binding.I18n arg Local.initialFrom",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"I18n","key":"k","args":{"a":{"$type":"Local","flushOn":{"$type":"OnBlur"},"initialFrom":"@S@","format":"<closure>","parse":"<closure>"}}}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "Transform.param from",
        r##"{"id":"g","kind":{"$type":"DataGrid","columns":[{"field":"team","kind":{"$type":"Text"},"label":"Team"}],"rowKeyField":"team","source":{"$type":"Transform","source":{"columns":{"n":{"validity":[true],"values":[1]}},"schema":[{"name":"n","type":"int"}]},"pipeline":[{"$type":"derive","name":"team","expr":{"$type":"param","name":"p"}}],"params":[{"name":"p","from":"@S@"}]}}}"##,
    ),
    (
        "Expr.param from",
        r##"{"id":"d","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"Expr","expr":{"$type":"param","name":"p"},"params":[{"name":"p","from":"@S@"}]}},"style":{"tone":"Info"}}}"##,
    ),
    (
        "Accessibility.label",
        r##"{"id":"d","kind":{"$type":"Badge","label":"D","style":{"tone":"Info"}},"accessibility":{"label":{"$type":"Bound","binding":"@S@"}}}"##,
    ),
    (
        "StaticRows cell",
        r##"{"id":"g","kind":{"$type":"DataGrid","columns":[],"source":{"$type":"Static","value":[]},"staticRows":{"headers":["H"],"rows":[[{"$type":"Bound","binding":"@S@"}]]}}}"##,
    ),
    (
        "FormField Text value",
        r##"{"id":"f","kind":{"$type":"Form","fields":[{"id":"x","label":"X","required":false,"kind":{"$type":"Text","value":"@S@"}}],"onSubmit":{"$type":"Print"},"submitLabel":"S"}}"##,
    ),
];

fn declared_at(template: &str) -> String {
    template.replacen("\"@S@\"", DECLARATION, 1)
}

#[test]
fn a_state_inside_a_literal_value_seeds_nothing() {
    let seeded: Vec<_> = LITERAL_POSITIONS
        .iter()
        .filter(|(_, t)| seeds_of(&declared_at(t)).contains_key("s"))
        .map(|(position, _)| *position)
        .collect();
    assert!(seeded.is_empty(), "seeded: {seeded:?}");
}

#[test]
fn a_state_at_a_binding_position_seeds_its_default() {
    let want = HashMap::from([("s".to_string(), JVal::Str("SEEDED".into()))]);
    for (position, template) in BINDING_POSITIONS {
        assert_eq!(seeds_of(&declared_at(template)), want, "{position}");
    }
}

/// The first declaration wins its key (§24.4 rule 4), and a literal is not one.
#[test]
fn a_literal_does_not_win_a_key_from_the_declaration_after_it() {
    let doc = boxed(&[
        declared_at(LITERAL_POSITIONS[0].1),
        metric("m", "s", r#""defaultValue":7,"#),
    ]);
    assert_eq!(seeds_of(&doc)["s"], JVal::Num(7.0));
}

/// Phase 3064 — `ClientSession` caches `Binding.State` seed declarations per
/// tree and invalidates that cache on `apply_op` whenever `self.tree` moves:
/// replacing or removing the declaring node updates both `render()` and
/// `project_resolved()`, and an unwritten slot whose declaration was removed no
/// longer reads the stale seed.
#[test]
fn client_session_invalidates_cached_seeds_when_apply_op_mutates_tree() {
    let initial = boxed(&[
        metric("decl", "count", r#""defaultValue":11,"#),
        metric("reader", "count", ""),
    ]);
    let mut session = ClientSession::new(&initial).expect("initial tree decodes");
    assert!(session.render().contains(">11<"));
    assert!(
        session.project_resolved().contains(r#""value":11"#) || session.render().contains(">11<")
    );

    // Edit `decl` with a new declaration carrying `defaultValue: 29`.
    let replace_decl = r#"{"$type":"EditNode","newKind":{"$type":"Metric","label":"decl","value":{"$type":"State","defaultValue":29,"key":"count"}},"target":"decl"}"#;
    session.apply_op(replace_decl).expect("edit succeeds");
    let html_after_replace = session.render();
    assert!(
        html_after_replace.contains(">29<") && !html_after_replace.contains(">11<"),
        "expected updated seed 29 after EditNode: {html_after_replace}"
    );

    // Remove `decl` outright — `reader` carries no default, so `count` is no longer seeded.
    session
        .apply_op(r#"{"$type":"RemoveNode","target":"decl"}"#)
        .expect("remove succeeds");
    let html_after_remove = session.render();
    assert!(
        !html_after_remove.contains(">29<"),
        "removed declaration must not outlive its node: {html_after_remove}"
    );
}
