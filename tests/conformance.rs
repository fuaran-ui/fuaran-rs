//! Certifies the `fuaran-rs` host against the shared `wire-format-fixtures`
//! corpus (the executable conformance suite of the Fuaran UI wire format).
//!
//! Per the corpus contract, `manifest.json` is the authoritative fixture
//! enumeration; per entry:
//! - `node-round-trip` / `op-round-trip` — decode `inputFile` with the named
//!   decoder, re-encode, assert **byte-equal** to `expectedFile`;
//! - `reject` — decode `inputFile`; assert the error's code equals
//!   `expectedErrorCode` and its path starts with `expectedPath`.
//!
//! The versioning-envelope (§15) and elicitation (§18) families are certified
//! here too (Phase 553): `envelope-round-trip` / `envelope-reject`,
//! `elicitation-round-trip` / `elicitation-reject`, and
//! `elicitation-answer-accept` / `elicitation-answer-reject`. The lenient-accept
//! family (§3.6 — bare-text shorthands, null/opaque statics, legacy upgrades,
//! the Phase 460 omit-when-default fields, and the enum/field-name aliases) is
//! certified via `lenient-accept` decode-then-canonical-re-encode. Every
//! declared family is now covered.
//!
//! # An absent corpus is a failure, never a skip
//!
//! Until Phase 1664 an absent corpus made every leg here return, so "the oracle
//! is not here" and "the oracle is here and every family conforms" reported the
//! same `ok`. Phase 1664 split the absence in two — a hard failure in the
//! cross-host workspace, an honest NOT RUN in a standalone clone. Phase 1938
//! retires the second half: **a conformance check that passes without its
//! oracle is worse than no check**, and the remedy for a clone without the
//! corpus is to provide it (clone `wire-format-fixtures` beside this repository,
//! or name it in `FUARAN_WIRE_FIXTURES` — the public workflow does the former),
//! not to report a leg that asserted nothing. A corpus that is CLAIMED and
//! unreadable is a failure too: an operator who named a path has said the
//! oracle exists, so a path that is wrong is a mistake to report.
//!
//! The lookup itself is the crate's one corpus locator, `common::corpus_root`
//! (Phase 2301); its verdicts are exercised in `tests/corpus_locator.rs`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use common::path_extends;
use fuaran_rs::canonical::{JVal, parse};
use fuaran_rs::elicitation::{
    decode_answer_doc, decode_elicitation, decode_outcome, encode_elicitation, encode_outcome,
};
use fuaran_rs::envelope::{decode_envelope, encode_envelope};
use fuaran_rs::wire::{KeptOp, decode_node, decode_op, encode_node, encode_op};

#[derive(Clone)]
struct Fixture {
    id: String,
    kind: String,
    decoder: String,
    input_file: String,
    expected_file: Option<String>,
    expected_error_code: Option<String>,
    expected_path: Option<String>,
}

#[test]
fn an_expected_path_matches_only_whole_segments() {
    assert!(path_extends("$.kind.map.404", "$.kind.map.404"));
    assert!(path_extends("$.kind.map.404.tone", "$.kind.map.404"));
    assert!(path_extends("$.kind.items[0]", "$.kind.items"));
    assert!(path_extends("$.kind", "$"));
    assert!(!path_extends("$.kind.map.404", "$.kind.map.40"));
    assert!(!path_extends("$.kind.itemsX", "$.kind.items"));
    assert!(!path_extends("$.kind", "$.kind.map"));
}

fn str_field(fields: &JVal, key: &str) -> Option<String> {
    match fields.field(key) {
        Some(JVal::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn load_manifest(corpus: &Path) -> Vec<Fixture> {
    let raw = std::fs::read_to_string(corpus.join("manifest.json")).expect("reading manifest");
    let manifest = parse(&raw).expect("manifest.json parses with the host's own JSON layer");
    let Some(JVal::Arr(entries)) = manifest.field("fixtures") else {
        panic!("manifest.json declares no fixtures array");
    };
    entries
        .iter()
        .map(|e| Fixture {
            id: str_field(e, "id").expect("fixture id"),
            kind: str_field(e, "kind").expect("fixture kind"),
            decoder: str_field(e, "decoder").unwrap_or_default(),
            input_file: str_field(e, "inputFile").expect("fixture inputFile"),
            expected_file: str_field(e, "expectedFile"),
            expected_error_code: str_field(e, "expectedErrorCode"),
            expected_path: str_field(e, "expectedPath"),
        })
        .collect()
}

fn read_fixture(corpus: &Path, rel: &str) -> String {
    std::fs::read_to_string(corpus.join(rel))
        .unwrap_or_else(|e| panic!("reading fixture file '{rel}': {e}"))
}

/// The environment variable that turns [`generated_module_matches_the_corpus_idl`]
/// from the drift check into the regeneration: set, the test WRITES the module
/// rather than comparing it.
const REGENERATE_ENV: &str = "FUARAN_IDL_REGENERATE";

/// The corpus's `idl.json` bytes, read exactly as published — the generator's
/// one input and the recorded hash's subject.
fn corpus_idl(corpus: &Path) -> String {
    std::fs::read_to_string(corpus.join("idl.json")).unwrap_or_else(|e| {
        panic!(
            "the corpus at '{}' holds no readable idl.json ({e}); this host's structural \
             layer is generated from it, so its absence is a failure rather than a skip",
            corpus.display()
        )
    })
}

/// Phase 2298: the structural layer in `src/wire/generated.rs` is exactly what
/// the host's own generator writes from the corpus's `idl.json`. Red when the IDL
/// has moved and the module has not; with `FUARAN_IDL_REGENERATE=1` it is the
/// regeneration itself, which is the one step a vocabulary change asks of this
/// host's structure.
///
/// This replaces the two set pins that compared hand-kept kind and control lists
/// with the corpus manifest: those lists are now generated from the IDL the
/// manifest is emitted beside, and since Phase 2315 the `NodeKind` /
/// `FormFieldKind` enums themselves are generated from the same rows, so the
/// drift those pins caught cannot be written any more.
#[test]
fn generated_module_matches_the_corpus_idl() {
    let corpus = common::corpus_root();
    let expected = fuaran_rs::wire::idl_codegen::generate(&corpus_idl(&corpus))
        .unwrap_or_else(|e| panic!("the generator refused the corpus idl.json: {e}"));
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(fuaran_rs::wire::idl_codegen::GENERATED_PATH);
    if std::env::var(REGENERATE_ENV).is_ok_and(|v| !v.trim().is_empty()) {
        std::fs::write(&path, &expected).expect("writing the generated module");
        eprintln!("regenerated {} from {}", path.display(), corpus.display());
        return;
    }
    let committed = std::fs::read_to_string(&path).expect("reading the generated module");
    if committed != expected {
        let line = committed
            .lines()
            .zip(expected.lines())
            .position(|(a, b)| a != b)
            .map_or_else(
                || committed.lines().count().min(expected.lines().count()) + 1,
                |i| i + 1,
            );
        panic!(
            "src/wire/generated.rs is not what the generator writes from {}/idl.json \
             (first difference at line {line}). The IDL has moved: regenerate with \
             {REGENERATE_ENV}=1 cargo test --test conformance generated_module, then build — \
             the compiler names every hand-written site the change reaches.",
            corpus.display()
        );
    }
}

/// Phase 2298: the IDL hash the generated module records is the hash of the
/// corpus's `idl.json` as it stands. The regeneration check above already
/// implies it; this leg says WHICH input moved in one line, and it reads the
/// recorded constant the library compiled with rather than the file on disk.
#[test]
fn generated_module_records_the_corpus_idl_hash() {
    let corpus = common::corpus_root();
    let actual = fuaran_rs::opstream::sha256_hex(&corpus_idl(&corpus));
    assert_eq!(
        fuaran_rs::wire::IDL_SHA256,
        actual,
        "the generated module was produced from a different idl.json than the corpus at '{}' \
         publishes; regenerate with {REGENERATE_ENV}=1 cargo test --test conformance \
         generated_module",
        corpus.display()
    );
}

/// The go-red for the drift check: a generator that ignored its input, or a
/// comparison that could not fail, would leave the check above green on a moved
/// IDL. So the IDL is perturbed the three ways a vocabulary change perturbs it —
/// a kind, a field, an enum case — and each must change the generated module.
#[test]
fn the_generator_reacts_to_each_vocabulary_move() {
    let corpus = common::corpus_root();
    let idl = corpus_idl(&corpus);
    let generate = |text: &str| {
        fuaran_rs::wire::idl_codegen::generate(text)
            .unwrap_or_else(|e| panic!("the generator refused a perturbed idl.json: {e}"))
    };
    let base = generate(&idl);
    let moves = [
        (
            "a new kind",
            "\"tag\": \"Badge\"",
            "\"tag\": \"Badge\"}, {\"category\": \"Display\", \"fields\": [], \"tag\": \"Probe\"",
            "NodeKind::Probe(_)",
        ),
        (
            "a new enum case",
            "\"Brand\",",
            "\"Brand\", \"Probe\",",
            "Probe => \"Probe\"",
        ),
        (
            "a new field",
            "\"name\": \"label\",",
            "\"name\": \"probeField\", \"optionality\": {\"$type\": \"optional\"}, \"type\": {\"$type\": \"str\"}}, {\"name\": \"label\",",
            "pub probe_field: Option<String>,",
        ),
    ];
    for (what, from, to, witness) in moves {
        assert!(
            idl.contains(from),
            "the probe for {what} no longer finds its anchor in idl.json: {from}"
        );
        let moved = generate(&idl.replacen(from, to, 1));
        assert_ne!(
            moved, base,
            "{what} in idl.json left the generated module unchanged"
        );
        assert!(
            moved.contains(witness) && !base.contains(witness),
            "{what} did not surface as `{witness}` in the generated module"
        );
    }
}

/// Phase 2315: the dialect (`src/wire/dialect.rs`) is checked against the IDL at
/// generation, so it cannot decay into a mirror. Each of the three ways an entry
/// goes stale is provoked on a perturbed copy of the corpus's `idl.json` and must
/// be REFUSED, naming the entry: a departure the uniform rules now reproduce, an
/// entry naming a field the IDL no longer has, and a note naming nothing the
/// generator emits. So is a host-only case slot (Phase 2957) meeting a wire member
/// of its name, which would otherwise be silently one or the other. The
/// unperturbed copy must generate, so a refusal is the perturbation's and not the
/// rendering's.
#[test]
fn the_generator_refuses_a_stale_dialect_entry() {
    let corpus = common::corpus_root();
    let parsed = fuaran_rs::canonical::parse(&corpus_idl(&corpus))
        .unwrap_or_else(|e| panic!("the corpus idl.json does not parse: {e:?}"));
    let idl = fuaran_rs::canonical::render_canonical(&parsed);
    fuaran_rs::wire::idl_codegen::generate(&idl)
        .unwrap_or_else(|e| panic!("the canonical rendering of idl.json was refused: {e}"));
    let refusals = [
        (
            "a departure the rules now reproduce",
            r#""name":"on","optionality":{"$type":"optional"}"#,
            r#""name":"on","optionality":{"$type":"required"}"#,
            "dialect entry Switch.on is stale",
        ),
        (
            "an entry naming an absent field",
            r#""name":"stateKey","optionality":{"$type":"optional"}"#,
            r#""name":"stateKeyProbe","optionality":{"$type":"optional"}"#,
            "dialect entry Switch.stateKey names a field the IDL does not have",
        ),
        (
            "a note naming nothing emitted",
            r#""name":"trendPolarity""#,
            r#""name":"trendPolarityProbe""#,
            "dialect note 'MetricSpec.trend_polarity' names nothing",
        ),
        (
            "a case slot meeting a wire member of its name",
            r#""name":"node""#,
            r#""name":"kept""#,
            "dialect case slot TreeOp.kept collides with a member of that name",
        ),
    ];
    for (what, from, to, witness) in refusals {
        assert_eq!(
            idl.matches(from).count(),
            1,
            "the probe for {what} no longer finds exactly one anchor in idl.json: {from}"
        );
        match fuaran_rs::wire::idl_codegen::generate(&idl.replacen(from, to, 1)) {
            Ok(_) => panic!("{what}: the generator accepted a stale dialect"),
            Err(e) => assert!(
                e.contains(witness),
                "{what}: the generator refused, but not naming `{witness}`: {e}"
            ),
        }
    }
}

/// The FormFieldKind carrier rule (WIRE_FORMAT §11.2): a control discriminator is
/// reached through the PARENT node kind's `$type` — `"Form"` → `fields`,
/// `"Filters"` → `items` — never by property name. `DataGrid.columns[].kind.$type`
/// is a `CellKindErased` sharing spellings (`Text`, `Date`, `Checkbox`) with the
/// control vocabulary, so a property-name heuristic would attest the wrong family
/// and report green.
fn collect_control_kinds(raw: &JVal, controls: &mut std::collections::BTreeSet<String>) {
    if let Some(kind) = raw.field("kind") {
        if let Some(JVal::Str(tag)) = kind.field("$type") {
            let carrier = match tag.as_str() {
                "Form" => Some("fields"),
                "Filters" => Some("items"),
                _ => None,
            };
            if let Some(carrier) = carrier
                && let Some(JVal::Arr(items)) = kind.field(carrier)
            {
                for item in items {
                    if let Some(control) = item.field("kind")
                        && let Some(JVal::Str(control_tag)) = control.field("$type")
                    {
                        controls.insert(control_tag.clone());
                    }
                }
            }
        }
        descend_slots(kind, controls);
    }
    descend_slots(raw, controls);
}

/// Descend every node-bearing position of one wire object — the node envelope,
/// a kind, or a record — through the generated slot enumeration, so a slot the
/// vocabulary gains is walked without an edit here. A name the vocabulary uses
/// for a node in one owner and for a scalar in another (`default`) is harmless:
/// a scalar has no `kind` and no fields to descend.
fn descend_slots(obj: &JVal, controls: &mut std::collections::BTreeSet<String>) {
    let JVal::Obj(fields) = obj else {
        return;
    };
    for (key, value) in fields {
        let nodes = fuaran_rs::wire::NODE_SLOTS.contains(&key.as_str());
        let records = fuaran_rs::wire::NODE_RECORD_SLOTS.contains(&key.as_str());
        if !nodes && !records {
            continue;
        }
        let items = match value {
            JVal::Arr(items) => items.as_slice(),
            other => std::slice::from_ref(other),
        };
        for item in items {
            if nodes {
                collect_control_kinds(item, controls);
            } else {
                descend_slots(item, controls);
            }
        }
    }
}

/// The corpus-driven exhaustiveness guard for the control vocabulary: every
/// FormFieldKind discriminator a round-trip fixture carries must be a case the
/// decoder recognises. Rust's `enum`s make the five value-level matches
/// compiler-checked, but `decode_form_field_kind` is string-dispatch with an
/// `other =>` fallback — this leg is what covers that gap.
#[test]
fn corpus_control_kinds_are_all_recognised() {
    let corpus = common::corpus_root();
    let known: std::collections::BTreeSet<String> = fuaran_rs::wire::CANONICAL_FORM_FIELD_KINDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let mut seen = std::collections::BTreeSet::new();
    for fx in load_manifest(&corpus) {
        if fx.kind != "node-round-trip" {
            continue;
        }
        let text = read_fixture(&corpus, &fx.input_file);
        let parsed = parse(&text).expect("fixture parses");
        collect_control_kinds(&parsed, &mut seen);
    }

    let unknown: Vec<&String> = seen.difference(&known).collect();
    assert!(
        unknown.is_empty(),
        "corpus carries form-field kinds the decoder does not recognise — add the case (forward-coupling rule): {unknown:?}"
    );
    assert!(
        !seen.is_empty(),
        "control-vocabulary guard collected no discriminators — the sweep is not reaching the carriers"
    );
    eprintln!(
        "control-vocabulary guard: {} form-field kinds exercised by the corpus",
        seen.len()
    );
}

/// Phase 2345: one minimal control per `FormFieldKind` case, each carrying every
/// member its case REQUIRES and no `value`. Keyed by the IDL tag, so the leg below
/// can hold the table to the IDL's case list in both directions.
const VALUE_OMITTED_CONTROLS: &[(&str, &str)] = &[
    ("Checkbox", r#"{"$type":"Checkbox"}"#),
    (
        "Choice",
        r#"{"$type":"Choice","options":{"$type":"Static","value":[{"label":"A","value":"a"}]}}"#,
    ),
    ("Color", r#"{"$type":"Color"}"#),
    (
        "Curve",
        r#"{"$type":"Curve","x":{"max":1,"min":0},"y":{"max":1,"min":0}}"#,
    ),
    (
        "Combobox",
        r#"{"$type":"Combobox","options":{"$type":"Static","value":[{"label":"A","value":"a"}]}}"#,
    ),
    ("DateTime", r#"{"$type":"DateTime","variant":"Date"}"#),
    (
        "DateTimeRange",
        r#"{"$type":"DateTimeRange","variant":"Date"}"#,
    ),
    ("Number", r#"{"$type":"Number"}"#),
    ("Range", r#"{"$type":"Range"}"#),
    ("RangedNumber", r#"{"$type":"RangedNumber"}"#),
    ("Rating", r#"{"$type":"Rating","max":5}"#),
    (
        "SegmentedChoice",
        r#"{"$type":"SegmentedChoice","options":{"$type":"Static","value":[{"label":"A","value":"a"}]}}"#,
    ),
    ("Slider", r#"{"$type":"Slider","max":100,"min":0}"#),
    ("Text", r#"{"$type":"Text"}"#),
    ("TextArea", r#"{"$type":"TextArea","rows":3}"#),
    ("Toggle", r#"{"$type":"Toggle"}"#),
    ("Tokens", r#"{"$type":"Tokens"}"#),
];

/// The corpus IDL's `FormFieldKind` cases, each with its `value` row's
/// optionality (`None` when the case declares no `value` at all).
fn form_field_kind_value_rows(idl: &str) -> Vec<(String, Option<String>)> {
    let doc = parse(idl).expect("idl.json parses with the host's own JSON layer");
    let Some(JVal::Arr(unions)) = doc.field("unions") else {
        panic!("idl.json declares no unions array");
    };
    let union = unions
        .iter()
        .find(|u| matches!(u.field("name"), Some(JVal::Str(n)) if n == "FormFieldKind"))
        .expect("idl.json declares the FormFieldKind union");
    let Some(JVal::Arr(cases)) = union.field("cases") else {
        panic!("FormFieldKind declares no cases");
    };
    cases
        .iter()
        .map(|case| {
            let tag = str_field(case, "tag").expect("a FormFieldKind case has a tag");
            let value = match case.field("fields") {
                Some(JVal::Arr(fields)) => fields
                    .iter()
                    .find(|f| matches!(f.field("name"), Some(JVal::Str(n)) if n == "value"))
                    .and_then(|f| f.field("optionality"))
                    .and_then(|o| str_field(o, "$type")),
                _ => None,
            };
            (tag, value)
        })
        .collect()
}

/// Phase 2345: the IDL declares every control's `value` optional, and this host
/// accepts its absence on every case, in both contexts that carry a control
/// (WIRE_FORMAT §1.1's 0.2.1 addendum): a form field auto-binds
/// `State(<field id>, <typed placeholder>)` and a filter chip auto-binds
/// `Filter(<name>)`, and the encoder omits exactly that auto-binding, so the
/// document re-encodes byte-identically. The model carries the synthesised
/// binding rather than `Option<Binding>` (the `BOUND_VALUE` dialect entries);
/// this leg is what keeps that a representation choice and never a refusal. The
/// case list is read from the corpus IDL, so a control the vocabulary gains
/// fails here by name until it has a row.
#[test]
fn every_control_decodes_and_round_trips_without_a_value() {
    let corpus = common::corpus_root();
    let rows = form_field_kind_value_rows(&corpus_idl(&corpus));
    assert!(
        !rows.is_empty(),
        "the IDL's FormFieldKind union listed no cases, so this leg would assert nothing"
    );

    let idl_tags: BTreeSet<&str> = rows.iter().map(|(t, _)| t.as_str()).collect();
    let table_tags: BTreeSet<&str> = VALUE_OMITTED_CONTROLS.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        idl_tags, table_tags,
        "VALUE_OMITTED_CONTROLS must name exactly the IDL's FormFieldKind cases"
    );

    let mut failures = Vec::new();
    for (tag, value) in &rows {
        if value.as_deref() != Some("optional") {
            failures.push(format!(
                "{tag}: the IDL's value row is {value:?}, not optional — the absence this leg \
                 certifies is no longer the vocabulary's rule"
            ));
            continue;
        }
        let control = VALUE_OMITTED_CONTROLS
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, c)| *c)
            .expect("the table names every case, checked above");
        let documents = [
            (
                "form field",
                format!(
                    r#"{{"id":"f","kind":{{"$type":"Form","fields":[{{"id":"x","kind":{control},"label":"X"}}],"onSubmit":{{"$type":"Chain","ops":[]}},"submitLabel":"Go"}}}}"#
                ),
            ),
            (
                "filter chip",
                format!(
                    r#"{{"id":"f","kind":{{"$type":"Filters","items":[{{"kind":{control},"label":"X","name":"x"}}]}}}}"#
                ),
            ),
        ];
        for (context, json) in documents {
            match decode_node(&json) {
                Err(e) => failures.push(format!(
                    "{tag} as a {context}: refused without a value — {} at {}",
                    e.code, e.path
                )),
                Ok(node) => {
                    let encoded = encode_node(&node);
                    if encoded != json {
                        failures.push(format!(
                            "{tag} as a {context}: re-encoded as {encoded}, not byte-identically"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "controls without a value:\n  {}",
        failures.join("\n  ")
    );
}

/// The round-trip legs: every node + op fixture must re-encode byte-identically.
/// Round-trip fixtures this host does not certify yet, each with the reason and
/// what lifts it. A listed fixture is still RUN: it must still fail, so an entry
/// is deleted the moment the host learns the case (the round-trip test goes red on
/// an entry that passes), and the claim read-back below does not count it against
/// the tokens it exercises. Nothing else is skipped.
const UNCERTIFIED_ROUND_TRIPS: &[(&str, &str)] = &[];

fn uncertified_round_trip(id: &str) -> bool {
    UNCERTIFIED_ROUND_TRIPS.iter().any(|(f, _)| *f == id)
}

#[test]
fn corpus_round_trips_byte_identical() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        let is_node = fixture.kind == "node-round-trip";
        let is_op = fixture.kind == "op-round-trip";
        if !is_node && !is_op {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let expected_rel = fixture
            .expected_file
            .as_deref()
            .unwrap_or(&fixture.input_file);
        let expected = read_fixture(&corpus, expected_rel);
        let re_encoded = if is_node {
            decode_node(&input).map(|n| encode_node(&n))
        } else {
            decode_op(&input).map(|op| encode_op(&op))
        };
        if uncertified_round_trip(&fixture.id) {
            if re_encoded.as_ref().is_ok_and(|a| *a == expected) {
                failures.push(format!(
                    "{}: listed in UNCERTIFIED_ROUND_TRIPS and now round-trips — delete the entry",
                    fixture.id
                ));
            }
            continue;
        }
        match re_encoded {
            Err(e) => failures.push(format!(
                "{}: decode failed: {} at {}: {}",
                fixture.id,
                e.code.as_str(),
                e.path,
                e.message
            )),
            Ok(actual) if actual != expected => {
                let diff_at = actual
                    .bytes()
                    .zip(expected.bytes())
                    .position(|(a, b)| a != b)
                    .unwrap_or_else(|| actual.len().min(expected.len()));
                let lo = diff_at.saturating_sub(40);
                failures.push(format!(
                    "{}: re-encode diverges at byte {} —\n  expected …{}…\n  actual   …{}…",
                    fixture.id,
                    diff_at,
                    &expected[lo..(diff_at + 40).min(expected.len())],
                    &actual[lo..(diff_at + 40).min(actual.len())],
                ));
            }
            Ok(_) => {}
        }
    }
    assert!(ran > 0, "corpus declared no round-trip fixtures");
    assert!(
        failures.is_empty(),
        "{} of {} round-trip fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("round-trip legs: {ran} fixtures byte-identical");
}

/// The reject leg: every malformed fixture fails decode with the canonical
/// code + a `$`-rooted path carrying the expected prefix.
#[test]
fn corpus_rejects_surface_canonical_code_and_path() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        if fixture.kind != "reject" {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let error = match fixture.decoder.as_str() {
            "node" => decode_node(&input).map(|_| ()).err(),
            "op" => decode_op(&input).map(|_| ()).err(),
            other => {
                failures.push(format!("{}: unknown decoder '{other}'", fixture.id));
                continue;
            }
        };
        let expected_code = fixture.expected_error_code.as_deref().unwrap_or("");
        let expected_path = fixture.expected_path.as_deref().unwrap_or("");
        match error {
            None => failures.push(format!(
                "{}: decode ACCEPTED a malformed input (expected {expected_code} at {expected_path})",
                fixture.id
            )),
            Some(e) => {
                if e.code.as_str() != expected_code {
                    failures.push(format!(
                        "{}: wrong code — expected {expected_code}, got {} at {}: {}",
                        fixture.id,
                        e.code.as_str(),
                        e.path,
                        e.message
                    ));
                } else if !path_extends(&e.path, expected_path) {
                    failures.push(format!(
                        "{}: wrong path — expected prefix {expected_path}, got {}",
                        fixture.id, e.path
                    ));
                } else if !expected_path.ends_with(".$type") && e.path.ends_with(".$type") {
                    // Phase 1073 — the ruled bare-enum reject-path spelling, pinned.
                    //
                    // The prefix check above cannot catch a spurious `.$type`: this host
                    // reported `$.style.tone.$type` where the corpus says `$.style.tone`
                    // for the corpus's whole life and passed every time. Prefix matching
                    // stays (six fixtures name a position legitimately deeper than the
                    // corpus's stated slot), so this is the guard that makes the ruling
                    // enforceable.
                    //
                    // WIRE_FORMAT.md §6: `$type` appears in a path only when the
                    // DISCRIMINATOR is at fault. A bare enum carries none on the wire, so
                    // the suffix named a JSON member the document does not contain. Use
                    // `unknown_enum_case`, not `unknown_du_case`.
                    failures.push(format!(
                        "{}: spurious `.$type` — corpus expects {expected_path} (a bare-enum \
                         position, no discriminator on the wire), got {}",
                        fixture.id, e.path
                    ));
                }
            }
        }
    }
    assert!(ran > 0, "corpus declared no reject fixtures");
    assert!(
        failures.is_empty(),
        "{} of {} reject fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("reject leg: {ran} fixtures surface the canonical code + path");
}

/// The §15 versioning-envelope round-trip leg: every `envelope-round-trip`
/// fixture negotiates + decodes + re-encodes byte-identically (Current decodes
/// fully; Behind preserves an unknown kind verbatim).
#[test]
fn corpus_envelope_round_trips_byte_identical() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        if fixture.kind != "envelope-round-trip" {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let expected = read_fixture(
            &corpus,
            fixture
                .expected_file
                .as_deref()
                .unwrap_or(&fixture.input_file),
        );
        match decode_envelope(&input) {
            Err(e) => failures.push(format!(
                "{}: decode failed: {} at {}: {}",
                fixture.id,
                e.code.as_str(),
                e.path,
                e.message
            )),
            Ok(env) => {
                let actual = encode_envelope(&env);
                if actual != expected {
                    failures.push(format!(
                        "{}: re-encode diverges —\n  expected {expected}\n  actual   {actual}",
                        fixture.id
                    ));
                }
            }
        }
    }
    assert!(ran > 0, "corpus declared no envelope-round-trip fixtures");
    assert!(
        failures.is_empty(),
        "{} of {} envelope round-trip fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("envelope round-trip leg: {ran} fixtures byte-identical");
}

/// The §15 envelope reject leg: a Foreign profile is refused with
/// `FOREIGN_PROFILE` at `$.$profile`.
#[test]
fn corpus_envelope_rejects_surface_canonical_code_and_path() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        if fixture.kind != "envelope-reject" {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let expected_code = fixture.expected_error_code.as_deref().unwrap_or("");
        let expected_path = fixture.expected_path.as_deref().unwrap_or("");
        match decode_envelope(&input) {
            Ok(_) => failures.push(format!(
                "{}: decode ACCEPTED a malformed envelope (expected {expected_code} at {expected_path})",
                fixture.id
            )),
            Err(e) => {
                if e.code.as_str() != expected_code {
                    failures.push(format!(
                        "{}: wrong code — expected {expected_code}, got {} at {}",
                        fixture.id,
                        e.code.as_str(),
                        e.path
                    ));
                } else if !path_extends(&e.path, expected_path) {
                    failures.push(format!(
                        "{}: wrong path — expected prefix {expected_path}, got {}",
                        fixture.id, e.path
                    ));
                }
            }
        }
    }
    assert!(ran > 0, "corpus declared no envelope-reject fixtures");
    assert!(
        failures.is_empty(),
        "{} of {} envelope reject fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("envelope reject leg: {ran} fixtures surface the canonical code + path");
}

/// Re-encode an elicitation fixture through the decoder named by the fixture
/// (`elicitation` → the envelope codec; `elicitation-outcome` → the outcome
/// codec), returning either the re-encoded bytes or a `(code, path, message)`.
fn elicitation_round_trip(decoder: &str, input: &str) -> Result<String, (String, String, String)> {
    match decoder {
        "elicitation" => decode_elicitation(input)
            .map(|e| encode_elicitation(&e))
            .map_err(|e| (e.code.as_str().to_string(), e.path, e.message)),
        "elicitation-outcome" => decode_outcome(input)
            .map(|o| encode_outcome(&o))
            .map_err(|e| (e.code.as_str().to_string(), e.path, e.message)),
        other => Err((
            "UNKNOWN_DECODER".to_string(),
            other.to_string(),
            String::new(),
        )),
    }
}

/// The §18 elicitation round-trip leg: every `elicitation-round-trip` fixture
/// (envelope + outcome decoders) re-encodes byte-identically.
#[test]
fn corpus_elicitation_round_trips_byte_identical() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        if fixture.kind != "elicitation-round-trip" {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let expected = read_fixture(
            &corpus,
            fixture
                .expected_file
                .as_deref()
                .unwrap_or(&fixture.input_file),
        );
        match elicitation_round_trip(&fixture.decoder, &input) {
            Err((code, path, message)) => failures.push(format!(
                "{}: decode failed: {code} at {path}: {message}",
                fixture.id
            )),
            Ok(actual) if actual != expected => failures.push(format!(
                "{}: re-encode diverges —\n  expected {expected}\n  actual   {actual}",
                fixture.id
            )),
            Ok(_) => {}
        }
    }
    assert!(
        ran > 0,
        "corpus declared no elicitation-round-trip fixtures"
    );
    assert!(
        failures.is_empty(),
        "{} of {} elicitation round-trip fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("elicitation round-trip leg: {ran} fixtures byte-identical");
}

/// Decode an elicitation reject fixture through its named decoder, returning the
/// structured error (or `None` if it wrongly accepted).
fn elicitation_reject(decoder: &str, input: &str) -> Option<(String, String)> {
    match decoder {
        "elicitation" => decode_elicitation(input)
            .err()
            .map(|e| (e.code.as_str().to_string(), e.path)),
        "elicitation-outcome" => decode_outcome(input)
            .err()
            .map(|e| (e.code.as_str().to_string(), e.path)),
        "elicitation-answer" => decode_answer_doc(input)
            .err()
            .map(|e| (e.code.as_str().to_string(), e.path)),
        _ => Some(("UNKNOWN_DECODER".to_string(), decoder.to_string())),
    }
}

/// The §18 elicitation reject + answer-accept/reject legs: reject fixtures
/// surface the expected code + `$`-rooted path prefix; answer-accept fixtures
/// validate clean.
#[test]
fn corpus_elicitation_rejects_and_answers_conform() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        match fixture.kind.as_str() {
            "elicitation-reject" | "elicitation-answer-reject" => {
                ran += 1;
                let input = read_fixture(&corpus, &fixture.input_file);
                let expected_code = fixture.expected_error_code.as_deref().unwrap_or("");
                let expected_path = fixture.expected_path.as_deref().unwrap_or("");
                match elicitation_reject(&fixture.decoder, &input) {
                    None => failures.push(format!(
                        "{}: decode ACCEPTED a malformed input (expected {expected_code} at {expected_path})",
                        fixture.id
                    )),
                    Some((code, path)) => {
                        if code != expected_code {
                            failures.push(format!(
                                "{}: wrong code — expected {expected_code}, got {code} at {path}",
                                fixture.id
                            ));
                        } else if !path_extends(&path, expected_path) {
                            failures.push(format!(
                                "{}: wrong path — expected prefix {expected_path}, got {path}",
                                fixture.id
                            ));
                        }
                    }
                }
            }
            "elicitation-answer-accept" => {
                ran += 1;
                let input = read_fixture(&corpus, &fixture.input_file);
                if let Err(e) = decode_answer_doc(&input) {
                    failures.push(format!(
                        "{}: answer-accept fixture was REJECTED: {} at {}: {}",
                        fixture.id,
                        e.code.as_str(),
                        e.path,
                        e.message
                    ));
                }
            }
            _ => {}
        }
    }
    assert!(
        ran > 0,
        "corpus declared no elicitation reject/answer fixtures"
    );
    assert!(
        failures.is_empty(),
        "{} of {} elicitation reject/answer fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("elicitation reject + answer legs: {ran} fixtures conform");
}

/// The lenient-accept leg (WIRE_FORMAT.md §3.6): every `lenient-accept` fixture
/// decodes its `inputFile` with the named decoder, re-encodes, and asserts
/// byte-equality against `expectedFile`. The inputs carry the decode-only
/// lenient forms — bare-text shorthands, null/opaque statics, legacy container
/// upgrades, the Phase 460 omit-when-default / explicit-default stylistic
/// fields, and the enum-value / field-name aliases — and the expected files are
/// the canonical normalisation (aliases never survive a re-encode).
#[test]
fn corpus_lenient_accept_round_trips_byte_identical() {
    let corpus = common::corpus_root();
    let mut failures: Vec<String> = vec![];
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        if fixture.kind != "lenient-accept" {
            continue;
        }
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let expected_rel = fixture
            .expected_file
            .as_deref()
            .unwrap_or(&fixture.input_file);
        let expected = read_fixture(&corpus, expected_rel);
        let re_encoded = match fixture.decoder.as_str() {
            "node" => decode_node(&input).map(|n| encode_node(&n)),
            "op" => decode_op(&input).map(|op| encode_op(&op)),
            other => {
                failures.push(format!("{}: unknown decoder '{other}'", fixture.id));
                continue;
            }
        };
        match re_encoded {
            Err(e) => failures.push(format!(
                "{}: decode failed: {} at {}: {}",
                fixture.id,
                e.code.as_str(),
                e.path,
                e.message
            )),
            Ok(actual) if actual != expected => {
                let diff_at = actual
                    .bytes()
                    .zip(expected.bytes())
                    .position(|(a, b)| a != b)
                    .unwrap_or_else(|| actual.len().min(expected.len()));
                let lo = diff_at.saturating_sub(40);
                failures.push(format!(
                    "{}: re-encode diverges at byte {} —\n  expected …{}…\n  actual   …{}…",
                    fixture.id,
                    diff_at,
                    &expected[lo..(diff_at + 40).min(expected.len())],
                    &actual[lo..(diff_at + 40).min(actual.len())],
                ));
            }
            Ok(_) => {}
        }
    }
    assert!(ran > 0, "corpus declared no lenient-accept fixtures");
    assert!(
        failures.is_empty(),
        "{} of {} lenient-accept fixtures failed:\n{}",
        failures.len(),
        ran,
        failures.join("\n")
    );
    eprintln!("lenient-accept leg: {ran} fixtures normalise byte-identical");
}

// ── Rule-marked twins — the validator declaration, checked against behaviour ──
//
// Phase 1836. Most of this corpus certifies the CODEC, and a round-trip fixture
// says nothing about a validator: `filters-dependson-undeclared` round-trips
// byte-identically on a host with no FUARAN075 at all, which is exactly how this
// host passed it silently until Phase 1800 measured it. So the fixtures that
// exist to exercise a validator rule are MARKED here, each negative with its
// control, and `validator-coverage.json` is held to what the validator does on
// them: `implemented` must refuse the negative (with the reader's id and the
// offending name) and pass the control; `abstained` must be true — a validator
// that raises the code while the file says it does not is a lie in the other
// direction. A marked code in NEITHER set is a failure, not a default.

/// `(code, negative fixture id, reader node id, offending name, control fixture id)`.
const RULE_MARKED_TWINS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "FUARAN075",
        "filters-dependson-undeclared",
        "scoped-metric",
        "genre",
        "filters-dependson-declared",
    ),
    (
        "FUARAN075",
        "filters-param-source-undeclared",
        "scoped-grid",
        "genre",
        "filters-param-source-declared",
    ),
];

#[derive(Debug, PartialEq, Eq)]
enum Declared {
    Implemented,
    Abstained,
}

/// What this host's `validator-coverage.json` says about `code` — and a panic
/// when it says both, or nothing.
fn declared_stance(code: &str) -> Declared {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("validator-coverage.json");
    let raw = std::fs::read_to_string(&path).expect("reading validator-coverage.json");
    let decl = parse(&raw).expect("validator-coverage.json parses");
    let implemented = matches!(
        decl.field("implemented"),
        Some(JVal::Arr(codes)) if codes.iter().any(|c| matches!(c, JVal::Str(s) if s == code))
    );
    let abstained = matches!(
        decl.field("abstained"),
        Some(JVal::Obj(entries)) if entries.iter().any(|(k, _)| k == code)
    );
    match (implemented, abstained) {
        (true, false) => Declared::Implemented,
        (false, true) => Declared::Abstained,
        (true, true) => panic!(
            "validator-coverage.json names {code} in BOTH `implemented` and `abstained` — one \
             of them is false"
        ),
        (false, false) => panic!(
            "validator-coverage.json names {code} in neither `implemented` nor `abstained`, but \
             the corpus carries fixtures marked for it. The abstention default is not a \
             decision; record one."
        ),
    }
}

#[test]
fn every_rule_marked_code_is_declared_exactly_once() {
    for (code, ..) in RULE_MARKED_TWINS {
        declared_stance(code);
    }
}

#[test]
fn corpus_rule_marked_twins_decide_as_declared() {
    let corpus = common::corpus_root();
    let manifest = load_manifest(&corpus);
    let findings_on = |id: &str| {
        let fixture = manifest
            .iter()
            .find(|f| f.id == id)
            .unwrap_or_else(|| panic!("the corpus has no fixture '{id}' — a marked twin moved"));
        let tree = decode_node(&read_fixture(&corpus, &fixture.input_file))
            .unwrap_or_else(|e| panic!("marked fixture '{id}' does not decode: {e:?}"));
        fuaran_rs::validator::validate(&tree)
    };

    for (code, negative, reader, name, control) in RULE_MARKED_TWINS {
        let on_negative: Vec<_> = findings_on(negative)
            .into_iter()
            .filter(|f| f.code == *code)
            .collect();
        let on_control: Vec<_> = findings_on(control)
            .into_iter()
            .filter(|f| f.code == *code)
            .collect();
        match declared_stance(code) {
            Declared::Implemented => {
                assert_eq!(
                    on_negative.len(),
                    1,
                    "{code} is declared implemented, so '{negative}' must be refused exactly \
                     once; got {on_negative:?}"
                );
                let f = &on_negative[0];
                assert_eq!(
                    f.node_id, *reader,
                    "'{negative}': {code} anchors to the edge's reader"
                );
                assert!(
                    f.message.contains(&format!("'{name}'")),
                    "'{negative}': {code}'s message names '{name}': {}",
                    f.message
                );
                assert!(
                    on_control.is_empty(),
                    "'{control}' is the declared twin of '{negative}' and must pass: {on_control:?}"
                );
            }
            Declared::Abstained => {
                assert!(
                    on_negative.is_empty() && on_control.is_empty(),
                    "{code} is declared ABSTAINED but the validator raises it — the declaration \
                     is false"
                );
                eprintln!(
                    "{code}: '{negative}' is ABSTAINED on this host, not passed — the silent \
                     no-op is declared, and nothing here certifies it"
                );
            }
        }
    }
}

// ── The corpus families this host runs (WIRE_FORMAT §27.7, Phase 1938) ───────
//
// `HOST_CORPUS_FAMILIES` replaced a printer that logged the uncovered root
// fixture kinds and asserted nothing: it could not see a self-enumerated
// family. The declaration is a host STATEMENT — no introspection can see which
// families a test suite runs — so the gate below is what keeps it true: a
// family the corpus has and the table does not name, or one the table names
// and the corpus no longer has, fails. `host-capability-manifest.json` at the
// repository root publishes it, generated here; regenerate it with
// `FUARAN_MANIFEST_REGENERATE=1 cargo test --test conformance host_capability_manifest_is_current`.
// Its token claim (§27.3, Phase 2332) is the generated layer's
// `CONSTRUCT_TOKENS`, read back against the corpus below ("The token claim").

const NO_CARD_CODEC: &str =
    "this host has no contract-card codec (§25) for the card fixtures to run against yet";
const TELEPORT_UNRUN: &str = "the teleport module is unit-tested by hand; this suite does not yet run the corpus teleport/ fixtures";
const LAW_UNRUN: &str = "this host's suite does not yet run this law family's vectors";
const NO_DERIVATION_TRACE: &str = "this host does not implement the derivation trace (WIRE_FORMAT 35) yet, so its suite does not run these vectors; its evaluator already runs transformLaws, the pipelines they are drawn from";
const HOSTED_OPAQUE: &str = "this host's generated type model carries each hosted slot opaquely, so it holds no enumeration of the discriminators inside one (§27.5) and this host makes no claim in this family";

/// One host answer for a corpus family (§27.7).
#[derive(Clone, Copy)]
enum FamilyAnswer {
    Covered,
    Pending(&'static str),
    NotApplicable(&'static str),
}

/// Every corpus family and this host's answer, sorted by family name.
const HOST_CORPUS_FAMILIES: &[(&str, FamilyAnswer)] = &[
    ("apply/duplicateIdsApply", FamilyAnswer::Covered),
    ("apply/limitsApply", FamilyAnswer::Covered),
    ("apply/replaceBindingValueApply", FamilyAnswer::Covered),
    (
        "apply/skeletonApply",
        FamilyAnswer::Pending(
            "the apply engine's suite does not yet run the skeleton-apply vectors",
        ),
    ),
    ("apply/slotReachApply", FamilyAnswer::Covered),
    ("apply/styleNormaliseApply", FamilyAnswer::Covered),
    ("apply/updatePropApply", FamilyAnswer::Covered),
    ("apply/updatePropReachApply", FamilyAnswer::Covered),
    (
        "binding-propagation",
        FamilyAnswer::Pending(
            "this host has no binding walk deriving which bindings a write makes stale for the vectors to run against yet",
        ),
    ),
    ("chain", FamilyAnswer::Covered), // tests/opstream.rs
    ("contract-card-reject", FamilyAnswer::Pending(NO_CARD_CODEC)),
    (
        "contract-card-round-trip",
        FamilyAnswer::Pending(NO_CARD_CODEC),
    ),
    // Phase 2917 — every_custom_placeholder_vector_renders_its_bytes.
    ("custom-placeholder", FamilyAnswer::Covered),
    ("dag", FamilyAnswer::Covered),
    (
        "decode-policy",
        FamilyAnswer::NotApplicable("this host's decoder offers no §23 kind admission policy"),
    ),
    // Phase 2945 — every_default_resolution_vector_seeds_its_map.
    ("default-resolution", FamilyAnswer::Covered),
    (
        "design-seam-reject",
        FamilyAnswer::Pending("this host has no design-provider seam codec yet (Phase 2295)"),
    ),
    (
        "design-seam-round-trip",
        FamilyAnswer::Pending("this host has no design-provider seam codec yet (Phase 2295)"),
    ),
    (
        "devtools-relay",
        FamilyAnswer::NotApplicable("this host ships no devtools relay endpoint"),
    ),
    ("diff/keptMember", FamilyAnswer::Covered), // kept_member_diff_goldens_take_their_floors
    ("diff/treeDiff", FamilyAnswer::Covered),
    ("elicitation-answer-accept", FamilyAnswer::Covered),
    ("elicitation-answer-reject", FamilyAnswer::Covered),
    ("elicitation-reject", FamilyAnswer::Covered),
    ("elicitation-round-trip", FamilyAnswer::Covered),
    ("envelope-reject", FamilyAnswer::Covered),
    ("envelope-round-trip", FamilyAnswer::Covered),
    (
        "formatting",
        FamilyAnswer::Pending(
            "the host formatter is not yet certified against the golden; carried by fuaran#2328",
        ),
    ),
    ("grid-edit", FamilyAnswer::Covered), // tests/grid_edit.rs
    (
        "grid-window-writer",
        FamilyAnswer::NotApplicable(
            "this host renders a grid as inert HTML and leaves event-to-store wiring to the app, so no viewport of its, server or wasm32 client, measures a viewport or writes a window descriptor",
        ),
    ),
    // The kept_member_* legs below and tests/kept_member.rs (Phase 2883). The
    // policy vectors naming a policy narrower than admit-all are not run while
    // decode-policy is not applicable here, and a leg below reds when it is not.
    ("kept-member", FamilyAnswer::Covered),
    (
        "laws/canonicalFormLaws",
        FamilyAnswer::Pending(
            "this host's wire codec is generated for the UI vocabulary alone and does not decode through the Core spine's IDL-driven codec (fuaran_core::canonical_form, which runs these vectors in its own suite), so this suite does not run them over the fixture vocabulary they carry; the UI vocabulary declares no presence condition or alias list until Phase 2340 (WIRE_FORMAT 3.6)",
        ),
    ),
    ("laws/capabilityLaws", FamilyAnswer::Pending(LAW_UNRUN)),
    ("laws/dataframeParity", FamilyAnswer::Covered),
    ("laws/decimal", FamilyAnswer::Covered),
    (
        "laws/derivationTraceLaws",
        FamilyAnswer::Pending(NO_DERIVATION_TRACE),
    ),
    ("laws/fieldLaws", FamilyAnswer::Covered),
    ("laws/propagationLaws", FamilyAnswer::Pending(LAW_UNRUN)),
    ("laws/transformLaws", FamilyAnswer::Covered),
    ("lenient-accept", FamilyAnswer::Covered),
    ("limits", FamilyAnswer::Covered),
    ("lowers-to", FamilyAnswer::Covered),
    (
        "markdown-streaming",
        FamilyAnswer::Pending(
            "this host's Markdown renderer does not yet carry the streaming-tail stabiliser or MarkdownStreamingPolicy (WIRE_FORMAT section 14.2, Phase 3349)",
        ),
    ),
    ("merge-conformance", FamilyAnswer::Covered),
    ("node-round-trip", FamilyAnswer::Covered),
    ("op-round-trip", FamilyAnswer::Covered),
    (
        "operability",
        FamilyAnswer::Pending(
            "the codec round-trips and refuses the affordance member (WIRE_FORMAT 31.1, 31.2) and its suite runs the family wire section; the derivation and the matcher (31.3-31.5) are not yet ported",
        ),
    ),
    (
        "page-document",
        FamilyAnswer::NotApplicable("this host renders no stored page"),
    ),
    (
        "page-layers",
        FamilyAnswer::NotApplicable(
            "this host renders no stored page, so it folds no page layers (WIRE_FORMAT section 36)",
        ),
    ),
    ("reject", FamilyAnswer::Covered),
    (
        "repair",
        FamilyAnswer::Pending("this host has no §28 repair function yet"),
    ),
    (
        "row-encode",
        FamilyAnswer::NotApplicable(
            "a row cell's only number is an f64 and the wire model holds no date value, so neither §5 encode refusal can arise here",
        ),
    ),
    ("sanitization", FamilyAnswer::Covered),
    (
        "server-driven",
        FamilyAnswer::NotApplicable(
            "this host neither produces nor applies a server-driven frame (WIRE_FORMAT section 33); only the reference host does today",
        ),
    ),
    (
        "stored-emissions",
        FamilyAnswer::Pending("this host's suite does not yet run the stored-emission fixtures"),
    ),
    ("style-observer", FamilyAnswer::Covered),
    ("teleport-decode", FamilyAnswer::Pending(TELEPORT_UNRUN)),
    ("teleport-reject", FamilyAnswer::Pending(TELEPORT_UNRUN)),
    ("transform-params", FamilyAnswer::Covered), // tests/transform_params.rs
    // corpus_validate_vectors_raise_the_expected_findings, below. A finding
    // here carries no path, so the leg compares (code, severity, node); the
    // README publishes that limit (WIRE_FORMAT 27.7 gives `covered` none).
    ("validate", FamilyAnswer::Covered),
];

/// The corpus family set, derived from the corpus tree (§27.7): each root
/// manifest fixture kind, and each top-level directory carrying its own
/// `manifest.json` — one family named by the directory, or one family
/// `<directory>/<id>` per entry of that manifest's `families` array of objects.
fn corpus_families(root: &Path) -> std::collections::BTreeSet<String> {
    let mut found: std::collections::BTreeSet<String> =
        load_manifest(root).into_iter().map(|f| f.kind).collect();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .expect("listing the corpus")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let Ok(raw) = std::fs::read_to_string(dir.join("manifest.json")) else {
            continue;
        };
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let own = parse(&raw).unwrap_or_else(|e| panic!("{name}/manifest.json: {e:?}"));
        match own.field("families") {
            Some(JVal::Arr(members))
                if !members.is_empty() && members.iter().all(|m| matches!(m, JVal::Obj(_))) =>
            {
                for member in members {
                    let id = str_field(member, "id").unwrap_or_else(|| {
                        panic!("{name}/manifest.json: a families entry carries no id")
                    });
                    found.insert(format!("{name}/{id}"));
                }
            }
            _ => {
                found.insert(name);
            }
        }
    }
    found
}

#[test]
fn the_manifest_names_every_corpus_family_and_no_other() {
    let corpus = common::corpus_root();
    let families = corpus_families(&corpus);
    let declared: std::collections::BTreeSet<String> = HOST_CORPUS_FAMILIES
        .iter()
        .map(|(f, _)| (*f).to_string())
        .collect();
    let missing: Vec<&String> = families.difference(&declared).collect();
    let stale: Vec<&String> = declared.difference(&families).collect();
    assert!(
        missing.is_empty(),
        "corpus families this host's manifest does not name: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "families the manifest names that the corpus no longer has: {stale:?}"
    );
}

/// The falsifier: a family that exists only as a directory with its own
/// manifest — the shape the printer could not see — joins the derived set, and
/// so does each `families` entry.
#[test]
fn the_family_derivation_sees_a_self_enumerated_family() {
    let dir = std::env::temp_dir().join(format!(
        "fuaran-rs-corpus-families-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let write = |rel: &str, body: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).expect("scratch dir");
        std::fs::write(p, body).expect("scratch file");
    };
    write(
        "manifest.json",
        r#"{"fixtures":[{"id":"a","kind":"node-round-trip","inputFile":"nodes/a.json"}]}"#,
    );
    write("newfamily/manifest.json", r#"{"cases":[]}"#);
    write(
        "split/manifest.json",
        r#"{"families":[{"id":"a"},{"id":"b"}]}"#,
    );
    write("goldens/goldens.json", "{}");
    let got = corpus_families(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let want: std::collections::BTreeSet<String> =
        ["node-round-trip", "newfamily", "split/a", "split/b"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
    assert_eq!(got, want);
}

fn json_string(s: &str) -> String {
    fuaran_rs::canonical::render_canonical(&JVal::Str(s.to_string()))
}

/// The published artefact: the members in the §27.3 order, maps sorted by
/// key, two-space indent, trailing newline.
fn host_capability_manifest() -> String {
    let token_families = [
        "caseFields",
        "hostedCases",
        "kindFields",
        "kinds",
        "recordFields",
        "unionCases",
    ];
    let mut out = String::from("{\n");
    out.push_str("  \"$manifest\": \"fuaran.host-capability/1\",\n");
    out.push_str("  \"host\": \"fuaran-rs\",\n");
    out.push_str(&format!(
        "  \"hostVersion\": {},\n",
        json_string(env!("CARGO_PKG_VERSION"))
    ));
    out.push_str("  \"corpusAuthority\": null,\n");
    out.push_str(&format!(
        "  \"generator\": {},\n",
        json_string(
            "tests/conformance.rs (FUARAN_MANIFEST_REGENERATE=1 cargo test --test conformance host_capability_manifest_is_current)"
        )
    ));
    out.push_str("  \"families\": {\n");
    for (i, f) in token_families.iter().enumerate() {
        let claim = if DERIVED_FAMILIES.contains(f) {
            "\"covered\": true".to_string()
        } else {
            format!(
                "\"covered\": false,\n      \"reason\": {}",
                json_string(HOSTED_OPAQUE)
            )
        };
        out.push_str(&format!(
            "    \"{f}\": {{\n      {claim}\n    }}{}\n",
            if i + 1 == token_families.len() {
                ""
            } else {
                ","
            }
        ));
    }
    out.push_str("  },\n");
    out.push_str("  \"corpusFamilies\": {\n");
    for (i, (family, answer)) in HOST_CORPUS_FAMILIES.iter().enumerate() {
        let value = match answer {
            FamilyAnswer::Covered => "\"covered\"".to_string(),
            FamilyAnswer::Pending(why) => {
                format!("{{\n      \"pending\": {}\n    }}", json_string(why))
            }
            FamilyAnswer::NotApplicable(why) => {
                format!("{{\n      \"notApplicable\": {}\n    }}", json_string(why))
            }
        };
        out.push_str(&format!(
            "    {}: {value}{}\n",
            json_string(family),
            if i + 1 == HOST_CORPUS_FAMILIES.len() {
                ""
            } else {
                ","
            }
        ));
    }
    out.push_str("  },\n");
    let tokens: Vec<String> = fuaran_rs::wire::CONSTRUCT_TOKENS
        .iter()
        .map(|t| format!("    {}", json_string(t)))
        .collect();
    if tokens.is_empty() {
        out.push_str("  \"tokens\": []\n}\n");
    } else {
        out.push_str(&format!(
            "  \"tokens\": [\n{}\n  ]\n}}\n",
            tokens.join(",\n")
        ));
    }
    out
}

#[test]
fn host_capability_manifest_is_current() {
    let sorted = HOST_CORPUS_FAMILIES.windows(2).all(|w| w[0].0 < w[1].0);
    assert!(
        sorted,
        "HOST_CORPUS_FAMILIES must stay sorted by family name"
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("host-capability-manifest.json");
    let want = host_capability_manifest();
    parse(&want).expect("the rendered manifest is JSON");
    if std::env::var_os("FUARAN_MANIFEST_REGENERATE").is_some() {
        std::fs::write(&path, &want).expect("writing host-capability-manifest.json");
        return;
    }
    let got = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading the published manifest: {e}"));
    assert!(
        got == want,
        "host-capability-manifest.json is not what this host's declaration renders — regenerate it \
         with FUARAN_MANIFEST_REGENERATE=1 cargo test --test conformance host_capability_manifest_is_current"
    );
}

// ── The token claim (WIRE_FORMAT §27.1–27.4, Phase 2332) ─────────────────────
//
// The claim is `fuaran_rs::wire::CONSTRUCT_TOKENS`, which the host's generator
// writes into the generated layer beside the wire types it projects from
// `idl.json` — never a list written here. `hostedCases` stays not covered: the
// generated layer types each hosted slot opaquely, so it holds no enumeration
// of the discriminators inside one (§27.5).

/// The token families `CONSTRUCT_TOKENS` carries; the sixth, `hostedCases`, is
/// declared not covered.
const DERIVED_FAMILIES: &[&str] = &[
    "caseFields",
    "kindFields",
    "kinds",
    "recordFields",
    "unionCases",
];

/// The §27.3 token family a token belongs to, read from the §27.2 grammar alone.
fn token_family(token: &str) -> &'static str {
    let segments: Vec<&str> = token.split('.').collect();
    match (segments[0], segments.len()) {
        ("Kind", 2) => "kinds",
        ("Kind", _) => "kindFields",
        (_, 3) => "caseFields",
        _ if segments[1].starts_with(|c: char| c.is_ascii_uppercase()) => "unionCases",
        _ => "recordFields",
    }
}

#[test]
fn every_claimed_token_lies_in_a_covered_family() {
    let outside: Vec<&str> = fuaran_rs::wire::CONSTRUCT_TOKENS
        .iter()
        .copied()
        .filter(|t| !DERIVED_FAMILIES.contains(&token_family(t)))
        .collect();
    assert!(
        outside.is_empty(),
        "tokens outside the covered families: {outside:?}"
    );
}

/// The tokens a module generated from `idl` would claim, less those of the
/// unmodified corpus IDL: what removing a construct from the model removes.
fn removed_by(idl: &str, edit: impl Fn(&mut JVal)) -> Vec<String> {
    let before = fuaran_rs::wire::idl_codegen::construct_tokens(idl).expect("the corpus IDL reads");
    let mut doc = parse(idl).expect("idl.json parses");
    edit(&mut doc);
    let edited = fuaran_rs::canonical::render_canonical(&doc);
    let after =
        fuaran_rs::wire::idl_codegen::construct_tokens(&edited).expect("the edited IDL reads");
    before.into_iter().filter(|t| !after.contains(t)).collect()
}

fn rows_mut<'a>(doc: &'a mut JVal, key: &str) -> &'a mut Vec<JVal> {
    let JVal::Obj(members) = doc else {
        panic!("idl.json is an object")
    };
    match members.iter_mut().find(|(k, _)| k == key) {
        Some((_, JVal::Arr(rows))) => rows,
        _ => panic!("idl.json has no {key} array"),
    }
}

#[test]
fn removing_a_kind_removes_exactly_its_tokens() {
    let idl = corpus_idl(&common::corpus_root());
    let removed = removed_by(&idl, |doc| {
        rows_mut(doc, "kinds").retain(|k| str_field(k, "tag").as_deref() != Some("Badge"));
    });
    assert_eq!(removed, ["Kind.Badge", "Kind.Badge.label"]);
}

#[test]
fn removing_a_union_case_removes_exactly_its_tokens() {
    let idl = corpus_idl(&common::corpus_root());
    let removed = removed_by(&idl, |doc| {
        for union in rows_mut(doc, "unions").iter_mut() {
            if str_field(union, "name").as_deref() == Some("Binding") {
                rows_mut(union, "cases")
                    .retain(|c| str_field(c, "tag").as_deref() != Some("Static"));
            }
        }
    });
    assert_eq!(removed, ["Binding.Static", "Binding.Static.value"]);
}

#[test]
fn a_host_only_row_is_no_token() {
    let claimed = fuaran_rs::wire::CONSTRUCT_TOKENS;
    assert!(claimed.contains(&"Action.Dispatch"));
    assert!(
        !claimed.contains(&"Action.Dispatch.msg"),
        "a hostOnly row never reaches the wire"
    );
}

// ── Reading the claim back against the corpus ───────────────────────────────
//
// Every fixture of the round-trip families is walked against the corpus's OWN
// idl.json — never this host's generated layer, so the claim is checked against
// the oracle rather than against itself — for the construct tokens it
// exercises (§27.4). A token the corpus exercises and this host does not claim
// fails by name; so does a claimed token carried by a fixture this host does
// not round-trip.

/// The families whose canonical documents are wire trees a host decodes and
/// re-encodes.
const EXERCISING_FAMILIES: &[&str] = &["node-round-trip", "op-round-trip", "lenient-accept"];

/// The corpus IDL, indexed for the walk.
struct Vocabulary {
    kinds: BTreeMap<String, JVal>,
    ops: BTreeMap<String, JVal>,
    records: BTreeMap<String, JVal>,
    unions: BTreeMap<String, BTreeMap<String, JVal>>,
    transparent: BTreeMap<String, String>,
    node_fields: JVal,
}

fn arr(v: Option<&JVal>) -> &[JVal] {
    match v {
        Some(JVal::Arr(items)) => items,
        _ => &[],
    }
}

fn fields_of(row: &JVal) -> JVal {
    row.field("fields").cloned().unwrap_or(JVal::Arr(vec![]))
}

impl Vocabulary {
    fn read(idl: &str) -> Self {
        let doc = parse(idl).expect("idl.json parses");
        let by = |key: &str, id: &str| -> BTreeMap<String, JVal> {
            arr(doc.field(key))
                .iter()
                .map(|r| (str_field(r, id).expect("a row id"), fields_of(r)))
                .collect()
        };
        let unions = arr(doc.field("unions"))
            .iter()
            .map(|u| {
                let cases = arr(u.field("cases"))
                    .iter()
                    .map(|c| (str_field(c, "tag").expect("a case tag"), fields_of(c)))
                    .collect();
                (str_field(u, "name").expect("a union name"), cases)
            })
            .collect();
        let transparent = arr(doc
            .field("harden")
            .and_then(|h| h.field("transparentUnions")))
        .iter()
        .map(|t| {
            (
                str_field(t, "union").expect("union"),
                str_field(t, "case").expect("case"),
            )
        })
        .collect();
        Vocabulary {
            kinds: by("kinds", "tag"),
            ops: by("ops", "tag"),
            records: by("records", "name"),
            unions,
            transparent,
            node_fields: doc
                .field("nodeFields")
                .cloned()
                .unwrap_or(JVal::Arr(vec![])),
        }
    }

    fn members(
        &self,
        v: &JVal,
        fields: &JVal,
        owner: Option<&str>,
        arg: Option<&JVal>,
        out: &mut BTreeSet<String>,
    ) {
        if !matches!(v, JVal::Obj(_)) {
            return;
        }
        for f in arr(Some(fields)) {
            let name = str_field(f, "name").expect("a field name");
            let Some(value) = v.field(&name) else {
                continue;
            };
            if let Some(owner) = owner {
                out.insert(format!("{owner}.{name}"));
            }
            let ty = f.field("type").expect("a field type");
            let ty = match (str_field(ty, "$type").as_deref(), arg) {
                (Some("var"), Some(bound)) => bound,
                _ => ty,
            };
            self.walk(value, ty, out);
        }
    }

    fn walk(&self, v: &JVal, ty: &JVal, out: &mut BTreeSet<String>) {
        let tag = str_field(v, "$type");
        match str_field(ty, "$type").as_deref() {
            Some("node") => {
                if let Some(kind) = v.field("kind") {
                    self.walk(
                        kind,
                        &JVal::Obj(vec![("$type".into(), JVal::Str("kind".into()))]),
                        out,
                    );
                }
                self.members(v, &self.node_fields, None, None, out);
            }
            Some("kind") => {
                if let Some(tag) = tag {
                    let owner = format!("Kind.{tag}");
                    out.insert(owner.clone());
                    if let Some(fields) = self.kinds.get(&tag) {
                        self.members(v, fields, Some(&owner), None, out);
                    }
                }
            }
            Some("op") => {
                if let Some(fields) = tag.and_then(|t| self.ops.get(&t)) {
                    self.members(v, fields, None, None, out);
                }
            }
            Some("union") => {
                let name = str_field(ty, "name").expect("a union type names its union");
                if let Some(tag) = tag {
                    let owner = format!("{name}.{tag}");
                    out.insert(owner.clone());
                    let arg = arr(ty.field("args")).first();
                    if let Some(fields) = self.unions.get(&name).and_then(|cases| cases.get(&tag)) {
                        self.members(v, fields, Some(&owner), arg, out);
                    }
                } else if let Some(case) = self.transparent.get(&name) {
                    out.insert(format!("{name}.{case}"));
                }
            }
            Some("record") => {
                let name = str_field(ty, "name").expect("a record type names its record");
                if let Some(fields) = self.records.get(&name) {
                    self.members(v, fields, Some(&name), None, out);
                }
            }
            // A hosted slot whose wire type the IDL declares is walked through
            // it; one carried as bare JSON is opaque here, as it is to the IDL.
            Some("hosted") => {
                if let Some(wire @ JVal::Obj(_)) = ty.field("wire") {
                    self.walk(v, wire, out);
                }
            }
            Some("list") => {
                if let JVal::Arr(items) = v {
                    for (i, item) in items.iter().enumerate() {
                        let of = ty.field("of").or_else(|| arr(ty.field("items")).get(i));
                        if let Some(of) = of {
                            self.walk(item, of, out);
                        }
                    }
                }
            }
            Some("map") => {
                if let (JVal::Obj(entries), Some(values)) = (v, ty.field("values")) {
                    for (_, item) in entries {
                        self.walk(item, values, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Each token the corpus exercises, with the ids of the round-trip fixtures
/// that carry it.
fn exercised_tokens(corpus: &Path) -> BTreeMap<String, Vec<Fixture>> {
    let vocabulary = Vocabulary::read(&corpus_idl(corpus));
    let mut by_token: BTreeMap<String, Vec<Fixture>> = BTreeMap::new();
    for fixture in load_manifest(corpus) {
        if !EXERCISING_FAMILIES.contains(&fixture.kind.as_str()) {
            continue;
        }
        let expected = fixture
            .expected_file
            .as_deref()
            .unwrap_or(&fixture.input_file);
        let doc = parse(&read_fixture(corpus, expected)).expect("a canonical document parses");
        let mut found = BTreeSet::new();
        let root = JVal::Obj(vec![("$type".into(), JVal::Str(fixture.decoder.clone()))]);
        vocabulary.walk(&doc, &root, &mut found);
        for token in found {
            by_token.entry(token).or_default().push(fixture.clone());
        }
    }
    by_token
}

/// This host decodes a fixture's canonical document and re-encodes it
/// byte-identically.
fn round_trips(corpus: &Path) -> impl Fn(&Fixture) -> bool + '_ {
    move |fixture| {
        if uncertified_round_trip(&fixture.id) {
            return true;
        }
        let expected = read_fixture(
            corpus,
            fixture
                .expected_file
                .as_deref()
                .unwrap_or(&fixture.input_file),
        );
        let got = if fixture.decoder == "op" {
            decode_op(&expected).map(|op| encode_op(&op))
        } else {
            decode_node(&expected).map(|n| encode_node(&n))
        };
        got.is_ok_and(|g| g == expected)
    }
}

/// Every way the claim and the corpus disagree, one finding per token, in token
/// order.
fn claim_findings(
    claim: &[&str],
    by_token: &BTreeMap<String, Vec<Fixture>>,
    run: impl Fn(&Fixture) -> bool,
) -> Vec<String> {
    let mut verdicts: BTreeMap<String, bool> = BTreeMap::new();
    let mut findings = vec![];
    for (token, fixtures) in by_token {
        if !claim.contains(&token.as_str()) {
            findings.push(format!(
                "{token}: the corpus exercises it ({}) and this host does not claim it",
                fixtures[0].id
            ));
            continue;
        }
        let red: Vec<&str> = fixtures
            .iter()
            .filter(|f| !*verdicts.entry(f.id.clone()).or_insert_with(|| run(f)))
            .map(|f| f.id.as_str())
            .collect();
        if !red.is_empty() {
            findings.push(format!(
                "{token}: claimed, and this host does not round-trip {}",
                red.join(", ")
            ));
        }
    }
    findings
}

#[test]
fn the_claim_reads_back_against_the_corpus() {
    let corpus = common::corpus_root();
    let by_token = exercised_tokens(&corpus);
    let reached: BTreeSet<&str> = by_token.keys().map(|t| token_family(t)).collect();
    assert_eq!(
        reached.into_iter().collect::<Vec<_>>(),
        DERIVED_FAMILIES,
        "the corpus walk must reach every derived family, or the read-back checks nothing there"
    );
    let findings = claim_findings(
        fuaran_rs::wire::CONSTRUCT_TOKENS,
        &by_token,
        round_trips(&corpus),
    );
    assert!(
        findings.is_empty(),
        "the claim and the corpus disagree:\n{}",
        findings.join("\n")
    );
}

#[test]
fn an_omitted_token_the_corpus_exercises_fails_by_name() {
    let corpus = common::corpus_root();
    let claim: Vec<&str> = fuaran_rs::wire::CONSTRUCT_TOKENS
        .iter()
        .copied()
        .filter(|t| *t != "Kind.Badge")
        .collect();
    let findings = claim_findings(&claim, &exercised_tokens(&corpus), round_trips(&corpus));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0].starts_with("Kind.Badge: the corpus exercises it ("),
        "{findings:?}"
    );
}

#[test]
fn a_claimed_token_this_host_does_not_round_trip_fails_by_name() {
    let corpus = common::corpus_root();
    let by_token = exercised_tokens(&corpus);
    let victim = by_token
        .get("Kind.Badge")
        .and_then(|fs| fs.first())
        .map(|f| f.id.clone())
        .expect("a fixture exercises Kind.Badge, or this falsifier tests nothing");
    let findings = claim_findings(fuaran_rs::wire::CONSTRUCT_TOKENS, &by_token, |f| {
        f.id != victim
    });
    assert!(!findings.is_empty());
    assert!(findings.iter().all(|f| f.contains(&victim)), "{findings:?}");
    assert!(
        findings
            .iter()
            .any(|f| f.starts_with("Kind.Badge: claimed")),
        "{findings:?}"
    );
}

// ── laws/dataframeParity — the evaluator against the reference's answers ────
//
// Phase 1938 closes this evaluator's "no oracle" (1712): the corpus law family
// `dataframeParity` carries the reference evaluator's answers over authored
// (source, pipeline) pairs, with a recorded producer commit. This host has no
// public table codec, so each vector is carried on a DataGrid node whose source
// is a `Transform` binding — the wire position the pair lives in — and read back
// through the node codec.

fn grid_json(source: &str, pipeline: &str) -> String {
    format!(
        r#"{{"id":"parity","kind":{{"$type":"DataGrid","columns":[],"editable":false,"rowKey":"<closure>","source":{{"$type":"Transform","pipeline":{pipeline},"source":{source}}}}}}}"#
    )
}

/// The canonical bytes at `kind.source.<member>` of an encoded parity grid.
fn grid_member(encoded: &str, member: &str) -> String {
    let doc = parse(encoded).expect("the encoded grid parses");
    let value = doc
        .field("kind")
        .and_then(|k| k.field("source"))
        .and_then(|s| s.field(member))
        .unwrap_or_else(|| panic!("the encoded grid carries no kind.source.{member}"));
    fuaran_rs::canonical::render_canonical(value)
}

const NO_EFFECTIVE_N: &str = "this host's evaluator has no weighted aggregate: its codec does not decode an effectiveN group-by";
const NO_KMEANS: &str =
    "this host's evaluator has no k-means step: its codec does not decode a kmeans pipeline";
const NO_INT64: &str = "this host's table model holds no 64-bit integer column: its codec does not decode an int64 source";

/// The dataframeParity vectors this host does not evaluate, each by name and
/// with its reason (Phase 356's rule: never a silent skip). A name the family
/// does not carry fails the leg, so the list cannot outlive what it excuses.
const DATAFRAME_PARITY_NOT_RUN: &[(&str, &str)] = &[
    ("kmeans-past-range", NO_KMEANS),
    ("kmeans-standardised-past-range", NO_KMEANS),
    ("int64-filter-past-2-53", NO_INT64),
    ("int64-groupby-sum-exact", NO_INT64),
    ("int64-derive-int-exact", NO_INT64),
    ("err-int64-beside-float", NO_INT64),
    ("effectiven-small-weights", NO_EFFECTIVE_N),
];

#[test]
fn the_evaluator_matches_the_reference_on_every_dataframe_parity_vector() {
    use fuaran_rs::transform::{Table, eval_pipeline};
    use fuaran_rs::wire::{Binding, DataSource, NodeKind, TransformSource};

    let laws = common::corpus_root().join("laws");
    let manifest = parse(&read_fixture(&laws, "manifest.json")).expect("laws/manifest.json parses");
    let Some(JVal::Arr(families)) = manifest.field("families") else {
        panic!("laws/manifest.json declares no families");
    };
    let file = families
        .iter()
        .find(|f| str_field(f, "id").as_deref() == Some("dataframeParity"))
        .and_then(|f| str_field(f, "file"))
        .expect("laws/manifest.json declares the dataframeParity family");
    let doc = parse(&read_fixture(&laws, &file)).expect("the parity vectors parse");
    let Some(JVal::Arr(vectors)) = doc.field("vectors") else {
        panic!("laws/{file} carries no vectors");
    };
    assert!(!vectors.is_empty(), "laws/{file} carries no vectors");
    let carried: Vec<String> = vectors.iter().filter_map(|v| str_field(v, "id")).collect();
    for (id, _) in DATAFRAME_PARITY_NOT_RUN {
        assert!(
            carried.iter().any(|c| c == id),
            "DATAFRAME_PARITY_NOT_RUN names {id}, which laws/{file} does not carry"
        );
    }

    let mut failures: Vec<String> = vec![];
    let mut not_run = 0;
    for v in vectors {
        let id = str_field(v, "id").expect("vector id");
        if let Some((_, reason)) = DATAFRAME_PARITY_NOT_RUN.iter().find(|(n, _)| *n == id) {
            eprintln!("dataframeParity: not run {id} — {reason}");
            not_run += 1;
            continue;
        }
        let input = v.field("input").expect("vector input");
        let expected = v.field("expected").expect("vector expected");
        let (source, pipeline) = (
            str_field(input, "source").expect("input.source"),
            str_field(input, "pipeline").expect("input.pipeline"),
        );
        let node = match decode_node(&grid_json(&source, &pipeline)) {
            Ok(n) => n,
            Err(e) => {
                failures.push(format!("{id}: the parity grid did not decode: {e:?}"));
                continue;
            }
        };
        // Legs 1 and 2 — both inputs round-trip byte-exact through this host's codec.
        let encoded = encode_node(&node);
        for (member, input) in [("source", &source), ("pipeline", &pipeline)] {
            let got = grid_member(&encoded, member);
            if &got != input {
                failures.push(format!(
                    "{id}: {member} round-trip\n  got  {got}\n  want {input}"
                ));
            }
        }
        // Leg 3 — evaluation agrees with the reference's answer.
        let NodeKind::DataGrid(spec) = &node.kind else {
            panic!("{id}: the parity grid decoded to another kind");
        };
        let Binding::Transform {
            pipeline: steps,
            source: TransformSource::Data(DataSource::Embedded { schema, columns }),
            ..
        } = &spec.source
        else {
            panic!("{id}: the parity grid's source is not an embedded Transform");
        };
        let table = Table {
            schema: schema.clone(),
            columns: columns.clone(),
        };
        let verdict = str_field(expected, "verdict").expect("expected.verdict");
        match (eval_pipeline(steps, &table), verdict.as_str()) {
            (Err(_), "ok") => {
                failures.push(format!("{id}: the reference evaluated; this host refused"))
            }
            (Ok(_), "error") => {
                failures.push(format!("{id}: the reference refused; this host evaluated"))
            }
            (Err(_), _) => {}
            (Ok(out), _) => {
                let mut carrier = node.clone();
                if let NodeKind::DataGrid(spec) = &mut carrier.kind {
                    spec.source = Binding::Transform {
                        params: None,
                        pipeline: vec![],
                        source: TransformSource::Data(DataSource::Embedded {
                            schema: out.schema,
                            columns: out.columns,
                        }),
                    };
                }
                let got = grid_member(&encode_node(&carrier), "source");
                let want = str_field(expected, "table").expect("expected.table");
                if got != want {
                    failures.push(format!(
                        "{id}: evaluator ≠ reference\n  got  {got}\n  want {want}"
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} dataframeParity vectors failed:\n{}",
        failures.len(),
        vectors.len(),
        failures.join("\n")
    );
    eprintln!(
        "dataframeParity leg: {} vectors agree with the reference, {not_run} not run by name",
        vectors.len() - not_run
    );
}

// ─── The constrained emitter (Phase 2452, WIRE_FORMAT §11.4) ─────────────────
//
// `serverdriven::emitter` claims the corpus's `panel` lineage at its newest
// revision. Two legs certify the claim here. The declaration leg pins the
// emitter's own profile constants to the manifest's `emitterProfiles` entry, so a
// revision the corpus mints cannot pass unnoticed. The scenario leg compiles the
// corpus's panel with the desktop tree compiler, drives the device emitter through
// the panel's scenario (first frame, a reading, a property, an alarm row in and
// out) and asserts every document and frame it writes is BYTE-IDENTICAL to the
// revision's vectors: the rows every codec host's round-trip leg, and the
// reference's and the TypeScript host's emitter-acceptance legs, already accept.
// Equality with those bytes is what makes "accepted by every codec host" a
// property of this emitter's output rather than of hand-written vectors.

use fuaran_rs::serverdriven::emitter::{
    self, Emitter, PanelSpec, PipeChannel, Value, ValueKind, WriteSpec,
};
use fuaran_rs::teleport::stored;

/// Set to a directory, the scenario leg also WRITES what the emitter produced
/// there (the document, each frame's op document, the byte-pipe stream and the
/// stored-block teleport bundle), for decoding by the other hosts.
const EMITTER_OUT_ENV: &str = "FUARAN_EMITTER_OUT";

fn emitter_profile_revision(corpus: &Path, id: &str) -> JVal {
    let raw = std::fs::read_to_string(corpus.join("manifest.json")).expect("reading manifest");
    let manifest = parse(&raw).expect("manifest.json parses");
    let Some(JVal::Arr(revisions)) = manifest
        .field("emitterProfiles")
        .and_then(|p| p.field("panel"))
        .and_then(|l| l.field("revisions"))
    else {
        panic!("manifest.json declares no emitterProfiles.panel.revisions");
    };
    let newest = revisions.last().expect("a lineage has a revision");
    assert_eq!(
        str_field(newest, "id").as_deref(),
        Some(id),
        "the emitter claims {id}, but the lineage's newest revision is another: \
         a new revision was minted and the emitter has not adopted it"
    );
    newest.clone()
}

fn strings(v: Option<&JVal>) -> Vec<String> {
    match v {
        Some(JVal::Arr(items)) => items
            .iter()
            .map(|i| match i {
                JVal::Str(s) => s.clone(),
                other => panic!("expected a string, got {other:?}"),
            })
            .collect(),
        _ => panic!("expected an array of strings"),
    }
}

#[test]
fn the_emitter_claims_the_newest_panel_revision_as_declared() {
    let corpus = common::corpus_root();
    let rev = emitter_profile_revision(&corpus, emitter::PROFILE_REVISION);
    assert_eq!(
        str_field(&rev, "wire").as_deref(),
        Some(emitter::PROFILE_WIRE)
    );
    assert_eq!(strings(rev.field("axes")), emitter::PROFILE_AXES);
    let subset = rev.field("subset").expect("a revision declares its subset");
    assert_eq!(strings(subset.field("kinds")), emitter::SUBSET_KINDS);
    assert_eq!(
        strings(subset.field("formFieldKinds")),
        emitter::SUBSET_FORM_FIELD_KINDS
    );
    assert_eq!(strings(subset.field("ops")), emitter::SUBSET_OPS);
}

/// The bytes of one named vector: its expected file.
fn vector(corpus: &Path, fixtures: &[Fixture], id: &str) -> String {
    let f = fixtures
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("the manifest names no fixture '{id}'"));
    read_fixture(
        corpus,
        f.expected_file.as_deref().expect("a round-trip row"),
    )
    .trim_end()
    .to_string()
}

/// The panel as its author hands it to the compiler: the revision's document,
/// the alarm row its `InsertChild` frame carries, one reading and one property.
fn panel_spec(corpus: &Path, fixtures: &[Fixture]) -> PanelSpec {
    let root = decode_node(&vector(corpus, fixtures, "emitter-panel")).expect("the panel decodes");
    let insert = parse(&vector(corpus, fixtures, "op-emitter-insertchild")).expect("parses");
    let alarm = fuaran_rs::canonical::render_canonical(insert.field("child").expect("a child"));
    PanelSpec {
        root,
        fragments: vec![(
            "emitter-panel".to_string(),
            decode_node(&alarm).expect("the alarm row decodes"),
        )],
        readings: vec![WriteSpec::new("panel-temp", "Value", ValueKind::Int)],
        props: vec![WriteSpec::new("panel-status", "Label", ValueKind::Str)],
    }
}

struct Uart(Vec<u8>);

impl emitter::BytePipe for Uart {
    type Error = ();
    fn write(&mut self, bytes: &[u8]) -> Result<(), ()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn the_emitter_writes_the_panel_revisions_vectors_byte_for_byte() {
    let corpus = common::corpus_root();
    let fixtures = load_manifest(&corpus);
    let rev = emitter_profile_revision(&corpus, emitter::PROFILE_REVISION);
    let spec = panel_spec(&corpus, &fixtures);
    let compiled = emitter::compile(&spec).unwrap_or_else(|e| panic!("compile refused: {e:?}"));

    // The compiled-in document IS the revision's document vector.
    assert_eq!(compiled.root, vector(&corpus, &fixtures, "emitter-panel"));
    assert_eq!(
        compiled.handlers,
        vec![
            ("panel-defrost".to_string(), "click".to_string()),
            ("panel-schedule".to_string(), "submit".to_string()),
        ]
    );

    compiled.with_image(|image| {
        let actor = fuaran_rs::opstream::Actor::Agent {
            model: "device".to_string(),
            version: emitter::PROFILE_REVISION.to_string(),
            id: "cold-room-3".to_string(),
        };
        let mut em = Emitter::new(image, &actor);
        let mut pipe = PipeChannel::new(Uart(Vec::new()), 4096);
        let frames = vec![
            (em.replace_root(), "op-emitter-replaceroot"),
            (
                em.reading(0, Value::Int(5)).expect("a reading"),
                "op-emitter-replacebinding",
            ),
            (
                em.prop(0, Value::Str("Defrosting")).expect("a property"),
                "op-emitter-updateprop",
            ),
            (em.insert(0).expect("the alarm"), "op-emitter-insertchild"),
            (
                em.remove(0).expect("the alarm goes"),
                "op-emitter-removenode",
            ),
        ];

        // Every frame is a vector of the revision, byte for byte; together with
        // the document, the scenario writes exactly the vectors the revision names.
        let mut written = vec!["emitter-panel".to_string()];
        let mut tree = decode_node(&compiled.root).expect("decodes");
        for (frame, id) in &frames {
            assert_eq!(frame.op, vector(&corpus, &fixtures, id), "frame {id}");
            written.push(id.to_string());
            // This host accepts it: it decodes, re-encodes identical, applies, and
            // its frame body is the driver's own encoding of it.
            let op = decode_op(&frame.op).expect("the frame decodes");
            assert_eq!(encode_op(&op), frame.op);
            tree = fuaran_rs::ops::apply(&tree, &op)
                .unwrap_or_else(|e| panic!("frame {id} does not apply: {e:?}"))
                .new_tree;
            assert_eq!(
                frame.body(),
                fuaran_rs::serverdriven::encode_frame_json(&fuaran_rs::serverdriven::Frame {
                    seq: frame.seq,
                    ops: vec![op],
                })
            );
            pipe.push(frame.clone()).expect("the pipe takes it");
        }
        written.sort();
        let mut declared = strings(rev.field("vectors"));
        declared.sort();
        assert_eq!(
            written, declared,
            "the scenario writes exactly the revision's vectors"
        );

        // The frames chain under the Core spine's verifier, head and all.
        let records: Vec<_> = frames.iter().map(|(f, _)| f.record(em.actor())).collect();
        let end = fuaran_core::chain::walk(&fuaran_core::chain::Anchor::genesis(), &records)
            .expect("the frame chain verifies");
        assert_eq!(end.prev_hash, em.head());

        // The stored-block teleport bundle of the session decodes on this host.
        let history: Vec<&str> = frames[1..].iter().map(|(f, _)| f.op.as_str()).collect();
        let bundle = stored::encode(&stored::Envelope {
            tree: image.root,
            state: &[],
            history: &history,
            chain_head: Some(em.head()),
        })
        .expect("the bundle fits");
        let back = fuaran_rs::teleport::decode(&bundle).expect("the stored bundle decodes");
        assert_eq!(encode_node(&back.tree), compiled.root);
        assert_eq!(back.history.len(), 4);
        assert_eq!(back.chain_head.as_deref(), Some(em.head()));

        if let Ok(dir) = std::env::var(EMITTER_OUT_ENV) {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(dir.join("frames")).expect("creating the output dir");
            std::fs::write(dir.join("panel.json"), &compiled.root).expect("writing");
            for (frame, id) in &frames {
                std::fs::write(dir.join("frames").join(format!("{id}.json")), &frame.op)
                    .expect("writing");
            }
            std::fs::write(dir.join("uart.ndjson"), &pipe.pipe().0).expect("writing");
            std::fs::write(dir.join("teleport.txt"), &bundle).expect("writing");
            std::fs::write(dir.join("chain-head.txt"), em.head()).expect("writing");
            eprintln!("emitter artefacts written to {}", dir.display());
        }
    });
}

// ─── validate/manifest.json — the pre-emit validate family (§27.8.2) ─────────
//
// Each vector is a canonical tree and the pre-emit defects the reference
// validator reports on it. Every tree is decoded with this host's decoder and
// validated with `validator::validate`; its findings, restricted to the codes
// `validator-coverage.json` declares `implemented`, must be exactly the
// expected defects restricted to the same codes. A finding here carries its
// code, its severity and the node it anchors to but no path, so the leg
// compares the multiset of (code, severity, node) triples. A repeated id is one
// `FUARAN-DUP-ID` per occurrence after the first, so the count of those
// triples is what pins it.

/// The codes this host's `validator-coverage.json` declares implemented.
fn implemented_codes() -> BTreeSet<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("validator-coverage.json");
    let raw = std::fs::read_to_string(&path).expect("reading validator-coverage.json");
    let decl = parse(&raw).expect("validator-coverage.json parses");
    match decl.field("implemented") {
        Some(JVal::Arr(codes)) => codes
            .iter()
            .filter_map(|c| match c {
                JVal::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => panic!("validator-coverage.json carries no `implemented` list"),
    }
}

#[test]
fn corpus_validate_vectors_raise_the_expected_findings() {
    let corpus = common::corpus_root();
    let raw = read_fixture(&corpus, "validate/manifest.json");
    let family = parse(&raw).expect("validate/manifest.json parses");
    let Some(JVal::Arr(vectors)) = family.field("vectors") else {
        panic!("validate/manifest.json carries no `vectors` array");
    };
    assert!(!vectors.is_empty(), "the validate family is empty");
    let implemented = implemented_codes();
    let mut exercised = 0;
    for v in vectors {
        let id = str_field(v, "id").expect("a validate vector carries an id");
        let tree = decode_node(&str_field(v, "tree").expect("a validate vector carries a tree"))
            .unwrap_or_else(|e| panic!("{id}: the tree does not decode: {e:?}"));
        let mut got: Vec<(String, String, String)> = fuaran_rs::validator::validate(&tree)
            .into_iter()
            .filter(|f| implemented.contains(f.code))
            .map(|f| (f.code.to_string(), format!("{:?}", f.severity), f.node_id))
            .collect();
        let Some(JVal::Arr(expected)) = v.field("expected") else {
            panic!("{id}: no `expected` array");
        };
        let mut want: Vec<(String, String, String)> = expected
            .iter()
            .filter_map(|e| {
                let code = str_field(e, "code").expect("an expected defect carries a code");
                let severity =
                    str_field(e, "severity").expect("an expected defect carries a severity");
                implemented
                    .contains(&code)
                    .then(|| (code, severity, str_field(e, "node").unwrap_or_default()))
            })
            .collect();
        exercised += want.len();
        got.sort();
        want.sort();
        assert_eq!(got, want, "{id}: (code, severity, node) findings");
    }
    assert!(
        exercised > 0,
        "no validate vector exercises a code this host implements, so the leg asserts nothing"
    );
}

// ─── kept-member/ and diff/keptMember — keeping an undeclared member (§15.8) ──
//
// The ruling of 2026-11-28 (the reference host's D45): a member an object's shape
// does not declare is kept on re-encode, at its ordinal place, as a canonical
// value, unless its value holds a null. Each section of
// `kept-member/kept-member-vectors.json` is run here, and the diff pairs of
// `diff/kept-member-goldens.json`. The vectors are the oracle: every byte string
// in them is compared as it stands.

fn kept_vectors() -> JVal {
    let corpus = common::corpus_root();
    let raw = read_fixture(&corpus, "kept-member/kept-member-vectors.json");
    parse(&raw).expect("kept-member-vectors.json parses")
}

fn kept_section<'a>(doc: &'a JVal, key: &str) -> &'a [JVal] {
    match doc.field(key) {
        Some(JVal::Arr(v)) if !v.is_empty() => v,
        other => panic!("kept-member-vectors.json: section `{key}` is missing or empty: {other:?}"),
    }
}

/// Every vector of a section that fails, as `id: why`. An empty list is the pass.
fn kept_report(section: &str, failures: &[String]) {
    assert!(
        failures.is_empty(),
        "kept-member `{section}`: {} vector(s) fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn kept_member_decode_vectors_re_encode_canonically() {
    let doc = kept_vectors();
    let mut failures = Vec::new();
    for v in kept_section(&doc, "decode") {
        let id = str_field(v, "id").expect("a decode vector carries an id");
        let input = str_field(v, "input").expect("a decode vector carries an input");
        let want = str_field(v, "canonical").expect("a decode vector carries its canonical bytes");
        match decode_node(&input) {
            Ok(n) => {
                let got = encode_node(&n);
                if got != want {
                    failures.push(format!("{id}: got {got}"));
                }
            }
            Err(e) => failures.push(format!("{id}: refused {e:?}")),
        }
    }
    kept_report("decode", &failures);
}

#[test]
fn kept_member_op_vectors_re_encode_canonically() {
    let doc = kept_vectors();
    let mut failures = Vec::new();
    for v in kept_section(&doc, "ops") {
        let id = str_field(v, "id").expect("an ops vector carries an id");
        let input = str_field(v, "input").expect("an ops vector carries an input");
        let want = str_field(v, "canonical").expect("an ops vector carries its canonical bytes");
        match KeptOp::decode(&input) {
            Ok(op) => {
                let got = op.encode();
                if got != want {
                    failures.push(format!("{id}: got {got}"));
                }
            }
            Err(e) => failures.push(format!("{id}: refused {e:?}")),
        }
    }
    kept_report("ops", &failures);
}

#[test]
fn kept_member_apply_vectors_follow_the_object_local_rule() {
    let doc = kept_vectors();
    let mut failures = Vec::new();
    for v in kept_section(&doc, "apply") {
        let id = str_field(v, "id").expect("an apply vector carries an id");
        let tree = decode_node(&str_field(v, "tree").expect("an apply vector carries a tree"))
            .unwrap_or_else(|e| panic!("{id}: the tree does not decode: {e:?}"));
        let op = KeptOp::decode(&str_field(v, "op").expect("an apply vector carries an op"))
            .unwrap_or_else(|e| panic!("{id}: the op does not decode: {e:?}"));
        let expected = v
            .field("expected")
            .expect("an apply vector carries `expected`");
        let verdict = str_field(expected, "verdict").expect("`expected` carries a verdict");
        match (verdict.as_str(), fuaran_rs::ops::apply_kept(&tree, &op)) {
            ("accept", Ok(out)) => {
                let want = str_field(expected, "tree").expect("an accept names its tree");
                let got = encode_node(&out.new_tree);
                if got != want {
                    failures.push(format!("{id}: got {got}"));
                }
            }
            ("reject", Err(e)) => {
                let want = str_field(expected, "code").expect("a reject names its code");
                if e.code.as_str() != want {
                    failures.push(format!("{id}: refused {} (want {want})", e.code.as_str()));
                }
            }
            (verdict, Ok(out)) => failures.push(format!(
                "{id}: applied to {} (want {verdict})",
                encode_node(&out.new_tree)
            )),
            (verdict, Err(e)) => failures.push(format!("{id}: refused {e:?} (want {verdict})")),
        }
    }
    kept_report("apply", &failures);
}

/// The §23 policies this host's decoder offers. It offers none narrower than
/// admit-all (`decode-policy` is declared not applicable above), so a vector
/// naming another policy is one this host cannot run. The day a policy lands
/// here this list grows, and its refusal vectors are then demanded.
const KEPT_POLICIES_OFFERED: &[&str] = &["admit-all"];

#[test]
fn kept_member_policy_vectors_keep_under_admit_all() {
    let doc = kept_vectors();
    let mut failures = Vec::new();
    let mut ran = 0;
    for v in kept_section(&doc, "policy") {
        let id = str_field(v, "id").expect("a policy vector carries an id");
        let policy = str_field(v, "policy").expect("a policy vector names its policy");
        if !KEPT_POLICIES_OFFERED.contains(&policy.as_str()) {
            let declared = HOST_CORPUS_FAMILIES
                .iter()
                .find(|(f, _)| *f == "decode-policy")
                .map(|(_, a)| *a);
            assert!(
                matches!(declared, Some(FamilyAnswer::NotApplicable(_))),
                "{id}: names the policy `{policy}`, which this host does not offer, yet \
                 decode-policy is no longer declared not applicable: a host with a §23 policy \
                 must run the kept-member refusal vectors"
            );
            continue;
        }
        ran += 1;
        let input = str_field(v, "input").expect("a policy vector carries an input");
        let outcome = str_field(v, "outcome").expect("a policy vector names its outcome");
        match (outcome.as_str(), decode_node(&input)) {
            ("admit", Ok(n)) => {
                let want = str_field(v, "canonical").expect("an admit names its canonical bytes");
                let got = encode_node(&n);
                if got != want {
                    failures.push(format!("{id}: got {got}"));
                }
            }
            (outcome, r) => failures.push(format!("{id}: {r:?} (want {outcome})")),
        }
    }
    assert!(
        ran > 0,
        "no kept-member policy vector names a policy this host offers"
    );
    kept_report("policy", &failures);
}

#[test]
fn kept_member_enumerated_refusals_stay_refusals() {
    let corpus = common::corpus_root();
    let doc = kept_vectors();
    let mut failures = Vec::new();
    for v in kept_section(&doc, "reject") {
        let id = str_field(v, "id").expect("a reject vector carries an id");
        let rel = str_field(v, "document").expect("a reject vector names its document");
        let input = read_fixture(&corpus.join("kept-member"), &rel);
        let code = str_field(v, "expectedErrorCode").expect("a reject vector names its code");
        let path = str_field(v, "expectedPath").expect("a reject vector names its path");
        let result = match str_field(v, "decoder").as_deref() {
            Some("op") => decode_op(&input).map(|_| ()),
            _ => decode_node(&input).map(|_| ()),
        };
        match result {
            Err(e) if e.code.as_str() == code && path_extends(&e.path, &path) => {}
            Err(e) => failures.push(format!("{id}: refused {} at {}", e.code.as_str(), e.path)),
            Ok(()) => failures.push(format!("{id}: decoded (want {code} at {path})")),
        }
    }
    kept_report("reject", &failures);
}

/// The code §15.8 names for a kept member's warning.
const KEPT_MEMBER_CODE: &str = "FUARAN175";

/// The member path a FUARAN175 finding's message names. The vocabulary's message
/// shape is `node '<nodeId>' carries '<path>', ...`, and a finding carries no
/// separate path member.
fn kept_finding_path(message: &str) -> Option<String> {
    let rest = message.split_once(" carries '")?.1;
    Some(rest.split_once('\'')?.0.to_string())
}

#[test]
fn kept_member_validate_vectors_warn_once_per_kept_member() {
    let doc = kept_vectors();
    let mut failures = Vec::new();
    for v in kept_section(&doc, "validate") {
        let id = str_field(v, "id").expect("a validate vector carries an id");
        let tree = decode_node(&str_field(v, "input").expect("a validate vector carries an input"))
            .unwrap_or_else(|e| panic!("{id}: the input does not decode: {e:?}"));
        let mut got: Vec<(String, String, String)> = fuaran_rs::validator::validate(&tree)
            .into_iter()
            .filter(|f| f.code == KEPT_MEMBER_CODE)
            .map(|f| {
                (
                    format!("{:?}", f.severity),
                    f.node_id.clone(),
                    kept_finding_path(&f.message).unwrap_or_default(),
                )
            })
            .collect();
        let Some(JVal::Arr(expected)) = v.field("expected") else {
            panic!("{id}: no `expected` array");
        };
        let mut want: Vec<(String, String, String)> = expected
            .iter()
            .map(|e| {
                (
                    str_field(e, "severity").expect("an expected finding carries a severity"),
                    str_field(e, "nodeId").expect("an expected finding carries a node id"),
                    str_field(e, "path").expect("an expected finding carries a path"),
                )
            })
            .collect();
        got.sort();
        want.sort();
        if got != want {
            failures.push(format!("{id}: got {got:?}, want {want:?}"));
        }
    }
    kept_report("validate", &failures);
}

#[test]
fn kept_member_diff_goldens_take_their_floors() {
    use fuaran_rs::canonical::render_canonical;
    let corpus = common::corpus_root();
    let raw = read_fixture(&corpus, "diff/kept-member-goldens.json");
    let doc = parse(&raw).expect("diff/kept-member-goldens.json parses");
    let Some(JVal::Arr(pairs)) = doc.field("goldens") else {
        panic!("diff/kept-member-goldens.json carries no `goldens` array");
    };
    assert!(!pairs.is_empty(), "diff/keptMember is empty");
    let mut failures = Vec::new();
    for p in pairs {
        let id = str_field(p, "id").expect("a diff pair carries an id");
        let node = |k: &str| {
            decode_node(&render_canonical(p.field(k).expect("a diff pair side")))
                .unwrap_or_else(|e| panic!("{id}.{k} does not decode: {e:?}"))
        };
        let (before, after) = (node("before"), node("after"));
        let want: Vec<String> = match p.field("ops") {
            Some(JVal::Arr(ops)) => ops.iter().map(render_canonical).collect(),
            other => panic!("{id}: no `ops` array: {other:?}"),
        };
        let script = fuaran_rs::diff::diff_kept(&before, &after);
        let got: Vec<String> = script.iter().map(KeptOp::encode).collect();
        if got != want {
            failures.push(format!("{id}: diff gave {got:?}"));
            continue;
        }
        let mut tree = before.clone();
        for op in &script {
            match fuaran_rs::ops::apply_kept(&tree, op) {
                Ok(out) => tree = out.new_tree,
                Err(e) => {
                    failures.push(format!("{id}: the script does not apply: {e:?}"));
                    break;
                }
            }
        }
        if encode_node(&tree) != encode_node(&after) {
            failures.push(format!("{id}: apply(diff) gave {}", encode_node(&tree)));
        }
    }
    kept_report("diff/keptMember", &failures);
}

/// The kept members a decoded tree carries, as `node: path`, over every node the
/// validator walks.
fn kept_paths_of_tree(tree: &fuaran_rs::wire::Node) -> Vec<String> {
    fuaran_rs::validator::validate(tree)
        .into_iter()
        .filter(|f| f.code == KEPT_MEMBER_CODE)
        .map(|f| {
            format!(
                "{}: {}",
                f.node_id,
                kept_finding_path(&f.message).unwrap_or_default()
            )
        })
        .collect()
}

/// The control half of the kept-member family: the decoder keeps only what a
/// shape does not declare. Every node, op and lenient fixture of the root corpus
/// holds declared members only (canonical forms, and the §16 spellings the
/// lenient family exercises), so decoding any of them must keep NOTHING. A
/// decoder that failed to read a declared member (a hand decoder skipping a
/// sentinel, an alias it does not log) keeps it, re-emits nothing new — the
/// object already carries the name — and so passes every byte comparison; this
/// is the test that sees it.
#[test]
fn no_corpus_fixture_keeps_a_declared_member() {
    let corpus = common::corpus_root();
    let mut failures = Vec::new();
    let mut ran = 0;
    for fixture in load_manifest(&corpus) {
        let decoder = match fixture.kind.as_str() {
            "node-round-trip" => "node",
            "op-round-trip" => "op",
            "lenient-accept" => fixture.decoder.as_str(),
            _ => continue,
        };
        ran += 1;
        let input = read_fixture(&corpus, &fixture.input_file);
        let kept: Vec<String> = match decoder {
            "node" => match decode_node(&input) {
                Ok(n) => kept_paths_of_tree(&n),
                Err(_) => continue,
            },
            _ => match KeptOp::decode(&input) {
                Ok(k) => {
                    let mut out: Vec<String> = k
                        .kept_members()
                        .iter()
                        .map(|m| format!("op: {}", m.path()))
                        .collect();
                    for f in fuaran_rs::validator::validate_op(&k.op) {
                        if f.code == KEPT_MEMBER_CODE {
                            out.push(format!("{}: {}", f.node_id, f.message));
                        }
                    }
                    out
                }
                Err(_) => continue,
            },
        };
        if !kept.is_empty() {
            failures.push(format!("{}: kept {kept:?}", fixture.id));
        }
    }
    assert!(ran > 0, "no root-corpus fixture was read");
    assert!(
        failures.is_empty(),
        "{} fixture(s) keep a member their shape declares:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ─── Phase 2917 — the `custom-placeholder/` family (WIRE_FORMAT 25.7) ────────
//
// The identity-only placeholder a server emits for a `Custom` node with no
// registered renderer, pinned by the corpus. Each vector's node is decoded and
// rendered with no renderer registered; the wrapper carrying its address must
// open its class with `kindClass` and hold `placeholder` as its first child.

/// The node wrapper's class value and the markup after its open tag.
fn split_at_wrapper<'a>(html: &'a str, node_id: &str) -> (&'a str, &'a str) {
    let at = html
        .find(&format!("data-fuaran-node-id=\"{node_id}\""))
        .unwrap_or_else(|| panic!("no wrapper carrying the address {node_id} in: {html}"));
    let start = html[..at].rfind('<').expect("an open tag");
    let end = start + html[start..].find('>').expect("a closed open tag");
    let tag = &html[start..=end];
    let from = tag
        .find("class=\"")
        .unwrap_or_else(|| panic!("the wrapper of {node_id} carries no class: {tag}"))
        + "class=\"".len();
    let class_value = &tag[from..from + tag[from..].find('"').expect("a closed class")];
    (class_value, &html[end + 1..])
}

#[test]
fn every_custom_placeholder_vector_renders_its_bytes() {
    let corpus = common::corpus_root();
    let raw = std::fs::read_to_string(
        corpus
            .join("custom-placeholder")
            .join("custom-placeholder-vectors.json"),
    )
    .expect("the corpus holds the custom-placeholder family");
    let file = parse(&raw).expect("the family parses");
    let Some(JVal::Arr(vectors)) = file.field("vectors") else {
        panic!("the family holds no vectors array");
    };
    assert!(!vectors.is_empty(), "the family holds vectors");
    let mut failures = Vec::new();
    for v in vectors {
        let id = str_field(v, "id").expect("a vector id");
        let node = decode_node(&str_field(v, "node").expect("a node")).expect("the node decodes");
        let kind_class = str_field(v, "kindClass").expect("a kind class");
        let placeholder = str_field(v, "placeholder").expect("a placeholder");
        let html =
            fuaran_rs::render::render_to_html(&node, &fuaran_rs::render::BindingSources::default());
        let (class_value, inside) = split_at_wrapper(&html, &node.id);
        if class_value != kind_class && !class_value.starts_with(&format!("{kind_class} ")) {
            failures.push(format!(
                "{id}: the wrapper class {class_value} does not start with {kind_class}"
            ));
        }
        if !inside.starts_with(&placeholder) {
            failures.push(format!(
                "{id}: the wrapper's first child is not the placeholder, got {inside}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ─── default-resolution/ — a default its slot cannot read seeds nothing (§24.9) ──
//
// Ruled 2026-12-02 (Phase 2945): a State default its typed scalar slot cannot
// read declares nothing, so it seeds no state. Each vector's `input` is decoded,
// the seeding pass runs over the whole tree, and the seeded map must equal the
// vector's `seeds`, key for key, each value by its canonical bytes.

#[test]
fn every_default_resolution_vector_seeds_its_map() {
    use fuaran_rs::canonical::render_canonical;
    use fuaran_rs::render::collect_state_seeds;

    let corpus = common::corpus_root();
    let raw = read_fixture(
        &corpus,
        "default-resolution/default-resolution-vectors.json",
    );
    let doc = parse(&raw).expect("default-resolution-vectors.json parses");
    let vectors = match doc.field("seeds") {
        Some(JVal::Arr(v)) if !v.is_empty() => v,
        other => panic!("default-resolution-vectors.json: `seeds` is missing or empty: {other:?}"),
    };
    let mut failures = Vec::new();
    for v in vectors {
        let id = str_field(v, "id").expect("a vector carries an id");
        let input = str_field(v, "input").expect("a vector carries an input");
        let want: BTreeMap<String, String> = match v.field("seeds") {
            Some(JVal::Obj(fields)) => fields
                .iter()
                .map(|(k, x)| (k.clone(), render_canonical(x)))
                .collect(),
            other => panic!("{id}: `seeds` is not an object: {other:?}"),
        };
        match decode_node(&input) {
            Ok(n) => {
                let got: BTreeMap<String, String> = collect_state_seeds(&n)
                    .iter()
                    .map(|(k, x)| (k.clone(), render_canonical(x)))
                    .collect();
                if got != want {
                    failures.push(format!("{id}: seeded {got:?}, the vector seeds {want:?}"));
                }
            }
            Err(e) => failures.push(format!("{id}: refused {e:?}")),
        }
    }
    assert!(
        failures.is_empty(),
        "default-resolution: {} vector(s) fail:
{}",
        failures.len(),
        failures.join(
            "
"
        )
    );
}

/// Phase 2951 — an `UpdateProp` whose value is the closure placeholder is
/// refused at decode, `WRONG_TYPE` at `$.value`, as the reference, Go and
/// Python hosts refuse it: `"<closure>"` stands in for a function value (§4)
/// and an `UpdateProp` value is a structured JSON position (rule 12), not a
/// closure slot. Inside a `Batch` it is refused at that op's value; the same
/// string nested inside a structured value is user data and decodes. The
/// corpus pins it as `reject/reject-2951-updateprop-closure-value.json`.
#[test]
fn an_update_prop_closure_value_is_refused_at_decode() {
    let refused = |json: &str, at: &str| {
        let e = decode_op(json).expect_err("the closure placeholder decoded as a value");
        assert_eq!(
            (e.code.as_str(), e.path.as_str()),
            ("WRONG_TYPE", at),
            "{json}"
        );
    };
    refused(
        r#"{"$type":"UpdateProp","path":"Text","target":"m","value":"<closure>"}"#,
        "$.value",
    );
    refused(
        r#"{"$type":"Batch","ops":[{"$type":"UpdateProp","path":"Text","target":"m","value":"<closure>"}]}"#,
        "$.ops[0].value",
    );
    assert!(
        decode_op(
            r#"{"$type":"UpdateProp","path":"Text","target":"m","value":{"note":"<closure>"}}"#
        )
        .is_ok()
    );
}

// ─── Phase 3076: DrawingSpec.manipulation (2D drag / pan / zoom / reset) ─────

#[test]
fn drawing_manipulation_encode_omission_and_existing_fixtures_byte_identical() {
    use fuaran_rs::wire::{
        DrawStyle, DrawingAxisBinding, DrawingManipulation, DrawingSpec, KeptMembers, Node,
        NodeKind, SemanticStyle, StateBehaviour, ViewBox,
    };

    // Existing 5 drawing corpus fixtures remain byte-for-byte identical when
    // manipulation is None.
    let corpus = common::corpus_root();
    for fixture in [
        "nodes/drawing-1.json",
        "nodes/drawing-empty.json",
        "nodes/drawing-nonfinite-sentinels.json",
        "nodes/drawing-rotated-labels.json",
        "nodes/drawing-tipped-shapes.json",
    ] {
        let raw = read_fixture(&corpus, fixture).trim_end().to_string();
        let node = decode_node(&raw).unwrap_or_else(|e| panic!("{fixture} failed decode: {e:?}"));
        let NodeKind::Drawing(ref spec) = node.kind else {
            panic!("{fixture}: expected Drawing");
        };
        assert!(
            spec.manipulation.is_none(),
            "{fixture}: manipulation must be None"
        );
        assert_eq!(encode_node(&node), raw, "{fixture}: byte-identity broken");
    }

    // Minimal manipulation omits all None channels, all None axis params, and
    // reset: false.
    let minimal = Node {
        id: "drawing-min".to_string(),
        kind: NodeKind::Drawing(DrawingSpec {
            description: None,
            handles: vec![],
            manipulation: Some(Box::new(DrawingManipulation {
                pan_x: None,
                pan_y: None,
                reset: false,
                x: Some(DrawingAxisBinding {
                    initial: None,
                    max: None,
                    min: None,
                    sensitivity: None,
                    state_key: "canvas.x".to_string(),
                    step: None,
                }),
                y: None,
                zoom: None,
            })),
            shapes: vec![],
            style: DrawStyle::default(),
            title: None,
            view_box: ViewBox {
                height: 100.0,
                min_x: 0.0,
                min_y: 0.0,
                width: 100.0,
            },
        }),
        style: SemanticStyle::default(),
        state: StateBehaviour::default(),
        accessibility: None,
        visible: None,
        tooltip: None,
        fallback: None,
        kept_members: KeptMembers::empty(),
    };
    let encoded = encode_node(&minimal);
    assert_eq!(
        encoded,
        r#"{"id":"drawing-min","kind":{"$type":"Drawing","manipulation":{"x":{"stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#
    );
    let round_tripped = decode_node(&encoded).expect("minimal manipulation decodes");
    assert_eq!(round_tripped, minimal);
}

#[test]
fn drawing_manipulation_decode_policy_accepts_edge_cases_and_refuses_r1_to_r10() {
    // Negative sensitivity (axis inversion) and degenerate-but-ordered min==max==initial are valid.
    let valid_edge = r#"{"id":"d-ok","kind":{"$type":"Drawing","manipulation":{"x":{"initial":5,"max":5,"min":5,"sensitivity":-0.5,"stateKey":"canvas.x","step":0.25},"zoom":{"initial":1,"max":4,"min":0.25,"stateKey":"canvas.zoom"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#;
    let decoded = decode_node(valid_edge).expect("valid edge manipulation should decode");
    assert_eq!(encode_node(&decoded), valid_edge);

    let cases: &[(&str, &str, &str)] = &[
        (
            "R1 empty manipulation",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"reset":true},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation",
        ),
        (
            "R2 whitespace stateKey",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"stateKey":"  "}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.stateKey",
        ),
        (
            "R2 host-reserved stateKey",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"stateKey":"host.secret"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.stateKey",
        ),
        (
            "R3 non-finite min",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"min":"NaN","stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.min",
        ),
        (
            "R3 non-finite initial",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"initial":"Infinity","stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.initial",
        ),
        (
            "R4 inverted bounds",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"max":-10,"min":10,"stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x",
        ),
        (
            "R4 initial out of bounds",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"initial":20,"max":10,"min":-10,"stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.initial",
        ),
        (
            "R5 zoom non-positive min",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"zoom":{"min":0,"stateKey":"canvas.zoom"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.zoom.min",
        ),
        (
            "R5 zoom non-positive max",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"zoom":{"max":-1,"stateKey":"canvas.zoom"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.zoom.max",
        ),
        (
            "R5 zoom effective bounds inverted",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"zoom":{"max":0.1,"stateKey":"canvas.zoom"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.zoom",
        ),
        (
            "R5 zoom initial outside effective defaults",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"zoom":{"initial":5,"stateKey":"canvas.zoom"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.zoom.initial",
        ),
        (
            "R6 zero sensitivity",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"sensitivity":0,"stateKey":"canvas.x"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.sensitivity",
        ),
        (
            "R6 non-positive step",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"stateKey":"canvas.x","step":0}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.x.step",
        ),
        (
            "R10 duplicate stateKey",
            r#"{"id":"d","kind":{"$type":"Drawing","manipulation":{"x":{"stateKey":"canvas.shared"},"y":{"stateKey":"canvas.shared"}},"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#,
            "$.kind.manipulation.y.stateKey",
        ),
    ];

    for (label, json, expected_path) in cases {
        let err = decode_node(json).expect_err(label);
        assert_eq!(
            (err.code.as_str(), err.path.as_str()),
            ("WRONG_TYPE", *expected_path),
            "{label}"
        );
    }
}

#[test]
fn drawing_manipulation_validator_covers_fuaran184_through_fuaran189() {
    use fuaran_rs::validator::{Severity, validate};
    use fuaran_rs::wire::{
        DrawStyle, DrawingAxisBinding, DrawingManipulation, DrawingSpec, KeptMembers, Node,
        NodeKind, SemanticStyle, StateBehaviour, ViewBox,
    };

    let make_axis = |key: &str| DrawingAxisBinding {
        initial: None,
        max: None,
        min: None,
        sensitivity: None,
        state_key: key.to_string(),
        step: None,
    };
    let make_drawing = |vb: ViewBox, manipulation: Option<DrawingManipulation>| Node {
        id: "draw-1".to_string(),
        kind: NodeKind::Drawing(DrawingSpec {
            description: None,
            handles: vec![],
            manipulation: manipulation.map(Box::new),
            shapes: vec![],
            style: DrawStyle::default(),
            title: None,
            view_box: vb,
        }),
        style: SemanticStyle::default(),
        state: StateBehaviour::default(),
        accessibility: None,
        visible: None,
        tooltip: None,
        fallback: None,
        kept_members: KeptMembers::empty(),
    };
    let ok_vb = ViewBox {
        height: 100.0,
        min_x: 0.0,
        min_y: 0.0,
        width: 100.0,
    };

    // Valid manipulation -> 0 findings.
    let valid = make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: true,
            x: Some(make_axis("canvas.x")),
            y: Some(make_axis("canvas.y")),
            zoom: Some(make_axis("canvas.zoom")),
        }),
    );
    assert!(validate(&valid).is_empty(), "valid manipulation must pass");

    // Degenerate viewBox WITHOUT manipulation -> 0 findings (FUARAN189 only fires when manipulation is Some).
    let static_degen = make_drawing(
        ViewBox {
            height: 0.0,
            min_x: 0.0,
            min_y: 0.0,
            width: 0.0,
        },
        None,
    );
    assert!(validate(&static_degen).is_empty());

    // FUARAN184: empty manipulation.
    let f184 = validate(&make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: true,
            x: None,
            y: None,
            zoom: None,
        }),
    ));
    assert_eq!(f184.len(), 1);
    assert_eq!(
        (f184[0].code, f184[0].severity),
        ("FUARAN184", Severity::Error)
    );

    // FUARAN185: blank and host-reserved stateKey.
    let f185 = validate(&make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(make_axis("   ")),
            y: Some(make_axis("host.blocked")),
            zoom: None,
        }),
    ));
    assert_eq!(f185.len(), 2);
    assert!(
        f185.iter()
            .all(|f| f.code == "FUARAN185" && f.severity == Severity::Error)
    );

    // FUARAN186: inverted bounds + zoom non-positive min + initial out of bounds.
    let mut bad_x = make_axis("canvas.x");
    bad_x.min = Some(10.0);
    bad_x.max = Some(-10.0);
    let mut bad_zoom = make_axis("canvas.zoom");
    bad_zoom.min = Some(0.0);
    let mut bad_y = make_axis("canvas.y");
    bad_y.min = Some(-1.0);
    bad_y.max = Some(1.0);
    bad_y.initial = Some(2.0);
    let f186 = validate(&make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(bad_x),
            y: Some(bad_y),
            zoom: Some(bad_zoom),
        }),
    ));
    assert_eq!(f186.len(), 3);
    assert!(
        f186.iter()
            .all(|f| f.code == "FUARAN186" && f.severity == Severity::Error)
    );

    // FUARAN187: zero sensitivity and non-positive step.
    let mut bad_params = make_axis("canvas.x");
    bad_params.sensitivity = Some(0.0);
    bad_params.step = Some(-0.5);
    let f187 = validate(&make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(bad_params),
            y: None,
            zoom: None,
        }),
    ));
    assert_eq!(f187.len(), 2);
    assert!(
        f187.iter()
            .all(|f| f.code == "FUARAN187" && f.severity == Severity::Error)
    );

    // FUARAN188: duplicate stateKey across channels.
    let f188 = validate(&make_drawing(
        ok_vb.clone(),
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(make_axis("canvas.shared")),
            y: Some(make_axis("canvas.shared")),
            zoom: None,
        }),
    ));
    assert_eq!(f188.len(), 1);
    assert_eq!(
        (f188[0].code, f188[0].severity),
        ("FUARAN188", Severity::Error)
    );

    // FUARAN189: degenerate viewBox with manipulation.
    let f189 = validate(&make_drawing(
        ViewBox {
            height: 0.0,
            min_x: 0.0,
            min_y: 0.0,
            width: 100.0,
        },
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(make_axis("canvas.x")),
            y: None,
            zoom: None,
        }),
    ));
    assert_eq!(f189.len(), 1);
    assert_eq!(
        (f189[0].code, f189[0].severity),
        ("FUARAN189", Severity::Error)
    );
}

#[test]
fn drawing_manipulation_ssr_degrades_inert_byte_identically() {
    use fuaran_rs::render::{BindingSources, render_to_html};
    use fuaran_rs::wire::NodeKind;

    let corpus = common::corpus_root();
    let raw = read_fixture(&corpus, "nodes/drawing-manipulation.json");
    let interactive = decode_node(&raw).expect("drawing-manipulation.json decodes");

    let mut plain = interactive.clone();
    if let NodeKind::Drawing(ref mut spec) = plain.kind {
        spec.manipulation = None;
    } else {
        panic!("expected Drawing node");
    }

    let sources = BindingSources::default();
    let interactive_html = render_to_html(&interactive, &sources);
    let plain_html = render_to_html(&plain, &sources);

    assert_eq!(
        interactive_html, plain_html,
        "SSR HTML for a Drawing with manipulation must be byte-identical to one without"
    );
    assert!(
        !interactive_html.contains("tabindex"),
        "zero fake tabindex on inert SSR"
    );
    assert!(
        !interactive_html.contains("role=\"group\""),
        "zero fake interactive role on inert SSR"
    );
    assert!(
        !interactive_html.contains("fuaran-drawing-interactive")
            && !interactive_html.contains("fuaran-drawing-surface"),
        "zero interactive wrapper classes on inert SSR"
    );
    assert!(
        !interactive_html.contains("data-fuaran-manipulation")
            && !interactive_html.contains("data-state-key"),
        "zero manipulation data-* attributes on inert SSR"
    );
    for key in [
        "canvas.x",
        "canvas.y",
        "canvas.panX",
        "canvas.panY",
        "canvas.zoom",
    ] {
        assert!(
            !interactive_html.contains(key),
            "inert SSR must never disclose manipulation state key '{key}'"
        );
    }
}

// ─── Phase 3077: DrawingSpec.handles (declarative 2D control points) ─────────

#[test]
fn drawing_handles_encode_omission_and_existing_fixtures_byte_identical() {
    use fuaran_rs::wire::{
        DrawStyle, DrawingHandle, DrawingSpec, KeptMembers, Node, NodeKind, SemanticStyle,
        StateBehaviour, TextSource, ViewBox,
    };

    // All 7 existing drawing corpus fixtures remain byte-for-byte identical
    // when handles is empty (strictly omitted on encode).
    let corpus = common::corpus_root();
    for fixture in [
        "nodes/drawing-1.json",
        "nodes/drawing-empty.json",
        "nodes/drawing-manipulation.json",
        "nodes/drawing-manipulation-minimal.json",
        "nodes/drawing-nonfinite-sentinels.json",
        "nodes/drawing-rotated-labels.json",
        "nodes/drawing-tipped-shapes.json",
    ] {
        let raw = read_fixture(&corpus, fixture).trim_end().to_string();
        let node = decode_node(&raw).unwrap_or_else(|e| panic!("{fixture} failed decode: {e:?}"));
        let NodeKind::Drawing(ref spec) = node.kind else {
            panic!("{fixture}: expected Drawing");
        };
        assert!(spec.handles.is_empty(), "{fixture}: handles must be empty");
        assert_eq!(encode_node(&node), raw, "{fixture}: byte-identity broken");
    }

    // All 3 new Phase 3077 corpus fixtures round-trip byte-for-byte.
    for fixture in [
        "nodes/drawing-handles.json",
        "nodes/drawing-handles-1d.json",
        "nodes/drawing-manipulation-and-handles.json",
    ] {
        let raw = read_fixture(&corpus, fixture).trim_end().to_string();
        let node = decode_node(&raw).unwrap_or_else(|e| panic!("{fixture} failed decode: {e:?}"));
        let NodeKind::Drawing(ref spec) = node.kind else {
            panic!("{fixture}: expected Drawing");
        };
        assert!(
            !spec.handles.is_empty(),
            "{fixture}: handles must be non-empty"
        );
        assert_eq!(
            encode_node(&node),
            raw,
            "{fixture}: round-trip byte-identity broken"
        );
    }

    // Minimal 1D handle omits every None optional field.
    let minimal = Node {
        id: "drawing-handle-min".to_string(),
        kind: NodeKind::Drawing(DrawingSpec {
            description: None,
            handles: vec![DrawingHandle {
                hit_radius: None,
                id: "h0".to_string(),
                label: TextSource::Literal("Control".to_string()),
                step: None,
                x: None,
                x_bounds: None,
                x_scale: None,
                x_state_key: Some("pt.x".to_string()),
                y: None,
                y_bounds: None,
                y_scale: None,
                y_state_key: None,
            }],
            manipulation: None,
            shapes: vec![],
            style: DrawStyle::default(),
            title: None,
            view_box: ViewBox {
                height: 100.0,
                min_x: 0.0,
                min_y: 0.0,
                width: 100.0,
            },
        }),
        style: SemanticStyle::default(),
        state: StateBehaviour::default(),
        accessibility: None,
        visible: None,
        tooltip: None,
        fallback: None,
        kept_members: KeptMembers::empty(),
    };
    let encoded = encode_node(&minimal);
    assert_eq!(
        encoded,
        r#"{"id":"drawing-handle-min","kind":{"$type":"Drawing","handles":[{"id":"h0","label":"Control","xStateKey":"pt.x"}],"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#
    );
    let round_tripped = decode_node(&encoded).expect("minimal handle decodes");
    assert_eq!(round_tripped, minimal);
}

#[test]
fn drawing_handles_decode_policy_accepts_edge_cases_and_refuses_all_14_rejects() {
    // Degenerate-but-ordered min==max==x and 64 handles at the exact ceiling are valid.
    let valid_edge = r#"{"id":"d-ok","kind":{"$type":"Drawing","handles":[{"hitRadius":1,"id":"p0","label":"Pinned","step":0.5,"x":25,"xBounds":{"max":25,"min":25},"xStateKey":"pt.x"}],"shapes":[],"style":{},"viewBox":{"height":100,"minX":0,"minY":0,"width":100}}}"#;
    let decoded = decode_node(valid_edge).expect("valid edge handle should decode");
    assert_eq!(encode_node(&decoded), valid_edge);

    // Exactly 64 handles (ceiling boundary) succeeds.
    let handles_64: Vec<String> = (0..64)
        .map(|i| format!(r#"{{"id":"h{i}","label":"Handle {i}","xStateKey":"h.{i}.x"}}"#))
        .collect();
    let at_ceiling = format!(
        r#"{{"id":"d-64","kind":{{"$type":"Drawing","handles":[{}],"shapes":[],"style":{{}},"viewBox":{{"height":100,"minX":0,"minY":0,"width":100}}}}}}"#,
        handles_64.join(",")
    );
    assert!(
        decode_node(&at_ceiling).is_ok(),
        "64 handles must be accepted at the ceiling"
    );

    // All 14 corpus reject fixtures fail with WRONG_TYPE at the exact normative JSONPath.
    let corpus = common::corpus_root();
    let reject_cases: &[(&str, &str)] = &[
        (
            "reject/reject-3077-drawing-handles-empty-id.json",
            "$.kind.handles[0].id",
        ),
        (
            "reject/reject-3077-drawing-handles-duplicate-id.json",
            "$.kind.handles[1].id",
        ),
        (
            "reject/reject-3077-drawing-handles-no-bound-axis.json",
            "$.kind.handles[0]",
        ),
        (
            "reject/reject-3077-drawing-handles-empty-state-key.json",
            "$.kind.handles[0].xStateKey",
        ),
        (
            "reject/reject-3077-drawing-handles-host-state-key.json",
            "$.kind.handles[0].xStateKey",
        ),
        (
            "reject/reject-3077-drawing-handles-nonfinite-x.json",
            "$.kind.handles[0].x",
        ),
        (
            "reject/reject-3077-drawing-handles-inverted-bounds.json",
            "$.kind.handles[0].xBounds",
        ),
        (
            "reject/reject-3077-drawing-handles-coord-out-of-bounds.json",
            "$.kind.handles[0].x",
        ),
        (
            "reject/reject-3077-drawing-handles-nonpositive-step.json",
            "$.kind.handles[0].step",
        ),
        (
            "reject/reject-3077-drawing-handles-nonpositive-hit-radius.json",
            "$.kind.handles[0].hitRadius",
        ),
        (
            "reject/reject-3077-drawing-handles-too-many.json",
            "$.kind.handles",
        ),
        (
            "reject/reject-3077-drawing-handles-same-axis-state-key.json",
            "$.kind.handles[0].yStateKey",
        ),
        (
            "reject/reject-3077-drawing-handles-duplicate-state-key.json",
            "$.kind.handles[1].xStateKey",
        ),
        (
            "reject/reject-3077-drawing-handles-cross-slot-state-key.json",
            "$.kind.handles[0].xStateKey",
        ),
    ];

    for (fixture, expected_path) in reject_cases {
        let raw = read_fixture(&corpus, fixture);
        let err = decode_node(&raw).expect_err(fixture);
        assert_eq!(
            (err.code.as_str(), err.path.as_str()),
            ("WRONG_TYPE", *expected_path),
            "{fixture}"
        );
    }
}

#[test]
fn drawing_handles_validator_covers_fuaran190_through_fuaran198() {
    use fuaran_rs::validator::{Severity, validate};
    use fuaran_rs::wire::{
        DrawStyle, DrawingAxisBinding, DrawingHandle, DrawingManipulation, DrawingSpec,
        KeptMembers, Node, NodeKind, RangePair, SemanticStyle, StateBehaviour, TextSource, ViewBox,
    };

    let ok_vb = ViewBox {
        height: 100.0,
        min_x: 0.0,
        min_y: 0.0,
        width: 100.0,
    };
    let make_handle = |id: &str, xk: Option<&str>, yk: Option<&str>| DrawingHandle {
        hit_radius: None,
        id: id.to_string(),
        label: TextSource::Literal(format!("Handle {id}")),
        step: None,
        x: None,
        x_bounds: None,
        x_scale: None,
        x_state_key: xk.map(str::to_string),
        y: None,
        y_bounds: None,
        y_scale: None,
        y_state_key: yk.map(str::to_string),
    };
    let make_drawing =
        |vb: ViewBox, handles: Vec<DrawingHandle>, manipulation: Option<DrawingManipulation>| {
            Node {
                id: "draw-h".to_string(),
                kind: NodeKind::Drawing(DrawingSpec {
                    description: None,
                    handles,
                    manipulation: manipulation.map(Box::new),
                    shapes: vec![],
                    style: DrawStyle::default(),
                    title: None,
                    view_box: vb,
                }),
                style: SemanticStyle::default(),
                state: StateBehaviour::default(),
                accessibility: None,
                visible: None,
                tooltip: None,
                fallback: None,
                kept_members: KeptMembers::empty(),
            }
        };

    // Valid handles -> 0 findings.
    assert!(
        validate(&make_drawing(
            ok_vb.clone(),
            vec![
                make_handle("pA", Some("pt.a.x"), Some("pt.a.y")),
                make_handle("pB", Some("pt.b.x"), None),
            ],
            None,
        ))
        .is_empty()
    );

    // FUARAN190: > 64 handles.
    let too_many: Vec<DrawingHandle> = (0..65)
        .map(|i| {
            let key = format!("h.{i}.x");
            make_handle(&format!("h{i}"), Some(&key), None)
        })
        .collect();
    let f190 = validate(&make_drawing(ok_vb.clone(), too_many, None));
    assert_eq!(f190.len(), 1);
    assert_eq!(
        (f190[0].code, f190[0].severity),
        ("FUARAN190", Severity::Error)
    );

    // FUARAN191: blank id and duplicate id.
    let f191 = validate(&make_drawing(
        ok_vb.clone(),
        vec![
            make_handle("  ", Some("pt.0.x"), None),
            make_handle("dup", Some("pt.1.x"), None),
            make_handle("dup", Some("pt.2.x"), None),
        ],
        None,
    ));
    assert_eq!(f191.len(), 2);
    assert!(
        f191.iter()
            .all(|f| f.code == "FUARAN191" && f.severity == Severity::Error)
    );

    // FUARAN192: empty/whitespace literal label.
    let mut bad_label = make_handle("pA", Some("pt.a.x"), None);
    bad_label.label = TextSource::Literal("   ".to_string());
    let f192 = validate(&make_drawing(ok_vb.clone(), vec![bad_label], None));
    assert_eq!(f192.len(), 1);
    assert_eq!(
        (f192[0].code, f192[0].severity),
        ("FUARAN192", Severity::Error)
    );

    // FUARAN193: neither xStateKey nor yStateKey bound.
    let f193 = validate(&make_drawing(
        ok_vb.clone(),
        vec![make_handle("pA", None, None)],
        None,
    ));
    assert_eq!(f193.len(), 1);
    assert_eq!(
        (f193[0].code, f193[0].severity),
        ("FUARAN193", Severity::Error)
    );

    // FUARAN194: blank and host-reserved handle stateKeys.
    let f194 = validate(&make_drawing(
        ok_vb.clone(),
        vec![make_handle("pA", Some("  "), Some("host.secret"))],
        None,
    ));
    assert_eq!(f194.len(), 2);
    assert!(
        f194.iter()
            .all(|f| f.code == "FUARAN194" && f.severity == Severity::Error)
    );

    // FUARAN195: non-finite coord, inverted bounds, and coord outside bounds.
    let mut bad_bounds_1 = make_handle("pA", Some("pt.a.x"), Some("pt.a.y"));
    bad_bounds_1.x = Some(f64::NAN);
    bad_bounds_1.y_bounds = Some(RangePair {
        min: 50.0,
        max: 10.0,
    });
    let mut bad_bounds_2 = make_handle("pB", Some("pt.b.x"), None);
    bad_bounds_2.x = Some(99.0);
    bad_bounds_2.x_bounds = Some(RangePair {
        min: 10.0,
        max: 50.0,
    });
    let f195 = validate(&make_drawing(
        ok_vb.clone(),
        vec![bad_bounds_1, bad_bounds_2],
        None,
    ));
    assert_eq!(f195.len(), 3);
    assert!(
        f195.iter()
            .all(|f| f.code == "FUARAN195" && f.severity == Severity::Error)
    );

    // FUARAN196: non-positive step and non-finite hitRadius.
    let mut bad_params = make_handle("pA", Some("pt.a.x"), None);
    bad_params.step = Some(0.0);
    bad_params.hit_radius = Some(f64::INFINITY);
    let f196 = validate(&make_drawing(ok_vb.clone(), vec![bad_params], None));
    assert_eq!(f196.len(), 2);
    assert!(
        f196.iter()
            .all(|f| f.code == "FUARAN196" && f.severity == Severity::Error)
    );

    // FUARAN197: same-handle x==y, cross-handle duplicate, and cross-slot manipulation collision.
    let f197 = validate(&make_drawing(
        ok_vb.clone(),
        vec![
            make_handle("pA", Some("dup.same"), Some("dup.same")),
            make_handle("pB", Some("dup.cross"), None),
            make_handle("pC", Some("dup.cross"), Some("canvas.x")),
        ],
        Some(DrawingManipulation {
            pan_x: None,
            pan_y: None,
            reset: false,
            x: Some(DrawingAxisBinding {
                initial: None,
                max: None,
                min: None,
                sensitivity: None,
                state_key: "canvas.x".to_string(),
                step: None,
            }),
            y: None,
            zoom: None,
        }),
    ));
    assert_eq!(f197.len(), 3);
    assert!(
        f197.iter()
            .all(|f| f.code == "FUARAN197" && f.severity == Severity::Error)
    );

    // FUARAN198: degenerate viewBox with non-empty handles.
    let f198 = validate(&make_drawing(
        ViewBox {
            height: 0.0,
            min_x: 0.0,
            min_y: 0.0,
            width: 100.0,
        },
        vec![make_handle("pA", Some("pt.a.x"), None)],
        None,
    ));
    assert_eq!(f198.len(), 1);
    assert_eq!(
        (f198[0].code, f198[0].severity),
        ("FUARAN198", Severity::Error)
    );
}

#[test]
fn drawing_handles_ssr_degrades_inert_byte_identically() {
    use fuaran_rs::render::{BindingSources, render_to_html};
    use fuaran_rs::wire::NodeKind;

    let corpus = common::corpus_root();
    for (fixture, leaked_keys) in [
        (
            "nodes/drawing-handles.json",
            &["pt.a.x", "pt.a.y", "pt.b.x", "pt.b.y", "pt.b.label"][..],
        ),
        (
            "nodes/drawing-manipulation-and-handles.json",
            &["focus.x", "focus.y", "canvas.x", "canvas.y", "canvas.zoom"][..],
        ),
    ] {
        let raw = read_fixture(&corpus, fixture);
        let interactive = decode_node(&raw).unwrap_or_else(|e| panic!("{fixture} decodes: {e:?}"));

        let mut plain = interactive.clone();
        if let NodeKind::Drawing(ref mut spec) = plain.kind {
            spec.handles.clear();
            spec.manipulation = None;
        } else {
            panic!("{fixture}: expected Drawing node");
        }

        let sources = BindingSources::default();
        let interactive_html = render_to_html(&interactive, &sources);
        let plain_html = render_to_html(&plain, &sources);

        assert_eq!(
            interactive_html, plain_html,
            "{fixture}: SSR HTML with handles must be byte-identical to stripped Drawing"
        );
        assert!(
            !interactive_html.contains("tabindex"),
            "{fixture}: zero fake tabindex on inert SSR"
        );
        assert!(
            !interactive_html.contains("role=\"slider\""),
            "{fixture}: zero fake slider role on inert SSR"
        );
        assert!(
            !interactive_html.contains("fuaran-drawing-handle"),
            "{fixture}: zero interactive handle overlay classes on inert SSR"
        );
        assert!(
            !interactive_html.contains("data-fuaran-handle-id"),
            "{fixture}: zero handle data-* attributes on inert SSR"
        );
        for key in leaked_keys {
            assert!(
                !interactive_html.contains(key),
                "{fixture}: inert SSR must never disclose state key '{key}'"
            );
        }
    }
}
