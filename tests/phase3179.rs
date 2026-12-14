//! Phase 3179 (D80) — sandboxed inline-document `Embed.srcDoc` and container-scoped `Box.themeScope`.

use fuaran_rs::limits::MAX_STRING_LENGTH;
use fuaran_rs::ops::apply;
use fuaran_rs::render::BindingSources;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::validator::validate;
use fuaran_rs::wire::{
    BoxLayout, BoxRole, BoxSpec, DecodeErrorCode, EmbedPermission, EmbedSpec, ImageAspect, Node,
    NodeKind, TextSource, decode_node, decode_op, encode_node,
};

#[test]
fn embed_src_doc_codec_roundtrip_and_xor_refusals() {
    let inline_json =
        r#"{"id":"e1","kind":{"$type":"Embed","srcDoc":"<p>Hello</p>","title":"Inline"}}"#;
    let node = decode_node(inline_json).expect("inline Embed should decode");
    let encoded = encode_node(&node);
    assert!(encoded.contains(r#""srcDoc":"<p>Hello</p>""#), "{encoded}");
    assert!(!encoded.contains(r#""src":"#), "{encoded}");

    let both = decode_node(
        r#"{"id":"e2","kind":{"$type":"Embed","src":{"$type":"Static","value":"https://example.com"},"srcDoc":"<p>x</p>","title":"Both"}}"#,
    )
    .expect_err("both src and srcDoc must refuse");
    assert_eq!(both.code, DecodeErrorCode::WrongType);
    assert_eq!(both.path, "$.kind.srcDoc");

    let neither = decode_node(r#"{"id":"e3","kind":{"$type":"Embed","title":"Neither"}}"#)
        .expect_err("neither src nor srcDoc must refuse");
    assert_eq!(neither.code, DecodeErrorCode::MissingField);
    assert_eq!(neither.path, "$.kind.src");

    let non_string =
        decode_node(r#"{"id":"e4","kind":{"$type":"Embed","srcDoc":123,"title":"BadType"}}"#)
            .expect_err("non-string srcDoc must refuse");
    assert_eq!(non_string.code, DecodeErrorCode::WrongType);
    assert_eq!(non_string.path, "$.kind.srcDoc");

    let huge = format!(
        r#"{{"id":"e5","kind":{{"$type":"Embed","srcDoc":"{}","title":"Huge"}}}}"#,
        "a".repeat(MAX_STRING_LENGTH + 1)
    );
    let over_limit = decode_node(&huge).expect_err("over MaxStringLength must refuse");
    assert_eq!(over_limit.code, DecodeErrorCode::LimitExceeded);
}

#[test]
fn box_theme_scope_codec_and_grammar_refusals() {
    let valid = decode_node(
        r##"{"id":"b1","kind":{"$type":"Box","children":[],"layout":{"$type":"Auto"},"themeScope":{"--fuaran-accent":"#1d4ed8","--fuaran-bg":"#ffffff"}}}"##,
    )
    .expect("valid themeScope decodes");
    let encoded = encode_node(&valid);
    assert!(
        encoded.contains(r##""themeScope":{"--fuaran-accent":"#1d4ed8","--fuaran-bg":"#ffffff"}"##),
        "{encoded}"
    );

    let bad_key = decode_node(
        r#"{"id":"b2","kind":{"$type":"Box","children":[],"layout":{"$type":"Auto"},"themeScope":{"--evil":"red"}}}"#,
    )
    .expect_err("bad custom property prefix must refuse");
    assert_eq!(bad_key.code, DecodeErrorCode::WrongType);
    assert_eq!(bad_key.path, "$.kind.themeScope.--evil");

    let bad_val = decode_node(
        r#"{"id":"b3","kind":{"$type":"Box","children":[],"layout":{"$type":"Auto"},"themeScope":{"--fuaran-accent":"red;background:url(https://evil.example)"}}}"#,
    )
    .expect_err("unsafe CSS themeScope value must refuse");
    assert_eq!(bad_val.code, DecodeErrorCode::WrongType);
    assert_eq!(bad_val.path, "$.kind.themeScope.--fuaran-accent");

    let empty_val = decode_node(
        r#"{"id":"b4","kind":{"$type":"Box","children":[],"layout":{"$type":"Auto"},"themeScope":{"--fuaran-accent":"   "}}}"#,
    )
    .expect_err("whitespace themeScope value must refuse");
    assert_eq!(empty_val.code, DecodeErrorCode::WrongType);
    assert_eq!(empty_val.path, "$.kind.themeScope.--fuaran-accent");
}

#[test]
fn apply_embed_source_toggle_and_box_theme_scope() {
    let base = decode_node(
        r#"{"id":"e","kind":{"$type":"Embed","src":{"$type":"Static","value":"https://example.com"},"title":"Frame"}}"#,
    )
    .expect("base embed");

    let op_doc =
        decode_op(r#"{"$type":"UpdateProp","target":"e","path":"SrcDoc","value":"<p>Inline</p>"}"#)
            .expect("op SrcDoc");
    let after_doc = apply(&base, &op_doc).expect("apply SrcDoc");
    let doc_wire = encode_node(&after_doc.new_tree);
    assert!(
        doc_wire.contains(r#""srcDoc":"<p>Inline</p>""#),
        "{doc_wire}"
    );
    assert!(!doc_wire.contains(r#""src":"#), "{doc_wire}");

    let op_src = decode_op(
        r#"{"$type":"UpdateProp","target":"e","path":"Src","value":"https://example.org"}"#,
    )
    .expect("op Src");
    let after_src = apply(&after_doc.new_tree, &op_src).expect("apply Src");
    let src_wire = encode_node(&after_src.new_tree);
    assert!(
        src_wire.contains(r#""value":"https://example.org""#),
        "{src_wire}"
    );
    assert!(!src_wire.contains(r#""srcDoc""#), "{src_wire}");

    let op_rebind = decode_op(
        r#"{"$type":"ReplaceBinding","target":"e","slot":"Src","binding":{"$type":"Static","value":"https://example.net"}}"#,
    )
    .expect("op ReplaceBinding");
    let after_rebind = apply(&after_doc.new_tree, &op_rebind).expect("apply ReplaceBinding");
    let rebind_wire = encode_node(&after_rebind.new_tree);
    assert!(
        rebind_wire.contains(r#""value":"https://example.net""#),
        "{rebind_wire}"
    );
    assert!(!rebind_wire.contains(r#""srcDoc""#), "{rebind_wire}");

    let box_base =
        decode_node(r#"{"id":"b","kind":{"$type":"Box","children":[],"layout":{"$type":"Auto"}}}"#)
            .expect("base box");
    let op_theme = decode_op(
        r##"{"$type":"UpdateProp","target":"b","path":"ThemeScope","value":{"--fuaran-accent":"#0f766e"}}"##,
    )
    .expect("op ThemeScope");
    let after_theme = apply(&box_base, &op_theme).expect("apply ThemeScope");
    let theme_wire = encode_node(&after_theme.new_tree);
    assert!(
        theme_wire.contains(r##""--fuaran-accent":"#0f766e""##),
        "{theme_wire}"
    );
}

#[test]
fn validator_rules_fuaran200_to_203() {
    let valid_embed = decode_node(
        r#"{"id":"e-ok","kind":{"$type":"Embed","srcDoc":"<p>Hello</p>","title":"Inline"}}"#,
    )
    .expect("valid inline embed");
    assert!(validate(&valid_embed).is_empty());

    let both_embed = Node {
        id: "e-both".into(),
        kind: NodeKind::Embed(EmbedSpec {
            aspect_ratio: ImageAspect::Natural,
            permissions: vec![],
            src: Some(fuaran_rs::wire::Binding::Static {
                value: fuaran_rs::wire::StaticValue::Ast(fuaran_rs::canonical::JVal::Str(
                    "https://example.com".into(),
                )),
            }),
            src_doc: Some("<p>x</p>".into()),
            title: TextSource::Literal("Both".into()),
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(validate(&both_embed).iter().any(|f| f.code == "FUARAN200"));

    let neither_embed = Node {
        id: "e-none".into(),
        kind: NodeKind::Embed(EmbedSpec {
            aspect_ratio: ImageAspect::Natural,
            permissions: vec![],
            src: None,
            src_doc: None,
            title: TextSource::Literal("Neither".into()),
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
        validate(&neither_embed)
            .iter()
            .any(|f| f.code == "FUARAN200")
    );

    let perm_embed = Node {
        id: "e-perm".into(),
        kind: NodeKind::Embed(EmbedSpec {
            aspect_ratio: ImageAspect::Natural,
            permissions: vec![EmbedPermission::AllowScripts],
            src: None,
            src_doc: Some("<p>Hi</p>".into()),
            title: TextSource::Literal("Perms".into()),
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(validate(&perm_embed).iter().any(|f| f.code == "FUARAN201"));

    for payload in [
        "<script>alert(1)</script>",
        r#"<div onclick="alert(1)">x</div>"#,
        r#"<a href="javascript:alert(1)">x</a>"#,
        r#"<a href="vbscript:msgbox(1)">x</a>"#,
    ] {
        let unsafe_embed = Node {
            id: "e-bad".into(),
            kind: NodeKind::Embed(EmbedSpec {
                aspect_ratio: ImageAspect::Natural,
                permissions: vec![],
                src: None,
                src_doc: Some(payload.into()),
                title: TextSource::Literal("Unsafe".into()),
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
            validate(&unsafe_embed)
                .iter()
                .any(|f| f.code == "FUARAN202"),
            "{payload}"
        );
    }

    let bad_key_box = Node {
        id: "b-key".into(),
        kind: NodeKind::Box(BoxSpec {
            children: vec![],
            heading: None,
            layout: BoxLayout::Auto,
            role: BoxRole::Group,
            keep_together: false,
            break_before: false,
            theme_scope: Some(vec![("--evil".into(), "red".into())]),
            key_bindings: vec![],
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(validate(&bad_key_box).iter().any(|f| f.code == "FUARAN203"));

    let bad_val_box = Node {
        id: "b-val".into(),
        kind: NodeKind::Box(BoxSpec {
            children: vec![],
            heading: None,
            layout: BoxLayout::Auto,
            role: BoxRole::Group,
            keep_together: false,
            break_before: false,
            theme_scope: Some(vec![("--fuaran-a".into(), "1px;color:red".into())]),
            key_bindings: vec![],
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    assert!(validate(&bad_val_box).iter().any(|f| f.code == "FUARAN203"));
}

#[test]
fn render_inline_embed_and_box_theme_scope() {
    let tampered_embed = Node {
        id: "e1".into(),
        kind: NodeKind::Embed(EmbedSpec {
            aspect_ratio: ImageAspect::Natural,
            permissions: vec![
                EmbedPermission::AllowScripts,
                EmbedPermission::AllowSameOrigin,
                EmbedPermission::AllowFullscreen,
            ],
            src: None,
            src_doc: Some(
                r#"<p onclick="evil()">Hi</p><scr<script></script>ipt>bad()</script>"#.into(),
            ),
            title: TextSource::Literal("Preview".into()),
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    let embed_html = render_to_html(&tampered_embed, &BindingSources::default());
    assert!(embed_html.contains(r#"sandbox="""#), "{embed_html}");
    assert!(embed_html.contains(r#"loading="lazy""#), "{embed_html}");
    assert!(
        embed_html.contains(r#"referrerpolicy="strict-origin-when-cross-origin""#),
        "{embed_html}"
    );
    assert!(embed_html.contains(r#"srcdoc=""#), "{embed_html}");
    assert!(embed_html.contains("Hi"), "{embed_html}");
    assert!(!embed_html.contains("src="), "{embed_html}");
    assert!(!embed_html.contains("allow="), "{embed_html}");
    assert!(!embed_html.contains("onclick"), "{embed_html}");
    assert!(!embed_html.contains("&lt;script"), "{embed_html}");
    assert!(!embed_html.contains("bad()"), "{embed_html}");

    let unheaded = Node {
        id: "u1".into(),
        kind: NodeKind::Box(BoxSpec {
            children: vec![],
            heading: None,
            layout: BoxLayout::Flex {
                direction: fuaran_rs::wire::Orientation::Vertical,
                gap: Some(8),
                wrap: false,
            },
            role: BoxRole::Group,
            keep_together: false,
            break_before: false,
            theme_scope: Some(vec![
                ("--fuaran-z".into(), "2px".into()),
                ("--fuaran-a".into(), "#114488".into()),
            ]),
            key_bindings: vec![],
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    let unheaded_html = render_to_html(&unheaded, &BindingSources::default());
    assert!(
        unheaded_html.contains(r##"style="--fuaran-a:#114488;--fuaran-z:2px;gap:8px""##),
        "{unheaded_html}"
    );

    let tree = decode_node(
        r##"{"id":"root","kind":{"$type":"Box","children":[{"id":"c1","kind":{"$type":"Box","children":[{"id":"m2","kind":{"$type":"Markdown","text":"Body"}}],"heading":"Head","layout":{"$type":"Auto"},"role":"Section","themeScope":{"--fuaran-accent":"#1d4ed8"}}},{"id":"sibling","kind":{"$type":"Markdown","text":"Outside"}}],"layout":{"$type":"Auto"}}}"##,
    )
    .expect("headed tree decodes");
    let tree_html = render_to_html(&tree, &BindingSources::default());
    assert!(
        tree_html
            .contains(r##"<section class="fuaran-box-section" style="--fuaran-accent:#1d4ed8">"##),
        "{tree_html}"
    );
    let sib_idx = tree_html
        .find(r#"data-fuaran-node-id="sibling""#)
        .expect("sibling present");
    assert!(
        !tree_html[sib_idx..].contains("--fuaran-accent"),
        "{tree_html}"
    );

    let tampered_box = Node {
        id: "b-bad".into(),
        kind: NodeKind::Box(BoxSpec {
            children: vec![],
            heading: None,
            layout: BoxLayout::Auto,
            role: BoxRole::Group,
            keep_together: false,
            break_before: false,
            theme_scope: Some(vec![
                ("--evil".into(), "red".into()),
                ("--fuaran-ok".into(), "#0f766e".into()),
            ]),
            key_bindings: vec![],
        }),
        state: Default::default(),
        style: Default::default(),
        accessibility: None,
        tooltip: None,
        visible: None,
        fallback: None,
        kept_members: Default::default(),
    };
    let bad_html = render_to_html(&tampered_box, &BindingSources::default());
    assert!(
        bad_html.contains(r#"data-fuaran-css-refused="themeScope""#),
        "{bad_html}"
    );
    assert!(!bad_html.contains("--evil"), "{bad_html}");
    assert!(bad_html.contains("--fuaran-ok:#0f766e"), "{bad_html}");
}
