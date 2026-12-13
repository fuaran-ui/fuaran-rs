//! Phase 3159 (D78) — orthogonal landmark `BoxRole`, leaf `NodeKind::Divider`,
//! §16 legacy lowering, `UpdateProp`, and `FUARAN199` single-`<main>` validation.

use fuaran_rs::ops::apply;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::render::{BindingSources, project_resolved};
use fuaran_rs::validator::{Severity, validate};
use fuaran_rs::wire::{
    Appearance, BoxRole, DecodeErrorCode, NodeKind, Orientation, SurfaceRole, TextSource,
    decode_node, decode_op, encode_node,
};

#[test]
fn orthogonal_box_roles_honour_every_layout_and_tabs_heading() {
    let cases = [
        ("Group", "div", "fuaran-box-group"),
        ("Section", "section", "fuaran-box-section"),
        ("Main", "main", "fuaran-box-main"),
        ("Navigation", "nav", "fuaran-box-navigation"),
        ("Aside", "aside", "fuaran-box-aside"),
        ("Header", "header", "fuaran-box-header"),
        ("Footer", "footer", "fuaran-box-footer"),
    ];
    for (role, tag, cls) in cases {
        let json = format!(
            r#"{{"id":"b","kind":{{"$type":"Box","children":[],"layout":{{"$type":"Grid","cols":2,"gap":8}},"role":"{role}"}}}}"#
        );
        let node = decode_node(&json).unwrap_or_else(|e| panic!("{role}: {e}"));
        let html = render_to_html(&node, &BindingSources::default());
        assert!(
            html.contains(&format!("<{tag} class=\"{cls} fuaran-layout-grid\"")),
            "{role} grid html: {html}"
        );
        assert!(html.contains("grid-template-columns:repeat(2, 1fr);gap:8px"));

        if role == "Group" {
            assert!(!encode_node(&node).contains(r#""role""#));
        } else {
            assert!(encode_node(&node).contains(&format!(r#""role":"{role}""#)));
        }
    }

    let tabs_json = r#"{"id":"tabs","kind":{"$type":"Tabs","activeIndex":{"$type":"Static","value":0},"children":[{"id":"p1","kind":{"$type":"Box","children":[],"heading":"First Section","layout":{"$type":"Flex","direction":"Vertical"},"role":"Section"}},{"id":"p2","kind":{"$type":"Box","children":[],"heading":"Second Group","layout":{"$type":"Flex","direction":"Vertical"}}}]}}"#;
    let tabs_html = render_to_html(
        &decode_node(tabs_json).expect("tabs decode"),
        &BindingSources::default(),
    );
    assert!(tabs_html.contains("First Section"));
    assert!(tabs_html.contains("Second Group"));
}

#[test]
fn divider_leaf_round_trips_renders_projects_and_mutates() {
    let plain = decode_node(r#"{"id":"d1","kind":{"$type":"Divider"}}"#).expect("plain divider");
    assert_eq!(
        encode_node(&plain),
        r#"{"id":"d1","kind":{"$type":"Divider"}}"#
    );
    let plain_html = render_to_html(&plain, &BindingSources::default());
    assert!(plain_html.contains(r#"<hr class="fuaran-divider fuaran-divider-horizontal" />"#));
    assert!(plain_html.contains("fuaran-kind-divider"));

    let vertical_labelled = decode_node(
        r#"{"id":"d2","kind":{"$type":"Divider","label":{"$type":"Bound","binding":{"$type":"State","key":"sep","defaultValue":"OR"}},"orientation":"Vertical"}}"#,
    )
    .expect("labelled divider");
    let sources = BindingSources {
        state: [(
            "sep".to_string(),
            fuaran_rs::canonical::JVal::Str("AND".into()),
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    };
    let v_html = render_to_html(&vertical_labelled, &sources);
    assert!(v_html.contains("fuaran-divider-labelled fuaran-divider-vertical"));
    assert!(v_html.contains(r#"aria-orientation="vertical""#));
    assert!(v_html.contains(r#"<span class="fuaran-divider-label">AND</span>"#));

    let bound_div = decode_node(
        r#"{"id":"d3","kind":{"$type":"Divider","label":{"$type":"Bound","binding":{"$type":"Transform","pipeline":[{"$type":"limit","n":1}],"source":{"columns":{"v":["MID"]},"schema":[{"name":"v","type":"string"}]}}}}}"#,
    )
    .expect("bound divider");
    let projected = project_resolved(&BindingSources::default(), &bound_div);
    assert!(
        matches!(
            &projected.kind,
            NodeKind::Divider(d) if matches!(&d.label, Some(TextSource::Literal(s)) if s == "MID")
        ),
        "projected divider: {projected:?}"
    );

    let set_label =
        decode_op(r#"{"$type":"UpdateProp","path":"Label","target":"d1","value":"Section Break"}"#)
            .expect("label op");
    let set_orient = decode_op(
        r#"{"$type":"UpdateProp","path":"Orientation","target":"d1","value":"Vertical"}"#,
    )
    .expect("orientation op");
    let mut tree = apply(&plain, &set_label).expect("apply label").new_tree;
    tree = apply(&tree, &set_orient)
        .expect("apply orientation")
        .new_tree;
    assert_eq!(
        tree.kind,
        NodeKind::Divider(fuaran_rs::wire::DividerSpec {
            label: Some(TextSource::Literal("Section Break".into())),
            orientation: Orientation::Vertical,
        })
    );
}

#[test]
fn section_16_legacy_box_roles_lower_unconditionally_while_update_prop_stays_strict() {
    let card = decode_node(
        r#"{"id":"c1","kind":{"$type":"Box","children":[],"layout":{"$type":"Flex","direction":"Vertical"},"role":"Card"},"zzzExtra":42}"#,
    )
    .expect("legacy card");
    assert!(matches!(&card.kind, NodeKind::Box(b) if b.role == BoxRole::Section));
    assert_eq!(card.style.surface, SurfaceRole::Region);
    assert_eq!(card.style.appearance, Appearance::Outline);
    assert_eq!(card.kept_members.len(), 1);
    assert!(encode_node(&card).contains(r#""zzzExtra":42"#));

    let dash = decode_node(
        r#"{"id":"dash","kind":{"$type":"Box","children":[],"layout":{"$type":"Flex","direction":"Vertical"},"role":"Dashboard"}}"#,
    )
    .expect("legacy dashboard");
    assert!(matches!(
        &dash.kind,
        NodeKind::Box(b) if b.role == BoxRole::Section && b.layout == fuaran_rs::wire::BoxLayout::Auto
    ));
    assert!(dash.kept_members.is_empty());

    let err = decode_node(
        r#"{"id":"bad-sep","kind":{"$type":"Box","children":[{"id":"k","kind":{"$type":"Text","text":"x"}}],"layout":{"$type":"Flex","direction":"Vertical"},"role":"Separator"}}"#,
    )
    .expect_err("non-empty Separator must be refused");
    assert_eq!(err.code, DecodeErrorCode::WrongType);
    assert_eq!(err.path, "$.kind.children");

    let role_op =
        decode_op(r#"{"$type":"UpdateProp","path":"Role","target":"dash","value":"Card"}"#)
            .expect("op parses");
    assert!(
        apply(&dash, &role_op).is_err(),
        "UpdateProp Box.Role must stay strictly 7-case and refuse legacy 'Card'"
    );
}

#[test]
fn fuaran199_enforces_single_non_hidden_main_per_mount_scope() {
    let ok_tree = decode_node(
        r#"{
            "id":"root","kind":{"$type":"Box","layout":{"$type":"Auto"},"children":[
                {"id":"m1","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}},
                {"id":"m-vis-off","visible":{"$type":"Static","value":false},"kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}},
                {"id":"m-a11y-off","accessibility":{"hidden":true},"kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}},
                {"id":"guest","kind":{"$type":"Mount","scopeId":"s1","capabilities":[],"channel":{"direction":"OutOnly"},"inputs":{"slot":{"$type":"SlotArg","tree":{"id":"guest-main","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}}}}}}
            ]}
        }"#,
    )
    .expect("valid main tree");
    let ok_199: Vec<_> = validate(&ok_tree)
        .into_iter()
        .filter(|f| f.code == "FUARAN199")
        .collect();
    assert!(ok_199.is_empty(), "unexpected FUARAN199: {ok_199:?}");

    let dup = decode_node(
        r#"{"id":"r","kind":{"$type":"Box","layout":{"$type":"Auto"},"children":[
            {"id":"m1","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}},
            {"id":"m2","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}}
        ]}}"#,
    )
    .expect("dup tree");
    let dup_199: Vec<_> = validate(&dup)
        .into_iter()
        .filter(|f| f.code == "FUARAN199" && f.severity == Severity::Error)
        .collect();
    assert_eq!(dup_199.len(), 1);
    assert_eq!(dup_199[0].node_id, "m2");

    let nested = decode_node(
        r#"{"id":"outer","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[
            {"id":"inner","kind":{"$type":"Box","role":"Main","layout":{"$type":"Auto"},"children":[]}}
        ]}}"#,
    )
    .expect("nested tree");
    let nested_199: Vec<_> = validate(&nested)
        .into_iter()
        .filter(|f| f.code == "FUARAN199" && f.severity == Severity::Error)
        .collect();
    assert_eq!(nested_199.len(), 1);
    assert_eq!(nested_199[0].node_id, "inner");
}

#[test]
fn d79_retired_spec_fields_lower_unconditionally_onto_node_style_and_render() {
    let cases = [
        (
            r#"{"id":"b1","kind":{"$type":"Badge","label":"Beta","variant":"Neutral"}}"#,
            r#"{"id":"b1","kind":{"$type":"Badge","label":"Beta"},"style":{"tone":"Subdued"}}"#,
            "fuaran-badge-neutral",
        ),
        (
            r#"{"id":"b2","kind":{"$type":"Badge","label":"Beta","variant":"Default"}}"#,
            r#"{"id":"b2","kind":{"$type":"Badge","label":"Beta"},"style":{"tone":"Subdued"}}"#,
            "fuaran-badge-neutral",
        ),
        (
            r#"{"id":"b3","kind":{"$type":"Badge","label":"Beta","variant":"Danger"}}"#,
            r#"{"id":"b3","kind":{"$type":"Badge","label":"Beta"},"style":{"tone":"Critical"}}"#,
            "fuaran-badge-critical",
        ),
        (
            r#"{"id":"btn1","kind":{"$type":"Button","label":"Save","onClick":{"$type":"Dispatch"},"variant":"Primary"}}"#,
            r#"{"id":"btn1","kind":{"$type":"Button","label":"Save","onClick":{"$type":"Dispatch"}},"style":{"appearance":"Solid","tone":"Brand"}}"#,
            "fuaran-button-primary",
        ),
        (
            r#"{"id":"btn2","kind":{"$type":"Button","label":"Del","onClick":{"$type":"Dispatch"},"variant":"Danger"}}"#,
            r#"{"id":"btn2","kind":{"$type":"Button","label":"Del","onClick":{"$type":"Dispatch"}},"style":{"appearance":"Solid","tone":"Critical"}}"#,
            "fuaran-button-destructive",
        ),
        (
            r#"{"id":"btn3","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Dispatch"},"variant":"Tertiary"}}"#,
            r#"{"id":"btn3","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Dispatch"}},"style":{"appearance":"Plain","tone":"Brand"}}"#,
            "fuaran-button-tertiary",
        ),
        (
            r#"{"id":"btn4","kind":{"$type":"Button","label":"Cancel","onClick":{"$type":"Dispatch"},"variant":"Secondary"}}"#,
            r#"{"id":"btn4","kind":{"$type":"Button","label":"Cancel","onClick":{"$type":"Dispatch"}},"style":{"appearance":"Outline"}}"#,
            "fuaran-button-secondary",
        ),
        (
            r#"{"id":"h1","kind":{"$type":"Heading","level":2,"text":"Kicker","variant":"Eyebrow"}}"#,
            r#"{"id":"h1","kind":{"$type":"Heading","level":2,"text":"Kicker"},"style":{"role":"Eyebrow"}}"#,
            "fuaran-heading-eyebrow",
        ),
        (
            r#"{"id":"h2","kind":{"$type":"Heading","level":2,"text":"Sub","variant":"Caption"}}"#,
            r#"{"id":"h2","kind":{"$type":"Heading","level":2,"text":"Sub"},"style":{"role":"Caption"}}"#,
            "fuaran-heading-caption",
        ),
        (
            r#"{"id":"h3","kind":{"$type":"Heading","level":2,"text":"Intro","variant":"Lead"}}"#,
            r#"{"id":"h3","kind":{"$type":"Heading","level":2,"text":"Intro"},"style":{"role":"Lede"}}"#,
            "fuaran-heading-lead",
        ),
        (
            r#"{"id":"h4","kind":{"$type":"Heading","level":2,"text":"Std","variant":"Default"}}"#,
            r#"{"id":"h4","kind":{"$type":"Heading","level":2,"text":"Std"}}"#,
            "fuaran-heading\"",
        ),
        (
            r#"{"id":"m1","kind":{"$type":"Metric","emphasis":"Loud","label":"Rev","tone":"Brand","value":{"$type":"Static","value":1},"weight":"Spacious"}}"#,
            r#"{"id":"m1","kind":{"$type":"Metric","label":"Rev","value":{"$type":"Static","value":1}},"style":{"emphasis":"Loud","tone":"Brand","weight":"Spacious"}}"#,
            "fuaran-metric-brand",
        ),
        (
            r#"{"id":"f1","kind":{"$type":"Fact","emphasis":true,"label":"K","tone":"Warning","value":"V"}}"#,
            r#"{"id":"f1","kind":{"$type":"Fact","label":"K","value":"V"},"style":{"emphasis":"Loud","tone":"Warning"}}"#,
            "fuaran-fact-warning fuaran-fact-emphasis",
        ),
        (
            r#"{"id":"l1","kind":{"$type":"LabelValueRow","emphasis":true,"label":"K","value":{"$type":"Static","value":1}}}"#,
            r#"{"id":"l1","kind":{"$type":"LabelValueRow","label":"K","value":{"$type":"Static","value":1}},"style":{"emphasis":"Loud"}}"#,
            "fuaran-label-value-row-emphasis",
        ),
        (
            r#"{"id":"c1","kind":{"$type":"Callout","body":"B","tone":"Critical"}}"#,
            r#"{"id":"c1","kind":{"$type":"Callout","body":"B"},"style":{"tone":"Critical"}}"#,
            "fuaran-callout-critical",
        ),
        (
            r#"{"id":"t1","kind":{"$type":"Toast","message":"M","open":true,"tone":"Success"}}"#,
            r#"{"id":"t1","kind":{"$type":"Toast","message":"M","open":{"$type":"Static","value":true}},"style":{"tone":"Success"}}"#,
            "fuaran-toast-success",
        ),
        (
            r#"{"id":"p1","kind":{"$type":"Progress","fraction":{"$type":"Static","value":0.5},"tone":"Info"}}"#,
            r#"{"id":"p1","kind":{"$type":"Progress","fraction":{"$type":"Static","value":0.5}},"style":{"tone":"Info"}}"#,
            "fuaran-progress-info",
        ),
        (
            r#"{"id":"i1","kind":{"$type":"Icon","icon":"star","tone":"Brand"}}"#,
            r#"{"id":"i1","kind":{"$type":"Icon","icon":"star"},"style":{"tone":"Brand"}}"#,
            "fuaran-icon-brand",
        ),
        (
            r#"{"id":"mix","kind":{"$type":"Badge","label":"X","variant":"Danger"},"style":{"tone":"Success"}}"#,
            r#"{"id":"mix","kind":{"$type":"Badge","label":"X"},"style":{"tone":"Success"}}"#,
            "fuaran-badge-success",
        ),
        (
            r#"{"id":"mix-btn","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Dispatch"},"variant":"Primary"},"style":{"tone":"Warning"}}"#,
            r#"{"id":"mix-btn","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Dispatch"}},"style":{"appearance":"Solid","tone":"Warning"}}"#,
            "fuaran-button-primary",
        ),
    ];

    for (raw, want_wire, want_html) in cases {
        let node = decode_node(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert!(
            node.kept_members.is_empty(),
            "{raw} leaked keptMembers: {:?}",
            node.kept_members
        );
        assert_eq!(encode_node(&node), want_wire, "{raw}");
        let html = render_to_html(&node, &BindingSources::default());
        assert!(
            html.contains(want_html),
            "{raw} expected {want_html:?} in {html}"
        );
    }

    let bad_btn = decode_node(
        r#"{"id":"bad","kind":{"$type":"Button","label":"X","onClick":{"$type":"Dispatch"},"variant":"Bogus"}}"#,
    )
    .expect_err("invalid legacy Button.variant must refuse");
    assert_eq!(bad_btn.path, "$.kind.variant");

    let bad_fact = decode_node(
        r#"{"id":"bad","kind":{"$type":"Fact","emphasis":42,"label":"K","value":"V"}}"#,
    )
    .expect_err("invalid legacy Fact.emphasis must refuse");
    assert_eq!(bad_fact.path, "$.kind.emphasis");
}
