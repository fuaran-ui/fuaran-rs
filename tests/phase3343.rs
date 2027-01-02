//! Phase 3343 — Mount theme-scope boundary isolation and portalled-overlay lexical inheritance.

use fuaran_rs::render::BindingSources;
use fuaran_rs::render::server::render_to_html;
use fuaran_rs::wire::decode_node;

#[test]
fn synced_css_declares_mount_isolation_and_reanchor_rules() {
    let css = include_str!("../css/fuaran.css");
    assert!(css.contains(".fuaran-mount-boundary {"));
    assert!(css.contains("isolation: isolate;"));
    assert!(css.contains(".fuaran-mount-boundary:not([data-fuaran-theme-inherit=\"true\"]),"));
    assert!(css.contains("--fuaran-surface-bg: var(--fuaran-root-surface-bg, #ffffff);"));
}

#[test]
fn mount_reanchors_inside_box_theme_scope_and_stays_clean_standalone() {
    let standalone = decode_node(
        r#"{"id":"m0","kind":{"$type":"Mount","scopeId":"guest-a","channel":{"direction":"OutOnly"},"capabilities":[]}}"#,
    )
    .expect("standalone Mount should decode");
    let standalone_html = render_to_html(&standalone, &BindingSources::default());
    assert!(standalone_html.contains("fuaran-mount-placeholder"));
    assert!(!standalone_html.contains("style="), "{standalone_html}");

    let scoped = decode_node(
        r##"{"id":"host-box","kind":{"$type":"Box","layout":{"$type":"Auto"},"themeScope":{"--fuaran-surface-bg":"#111827","--fuaran-color-primary":"#0f766e"},"children":[{"id":"m1","kind":{"$type":"Mount","scopeId":"guest-b","channel":{"direction":"OutOnly"},"capabilities":[]}}]}}"##,
    )
    .expect("scoped Mount should decode");
    let html = render_to_html(&scoped, &BindingSources::default());
    let idx = html
        .find("fuaran-mount-placeholder")
        .expect("mount placeholder rendered");
    let tag_end = html[idx..].find('>').expect("closing bracket");
    let mount_tag = &html[idx..idx + tag_end + 1];
    assert!(
        mount_tag.contains("--fuaran-color-primary:initial"),
        "{mount_tag}"
    );
    assert!(
        mount_tag.contains("--fuaran-surface-bg:var(--fuaran-root-surface-bg, #ffffff)"),
        "{mount_tag}"
    );
}

#[test]
fn modal_and_popover_forward_merged_nested_lexical_theme_scope() {
    let tree = decode_node(
        r##"{"id":"outer","kind":{"$type":"Box","layout":{"$type":"Auto"},"themeScope":{"--fuaran-surface-bg":"#111827","--fuaran-color-primary":"#0f766e"},"children":[{"id":"inner","kind":{"$type":"Box","layout":{"$type":"Auto"},"themeScope":{"--fuaran-color-primary":"#be123c"},"children":[{"id":"dlg-1","kind":{"$type":"Modal","open":{"$type":"Static","value":true},"modality":"Modal","dismissable":true,"children":[]}},{"id":"pop-1","kind":{"$type":"Modal","open":{"$type":"Static","value":true},"modality":"Popover","anchor":"btn-1","dismissable":true,"children":[]}}]}}]}}"##,
    )
    .expect("tree should decode");
    let html = render_to_html(&tree, &BindingSources::default());
    let expected = r##"style="--fuaran-color-primary:#be123c;--fuaran-surface-bg:#111827""##;

    let m_idx = html
        .find("fuaran-modal-overlay")
        .expect("modal overlay rendered");
    let m_tag = &html[m_idx..m_idx + html[m_idx..].find('>').unwrap() + 1];
    assert!(m_tag.contains(expected), "{m_tag}");

    let p_idx = html.find("fuaran-popover\"").expect("popover rendered");
    let p_tag = &html[p_idx..p_idx + html[p_idx..].find('>').unwrap() + 1];
    assert!(p_tag.contains(expected), "{p_tag}");
}
