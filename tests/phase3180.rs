//! Phase 3180 (D81) — TextFormat::Password, Box.keyBindings, ScrollArea.followEnd, and FormFieldKind::Slider.

mod common;

use fuaran_rs::canonical::JVal;
use fuaran_rs::ops::apply;
use fuaran_rs::render::{BindingSources, render_to_html};
use fuaran_rs::validator::{Severity, validate};
use fuaran_rs::wire::{
    Action, Binding, BoxKey, BoxLayout, BoxRole, BoxSpec, Closure, DecodeErrorCode, FilterSpec,
    FormField, FormFieldKind, KeyBinding, Node, NodeKind, StaticValue, TextSource, decode_node,
    decode_op, encode_node,
};

#[test]
fn text_format_password_codec_and_ssr_redaction() {
    let form_json = r#"{"id":"frm-pw","kind":{"$type":"Form","fields":[{"id":"secret","kind":{"$type":"Text","value":{"$type":"Static","value":"s3cr3t"}},"label":"Secret","required":true,"rule":{"format":"password"}},{"id":"plain","kind":{"$type":"Text"},"label":"Plain"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Save"}}"#;
    let node = decode_node(form_json).expect("decode password form");
    let wire = encode_node(&node);
    assert!(wire.contains(r#""format":"password""#), "{wire}");

    let err = decode_node(
        r#"{"id":"f-bad","kind":{"$type":"Form","fields":[{"id":"p","kind":{"$type":"Text"},"label":"P","rule":{"format":"pin"}}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
    )
    .expect_err("unknown format should fail");
    assert_eq!(err.code, DecodeErrorCode::UnknownDuCase);
    assert_eq!(err.path, "$.kind.fields[0].rule.format");

    let html = render_to_html(&node, &BindingSources::default());
    assert!(html.contains(r#"type="password""#), "{html}");
    assert!(html.contains(r#"autocomplete="off""#), "{html}");
    assert!(html.contains(r#"spellcheck="false""#), "{html}");
    assert!(!html.contains("s3cr3t"), "plaintext leaked in SSR:\n{html}");
}

#[test]
fn box_key_bindings_codec_apply_validate_and_render() {
    let box_json = r#"{"id":"kb-box","kind":{"$type":"Box","children":[{"id":"m1","kind":{"$type":"Markdown","text":"Body"}}],"heading":"Shortcuts","keyBindings":[{"action":{"$type":"Notify","channel":"go","payload":true},"key":"Enter"},{"action":{"$type":"Notify","channel":"cancel","payload":true},"key":"Escape"}],"layout":{"$type":"Auto"},"role":"Section"}}"#;
    let node = decode_node(box_json).expect("decode box keyBindings");
    assert_eq!(encode_node(&node), box_json);
    assert!(validate(&node).is_empty(), "{:?}", validate(&node));

    let empty = decode_node(
        r#"{"id":"b-empty","kind":{"$type":"Box","children":[],"keyBindings":[],"layout":{"$type":"Auto"}}}"#,
    )
    .expect("decode empty keyBindings");
    assert!(!encode_node(&empty).contains("keyBindings"));

    let dup = decode_node(
        r#"{"id":"b-dup","kind":{"$type":"Box","children":[],"keyBindings":[{"action":{"$type":"Chain","ops":[]},"key":"Enter"},{"action":{"$type":"Notify","channel":"x","payload":1},"key":"Enter"}],"layout":{"$type":"Auto"}}}"#,
    )
    .expect_err("duplicate BoxKey should reject");
    assert_eq!(dup.code, DecodeErrorCode::WrongType);
    assert_eq!(dup.path, "$.kind.keyBindings[1].key");

    let unk = decode_node(
        r#"{"id":"b-unk","kind":{"$type":"Box","children":[],"keyBindings":[{"action":{"$type":"Chain","ops":[]},"key":"Spacebar"}],"layout":{"$type":"Auto"}}}"#,
    )
    .expect_err("unknown BoxKey should reject");
    assert_eq!(unk.code, DecodeErrorCode::UnknownDuCase);
    assert_eq!(unk.path, "$.kind.keyBindings[0].key");

    let op_set = decode_op(
        r#"{"$type":"UpdateProp","target":"b-empty","path":"KeyBindings","value":[{"action":{"$type":"Notify","channel":"ok","payload":true},"key":"ArrowDown"}]}"#,
    )
    .expect("decode UpdateProp KeyBindings");
    let after_set = apply(&empty, &op_set).expect("apply UpdateProp KeyBindings");
    assert!(encode_node(&after_set.new_tree).contains(r#""key":"ArrowDown""#));

    let op_clr =
        decode_op(r#"{"$type":"UpdateProp","target":"b-empty","path":"KeyBindings","value":[]}"#)
            .expect("decode clear KeyBindings");
    let after_clr = apply(&after_set.new_tree, &op_clr).expect("apply clear KeyBindings");
    assert!(!encode_node(&after_clr.new_tree).contains("keyBindings"));

    let dup_constructed = Node {
        id: "kb-dup".into(),
        kind: NodeKind::Box(BoxSpec {
            children: vec![],
            heading: None,
            layout: BoxLayout::Auto,
            role: BoxRole::Group,
            keep_together: false,
            break_before: false,
            theme_scope: None,
            key_bindings: vec![
                KeyBinding {
                    action: Action::Chain(vec![]),
                    key: BoxKey::Enter,
                },
                KeyBinding {
                    action: Action::Chain(vec![]),
                    key: BoxKey::Enter,
                },
            ],
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(
        validate(&dup_constructed)
            .iter()
            .any(|f| f.code == "FUARAN204")
    );

    let html = render_to_html(&node, &BindingSources::default());
    assert!(
        html.contains(
            r#"<section class="fuaran-box-section" tabindex="0" data-fuaran-key-bindings="Enter,Escape">"#
        ),
        "{html}"
    );
    assert!(!html.contains("cancel"), "action detail leaked:\n{html}");
    assert!(!html.contains("Notify"), "action detail leaked:\n{html}");
}

#[test]
fn scroll_area_follow_end_codec_apply_and_render() {
    let sa_json = r#"{"id":"sa-pin","kind":{"$type":"ScrollArea","children":[{"id":"m1","kind":{"$type":"Markdown","text":"Line"}}],"followEnd":true,"orientation":"Vertical"}}"#;
    let node = decode_node(sa_json).expect("decode followEnd ScrollArea");
    assert_eq!(encode_node(&node), sa_json);

    let def_sa = decode_node(
        r#"{"id":"sa-def","kind":{"$type":"ScrollArea","children":[],"followEnd":false,"orientation":"Vertical"}}"#,
    )
    .expect("decode default followEnd ScrollArea");
    assert!(!encode_node(&def_sa).contains("followEnd"));

    let bad = decode_node(
        r#"{"id":"sa-bad","kind":{"$type":"ScrollArea","children":[],"followEnd":"yes","orientation":"Vertical"}}"#,
    )
    .expect_err("non-bool followEnd should fail");
    assert_eq!(bad.code, DecodeErrorCode::WrongType);
    assert_eq!(bad.path, "$.kind.followEnd");

    let op_set =
        decode_op(r#"{"$type":"UpdateProp","target":"sa-def","path":"FollowEnd","value":true}"#)
            .expect("decode FollowEnd true");
    let after_set = apply(&def_sa, &op_set).expect("apply FollowEnd true");
    assert!(encode_node(&after_set.new_tree).contains(r#""followEnd":true"#));

    let op_unset =
        decode_op(r#"{"$type":"UpdateProp","target":"sa-def","path":"FollowEnd","value":false}"#)
            .expect("decode FollowEnd false");
    let after_unset = apply(&after_set.new_tree, &op_unset).expect("apply FollowEnd false");
    assert!(!encode_node(&after_unset.new_tree).contains("followEnd"));

    let html_pin = render_to_html(&node, &BindingSources::default());
    assert!(
        html_pin.contains(r#"data-fuaran-follow-end="true""#),
        "{html_pin}"
    );
    let html_def = render_to_html(&def_sa, &BindingSources::default());
    assert!(!html_def.contains("data-fuaran-follow-end"), "{html_def}");
}

#[test]
fn slider_corpus_validate_and_render() {
    let corpus = common::corpus_root();
    for rel in [
        "nodes/form-slider.json",
        "nodes/filters-slider.json",
        "nodes/form-rule-tokens.json",
        "nodes/box-key-bindings-1.json",
        "nodes/scroll-follow-end-1.json",
    ] {
        let raw = std::fs::read_to_string(corpus.join(rel))
            .expect(rel)
            .trim()
            .to_string();
        let node = decode_node(&raw).unwrap_or_else(|e| panic!("decode {rel}: {e:?}"));
        assert_eq!(encode_node(&node), raw, "byte mismatch on {rel}");
        for f in validate(&node) {
            assert!(
                f.severity != Severity::Error
                    && f.code != "FUARAN204"
                    && f.code != "FUARAN205"
                    && f.code != "FUARAN206",
                "unexpected finding on {rel}: {f:?}"
            );
        }
    }

    let oob = decode_node(
        r#"{"id":"frm-sl","kind":{"$type":"Form","fields":[{"id":"gain","kind":{"$type":"Slider","max":100,"min":0,"onChange":"<closure>","step":5,"unit":"dB","value":{"$type":"Static","value":150}},"label":"Gain"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Apply"}}"#,
    )
    .expect("decode oob slider");
    let findings = validate(&oob);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].code, "FUARAN206");

    let html = render_to_html(&oob, &BindingSources::default());
    for want in [
        r#"class="fuaran-field-slider""#,
        r#"type="range""#,
        r#"min="0""#,
        r#"max="100""#,
        r#"step="5""#,
        r#"value="100""#,
        r#"aria-valuemin="0""#,
        r#"aria-valuemax="100""#,
        r#"aria-valuenow="100""#,
        r#"aria-valuetext="100 dB""#,
        r#"data-fuaran-slider-unit="dB""#,
    ] {
        assert!(html.contains(want), "missing {want} in:\n{html}");
    }

    let min_ge_max = decode_node(
        r#"{"id":"f1","kind":{"$type":"Form","fields":[{"id":"s","kind":{"$type":"Slider","max":10,"min":10},"label":"S"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
    )
    .expect_err("min == max should reject");
    assert_eq!(min_ge_max.code, DecodeErrorCode::WrongType);
    assert_eq!(min_ge_max.path, "$.kind.fields[0].kind");

    let bad_step = decode_node(
        r#"{"id":"f2","kind":{"$type":"Form","fields":[{"id":"s","kind":{"$type":"Slider","max":10,"min":0,"step":0},"label":"S"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
    )
    .expect_err("step == 0 should reject");
    assert_eq!(bad_step.code, DecodeErrorCode::WrongType);
    assert_eq!(bad_step.path, "$.kind.fields[0].kind.step");

    let nonfinite_max = decode_node(
        r#"{"id":"f3","kind":{"$type":"Form","fields":[{"id":"s","kind":{"$type":"Slider","max":"NaN","min":0},"label":"S"}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Go"}}"#,
    )
    .expect_err("nonfinite max should reject");
    assert_eq!(nonfinite_max.code, DecodeErrorCode::WrongType);
    assert_eq!(nonfinite_max.path, "$.kind.fields[0].kind.max");

    let bad_constructed = Node {
        id: "fl-bad".into(),
        kind: NodeKind::Filters(vec![FilterSpec {
            name: "cutoff".into(),
            label: TextSource::Literal("Cutoff".into()),
            kind: FormFieldKind::Slider {
                min: 100.0,
                max: 10.0,
                on_change: Some(Closure),
                step: Some(-1.0),
                unit: None,
                value: Binding::Static {
                    value: StaticValue::Ast(JVal::Num(50.0)),
                },
            },
            disabled: None,
        }]),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(
        validate(&bad_constructed)
            .iter()
            .any(|f| f.code == "FUARAN205")
    );

    let _unused = FormField {
        id: "x".into(),
        kind: FormFieldKind::Slider {
            max: 10.0,
            min: 0.0,
            on_change: None,
            step: None,
            unit: None,
            value: Binding::Static {
                value: StaticValue::Ast(JVal::Num(5.0)),
            },
        },
        label: TextSource::Literal("X".into()),
        required: false,
        help: None,
        rule: None,
        affordance: None,
        disabled: None,
    };
}
