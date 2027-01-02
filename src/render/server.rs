//! The pure-string server-HTML renderer: walks a typed [`Node`] tree and emits
//! a body-fragment HTML string carrying the reference `fuaran-*` class
//! vocabulary — styled byte-for-byte by the shared reference stylesheet
//! (`css/fuaran.css`, a byte-copy of the reference artefact) and structured to
//! hydrate cleanly against a conformant client renderer.
//!
//! Server semantics (no client runtime, no dispatch):
//! - interactivity renders INERT — a Button is a real `<button>`, dead until
//!   hydration; no event handlers are emitted;
//! - a Link renders a real, sanitised `<a href>` — the crawlable no-JS path;
//! - bindings resolve server-side: `Static` to its value, the store-backed
//!   cases from host-supplied [`BindingSources`], the rest to the loading slot
//!   or the em-dash placeholder;
//! - client-library visualisations (Chart / Map) render a deterministic
//!   labelled placeholder, never a blank;
//! - `Custom` renders the inert labelled placeholder (no registry seam);
//! - closure-bearing slots render their decoded-placeholder behaviour — this
//!   host renders decoded trees, where every closure is already a sentinel.
//!
//! **Islands (partial hydration).** [`render_with_islands`] emits the page
//! statically, wraps each designated island subtree in a
//! `<div data-fuaran-island="<id>">` boundary, and appends one
//! `<script type="application/json" id="fuaran-hydrate-island-<id>">` payload
//! per island carrying that subtree's canonical wire JSON. Zero islands ⇒ no
//! wrapper, no script — byte-identical to [`render_to_html`]. Islands are
//! designated by node id (this host's `ExtraAttributes` hatch is wire-omitted
//! by design, so the marker is an explicit render-call argument).
//!
//! The host owns the document shell (`<html>` / `<head>` / the `<link>` to the
//! reference CSS); this renderer emits the body fragment.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use crate::canonical::JVal;
use crate::core::{text_case, transform::compare_text};
use crate::ops::children::{Reach, children, map_children};
use crate::wire::{
    Action, Binding, BoxLayout, BoxSpec, CellFormat, CellKindErased, ChartSpec, ColumnErased,
    DisclosureSpec, DividerSpec, EmbedPermission, FilterSpec, FormField, FormFieldKind, FormSpec,
    GridSpec, ImageAspect, ImageFit, ImageLoading, ImageVariant, MapSpec, MathDisplay, MediaKind,
    ModalSpec, ModalityKind, Node, NodeKind, Orientation, ScrollAreaSpec, ScrollOrientation,
    SelectSpec, SrcSetEntry, StateBehaviour, StaticRows, StaticValue, SwitchCondition, TabsSpec,
    TextDirection, TextFormat, TextSource, ToneVariant, TrackKind, TreeItem, TreeSpec, encode_node,
};
use crate::wire::{CurveMethod, RangePair};

use super::bindings::{
    BindingSources, EM_DASH, NumberResolution, Resolution, ResolvedRows, Value,
    accessibility_attributes, display_number, format_number, render_text, resolve,
    resolve_float_ends, resolve_float_seq, resolve_number, resolve_options, resolve_rows,
    resolve_scalar_number, resolve_string_ends, static_display_string, try_bool, try_number,
    try_scalar_bool, try_scalar_number, try_string,
};
use super::class_names::{
    badge_variant_var, box_role_tag_and_class, button_variant_var, grid_row_interactive_class,
    heading_variant_suffix, icon_size_class, node_class_name, sanitise_class_fragment, tone_var,
    trend_sentiment,
};
use super::egress::{
    EgressClass, EgressPolicy, deny_non_local_egress, sanitize_embed_src_for_egress,
    sanitize_url_for_egress,
};
use super::html::{
    Attr, AttrVal, el, entity_encode, escape_text, push_close_tag, push_escaped_attr,
    push_escaped_five, push_escaped_text, push_open_tag, push_text_el, text_el, void_el,
};
use super::markdown::{Citation, to_html_cited as markdown_to_html_cited};
use super::sanitize::{
    CSS_REFUSAL_ATTRIBUTE, is_safe_css_value, sanitize_embed_src_doc, sanitize_link_anchor,
    sanitize_paint_value, sanitize_theme_scope,
};

fn s(v: impl Into<String>) -> AttrVal {
    AttrVal::Str(v.into())
}

/// Splice a refusal marker list onto an element's attributes. Empty on an
/// allow, so a permitted destination emits byte-identically.
fn push_egress_attrs(attrs: &mut Vec<Attr>, egress: Vec<(&'static str, String)>) {
    attrs.extend(egress.into_iter().map(|(k, v)| (k, s(v))));
}

/// Per-render context: binding sources + the ambient destination policy + the
/// fragment registry + cycle guard + the island designation set. The expansion
/// set is interior-mutable because the walk is single-threaded and the guard
/// scopes push/pop around each fragment expansion.
struct Ctx<'a> {
    sources: &'a BindingSources,
    /// The AMBIENT destination policy (`WIRE_FORMAT.md` §14.1). Every `href`,
    /// `src` and markdown destination this walk emits is checked against it,
    /// with no caller opt-in anywhere on the path.
    ///
    /// **The default is [`deny_non_local_egress`] at every convenience entry
    /// point**: an emission cannot declare its own egress, so absent a host's
    /// declaration it gets none. [`super::egress::permissive_egress`] is reached
    /// BY NAME, so a grep for `permissive` finds every host that has opted back
    /// out — the permissive choice is visible in the host's own source instead
    /// of inherited silently.
    ///
    /// Borrowed rather than owned, and never a `static mut` or a thread-local:
    /// two renders under two different policies may run concurrently.
    policy: &'a EgressPolicy,
    fragments: HashMap<String, &'a Node>,
    islands: &'a HashSet<String>,
    expanding: std::cell::RefCell<HashSet<String>>,
    depth: std::cell::Cell<usize>,
    expanded_nodes: std::cell::Cell<usize>,
    skeleton_rows: std::cell::Cell<i64>,
    /// Phase 2804 — whether a lowered chart offers its data table.
    chart_table: ChartTablePolicy,
    /// Phase 3343 — active merged lexical `Box.themeScope` declarations along this walk.
    theme_scope: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
}

static DEFAULT_ROOT_THEME_VARS: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
    std::sync::OnceLock::new();

fn default_root_theme_vars() -> &'static std::collections::BTreeMap<String, String> {
    DEFAULT_ROOT_THEME_VARS.get_or_init(|| {
        let css = include_str!("../../css/fuaran.css");
        let mut map = std::collections::BTreeMap::new();
        let Some(start_root) = css.find("\n:root {") else {
            return map;
        };
        let body_start = &css[start_root + "\n:root {".len()..];
        let Some(close_brace) = body_start.find("\n}") else {
            return map;
        };
        let body = &body_start[..close_brace];
        // Strip /* ... */ comments before splitting declarations on ';'.
        let mut stripped = String::with_capacity(body.len());
        let mut rest = body;
        while let Some(c_start) = rest.find("/*") {
            stripped.push_str(&rest[..c_start]);
            if let Some(c_end) = rest[c_start + 2..].find("*/") {
                rest = &rest[c_start + 2 + c_end + 2..];
            } else {
                rest = "";
                break;
            }
        }
        stripped.push_str(rest);
        for decl in stripped.split(';') {
            let trimmed = decl.trim();
            if let Some(colon) = trimmed.find(':') {
                let name = trimmed[..colon].trim();
                let value = trimmed[colon + 1..].trim();
                if name.starts_with("--fuaran-") && !value.is_empty() {
                    map.insert(name.to_string(), value.to_string());
                }
            }
        }
        map
    })
}

fn root_anchor_var_name(name: &str) -> String {
    if let Some(suffix) = name.strip_prefix("--fuaran-") {
        format!("--fuaran-root-{suffix}")
    } else {
        name.to_string()
    }
}

fn merge_theme_scope_from_style(
    outer: &std::collections::BTreeMap<String, String>,
    theme_style: &str,
) -> std::collections::BTreeMap<String, String> {
    let mut merged = outer.clone();
    for part in theme_style.split(';') {
        if let Some(colon) = part.find(':') {
            let k = &part[..colon];
            let v = &part[colon + 1..];
            if !k.is_empty() {
                merged.insert(k.to_string(), v.to_string());
            }
        }
    }
    merged
}

fn format_theme_scope_style(scope: &std::collections::BTreeMap<String, String>) -> String {
    if scope.is_empty() {
        return String::new();
    }
    scope
        .iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn format_mount_reanchor_style(scope: &std::collections::BTreeMap<String, String>) -> String {
    if scope.is_empty() {
        return String::new();
    }
    let defaults = default_root_theme_vars();
    scope
        .keys()
        .map(|k| match defaults.get(k) {
            Some(def_val) => format!("{k}:var({}, {def_val})", root_anchor_var_name(k)),
            None => format!("{k}:initial"),
        })
        .collect::<Vec<_>>()
        .join(";")
}

// ─── Fragment collection + namespacing ───────────────────────────────────────

// Both walks descend the fragment scope (`Reach::FRAGMENT_SCOPE`): the kind-held
// positions plus the two `state` alternatives, so a declaration held in an
// alternative registers and an expansion's alternatives are namespaced with the
// rest of the body.
fn collect_fragments<'a>(acc: &mut HashMap<String, &'a Node>, node: &'a Node) {
    if let NodeKind::FragmentDecl(spec) = &node.kind {
        acc.insert(spec.name.clone(), &spec.body);
    }
    for child in children(node, Reach::FRAGMENT_SCOPE) {
        collect_fragments(acc, child);
    }
}

fn namespace_node(prefix: &str, node: &Node) -> Node {
    let mut out = map_children(node, Reach::FRAGMENT_SCOPE, |c| namespace_node(prefix, c));
    out.id = format!("{prefix}{}", node.id);
    out
}

// ─── Unwired-action detection (UX hint only) ─────────────────────────────────

fn contains_unwired_action(action: &Action) -> bool {
    match action {
        // Phases 1124/1537 — `Print` and `Focus` are host affordances the
        // client performs directly, and a `Confirm` is unwired exactly when
        // its own continuations are, so it delegates rather than declaring.
        Action::Dispatch
        | Action::CommitLocal { .. }
        | Action::WriteToClipboard { .. }
        | Action::ReadFileBody { .. }
        | Action::Print
        | Action::Focus { .. } => false,
        Action::Chain(actions) => actions.iter().any(contains_unwired_action),
        Action::Confirm {
            on_confirm,
            on_cancel,
            ..
        } => {
            contains_unwired_action(on_confirm)
                || on_cancel.as_deref().is_some_and(contains_unwired_action)
        }
        // Phase 2107 — a selection is unwired exactly when an arm is, on the
        // `Confirm` reasoning; a guard reaches nothing itself.
        Action::Choose {
            when_true,
            when_false,
            ..
        } => {
            contains_unwired_action(when_true)
                || when_false.as_deref().is_some_and(contains_unwired_action)
        }
        Action::Require { .. } => false,
        Action::Call { .. }
        | Action::Notify { .. }
        | Action::Navigate { .. }
        | Action::SetState { .. }
        | Action::AiTool { .. }
        | Action::Invoke { .. } => true,
    }
}

const UNWIRED_TOOLTIP: &str =
    "This action routes through the runtime substrate (Call/Notify/Navigate/SetState/AiTool).";

/// Resolved-value text for Metric / LabelValueRow value slots.
fn resolved_value_text(resolution: &NumberResolution, format: &CellFormat) -> String {
    match resolution {
        NumberResolution::Resolved(value) => format_number(format, *value),
        NumberResolution::NotResolved => EM_DASH.to_string(),
        NumberResolution::I18nUnresolved(key) => format!("[i18n:{key}]"),
        // Phase 632/649 — a scalar-slot Transform that could not yield a single
        // numeric cell renders its didactic loudly (never a silent em-dash),
        // matching the F#/TS reference.
        NumberResolution::Errored(msg) => format!("(error: {msg})"),
    }
}

// ─── The node wrapper + kind dispatch ────────────────────────────────────────

fn render_children_into(ctx: &Ctx<'_>, nodes: &[Node], out: &mut String) {
    for n in nodes {
        render_node_into(ctx, n, out);
    }
}

struct RenderDepthGuard<'a, 'b> {
    ctx: &'b Ctx<'a>,
    prev: usize,
}

impl Drop for RenderDepthGuard<'_, '_> {
    fn drop(&mut self) {
        self.ctx.depth.set(self.prev);
    }
}

fn render_node_into(ctx: &Ctx<'_>, node: &Node, out: &mut String) {
    let prev_depth = ctx.depth.get();
    let depth = prev_depth + 1;
    if depth > crate::limits::MAX_NODE_DEPTH {
        push_text_el(
            out,
            "div",
            &[
                ("id", s(node.id.clone())),
                ("data-fuaran-node-id", s(node.id.clone())),
                (
                    "data-fuaran-depth-exceeded",
                    s(crate::limits::MAX_NODE_DEPTH.to_string()),
                ),
                ("class", s("fuaran-depth-exceeded")),
                ("role", s("note")),
            ],
            &format!(
                "[subtree omitted: nesting exceeds the wire limit MaxDepth = {}]",
                crate::limits::MAX_NODE_DEPTH
            ),
        );
        return;
    }
    if !ctx.expanding.borrow().is_empty() {
        let count = ctx.expanded_nodes.get() + 1;
        ctx.expanded_nodes.set(count);
        if count > crate::limits::MAX_NODES {
            push_text_el(
                out,
                "div",
                &[
                    ("id", s(node.id.clone())),
                    ("data-fuaran-node-id", s(node.id.clone())),
                    ("data-fuaran-fragment-budget", s("exceeded")),
                    ("class", s("fuaran-depth-exceeded")),
                    ("role", s("note")),
                ],
                &format!(
                    "[subtree omitted: expanded fragment budget exceeds MaxNodes = {}]",
                    crate::limits::MAX_NODES
                ),
            );
            return;
        }
    }
    ctx.depth.set(depth);
    let _depth_guard = RenderDepthGuard {
        ctx,
        prev: prev_depth,
    };

    // Phase 1535 — conditional presence, resolved through the SCALAR path so a
    // `Transform` yielding one cell and an `Expr` both work here.
    //
    // A resolved `false` emits NOTHING for this node and its whole subtree: no
    // element, no placeholder, no comment marker, no `aria-hidden`. Every OTHER
    // outcome renders — an unresolved predicate is not a `false`, and hiding on
    // absence is the one failure a reader cannot see, cannot report and cannot
    // work around, so the failure is left visible to somebody instead.
    //
    // Note what this deliberately does NOT special-case: a `State` binding with
    // no declared `defaultValue` on an unwritten key resolves `false` under the
    // ordinary §3.3 rule and the node is removed. Carving `visible` out of that
    // would make one slot the exception to a position-independent rule; the
    // spelling for "visible unless something says otherwise" is an explicit
    // `defaultValue: true`.
    if let Some(predicate) = &node.visible
        && try_scalar_bool(ctx.sources, predicate) == Some(false)
    {
        return;
    }
    let is_island = ctx.islands.contains(&node.id);
    if is_island {
        // The island boundary wrapper: its children are exactly the node's
        // plain static render, so the client hydrates mismatch-free.
        out.push_str("<div data-fuaran-island=\"");
        push_escaped_attr(out, &node.id);
        out.push_str("\">");
    }
    render_node_plain_into(ctx, node, out);
    if is_island {
        out.push_str("</div>");
    }
}

/// Does this kind render a body that IS the node's semantic element — so the
/// a11y projection belongs on the body, not on the wrapper `<div>`?
///
/// Three conditions, all required: the body is a SINGLE root element (not a
/// container of siblings, not a label-wrapped control); that element carries
/// native semantics of its own (an interactive role, or a graphic), so `role` /
/// `aria-*` on an ancestor `<div>` is announced against the wrong node; and the
/// element IS the node, with nothing else in the body competing for the
/// accessible name. `Link` (`<a>`), `Button` (`<button>`) and `Image` (`<img>`)
/// satisfy all three. The form-field kinds deliberately do not: a `Select`'s
/// control sits inside a `<label>` that already names it.
///
/// Kind-level by construction — the wrapper must decide before the body is
/// rendered, and the only thing it has then is the `NodeKind`. Where an arm has
/// a runtime branch (the protected-email `Link`), the arm owns placement within
/// its own body.
fn forwards_to_semantic_element(kind: &NodeKind) -> bool {
    // Phase 1076 — `Media` satisfies all three on the same reading `Image`
    // does: the `<video>` / `<audio>` IS the body root, it carries native
    // interactive semantics (a transport a reader focuses and operates), and
    // nothing else in the body competes for the accessible name. A node-level
    // `Accessibility.Label` therefore overrides the spec's own `label`, which is
    // the right precedence — the node-level slot is the author saying this
    // particular instance is named something else.
    // Phase 1111 - `Embed` satisfies all three the way `Media` does: the
    // `<iframe>` IS the body root, it carries native semantics (a focus
    // container a reader tabs INTO), and nothing else competes for the name.
    //
    // Phase 1120 - `Tree` deliberately does NOT. Its body is a `<ul>` of many
    // rows, each of which owns its own accessible name, so a node-level
    // `aria-label` forwarded onto the container would name the WIDGET from a
    // slot the rows also read - and the first condition (a single root element
    // that IS the node) is the one it fails.
    matches!(
        kind,
        NodeKind::Link(_)
            | NodeKind::Button(_)
            | NodeKind::Image(_)
            | NodeKind::Media(_)
            | NodeKind::Embed(_)
    )
}

/// Phase 1112 - does the node's own semantic element take the tooltip's
/// `aria-describedby`, or does the wrapper take it AND a focus stop?
///
/// Obligation 2 requires the description to sit on the element that TAKES
/// KEYBOARD FOCUS, and requires such an element to exist. So the split is not
/// [`forwards_to_semantic_element`]'s: `Image` forwards its a11y projection but
/// an `<img>` is not a focus stop, so a description placed there is announced on
/// no interaction at all. The four kinds whose body is BOTH the semantic element
/// and a focus stop take it directly; everything else takes it on the wrapper,
/// which is given `tabindex="0"` in the same act - "giving the node's wrapper a
/// focus stop where the node's own body is not one", verbatim.
fn tooltip_rides_semantic_element(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Link(_) | NodeKind::Button(_) | NodeKind::Media(_) | NodeKind::Embed(_)
    )
}

/// Phase 1112 - the hint element's stable id, derived from the node id.
fn tooltip_hint_id(node_id: &str) -> String {
    format!("{node_id}-tooltip")
}

fn render_node_plain_into(ctx: &Ctx<'_>, node: &Node, out: &mut String) {
    // Phase 1112 - the hint is resolved FIRST, because obligation 5 makes
    // emptiness decide the whole emission: a hint resolving to empty or
    // whitespace emits no hint element, no `aria-describedby`, no focus stop and
    // no class fragment. Advertising a description that is not there is worse
    // than silence, so this is a trim test rather than an is-some test.
    let tooltip_text = node
        .tooltip
        .as_ref()
        .map(|t| render_text(ctx.sources, t))
        .filter(|t| !t.trim().is_empty());

    let mut class_name = node_class_name(&node.kind, &node.style);
    if tooltip_text.is_some() {
        class_name.push_str(" fuaran-has-tooltip");
    }
    let mut attrs: Vec<Attr> = vec![
        ("id", s(node.id.clone())),
        ("data-fuaran-node-id", s(node.id.clone())),
        ("class", s(class_name)),
    ];
    // Phase 1472 - the DECLARED direction rides the wrapper, first among the
    // attributes that follow `class`. `Auto` emits nothing here: this host has
    // not adopted the Phase 1114 `dir="auto"` isolation HEURISTIC, and inventing
    // one under a declaration slot would conflate two different statements.
    match node.style.direction {
        TextDirection::Auto => {}
        TextDirection::Ltr => attrs.push(("dir", s("ltr"))),
        TextDirection::Rtl => attrs.push(("dir", s("rtl"))),
    }
    // Route the projection: a kind whose body IS the node's semantic element
    // takes the a11y attributes onto that element; every other kind carries
    // them on the wrapper, as before. The wrapper keeps the node's address
    // (`data-fuaran-node-id`) either way.
    let mut semantic_attrs: Vec<Attr> = Vec::new();
    let forwards = forwards_to_semantic_element(&node.kind);
    for (name, value) in accessibility_attributes(ctx.sources, node.accessibility.as_ref()) {
        if forwards {
            semantic_attrs.push((name, s(value)));
        } else {
            attrs.push((name, s(value)));
        }
    }

    // Phase 1112 obligations 1, 2 and 4. The hint id is referenced from
    // `aria-describedby` on whichever element takes focus; where the document
    // already declared an `accessibility.describedBy`, the ids are MERGED
    // (declaration first, space-joined) rather than replaced - `aria-describedby`
    // is an id list and the document has declared two descriptions.
    let mut hint_id_opt: Option<String> = None;
    if tooltip_text.is_some() {
        let hint_id = tooltip_hint_id(&node.id);
        let target = if tooltip_rides_semantic_element(&node.kind) {
            &mut semantic_attrs
        } else {
            &mut attrs
        };
        let merged = target
            .iter_mut()
            .find(|(name, _)| *name == "aria-describedby");
        match merged {
            Some((_, value)) => {
                if let AttrVal::Str(existing) = value {
                    *value = s(format!("{existing} {hint_id}"));
                }
            }
            None => target.push(("aria-describedby", s(hint_id.clone()))),
        }
        if !tooltip_rides_semantic_element(&node.kind) {
            // Obligation 2's second half: such an element MUST exist. A wrapper
            // `<div>` is not a focus stop until it is given one.
            attrs.push(("tabindex", s("0")));
        }
        hint_id_opt = Some(hint_id);
    }

    push_open_tag(out, "div", &attrs);
    render_kind_into(ctx, node, &semantic_attrs, out);
    if let (Some(text), Some(hint_id)) = (&tooltip_text, hint_id_opt) {
        // Obligation 3 - emitted as a DESCENDANT of the hover target, which
        // satisfies hoverable and persistent structurally: the pointer moving
        // onto the hint has not left the wrapper.
        push_text_el(
            out,
            "span",
            &[
                ("id", s(hint_id)),
                ("class", s("fuaran-tooltip")),
                ("role", s("tooltip")),
            ],
            text,
        );
    }
    push_close_tag(out, "div");
}

fn render_kind_into(ctx: &Ctx<'_>, node: &Node, semantic_attrs: &[Attr], out: &mut String) {
    match &node.kind {
        // Layout — stream containers directly into `out` without subtree copies
        NodeKind::Box(spec) => render_box_into(ctx, spec, out),
        NodeKind::SplitPanel(spec) => {
            let is_interactive =
                spec.weight_state_key.is_some() || spec.collapsed_state_key.is_some();
            if !is_interactive {
                let weight_left = spec.weight.clamp(0.0, 1.0);
                let weight_right = 1.0 - weight_left;
                push_open_tag(out, "div", &[("class", s("fuaran-layout-split-panel"))]);
                push_open_tag(
                    out,
                    "div",
                    &[
                        ("class", s("fuaran-split-pane fuaran-split-pane-left")),
                        ("style", s(format!("flex:{weight_left:.6} 1 0"))),
                    ],
                );
                if let Some(first) = spec.children.first() {
                    render_node_into(ctx, first, out);
                }
                push_close_tag(out, "div");
                push_open_tag(
                    out,
                    "div",
                    &[
                        ("class", s("fuaran-split-pane fuaran-split-pane-right")),
                        ("style", s(format!("flex:{weight_right:.6} 1 0"))),
                    ],
                );
                if let Some(rest) = spec.children.get(1..) {
                    render_children_into(ctx, rest, out);
                }
                push_close_tag(out, "div");
                push_close_tag(out, "div");
            } else {
                let raw_min = spec
                    .min_weight
                    .filter(|v| v.is_finite() && (0.05..=0.95).contains(v))
                    .unwrap_or(0.05);
                let raw_max = spec
                    .max_weight
                    .filter(|v| v.is_finite() && (0.05..=0.95).contains(v))
                    .unwrap_or(0.95);
                let (min_w, max_w) = if raw_min <= raw_max {
                    (raw_min, raw_max)
                } else {
                    (0.05, 0.95)
                };
                let fallback_w = if spec.weight.is_finite() {
                    spec.weight
                } else {
                    0.5
                };
                let state_w = spec
                    .weight_state_key
                    .as_deref()
                    .and_then(|k| ctx.sources.state.get(k))
                    .and_then(|v| match v {
                        JVal::Num(n) if n.is_finite() => Some(*n),
                        _ => None,
                    });
                let eff_w = state_w.unwrap_or(fallback_w).clamp(min_w, max_w);
                let collapsed = spec
                    .collapsed_state_key
                    .as_deref()
                    .and_then(|k| ctx.sources.state.get(k))
                    .and_then(|v| match v {
                        JVal::Bool(b) => Some(*b),
                        _ => None,
                    })
                    .unwrap_or(false);
                let weight_left = if collapsed { 0.0 } else { eff_w };
                let weight_right = if collapsed { 1.0 } else { 1.0 - eff_w };
                let pct_min = (min_w * 100.0 + 0.5).floor() as i64;
                let pct_max = (max_w * 100.0 + 0.5).floor() as i64;
                let pct_now = if collapsed {
                    0
                } else {
                    (eff_w * 100.0 + 0.5).floor() as i64
                };

                let mut outer_attrs = vec![(
                    "class",
                    s(if collapsed {
                        "fuaran-layout-split-panel fuaran-split-interactive fuaran-split-collapsed"
                    } else {
                        "fuaran-layout-split-panel fuaran-split-interactive"
                    }),
                )];
                if collapsed {
                    outer_attrs.push(("data-collapsed", s("true")));
                }
                push_open_tag(out, "div", &outer_attrs);

                let mut left_attrs = vec![
                    (
                        "class",
                        s(if collapsed {
                            "fuaran-split-pane fuaran-split-pane-left fuaran-split-pane-collapsed"
                        } else {
                            "fuaran-split-pane fuaran-split-pane-left"
                        }),
                    ),
                    ("style", s(format!("flex:{weight_left:.6} 1 0"))),
                ];
                if collapsed {
                    left_attrs.push(("aria-hidden", s("true")));
                }
                push_open_tag(out, "div", &left_attrs);
                if let Some(first) = spec.children.first() {
                    render_node_into(ctx, first, out);
                }
                push_close_tag(out, "div");

                push_open_tag(
                    out,
                    "div",
                    &[
                        ("class", s("fuaran-split-divider")),
                        ("role", s("separator")),
                        ("aria-orientation", s("vertical")),
                        ("aria-valuemin", s(pct_min.to_string())),
                        ("aria-valuemax", s(pct_max.to_string())),
                        ("aria-valuenow", s(pct_now.to_string())),
                        ("aria-label", s("Resize panes")),
                        ("tabindex", s("0")),
                    ],
                );
                push_close_tag(out, "div");

                if spec.collapsed_state_key.is_some() {
                    push_open_tag(
                        out,
                        "button",
                        &[
                            ("class", s("fuaran-split-collapse-toggle")),
                            ("type", s("button")),
                            ("aria-expanded", s(if collapsed { "false" } else { "true" })),
                            (
                                "aria-label",
                                s(if collapsed {
                                    "Expand pane"
                                } else {
                                    "Collapse pane"
                                }),
                            ),
                        ],
                    );
                    out.push_str(if collapsed { "\u{25B8}" } else { "\u{25C2}" });
                    push_close_tag(out, "button");
                }

                push_open_tag(
                    out,
                    "div",
                    &[
                        ("class", s("fuaran-split-pane fuaran-split-pane-right")),
                        ("style", s(format!("flex:{weight_right:.6} 1 0"))),
                    ],
                );
                if let Some(rest) = spec.children.get(1..) {
                    render_children_into(ctx, rest, out);
                }
                push_close_tag(out, "div");
                push_close_tag(out, "div");
            }
        }
        NodeKind::Tabs(spec) => render_tabs_into(ctx, &node.id, spec, out),
        NodeKind::Stepper(spec) => {
            let active_index = try_number(ctx.sources, &spec.active_step).unwrap_or(0.0) as usize;
            push_open_tag(out, "div", &[("class", s("fuaran-layout-stepper"))]);
            push_open_tag(out, "ol", &[("class", s("fuaran-stepper-numbers"))]);
            for i in 0..spec.children.len() {
                let class = if i == active_index {
                    "fuaran-stepper-step fuaran-stepper-step-active"
                } else {
                    "fuaran-stepper-step"
                };
                out.push_str("<li class=\"");
                out.push_str(class);
                out.push_str("\">");
                let _ = write!(out, "{}", i + 1);
                out.push_str("</li>");
            }
            push_close_tag(out, "ol");
            push_open_tag(out, "div", &[("class", s("fuaran-stepper-body"))]);
            if let Some(child) = spec.children.get(active_index) {
                render_node_into(ctx, child, out);
            }
            push_close_tag(out, "div");
            push_close_tag(out, "div");
        }
        NodeKind::SummaryList(spec) => {
            push_open_tag(
                out,
                "section",
                &[("class", s("fuaran-layout-summary-list"))],
            );
            if let Some(h) = &spec.heading {
                push_text_el(
                    out,
                    "header",
                    &[("class", s("fuaran-summary-list-heading"))],
                    &render_text(ctx.sources, h),
                );
            }
            push_open_tag(out, "div", &[("class", s("fuaran-summary-list-body"))]);
            render_children_into(ctx, &spec.children, out);
            push_close_tag(out, "div");
            push_close_tag(out, "section");
        }
        NodeKind::Disclosure(spec) => render_disclosure_into(ctx, spec, out),
        NodeKind::Modal(spec) => render_modal_into(ctx, spec, out),
        NodeKind::ScrollArea(spec) => render_scroll_area_into(ctx, spec, out),
        NodeKind::Sparkline(spec) => render_sparkline_into(ctx, spec, out),
        NodeKind::Drawing(spec) => render_drawing_into(ctx, spec, out),
        NodeKind::DataGrid(spec) => match &spec.static_rows {
            Some(rows) => render_static_table_into(ctx, rows, spec, out),
            None => render_grid_into(ctx, &node.state, spec, out),
        },
        NodeKind::Chart(spec) => render_chart_into(ctx, &node.id, &node.state, spec, out),
        NodeKind::ErrorBoundary(spec) => render_node_into(ctx, &spec.child, out),
        NodeKind::Switch(spec) => {
            let value_str = match &spec.on {
                Binding::State {
                    key, default_value, ..
                } => match ctx.sources.state.get(key) {
                    None => static_display_string(default_value).unwrap_or_default(),
                    Some(JVal::Null) => String::new(),
                    Some(JVal::Str(v)) => v.clone(),
                    Some(JVal::Num(n)) => display_number(*n),
                    Some(JVal::Bool(b)) => if *b { "true" } else { "false" }.to_string(),
                    Some(other) => crate::canonical::render_canonical(other),
                },
                on => try_string(ctx.sources, on).unwrap_or_default(),
            };
            let matched = spec.cases.iter().find(|c| match &c.condition {
                SwitchCondition::Match(value) => *value == value_str,
                SwitchCondition::When(b) => try_scalar_bool(ctx.sources, b) == Some(true),
            });
            match matched {
                Some(case) => render_node_into(ctx, &case.child, out),
                None => render_node_into(ctx, &spec.default, out),
            }
        }
        NodeKind::FragmentDecl(_) => {}
        NodeKind::FragmentRef(spec) => render_fragment_ref_into(ctx, &node.id, &spec.name, out),
        _ => out.push_str(&render_kind_leaf(ctx, node, semantic_attrs)),
    }
}

fn render_node_to_string(ctx: &Ctx<'_>, node: &Node) -> String {
    let mut s = String::new();
    render_node_into(ctx, node, &mut s);
    s
}

/// `semantic_attrs` carries the node's a11y projection for the kinds that emit
/// it on their own semantic element (`Link` / `Button` / `Image`); it is empty
/// for every other kind.
fn render_kind_leaf(ctx: &Ctx<'_>, node: &Node, semantic_attrs: &[Attr]) -> String {
    match &node.kind {
        NodeKind::Box(_)
        | NodeKind::SplitPanel(_)
        | NodeKind::Tabs(_)
        | NodeKind::Stepper(_)
        | NodeKind::SummaryList(_)
        | NodeKind::Disclosure(_)
        | NodeKind::Modal(_)
        | NodeKind::ScrollArea(_)
        | NodeKind::Sparkline(_)
        | NodeKind::Drawing(_)
        | NodeKind::DataGrid(_)
        | NodeKind::Chart(_)
        | NodeKind::ErrorBoundary(_)
        | NodeKind::Switch(_)
        | NodeKind::FragmentDecl(_)
        | NodeKind::FragmentRef(_) => unreachable!("streamed directly in render_kind_into"),
        // Display
        NodeKind::Heading(spec) => {
            let variant_suffix = heading_variant_suffix(&node.style);
            let tag = if (1..=6).contains(&spec.level) {
                format!("h{}", spec.level)
            } else {
                "h6".to_string()
            };
            text_el(
                &tag,
                &[("class", s(format!("fuaran-heading{variant_suffix}")))],
                &render_text(ctx.sources, &spec.text),
            )
        }
        // The markdown body's own link and image destinations consult the
        // AMBIENT policy — the policy-taking entry point, never the pure one.
        // The pure `markdown::to_html` is the permissive case by construction,
        // so reaching it here would leave a decoded body's egress unchecked
        // while every other destination on this walk was policied.
        NodeKind::Markdown(spec) => el(
            "div",
            &[("class", s("fuaran-markdown"))],
            &markdown_to_html_cited(
                ctx.policy,
                &spec
                    .citations
                    .iter()
                    .map(|c| Citation {
                        name: c.name.clone(),
                        reference: c.reference.clone(),
                        label: c.label.as_ref().map(|l| render_text(ctx.sources, l)),
                    })
                    .collect::<Vec<_>>(),
                &render_text(ctx.sources, &spec.text),
            ),
        ),
        NodeKind::Metric(spec) => {
            // Phase 632/649 — the Metric value is a scalar slot: a
            // `Binding.Transform` resolves to its 1×1 result cell.
            let resolution = resolve_scalar_number(ctx.sources, &spec.value);
            if matches!(resolution, NumberResolution::NotResolved)
                && let Some(loading) = &node.state.on_loading
            {
                return render_node_to_string(ctx, loading);
            }
            let mut parts = vec![
                text_el(
                    "div",
                    &[("class", s("fuaran-metric-label"))],
                    &render_text(ctx.sources, &spec.label),
                ),
                text_el(
                    "div",
                    &[("class", s("fuaran-metric-value"))],
                    &resolved_value_text(&resolution, &spec.format),
                ),
            ];
            if let Some(trend) = &spec.trend {
                // Phase 867 — the trend element carries a SENTIMENT, not a
                // constant. `tone` above still colours the tile; this says which
                // way the quantity moved, and nothing derives one from the
                // other. The numeric text — sign included — is unchanged: a
                // −7.34% trend prints −7.34% under either declaration.
                //
                // Mirrors the reference SSR renderer byte-for-byte, glyph span
                // included. The `aria-label` sits on the GLYPH rather than the
                // trend div on purpose: on the div it would OVERRIDE the
                // element's text, so assistive technology would hear
                // "improving" and lose the number entirely, where on the glyph
                // it hears "improving −7.34%".
                match try_scalar_number(ctx.sources, trend) {
                    Some(t) => {
                        let (sentiment, glyph) = trend_sentiment(spec.trend_polarity, t);
                        let glyph_span = text_el(
                            "span",
                            &[
                                ("class", s("fuaran-metric-trend-glyph")),
                                ("role", s("img")),
                                ("aria-label", s(sentiment)),
                            ],
                            glyph,
                        );
                        let trend_text = escape_text(&format_number(
                            spec.trend_format.as_ref().unwrap_or(&CellFormat::None),
                            t,
                        ));
                        parts.push(el(
                            "div",
                            &[(
                                "class",
                                s(format!(
                                    "fuaran-metric-trend fuaran-metric-trend-{sentiment}"
                                )),
                            )],
                            &format!("{glyph_span}{trend_text}"),
                        ));
                    }
                    // An UNRESOLVED trend keeps its bare div byte-for-byte: no
                    // sentiment is computable, so none is claimed — emitting
                    // `unchanged` here would assert a fact about a number the
                    // renderer does not have.
                    None => parts.push(text_el("div", &[("class", s("fuaran-metric-trend"))], "")),
                }
            }
            // fuaran#2472 — each further comparison is one more trend line after
            // the primary one, under its OWN polarity, with its label after the
            // figure; an unresolved value keeps the bare div, as the trend does.
            for c in &spec.comparisons {
                match try_scalar_number(ctx.sources, &c.value) {
                    Some(v) => {
                        let (sentiment, glyph) = trend_sentiment(c.polarity, v);
                        let glyph_span = text_el(
                            "span",
                            &[
                                ("class", s("fuaran-metric-trend-glyph")),
                                ("role", s("img")),
                                ("aria-label", s(sentiment)),
                            ],
                            glyph,
                        );
                        let line = escape_text(&format!(
                            "{} {}",
                            format_number(&c.format, v),
                            render_text(ctx.sources, &c.label)
                        ));
                        parts.push(el(
                            "div",
                            &[(
                                "class",
                                s(format!(
                                    "fuaran-metric-trend fuaran-metric-trend-{sentiment}"
                                )),
                            )],
                            &format!("{glyph_span}{line}"),
                        ));
                    }
                    None => parts.push(text_el("div", &[("class", s("fuaran-metric-trend"))], "")),
                }
            }
            if let Some(subtext) = &spec.subtext {
                parts.push(text_el(
                    "div",
                    &[("class", s("fuaran-metric-subtext"))],
                    &render_text(ctx.sources, subtext),
                ));
            }
            el(
                "div",
                &[(
                    "class",
                    s(format!(
                        "fuaran-metric fuaran-metric-{}",
                        tone_var(node.style.tone)
                    )),
                )],
                &parts.concat(),
            )
        }
        // Phase 2536 — running text with no parse: the resolved words, escaped into
        // one inline `<span>` (WIRE_FORMAT 3.6.38). The node wrapper carries
        // `fuaran-kind-text`, so the span carries no class.
        NodeKind::Text(spec) => text_el("span", &[], &render_text(ctx.sources, &spec.text)),
        NodeKind::Badge(spec) => text_el(
            "span",
            &[(
                "class",
                s(format!(
                    "fuaran-badge fuaran-badge-{}",
                    badge_variant_var(&node.style)
                )),
            )],
            &render_text(ctx.sources, &spec.label),
        ),
        NodeKind::Skeleton(spec) => {
            let requested = spec.rows.max(0);
            let used = ctx.skeleton_rows.get();
            let remaining = (crate::limits::MAX_SKELETON_ROWS - used).max(0);
            let allowed = requested.min(remaining);
            ctx.skeleton_rows.set(used + allowed);
            let rows: String = (0..allowed)
                .map(|_| el("div", &[("class", s("fuaran-skeleton-row"))], ""))
                .collect();
            let mut attrs = vec![("class", s("fuaran-skeleton"))];
            if requested > allowed {
                attrs.push(("data-fuaran-skeleton-truncated", s("true")));
            }
            el("div", &attrs, &rows)
        }
        NodeKind::Icon(spec) => {
            // Phase 821 — the standalone icon-only display kind. The glyph
            // NAME rides `data-icon` (the uniform icon-hook contract — no text
            // content, hosts map it to glyphs); size + tone are modifier
            // classes. A11y: decorative (`label` absent) emits
            // `aria-hidden="true"`; labelled emits `role="img"` +
            // `aria-label`. Mirrors the reference SSR renderer byte-for-byte.
            let mut attrs: Vec<Attr> = vec![
                (
                    "class",
                    s(format!(
                        "fuaran-icon fuaran-icon--{} fuaran-icon-{}",
                        icon_size_class(spec.size),
                        tone_var(node.style.tone)
                    )),
                ),
                ("data-icon", s(spec.icon.clone())),
            ];
            match &spec.label {
                Some(label) => {
                    attrs.push(("role", s("img")));
                    attrs.push(("aria-label", s(label.clone())));
                }
                None => attrs.push(("aria-hidden", s("true"))),
            }
            el("span", &attrs, "")
        }
        NodeKind::Divider(spec) => render_divider(ctx, spec),
        NodeKind::Callout(spec) => {
            let heading = spec
                .heading
                .as_ref()
                .map(|h| {
                    text_el(
                        "div",
                        &[("class", s("fuaran-callout-heading"))],
                        &render_text(ctx.sources, h),
                    )
                })
                .unwrap_or_default();
            let body = text_el(
                "div",
                &[("class", s("fuaran-callout-body"))],
                &render_text(ctx.sources, &spec.body),
            );
            let dismiss = if spec.dismissable {
                text_el(
                    "button",
                    &[
                        ("class", s("fuaran-callout-dismiss")),
                        ("aria-label", s("Dismiss")),
                    ],
                    "×",
                )
            } else {
                String::new()
            };
            el(
                "div",
                &[(
                    "class",
                    s(format!(
                        "fuaran-callout fuaran-callout-{}",
                        tone_var(node.style.tone)
                    )),
                )],
                &format!("{heading}{body}{dismiss}"),
            )
        }
        NodeKind::Progress(spec) => {
            let resolution = resolve_number(ctx.sources, &spec.fraction);
            if matches!(resolution, NumberResolution::NotResolved)
                && let Some(loading) = &node.state.on_loading
            {
                return render_node_to_string(ctx, loading);
            }
            let fraction = match resolution {
                NumberResolution::Resolved(v) => v,
                _ => 0.0,
            };
            let indeterminate = if spec.indeterminate {
                " fuaran-progress-indeterminate"
            } else {
                ""
            };
            let label = spec
                .label
                .as_ref()
                .map(|l| {
                    text_el(
                        "div",
                        &[("class", s("fuaran-progress-label"))],
                        &render_text(ctx.sources, l),
                    )
                })
                .unwrap_or_default();
            let fill = el(
                "div",
                &[
                    ("class", s("fuaran-progress-fill")),
                    (
                        "style",
                        s(format!("width:{}%", display_number(fraction * 100.0))),
                    ),
                ],
                "",
            );
            let bar = el("div", &[("class", s("fuaran-progress-bar"))], &fill);
            let caveat = spec
                .caveat
                .as_ref()
                .map(|c| {
                    text_el(
                        "div",
                        &[("class", s("fuaran-progress-caveat"))],
                        &render_text(ctx.sources, c),
                    )
                })
                .unwrap_or_default();
            el(
                "div",
                &[(
                    "class",
                    s(format!(
                        "fuaran-progress fuaran-progress-{}{indeterminate}",
                        tone_var(node.style.tone)
                    )),
                )],
                &format!("{label}{bar}{caveat}"),
            )
        }
        NodeKind::Fact(spec) => {
            // Server-side Fact mirrors the reference client tile (label /
            // value+icon / help), toned + emphasised via class hooks.
            let emphasis_suffix = if node.style.emphasis == crate::wire::Emphasis::Loud {
                " fuaran-fact-emphasis"
            } else {
                ""
            };
            let icon = spec
                .icon
                .as_ref()
                .map(|i| text_el("span", &[("class", s("fuaran-fact-icon"))], i))
                .unwrap_or_default();
            let value = el(
                "div",
                &[("class", s("fuaran-fact-value"))],
                &format!(
                    "{icon}{}",
                    text_el("span", &[], &render_text(ctx.sources, &spec.value))
                ),
            );
            let help = spec
                .help
                .as_ref()
                .map(|h| {
                    text_el(
                        "div",
                        &[("class", s("fuaran-fact-help"))],
                        &render_text(ctx.sources, h),
                    )
                })
                .unwrap_or_default();
            let mut tile_attrs = vec![(
                "class",
                s(format!(
                    "fuaran-fact fuaran-fact-{}{emphasis_suffix}",
                    tone_var(node.style.tone)
                )),
            )];
            if let Some(reference) = &spec.reference {
                // WIRE_FORMAT 3.6.31: the citation, through the ordinary attribute encoder.
                tile_attrs.push(("data-fact", s(reference.as_str())));
            }
            el(
                "div",
                &tile_attrs,
                &format!(
                    "{}{value}{help}",
                    text_el(
                        "div",
                        &[("class", s("fuaran-fact-label"))],
                        &render_text(ctx.sources, &spec.label),
                    )
                ),
            )
        }
        NodeKind::LabelValueRow(spec) => {
            // Phase 632/649 — a scalar slot: a `Binding.Transform` resolves to
            // its 1×1 result cell, ambiguity stays loud.
            let resolution = resolve_scalar_number(ctx.sources, &spec.value);
            if matches!(resolution, NumberResolution::NotResolved)
                && let Some(loading) = &node.state.on_loading
            {
                return render_node_to_string(ctx, loading);
            }
            let emphasis_suffix = if node.style.emphasis == crate::wire::Emphasis::Loud {
                " fuaran-label-value-row-emphasis"
            } else {
                ""
            };
            let help = spec
                .help
                .as_ref()
                .map(|h| {
                    text_el(
                        "span",
                        &[("class", s("fuaran-label-value-row-help"))],
                        &render_text(ctx.sources, h),
                    )
                })
                .unwrap_or_default();
            let label_block = el(
                "div",
                &[("class", s("fuaran-label-value-row-label-block"))],
                &format!(
                    "{}{help}",
                    text_el(
                        "span",
                        &[("class", s("fuaran-label-value-row-label"))],
                        &render_text(ctx.sources, &spec.label),
                    )
                ),
            );
            let value = text_el(
                "span",
                &[("class", s("fuaran-label-value-row-value"))],
                &resolved_value_text(&resolution, &spec.format),
            );
            el(
                "div",
                &[(
                    "class",
                    s(format!("fuaran-label-value-row{emphasis_suffix}")),
                )],
                &format!("{label_block}{value}"),
            )
        }
        NodeKind::Link(spec) => {
            // `Hyperlink` is the class even when `download` is set. The class
            // names the SINK the browser reaches, and a `download` anchor is
            // still a hyperlink the reader must act on; scoping it as
            // `Download` would let a policy that denied hyperlinks admit the
            // same destination by flipping one boolean on the tree.
            let (href, egress_attrs) = sanitize_url_for_egress(
                ctx.policy,
                EgressClass::Hyperlink,
                &try_string(ctx.sources, &spec.href).unwrap_or_default(),
            );
            if spec.protection == Some(crate::wire::LinkProtection::Email)
                && href.starts_with("mailto:")
            {
                // Protected email link: every UTF-16 code unit of the sanitised
                // href AND the label is emitted as a decimal HTML entity — the
                // browser decodes entities in both positions, so the anchor is
                // a working `mailto:` with no JavaScript while the raw source
                // carries no scrapeable address. Encoding every character makes
                // the fragment injection-proof by construction, which is why
                // the anchor is built as a raw string below the
                // attribute-escaping floor (`escape_attr` would re-escape the
                // entities). Byte-identical to the sibling hosts' emissions.
                let anchor = format!(
                    "<a class=\"fuaran-link fuaran-link-protected\" href=\"{}\">{}</a>",
                    entity_encode(&href),
                    entity_encode(&render_text(ctx.sources, &spec.label)),
                );
                // The anchor here is an entity-encoded opaque string, so the
                // projection lands on the wrap `<span>`: the only element this
                // arm owns in every tier, and cross-tier parity outranks
                // reaching one tier's anchor.
                let mut attrs: Vec<Attr> = vec![("class", s("fuaran-link-protected-wrap"))];
                attrs.extend_from_slice(semantic_attrs);
                el("span", &attrs, &anchor)
            } else {
                let mut attrs: Vec<Attr> = vec![("class", s("fuaran-link")), ("href", s(href))];
                // `rel` and `target` were emitted VERBATIM, so a decoded tree
                // could write `rel="opener"` on a `_blank` link and re-enable
                // `window.opener`, or name an arbitrary browsing context in
                // `target`. Both are closed token sets now, resolved TOGETHER
                // because the `rel` rule depends on the sanitised target:
                // `noopener noreferrer` is FORCED on `_blank` whether or not the
                // document asked. Same grammar, same order, same bytes as every
                // other host.
                let (safe_target, safe_rel) =
                    sanitize_link_anchor(spec.target.as_deref(), spec.rel.as_deref());
                if let Some(rel) = safe_rel {
                    attrs.push(("rel", s(rel)));
                }
                if let Some(target) = safe_target {
                    attrs.push(("target", s(target)));
                }
                if spec.download {
                    attrs.push(("download", AttrVal::Flag(true)));
                }
                // The node's a11y projection lands on the anchor.
                attrs.extend_from_slice(semantic_attrs);
                // The refusal marker rides the element carrying the refused
                // href, so a reader of the DOM sees WHY this anchor points at
                // `about:blank`. Empty on an allow.
                push_egress_attrs(&mut attrs, egress_attrs);
                text_el("a", &attrs, &render_text(ctx.sources, &spec.label))
            }
        }
        NodeKind::Image(spec) => {
            // `Media` — and it is the class that matters most: the browser
            // fetches an `src` with NO user act, so RENDERING the tree IS the
            // request. `https://collector.example/?s=<bound state>` passes every
            // scheme check — allowlisted scheme, well-formed host, no script
            // anywhere — and exfiltrates on sight. Only the origin allowlist
            // closes it, which is why the ambient default denies rather than
            // waiting to be asked.
            let (src, egress_attrs) = sanitize_url_for_egress(
                ctx.policy,
                EgressClass::Media,
                &try_string(ctx.sources, &spec.src).unwrap_or_default(),
            );
            let variant_class = match spec.variant {
                ImageVariant::Avatar => "fuaran-image fuaran-image-avatar",
                ImageVariant::Rounded => "fuaran-image fuaran-image-rounded",
                ImageVariant::Default => "fuaran-image",
            };
            // Phase 1077 — the presentation tokens map to CLASSES and nothing
            // else: no value from the tree ever reaches a style attribute.
            // `Natural` emits no class on either axis, so a pre-phase tree's
            // class attribute is byte-identical to what it was.
            let fit_class = match spec.fit {
                ImageFit::Natural => "",
                ImageFit::Cover => " fuaran-image-fit-cover",
                ImageFit::Contain => " fuaran-image-fit-contain",
            };
            let aspect_class = match spec.aspect_ratio {
                ImageAspect::Natural => "",
                ImageAspect::Square => " fuaran-image-aspect-square",
                ImageAspect::FourThree => " fuaran-image-aspect-four-three",
                ImageAspect::ThreeTwo => " fuaran-image-aspect-three-two",
                ImageAspect::SixteenNine => " fuaran-image-aspect-sixteen-nine",
            };
            // The a11y projection lands on the `<img>` itself.
            let mut attrs: Vec<Attr> = vec![
                (
                    "class",
                    s(format!("{variant_class}{fit_class}{aspect_class}")),
                ),
                ("src", s(src.clone())),
                ("alt", s(render_text(ctx.sources, &spec.alt))),
            ];
            // Phase 1080 — the responsive candidate list. Three properties,
            // each load-bearing:
            //
            // SANITISED PER ENTRY, through the SAME `Media`-class seam the
            // primary `src` uses. A candidate is a URL the browser fetches with
            // no user act — exactly what the floor exists for — so routing only
            // the primary through it would make `srcSet` a documented way
            // around the one rule this node has.
            //
            // A FAILING ENTRY IS DROPPED, not neutered. The `<img>`'s `src` must
            // exist, so it collapses to the refusal URL; a candidate has no such
            // obligation, and `about:blank 400w` would offer the browser a
            // rendition guaranteed to fail. The refusal is read from the seam's
            // own marker list rather than by string-comparing the URL it
            // substitutes, so a later change to that substitute cannot silently
            // turn a dropped candidate into a served one.
            //
            // ASCENDING BY WIDTH, sorted HERE. The wire preserves authored array
            // order, so canonical output is the RENDERER's obligation, not the
            // codec's. `sort_by_key` is stable, so two entries declaring the
            // same width keep their authored order rather than swapping on a
            // re-render.
            let mut candidates: Vec<&SrcSetEntry> = spec.src_set.iter().collect();
            candidates.sort_by_key(|e| e.width);
            let served: Vec<String> = candidates
                .iter()
                .filter_map(|entry| {
                    let (safe, refusal) = sanitize_url_for_egress(
                        ctx.policy,
                        EgressClass::Media,
                        &try_string(ctx.sources, &entry.src).unwrap_or_default(),
                    );
                    if safe.is_empty() || !refusal.is_empty() {
                        None
                    } else {
                        Some(format!("{safe} {}w", entry.width))
                    }
                })
                .collect();
            if !served.is_empty() {
                attrs.push(("srcset", s(served.join(", "))));
                // `sizes` is BOUNDED, and `100vw` is the only value the tree can
                // justify: nothing in the document says how wide this element
                // will be laid out, and the language has no media-query slot for
                // an author to say so. Stated rather than left to the HTML
                // default so the candidate arithmetic is visible in the markup.
                attrs.push(("sizes", s("100vw")));
            }
            // Phase 1077 — `Eager` emits no attribute at all (the browser's own
            // default); only `Lazy` is a declaration.
            if spec.loading == ImageLoading::Lazy {
                attrs.push(("loading", s("lazy")));
            }
            attrs.extend_from_slice(semantic_attrs);
            let refused_src = !egress_attrs.is_empty();
            push_egress_attrs(&mut attrs, egress_attrs);
            let img = void_el("img", &attrs);

            // Phase 1079 — the expansion affordance. THE BASELINE IS A REAL
            // LINK, not a marked-up control waiting for script: a reader with no
            // JavaScript — a crawler, a text browser, a locked-down client, a
            // hydration that has not finished — clicks the thumbnail and gets
            // the full-size asset in the browser's own viewer. The
            // `data-fuaran-expandable` marker is what an enhancement tier reads;
            // it is a marker on a WORKING link, never the mechanism. It is
            // VALUELESS because the slot is a bool whose `false` is the absence
            // of the attribute.
            //
            // A REFUSED `src` EMITS NO ANCHOR — the srcSet rule turned on the
            // affordance. A link to the refusal URL is exactly the dead control
            // this design exists to avoid; the image still renders, carrying its
            // refusal marker, and the reader is simply not offered an expansion
            // that could not work.
            //
            // NOTHING CROSSES THE DISPATCH GATE: no `Action`, no handler, no
            // `onclick`. The wire declares the asset reachable, the anchor makes
            // it reachable, and where it opens is a rendering choice.
            let expandable = if spec.expandable && !src.is_empty() && !refused_src {
                el(
                    "a",
                    &[
                        ("class", s("fuaran-image-expand")),
                        ("href", s(src)),
                        ("data-fuaran-expandable", AttrVal::Flag(true)),
                    ],
                    &img,
                )
            } else {
                img
            };

            // Phase 1078 — the caption. `None` returns the emission UNTOUCHED,
            // which is the acceptance criterion expressed as control flow rather
            // than as a claim: there is no wrapper to be byte-identical to,
            // because there is no wrapper. `Some` wraps it in the semantic pair,
            // which is the whole point — an ad-hoc sibling text node carried the
            // same pixels and no binding, so assistive technology read it as the
            // next paragraph. Nothing moves onto the `<figure>`: the a11y
            // projection, the egress marker and the sanitised `src` all stay on
            // the element they describe.
            //
            // Phase 1079 — the NESTING: `<figure>` wraps `<a>` wraps `<img>`.
            // The caption sits OUTSIDE the link target, deliberately. A
            // `<figcaption>` inside the anchor would make the caption's own
            // prose a click target for the expansion, and would put interactive
            // content inside the element whose job is to LABEL the image.
            match &spec.caption {
                None => expandable,
                Some(caption) => el(
                    "figure",
                    &[("class", s("fuaran-image-figure"))],
                    &format!(
                        "{expandable}{}",
                        text_el(
                            "figcaption",
                            &[("class", s("fuaran-image-figure-caption"))],
                            &render_text(ctx.sources, caption),
                        )
                    ),
                ),
            }
        }
        // Phase 1076 — the media transport (§3.6.6). Deterministic, script-free
        // markup: a real `<video>` / `<audio>` a browser plays with no runtime,
        // exactly as `Image` emits a real `<img>`. Nothing is attached — no
        // observer, no handler. A `<video controls>` is already a complete
        // interactive control in every browser, and the point of a declarative
        // media node is that the deterministic floor and the hydrated render are
        // the same element; there is no enhancement tier here as there is for
        // `Image.expandable`, because there is nothing an enhancement would add.
        //
        // Four things below are CONTRACT rather than choice, and each is
        // normative in the wire spec because a host that got any of them wrong
        // would still round-trip the bytes perfectly:
        //
        //   * `aria-label` ALWAYS. The label is mandatory on the wire and has no
        //     decorative case, so unlike `Image`'s `alt` there is no branch.
        //   * `autoplay` NEVER WITHOUT `muted`. The pairing is not a default a
        //     caller overrides — it is what the declaration MEANS, which is why
        //     the wire carries no separate `muted` slot to fall out of step with
        //     it. Every mainstream browser blocks unmuted autoplay anyway, so an
        //     unmuted emission would produce a player that silently never
        //     starts: the declaration would be a lie and the failure invisible.
        //   * NO AUTOPLAY PATHWAY ON AUDIO, at all. Not "off by default" — the
        //     `MediaKind::Audio` case carries no slot to read, so this arm has
        //     nothing to branch on and cannot acquire one by a later edit here.
        //   * BOTH URLS THROUGH THE EGRESS FLOOR. `src` and `poster` are each
        //     fetched with no user act. They differ in what a REFUSAL means: an
        //     element must have a source, so `src` collapses to the refusal URL
        //     and carries the marker, while a poster simply leaves — a `<video>`
        //     with no poster shows its first frame, which is a working
        //     rendering, whereas a poster pointing at the refusal URL is a
        //     broken image painted over the player.
        NodeKind::Media(spec) => {
            let (src, egress_attrs) = sanitize_url_for_egress(
                ctx.policy,
                EgressClass::Media,
                &try_string(ctx.sources, &spec.src).unwrap_or_default(),
            );
            let (tag, variant_class) = match spec.kind {
                MediaKind::Video { .. } => ("video", "fuaran-media fuaran-media-video"),
                MediaKind::Audio => ("audio", "fuaran-media fuaran-media-audio"),
            };
            let mut attrs: Vec<Attr> = vec![("class", s(variant_class)), ("src", s(src))];
            // The accessible name, always — but emitted ONCE. A node-level
            // `Accessibility.Label` rides `semantic_attrs` as its own
            // `aria-label`, and it takes precedence: the node-level slot is the
            // author saying this particular instance is named something else,
            // which is the same precedence `Image`'s node-level label has over
            // `alt`. This host serialises attributes to text, where a duplicate
            // resolves FIRST-wins rather than by a props merge, so emitting both
            // would silently invert that precedence instead of overriding it.
            if !semantic_attrs.iter().any(|(name, _)| *name == "aria-label") {
                attrs.push(("aria-label", s(render_text(ctx.sources, &spec.label))));
            }
            if spec.controls {
                attrs.push(("controls", AttrVal::Flag(true)));
            }
            if spec.r#loop {
                attrs.push(("loop", AttrVal::Flag(true)));
            }
            if let MediaKind::Video { autoplay, poster } = &spec.kind {
                if let Some(poster) = poster {
                    let (safe, refusal) = sanitize_url_for_egress(
                        ctx.policy,
                        EgressClass::Media,
                        &try_string(ctx.sources, poster).unwrap_or_default(),
                    );
                    // Read the refusal from the seam's own verdict, not by
                    // comparing against whatever URL it substitutes — the
                    // srcSet-candidate rule, applied to the one other URL this
                    // vocabulary fetches unprompted.
                    if !safe.is_empty() && refusal.is_empty() {
                        attrs.push(("poster", s(safe)));
                    }
                }
                // The pairing, on the tier where it governs playback.
                if *autoplay {
                    attrs.push(("autoplay", AttrVal::Flag(true)));
                    attrs.push(("muted", AttrVal::Flag(true)));
                }
            }
            attrs.extend_from_slice(semantic_attrs);
            push_egress_attrs(&mut attrs, egress_attrs);

            // Phase 1110 obligations 1, 2 and 3, and the fold is what makes the
            // third expressible: `claimed` carries the track KINDS whose default
            // has already been elected, so the FIRST election of a kind wins and
            // a later one is emitted WITHOUT the attribute. The track itself is
            // still emitted - only its claim on the menu is dropped - and the
            // election is per kind, so a captions default and a subtitles
            // default coexist.
            //
            // Obligation 2: the authored ORDER is preserved, never re-sorted.
            // That is the OPPOSITE of `srcSet`'s ascending-width rule and not an
            // inconsistency: a browser picks ONE srcset candidate by an
            // algorithm, so ordering that is canonicalisation, while a reader
            // picks a track from a menu the user agent builds in DOCUMENT order.
            //
            // Obligation 4: a refused track source DROPS the whole track. It
            // takes the POSTER's disposition rather than the source's - an
            // element must have a source, but it need not have this track, and a
            // `<track>` pointing at the refusal URL is a menu entry that opens
            // onto nothing. The refusal is read from the seam's own verdict, not
            // by comparing against whatever URL it substitutes.
            let mut claimed: Vec<TrackKind> = Vec::new();
            let mut tracks = String::new();
            for entry in &spec.tracks {
                let (safe, refusal) = sanitize_url_for_egress(
                    ctx.policy,
                    EgressClass::Media,
                    &try_string(ctx.sources, &entry.src).unwrap_or_default(),
                );
                if safe.is_empty() || !refusal.is_empty() {
                    continue;
                }
                let takes_default = entry.default && !claimed.contains(&entry.kind);
                if takes_default {
                    claimed.push(entry.kind);
                }
                tracks.push_str(&void_el(
                    "track",
                    &[
                        ("kind", s(track_kind_token(entry.kind))),
                        ("src", s(safe)),
                        ("srclang", s(entry.src_lang.clone())),
                        ("label", s(render_text(ctx.sources, &entry.label))),
                        ("default", AttrVal::Flag(takes_default)),
                    ],
                ));
            }
            let transport = el(tag, &attrs, &tracks);

            // The transcript renders as a disclosure BESIDE the transport, never
            // inside it: `<video>` and `<audio>` admit only source-ish children,
            // so a transcript placed there would be fallback content a browser
            // never shows. It carries the MEDIA's resolved label as its own
            // accessible name, so a reader meeting it out of context is told
            // which recording it transcribes. Absent, the emission is the bare
            // element it would otherwise be - the wrapper appears ONLY here.
            match &spec.transcript {
                None => transport,
                Some(transcript) => {
                    let summary = text_el(
                        "summary",
                        &[("class", s("fuaran-media-transcript-summary"))],
                        "Transcript",
                    );
                    let body = text_el(
                        "div",
                        &[("class", s("fuaran-media-transcript-body"))],
                        &render_text(ctx.sources, transcript),
                    );
                    let details = el(
                        "details",
                        &[
                            ("class", s("fuaran-media-transcript")),
                            ("aria-label", s(render_text(ctx.sources, &spec.label))),
                        ],
                        &format!("{summary}{body}"),
                    );
                    el(
                        "div",
                        &[("class", s("fuaran-media-group"))],
                        &format!("{transport}{details}"),
                    )
                }
            }
        }
        // Phase 1111 - WIRE_FORMAT.md 3.6.8. Four render obligations, none of
        // which the bytes can carry.
        NodeKind::Embed(spec) => {
            let class_name = match spec.aspect_ratio {
                ImageAspect::Natural => "fuaran-embed".to_string(),
                ImageAspect::Square => "fuaran-embed fuaran-embed-aspect-square".to_string(),
                ImageAspect::FourThree => "fuaran-embed fuaran-embed-aspect-four-three".to_string(),
                ImageAspect::ThreeTwo => "fuaran-embed fuaran-embed-aspect-three-two".to_string(),
                ImageAspect::SixteenNine => {
                    "fuaran-embed fuaran-embed-aspect-sixteen-nine".to_string()
                }
            };
            if let Some(doc) = &spec.src_doc {
                let mut attrs: Vec<Attr> = vec![
                    ("class", s(class_name)),
                    ("title", s(render_text(ctx.sources, &spec.title))),
                    ("sandbox", s("")),
                    ("loading", s("lazy")),
                    ("referrerpolicy", s("strict-origin-when-cross-origin")),
                    ("srcdoc", s(sanitize_embed_src_doc(doc))),
                ];
                attrs.extend_from_slice(semantic_attrs);
                return el("iframe", &attrs, "");
            }
            // Obligation 4 (and 19.1 rule 4): a REFUSED source omits the
            // attribute ENTIRELY. This is the one place a refusal does not take
            // 19's substitute-`about:blank` route, and the reason is the
            // element: an `<iframe>` pointed at a refusal URL RENDERS that page,
            // where one with no source is a well-defined empty browsing context
            // that fetches nothing. The refusal is still RECORDED, as the
            // egress-refusal data attribute, so "nothing was declared" and "this
            // was refused" stay different facts.
            let (src, egress_attrs) = match &spec.src {
                Some(src_binding) => sanitize_embed_src_for_egress(
                    ctx.policy,
                    &try_string(ctx.sources, src_binding).unwrap_or_default(),
                ),
                None => (None, Vec::new()),
            };
            // Obligation 2: the tokens are emitted in the vocabulary's
            // DECLARATION order and de-duplicated - by membership test rather
            // than by mapping the authored list, which is what makes both
            // properties structural. `AllowFullscreen` is NOT a sandbox token:
            // it is a permissions-policy directive and rides `allow="fullscreen"`,
            // emitted only where declared, because an empty `allow` is not the
            // same statement as an absent one.
            let has = |p: EmbedPermission| spec.permissions.contains(&p);
            let mut sandbox: Vec<&str> = Vec::new();
            if has(EmbedPermission::AllowScripts) {
                sandbox.push("allow-scripts");
            }
            if has(EmbedPermission::AllowSameOrigin) {
                sandbox.push("allow-same-origin");
            }
            if has(EmbedPermission::AllowForms) {
                sandbox.push("allow-forms");
            }
            let mut attrs: Vec<Attr> = vec![
                ("class", s(class_name)),
                // Obligation on `title` (3.6.8): emitted ALWAYS, including on a
                // refused embed. A frame with no accessible name is announced as
                // "frame" and nothing else.
                ("title", s(render_text(ctx.sources, &spec.title))),
                // Obligation 1: the sandbox declaration is emitted on EVERY
                // embed and is EMPTY when nothing is granted. Omitting it on a
                // permissionless embed produces the same markup as an
                // UNSANDBOXED frame, so the emission is unconditional rather
                // than derived from the list being non-empty.
                ("sandbox", s(sandbox.join(" "))),
                // Obligation 3: both unconditional, with no slot for either. The
                // referrer policy is deliberately NOT `no-referrer` - several
                // ubiquitous providers restrict playback by referring domain, so
                // stripping the header outright breaks a legitimate embed, while
                // sending the origin alone leaks no path and no query.
                ("loading", s("lazy")),
                ("referrerpolicy", s("strict-origin-when-cross-origin")),
            ];
            if let Some(src) = src {
                attrs.push(("src", s(src)));
            }
            if has(EmbedPermission::AllowFullscreen) {
                attrs.push(("allow", s("fullscreen")));
            }
            attrs.extend_from_slice(semantic_attrs);
            push_egress_attrs(&mut attrs, egress_attrs);
            el("iframe", &attrs, "")
        }
        // Phase 1120 - WIRE_FORMAT.md 3.6.12. The ARIA tree pattern, the roving
        // tabindex, and the whole hierarchy reachable WITHOUT SCRIPT: a server
        // rendering emits the same elements, the same ARIA and the same roving
        // tabindex, with `aria-expanded` reflecting the statically-resolvable
        // expanded state. Movement is the interactive host's addition over that
        // identical DOM, never a precondition for the document being readable.
        NodeKind::Tree(spec) => {
            let expanded = read_expanded_items(ctx.sources, spec.expanded_state_key.as_deref());
            let selected = read_selected_item(ctx.sources, spec.selection_state_key.as_deref());
            // Obligation 4: ONE tab stop for the whole widget. The focusable row
            // is the SELECTED row when it is visible, else the FIRST visible
            // row, so a server rendering and a client's first frame agree.
            let focusable = focusable_tree_item(
                spec.expanded_state_key.is_some(),
                &expanded,
                selected.as_deref(),
                &spec.items,
            );
            let rows = render_tree_items(
                ctx,
                spec,
                &expanded,
                selected.as_deref(),
                focusable.as_deref(),
                1,
                &spec.items,
            );
            el(
                "ul",
                &[("class", s("fuaran-tree")), ("role", s("tree"))],
                &rows,
            )
        }
        NodeKind::List(spec) => {
            let items: String = spec
                .items
                .iter()
                .map(|item| {
                    text_el(
                        "li",
                        &[("class", s("fuaran-list-item"))],
                        &render_text(ctx.sources, item),
                    )
                })
                .collect();
            if spec.ordered {
                el(
                    "ol",
                    &[("class", s("fuaran-list fuaran-list-ordered"))],
                    &items,
                )
            } else {
                el(
                    "ul",
                    &[("class", s("fuaran-list fuaran-list-unordered"))],
                    &items,
                )
            }
        }
        NodeKind::Toast(spec) => {
            let is_open = try_bool(ctx.sources, &spec.open) == Some(true);
            let message = text_el(
                "span",
                &[("class", s("fuaran-toast-message"))],
                &render_text(ctx.sources, &spec.message),
            );
            let dismiss = if spec.dismissable {
                text_el(
                    "button",
                    &[
                        ("class", s("fuaran-toast-dismiss")),
                        ("type", s("button")),
                        ("aria-label", s("Dismiss")),
                    ],
                    "×",
                )
            } else {
                String::new()
            };
            let mut attrs: Vec<Attr> = vec![
                (
                    "class",
                    s(format!(
                        "fuaran-toast fuaran-toast-{}",
                        tone_var(node.style.tone)
                    )),
                ),
                ("role", s("status")),
                ("aria-live", s("polite")),
            ];
            if !is_open {
                attrs.push(("hidden", AttrVal::Flag(true)));
            }
            el("div", &attrs, &format!("{message}{dismiss}"))
        }
        NodeKind::CodeBlock(spec) => {
            let container_class = if spec.line_numbers {
                "fuaran-codeblock fuaran-codeblock-numbered"
            } else {
                "fuaran-codeblock"
            };
            let copy = if spec.copyable {
                text_el(
                    "button",
                    &[
                        ("class", s("fuaran-codeblock-copy")),
                        ("type", s("button")),
                        ("aria-label", s("Copy")),
                    ],
                    "Copy",
                )
            } else {
                String::new()
            };
            let code = el(
                "pre",
                &[("class", s("fuaran-codeblock-pre"))],
                &text_el(
                    "code",
                    &[(
                        "class",
                        s(format!("fuaran-codeblock-code language-{}", spec.language)),
                    )],
                    &spec.code,
                ),
            );
            let mut attrs: Vec<Attr> = vec![
                ("class", s(container_class)),
                ("data-language", s(spec.language.clone())),
            ];
            if !spec.highlight_lines.is_empty() {
                let joined = spec
                    .highlight_lines
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                attrs.push(("data-highlight-lines", s(joined)));
            }
            el("div", &attrs, &format!("{copy}{code}"))
        }
        NodeKind::Math(spec) => {
            let source_span = text_el("span", &[("class", s("fuaran-math-source"))], &spec.source);
            match spec.display {
                MathDisplay::Block => el(
                    "div",
                    &[
                        ("class", s("fuaran-math fuaran-math-block")),
                        ("data-math-display", s("block")),
                    ],
                    &source_span,
                ),
                MathDisplay::Inline => el(
                    "span",
                    &[
                        ("class", s("fuaran-math fuaran-math-inline")),
                        ("data-math-display", s("inline")),
                    ],
                    &source_span,
                ),
            }
        }
        // Input (inert)
        NodeKind::Form(spec) => render_form(ctx, spec),
        NodeKind::Filters(specs) => render_filters(ctx, specs),
        NodeKind::Button(spec) => {
            let variant_class = button_variant_var(&node.style);
            let is_disabled = spec
                .disabled
                .as_ref()
                .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
            let label_text = render_text(ctx.sources, &spec.label);

            if spec.menu.is_empty() {
                let unwired = spec.on_click.as_ref().is_some_and(contains_unwired_action);
                let class_name = if unwired {
                    format!("fuaran-button fuaran-button-{variant_class} fuaran-button-unwired")
                } else {
                    format!("fuaran-button fuaran-button-{variant_class}")
                };
                let mut attrs: Vec<Attr> = vec![("class", s(class_name))];
                if unwired {
                    attrs.push(("title", s(UNWIRED_TOOLTIP)));
                }
                // Before `disabled`, matching the reference server renderer's order.
                attrs.extend_from_slice(semantic_attrs);
                if is_disabled {
                    attrs.push(("disabled", AttrVal::Flag(true)));
                }
                return text_el("button", &attrs, &label_text);
            }

            // Phase 3341 (D118; WIRE_FORMAT §3.6.54) — deterministic zero-JS `<details>`
            // disclosure floor matching F# `ElementPlan.InputPlan.button`.
            let base_btn_class = format!("fuaran-button fuaran-button-{variant_class}");
            let icon_span = |ic: Option<&str>| -> String {
                match ic {
                    Some(name) if !name.is_empty() => el(
                        "span",
                        &[
                            ("class", s("fuaran-icon fuaran-button-icon")),
                            ("data-icon", s(name)),
                            ("aria-hidden", s("true")),
                        ],
                        "",
                    ),
                    _ => String::new(),
                }
            };
            let chevron_html = text_el(
                "span",
                &[
                    ("class", s("fuaran-button-menu-chevron")),
                    ("aria-hidden", s("true")),
                ],
                "\u{25be}",
            );

            let mut items_html = String::new();
            for (idx, item) in spec.menu.iter().enumerate() {
                let item_label = render_text(ctx.sources, &item.label);
                let item_disabled = is_disabled || item.disabled;
                let item_class = if item.tone == ToneVariant::Default {
                    "fuaran-button-menu-item".to_string()
                } else {
                    format!(
                        "fuaran-button-menu-item fuaran-button-menu-item-{}",
                        tone_var(item.tone)
                    )
                };
                let mut item_attrs: Vec<Attr> = vec![
                    ("class", s(item_class)),
                    ("type", s("button")),
                    ("role", s("menuitem")),
                    ("data-menu-index", s(idx.to_string())),
                ];
                if let Action::CommitLocal { node_id } = &item.action {
                    item_attrs.push(("data-fuaran-commit", s(node_id.as_str())));
                }
                if item_disabled {
                    item_attrs.push(("aria-disabled", s("true")));
                    item_attrs.push(("disabled", AttrVal::Flag(true)));
                }
                let item_icon = icon_span(item.icon.as_deref());
                if item_icon.is_empty() {
                    items_html.push_str(&text_el("button", &item_attrs, &item_label));
                } else {
                    items_html.push_str(&el(
                        "button",
                        &item_attrs,
                        &format!("{item_icon}{}", escape_text(&item_label)),
                    ));
                }
            }

            let menu_list_html = el(
                "div",
                &[("class", s("fuaran-button-menu-list")), ("role", s("menu"))],
                &items_html,
            );

            let btn_icon_html = icon_span(spec.icon.as_deref());
            match &spec.on_click {
                None => {
                    let details_class = if is_disabled {
                        "fuaran-button-menu fuaran-button-menu-disabled"
                    } else {
                        "fuaran-button-menu"
                    };
                    let mut details_attrs: Vec<Attr> = vec![("class", s(details_class))];
                    if is_disabled {
                        details_attrs.push(("aria-disabled", s("true")));
                    }
                    let mut summary_attrs: Vec<Attr> = vec![(
                        "class",
                        s(format!("{base_btn_class} fuaran-button-menu-trigger")),
                    )];
                    summary_attrs.extend_from_slice(semantic_attrs);
                    if is_disabled {
                        summary_attrs.push(("aria-disabled", s("true")));
                        summary_attrs.push(("tabindex", s("-1")));
                    }
                    let summary_inner =
                        format!("{btn_icon_html}{}{chevron_html}", escape_text(&label_text));
                    el(
                        "details",
                        &details_attrs,
                        &format!(
                            "{}{menu_list_html}",
                            el("summary", &summary_attrs, &summary_inner)
                        ),
                    )
                }
                Some(primary_action) => {
                    let mut primary_attrs: Vec<Attr> = vec![
                        (
                            "class",
                            s(format!("{base_btn_class} fuaran-button-split-primary")),
                        ),
                        ("type", s("button")),
                    ];
                    if let Action::CommitLocal { node_id } = primary_action {
                        primary_attrs.push(("data-fuaran-commit", s(node_id.as_str())));
                    }
                    primary_attrs.extend_from_slice(semantic_attrs);
                    if is_disabled {
                        primary_attrs.push(("disabled", AttrVal::Flag(true)));
                    }
                    let primary_html = if btn_icon_html.is_empty() {
                        text_el("button", &primary_attrs, &label_text)
                    } else {
                        el(
                            "button",
                            &primary_attrs,
                            &format!("{btn_icon_html}{}", escape_text(&label_text)),
                        )
                    };

                    let more_label = if label_text.trim().is_empty() {
                        "More actions".to_string()
                    } else {
                        format!("More actions for {label_text}")
                    };
                    let mut summary_attrs: Vec<Attr> = vec![
                        (
                            "class",
                            s(format!(
                                "{base_btn_class} fuaran-button-menu-trigger fuaran-button-split-trigger"
                            )),
                        ),
                        ("aria-label", s(more_label)),
                    ];
                    if is_disabled {
                        summary_attrs.push(("aria-disabled", s("true")));
                        summary_attrs.push(("tabindex", s("-1")));
                    }
                    let mut details_attrs: Vec<Attr> = vec![("class", s("fuaran-button-menu"))];
                    if is_disabled {
                        details_attrs.push(("aria-disabled", s("true")));
                    }
                    let disclosure_html = el(
                        "details",
                        &details_attrs,
                        &format!(
                            "{}{menu_list_html}",
                            el("summary", &summary_attrs, &chevron_html)
                        ),
                    );

                    let split_class = if is_disabled {
                        "fuaran-button-split fuaran-button-menu-disabled"
                    } else {
                        "fuaran-button-split"
                    };
                    let mut split_attrs: Vec<Attr> =
                        vec![("class", s(split_class)), ("role", s("group"))];
                    if is_disabled {
                        split_attrs.push(("aria-disabled", s("true")));
                    }
                    el(
                        "div",
                        &split_attrs,
                        &format!("{primary_html}{disclosure_html}"),
                    )
                }
            }
        }
        NodeKind::FileUpload(spec) => {
            let accept = if spec.accept.is_empty() {
                None
            } else {
                Some(spec.accept.join(","))
            };
            let is_disabled = spec
                .disabled
                .as_ref()
                .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
            let label = text_el(
                "span",
                &[("class", s("fuaran-file-upload-label"))],
                &render_text(ctx.sources, &spec.label),
            );
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-file-upload-input")),
                ("type", s("file")),
                ("multiple", AttrVal::Flag(spec.multiple)),
            ];
            if is_disabled {
                attrs.push(("disabled", AttrVal::Flag(true)));
            }
            if let Some(accept) = accept {
                attrs.push(("accept", s(accept)));
            }
            // Phase 1115 obligation 1: a declared route is ADDITIONAL, never a
            // replacement. The `<input type="file">` and its label are emitted
            // whatever the document declares - a host that replaced the picker
            // with a drop zone would ship a pointer-only control, and there is
            // no keyboard equivalent of a drag. So the routes contribute DATA
            // ATTRIBUTES and nothing else on this tier; obligation 5 makes the
            // plain picker the conforming no-script answer.
            let mut wrapper: Vec<Attr> = vec![("class", s("fuaran-file-upload"))];
            if spec.drop_target {
                wrapper.push(("data-fuaran-upload-drop", s("declared")));
            }
            if spec.accept_paste {
                wrapper.push(("data-fuaran-upload-paste", s("declared")));
            }
            // Phase 1548 obligation 4: one read-marker per declared ceiling.
            // This floor degrades ENTIRELY and for a plainer reason than the
            // ingress routes' — HTML has no attribute for a byte ceiling, and
            // `multiple` is a boolean rather than a count — so there is nothing
            // a zero-JS document could enforce. The marker therefore records
            // only THAT a ceiling was declared and never its VALUE: nothing on
            // this path can act on the number, so carrying it would claim an
            // enforcement that is not there.
            if spec.max_bytes.is_some() {
                wrapper.push(("data-fuaran-upload-max-bytes", s("declared")));
            }
            if spec.max_files.is_some() {
                wrapper.push(("data-fuaran-upload-max-files", s("declared")));
            }
            el(
                "label",
                &wrapper,
                &format!("{label}{}", void_el("input", &attrs)),
            )
        }
        NodeKind::Select(spec) => render_select(ctx, spec),
        NodeKind::Toggle(spec) => {
            let current = try_bool(ctx.sources, &spec.value).unwrap_or(false);
            let is_disabled = spec
                .disabled
                .as_ref()
                .and_then(|b| try_bool(ctx.sources, b))
                .unwrap_or(false);
            let is_switch = spec.appearance == crate::wire::ToggleAppearance::Switch;
            let appearance_class = if is_switch {
                "fuaran-toggle-switch"
            } else {
                "fuaran-toggle-checkbox"
            };
            let mut input_attrs: Vec<(&str, AttrVal)> =
                vec![("class", s("fuaran-toggle-input")), ("type", s("checkbox"))];
            if is_switch {
                input_attrs.push(("role", s("switch")));
                input_attrs.push(("aria-checked", s(if current { "true" } else { "false" })));
            }
            if current {
                input_attrs.push(("checked", AttrVal::Flag(true)));
            }
            if is_disabled {
                input_attrs.push(("disabled", AttrVal::Flag(true)));
            }
            let input = void_el("input", &input_attrs);
            let label = text_el(
                "span",
                &[("class", s("fuaran-toggle-label"))],
                &render_text(ctx.sources, &spec.label),
            );
            el(
                "label",
                &[("class", s(format!("fuaran-toggle {appearance_class}")))],
                &format!("{input}{label}"),
            )
        }
        // Visualisation (DataGrid & Chart stream directly in `render_kind_into`)
        NodeKind::Map(spec) => render_map(ctx, &node.state, spec),
        // Structural
        // The identity-only placeholder (WIRE_FORMAT 25.7, Phase 2917): this
        // host registers no Custom renderer and holds no contract card, so every
        // Custom node is this element, pinned by the `custom-placeholder/` family.
        NodeKind::Custom(spec) => text_el(
            "div",
            &[
                (
                    "class",
                    s(format!(
                        "fuaran-kind-custom-placeholder fuaran-custom-{}-{}",
                        sanitise_class_fragment(&spec.module_id),
                        sanitise_class_fragment(&spec.component_id)
                    )),
                ),
                ("data-fuaran-custom-module", s(spec.module_id.as_str())),
                (
                    "data-fuaran-custom-component",
                    s(spec.component_id.as_str()),
                ),
            ],
            &format!("[fuaran:custom {}.{}]", spec.module_id, spec.component_id),
        ),
        NodeKind::Mount(spec) => {
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-mount-placeholder")),
                ("data-fuaran-mount-scope", s(spec.scope_id.clone())),
            ];
            let reanchor = format_mount_reanchor_style(&ctx.theme_scope.borrow());
            if !reanchor.is_empty() {
                attrs.push(("style", s(reanchor)));
            }
            text_el(
                "div",
                &attrs,
                &format!(
                    "[fuaran:mount '{}' — guest loader not attached]",
                    spec.scope_id
                ),
            )
        }
    }
}

// ─── Box & Divider (Phase 3159 / D78) ─────────────────────────────────────────

fn render_divider(ctx: &Ctx<'_>, spec: &DividerSpec) -> String {
    let is_vertical = spec.orientation == Orientation::Vertical;
    let Some(label) = &spec.label else {
        if !is_vertical {
            return void_el(
                "hr",
                &[("class", s("fuaran-divider fuaran-divider-horizontal"))],
            );
        }
        return el(
            "div",
            &[
                ("class", s("fuaran-divider fuaran-divider-vertical")),
                ("role", s("separator")),
                ("aria-orientation", s("vertical")),
            ],
            "",
        );
    };
    let dir_class = if is_vertical {
        " fuaran-divider-vertical"
    } else {
        ""
    };
    let mut attrs: Vec<Attr> = vec![
        (
            "class",
            s(format!("fuaran-divider fuaran-divider-labelled{dir_class}")),
        ),
        ("role", s("separator")),
    ];
    if is_vertical {
        attrs.push(("aria-orientation", s("vertical")));
    }
    el(
        "div",
        &attrs,
        &text_el(
            "span",
            &[("class", s("fuaran-divider-label"))],
            &render_text(ctx.sources, label),
        ),
    )
}

fn render_box_into(ctx: &Ctx<'_>, spec: &BoxSpec, out: &mut String) {
    // Phase 1473 - appended to whichever element this box becomes, on every
    // branch: the declaration is about THIS container, and a branch that
    // dropped it would honour the document on some layouts and not others.
    let (role_tag, role_class) = box_role_tag_and_class(spec.role);
    let brk = print_break_classes(spec.keep_together, spec.break_before);
    let mut extra_attrs: Vec<Attr> = Vec::new();
    let (layout_class, inline_style): (String, Option<String>) = match &spec.layout {
        BoxLayout::Auto => ("fuaran-layout-dashboard".to_string(), None),
        BoxLayout::Grid {
            cols,
            gap,
            template_columns,
        } => {
            let declared_template = template_columns
                .clone()
                .unwrap_or_else(|| format!("repeat({cols}, 1fr)"));
            let template_ok = is_safe_css_value(&declared_template);
            let template = if template_ok {
                declared_template
            } else {
                String::new()
            };
            let style = match gap {
                Some(gap) => format!("grid-template-columns:{template};gap:{gap}px"),
                None => format!("grid-template-columns:{template}"),
            };
            if !template_ok {
                extra_attrs.push((CSS_REFUSAL_ATTRIBUTE, s("grid-template-columns")));
            }
            // Phase 3206 - the narrow-screen rules cannot read the template, so
            // the grid states whether it was declared, or comes from a count of one.
            let fact = if template_columns.is_some() {
                " fuaran-layout-grid-declared"
            } else if *cols == 1 {
                " fuaran-layout-grid-single"
            } else {
                ""
            };
            (format!("fuaran-layout-grid{fact}"), Some(style))
        }
        BoxLayout::Masonry { cols, gap } => {
            // WIRE_FORMAT §3.6.7 — column-fill, realised with the CSS multi-column
            // family. `grid-template-rows: masonry` is NOT the mechanism.
            let style = match gap {
                Some(gap) => format!("column-count:{cols};gap:{gap}px"),
                None => format!("column-count:{cols}"),
            };
            let fact = if *cols == 1 {
                " fuaran-layout-masonry-single"
            } else {
                ""
            };
            (format!("fuaran-layout-masonry{fact}"), Some(style))
        }
        BoxLayout::Flex {
            direction,
            gap,
            wrap,
        } => {
            let dir = if *direction == Orientation::Horizontal {
                "fuaran-stack-horizontal"
            } else {
                "fuaran-stack-vertical"
            };
            let wrap_cls = if *wrap { " fuaran-stack-wrap" } else { "" };
            let style = gap.map(|g| format!("gap:{g}px"));
            (format!("fuaran-layout-stack {dir}{wrap_cls}"), style)
        }
    };
    let (theme_style, theme_refused) = sanitize_theme_scope(spec.theme_scope.as_deref());
    let prev_scope = if !theme_style.is_empty() {
        let next = merge_theme_scope_from_style(&ctx.theme_scope.borrow(), &theme_style);
        Some(ctx.theme_scope.replace(next))
    } else {
        None
    };
    let key_bindings_str = (!spec.key_bindings.is_empty()).then(|| {
        spec.key_bindings
            .iter()
            .map(|kb| kb.key.as_str())
            .collect::<Vec<_>>()
            .join(",")
    });
    if let Some(heading) = &spec.heading {
        let mut outer_attrs: Vec<Attr> = vec![("class", s(format!("{role_class}{brk}")))];
        if !theme_style.is_empty() {
            outer_attrs.push(("style", s(theme_style)));
        }
        if theme_refused {
            outer_attrs.push((CSS_REFUSAL_ATTRIBUTE, s("themeScope")));
        }
        if let Some(ref keys) = key_bindings_str {
            outer_attrs.push(("tabindex", s("0")));
            outer_attrs.push(("data-fuaran-key-bindings", s(keys)));
        }
        push_open_tag(out, role_tag, &outer_attrs);
        push_text_el(
            out,
            "header",
            &[("class", s("fuaran-card-heading"))],
            &render_text(ctx.sources, heading),
        );
        let mut body_attrs: Vec<Attr> =
            vec![("class", s(format!("fuaran-card-body {layout_class}")))];
        if let Some(style) = inline_style {
            body_attrs.push(("style", s(style)));
        }
        body_attrs.extend(extra_attrs);
        push_open_tag(out, "div", &body_attrs);
        render_children_into(ctx, &spec.children, out);
        push_close_tag(out, "div");
        push_close_tag(out, role_tag);
        if let Some(prev) = prev_scope {
            ctx.theme_scope.replace(prev);
        }
        return;
    }
    let combined_style = match (theme_style.is_empty(), inline_style) {
        (false, Some(inline)) => Some(format!("{theme_style};{inline}")),
        (false, None) => Some(theme_style),
        (true, Some(inline)) => Some(inline),
        (true, None) => None,
    };
    let mut attrs: Vec<Attr> = vec![("class", s(format!("{role_class} {layout_class}{brk}")))];
    if let Some(style) = combined_style {
        attrs.push(("style", s(style)));
    }
    attrs.extend(extra_attrs);
    if theme_refused {
        attrs.push((CSS_REFUSAL_ATTRIBUTE, s("themeScope")));
    }
    if let Some(ref keys) = key_bindings_str {
        attrs.push(("tabindex", s("0")));
        attrs.push(("data-fuaran-key-bindings", s(keys)));
    }
    push_open_tag(out, role_tag, &attrs);
    render_children_into(ctx, &spec.children, out);
    push_close_tag(out, role_tag);
    if let Some(prev) = prev_scope {
        ctx.theme_scope.replace(prev);
    }
}

fn render_disclosure_into(ctx: &Ctx<'_>, spec: &DisclosureSpec, out: &mut String) {
    let resolved_open = try_bool(ctx.sources, &spec.open).unwrap_or(spec.default_open);
    push_open_tag(
        out,
        "details",
        &[
            ("class", s("fuaran-layout-disclosure")),
            ("open", AttrVal::Flag(resolved_open)),
        ],
    );
    push_text_el(
        out,
        "summary",
        &[("class", s("fuaran-disclosure-summary"))],
        &render_text(ctx.sources, &spec.heading),
    );
    push_open_tag(out, "div", &[("class", s("fuaran-disclosure-body"))]);
    render_children_into(ctx, &spec.children, out);
    push_close_tag(out, "div");
    push_close_tag(out, "details");
}

fn render_modal_into(ctx: &Ctx<'_>, spec: &ModalSpec, out: &mut String) {
    // Overlay render-fidelity contract: ALWAYS in the DOM; closed = `hidden`;
    // positioned by CSS. Inert server-side.
    let is_open = try_bool(ctx.sources, &spec.open) == Some(true);
    // WIRE_FORMAT.md 3.6.11 - the two modalities take DIFFERENT class families
    // rather than one family with a modifier: a popover is not a modal that
    // happens to be smaller, and the surfaces are styled independently.
    let popover = spec.modality == ModalityKind::Popover;
    let (outer_class, heading_class, dismiss_class, body_class, surface_class) = if popover {
        (
            "fuaran-popover",
            "fuaran-popover-heading",
            "fuaran-popover-dismiss",
            "fuaran-popover-body",
            "fuaran-popover-surface",
        )
    } else {
        (
            "fuaran-modal-overlay",
            "fuaran-modal-heading",
            "fuaran-modal-dismiss",
            "fuaran-modal-body",
            "fuaran-modal-dialog",
        )
    };
    let mut outer_attrs: Vec<Attr> = vec![("class", s(outer_class))];
    if !is_open {
        outer_attrs.push(("hidden", AttrVal::Flag(true)));
    }
    if let Some(anchor) = &spec.anchor
        && popover
    {
        outer_attrs.push(("data-fuaran-popover-anchor", s(anchor.clone())));
    }
    let overlay_theme_style = format_theme_scope_style(&ctx.theme_scope.borrow());
    if !overlay_theme_style.is_empty() {
        outer_attrs.push(("style", s(overlay_theme_style)));
    }
    let mut surface_attrs: Vec<Attr> = vec![("class", s(surface_class)), ("role", s("dialog"))];
    if !popover {
        surface_attrs.push(("aria-modal", s("true")));
    }
    push_open_tag(out, "div", &outer_attrs);
    push_open_tag(out, "div", &surface_attrs);
    if let Some(h) = &spec.heading {
        push_text_el(
            out,
            "h2",
            &[("class", s(heading_class))],
            &render_text(ctx.sources, h),
        );
    }
    if spec.dismissable {
        push_text_el(
            out,
            "button",
            &[
                ("class", s(dismiss_class)),
                ("type", s("button")),
                ("aria-label", s("Close")),
            ],
            "×",
        );
    }
    push_open_tag(out, "div", &[("class", s(body_class))]);
    render_children_into(ctx, &spec.children, out);
    push_close_tag(out, "div");
    push_close_tag(out, "div");
    push_close_tag(out, "div");
}

fn render_scroll_area_into(ctx: &Ctx<'_>, spec: &ScrollAreaSpec, out: &mut String) {
    let axis_class = match spec.orientation {
        ScrollOrientation::Horizontal => "fuaran-scrollarea fuaran-scrollarea-horizontal",
        ScrollOrientation::Both => "fuaran-scrollarea fuaran-scrollarea-both",
        ScrollOrientation::Vertical => "fuaran-scrollarea fuaran-scrollarea-vertical",
    };
    let mut style_parts: Vec<String> = Vec::new();
    if let Some(max_height) = spec.max_height {
        style_parts.push(format!("max-height:{max_height}px"));
    }
    if let Some(max_width) = spec.max_width {
        style_parts.push(format!("max-width:{max_width}px"));
    }
    let mut attrs: Vec<Attr> = vec![("class", s(axis_class)), ("tabindex", s("0"))];
    if spec.follow_end {
        attrs.push(("data-fuaran-follow-end", s("true")));
    }
    if !style_parts.is_empty() {
        attrs.push(("style", s(style_parts.join(";"))));
    }
    push_open_tag(out, "div", &attrs);
    render_children_into(ctx, &spec.children, out);
    push_close_tag(out, "div");
}

// ─── Tabs ────────────────────────────────────────────────────────────────────

fn render_tabs_into(ctx: &Ctx<'_>, parent_node_id: &str, spec: &TabsSpec, out: &mut String) {
    struct PerTab {
        label: String,
        icon: Option<String>,
        disabled: bool,
    }

    let label_from_child = |child: &Node| -> String {
        if let NodeKind::Box(bs) = &child.kind
            && let Some(heading) = &bs.heading
        {
            return render_text(ctx.sources, heading);
        }
        child.id.clone()
    };

    let per_tab: Vec<PerTab> = match &spec.tab_headers {
        Some(headers) => headers
            .iter()
            .map(|h| PerTab {
                label: render_text(ctx.sources, &h.label),
                icon: h.icon.clone(),
                disabled: h
                    .disabled
                    .as_ref()
                    .and_then(|d| try_bool(ctx.sources, d))
                    .unwrap_or(false),
            })
            .collect(),
        None => spec
            .children
            .iter()
            .map(|child| PerTab {
                label: label_from_child(child),
                icon: None,
                disabled: false,
            })
            .collect(),
    };

    let is_vertical = spec.orientation == Orientation::Vertical;
    let orientation_class = if is_vertical {
        "fuaran-tabs-vertical"
    } else {
        "fuaran-tabs-horizontal"
    };

    let resolved_from_tag: Option<usize> = match (&spec.tab_tags, &spec.active_tag) {
        (Some(tags), Some(active_tag)) => {
            try_string(ctx.sources, active_tag).and_then(|tag| tags.iter().position(|t| *t == tag))
        }
        _ => None,
    };
    let raw_index = resolved_from_tag
        .or_else(|| try_number(ctx.sources, &spec.active_index).map(|n| n.max(0.0) as usize))
        .unwrap_or(0);
    let active_index = raw_index.min(spec.children.len().saturating_sub(1));
    let active_child = spec
        .children
        .get(active_index)
        .or_else(|| spec.children.first());

    let tab_id = |i: usize| format!("{parent_node_id}-tab-{i}");
    let panel_id = |i: usize| format!("{parent_node_id}-panel-{i}");

    push_open_tag(
        out,
        "div",
        &[(
            "class",
            s(format!("fuaran-layout-tabs {orientation_class}")),
        )],
    );
    push_open_tag(
        out,
        "div",
        &[
            ("class", s("fuaran-tabs-bar")),
            ("role", s("tablist")),
            (
                "aria-orientation",
                s(if is_vertical {
                    "vertical"
                } else {
                    "horizontal"
                }),
            ),
        ],
    );
    for (i, t) in per_tab.iter().enumerate() {
        let is_active = i == active_index;
        let classes = match (is_active, t.disabled) {
            (false, false) => "fuaran-tab",
            (true, false) => "fuaran-tab fuaran-tab-active",
            (false, true) => "fuaran-tab fuaran-tab-disabled",
            (true, true) => "fuaran-tab fuaran-tab-active fuaran-tab-disabled",
        };
        let mut attrs: Vec<Attr> = vec![
            ("id", s(tab_id(i))),
            ("class", s(classes)),
            ("role", s("tab")),
            ("aria-selected", s(if is_active { "true" } else { "false" })),
            ("aria-controls", s(panel_id(i))),
            ("tabindex", s(if is_active { "0" } else { "-1" })),
            ("data-tab-index", s(i.to_string())),
        ];
        if t.disabled {
            attrs.push(("aria-disabled", s("true")));
            attrs.push(("disabled", AttrVal::Flag(true)));
        }
        push_open_tag(out, "button", &attrs);
        if let Some(icon) = &t.icon {
            push_text_el(out, "span", &[("class", s("fuaran-tab-icon"))], icon);
        }
        push_text_el(out, "span", &[("class", s("fuaran-tab-label"))], &t.label);
        push_close_tag(out, "button");
    }
    push_close_tag(out, "div");

    push_open_tag(out, "div", &[("class", s("fuaran-tabs-panels"))]);
    if let Some(child) = active_child {
        push_open_tag(
            out,
            "div",
            &[
                ("id", s(panel_id(active_index))),
                ("role", s("tabpanel")),
                ("aria-labelledby", s(tab_id(active_index))),
                ("tabindex", s("0")),
                ("class", s("fuaran-tabs-panel")),
            ],
        );
        render_node_into(ctx, child, out);
        push_close_tag(out, "div");
    }
    push_close_tag(out, "div");
    push_close_tag(out, "div");
}

// ─── Sparkline ───────────────────────────────────────────────────────────────

fn render_sparkline_into(ctx: &Ctx<'_>, spec: &crate::wire::SparklineSpec, out: &mut String) {
    let series = resolve_float_seq(ctx.sources, &spec.source);
    match super::sparkline_lowering::try_lower_sparkline(&series) {
        Some(drawing) => {
            out.push_str("<div class=\"fuaran-sparkline\">");
            drawing_svg_into(ctx, &drawing, None, out);
            out.push_str("</div>");
        }
        None => push_text_el(
            out,
            "div",
            &[("class", s("fuaran-sparkline fuaran-sparkline-empty"))],
            EM_DASH,
        ),
    }
}

// ─── Drawing (Phase 525) — inline SVG for the server-HTML tier ────────────────
//
// A byte-faithful port of the canonical F# `Renderer.Core.DrawingSvg` builder
// (mirrored by the TS / Python / Go hosts): static geometry lowered to inline
// `<svg>` — same path `d`, coordinate/number form, XML escaping, open-shape
// `fill="none"` defaults, `role="img"` + optional `<title>`/`<desc>` (a11y),
// and the parity-locked `fuaran-drawing*` class vocabulary. Only `DrawStyle`
// carries `Binding`s (resolved Static; the headless baseline omits the rest).

fn push_draw_num(out: &mut String, n: f64) {
    if !n.is_finite() {
        out.push('0');
    } else if n == n.floor() && n.abs() < 1e15 {
        let _ = write!(out, "{}", n as i64);
    } else {
        let _ = write!(out, "{n}");
    }
}

fn draw_static_str(b: &crate::wire::Binding) -> Option<&str> {
    match b {
        crate::wire::Binding::Static {
            value: crate::wire::StaticValue::Ast(crate::canonical::JVal::Str(v)),
        } => Some(v.as_str()),
        _ => None,
    }
}

fn draw_static_number(b: &crate::wire::Binding) -> Option<f64> {
    match b {
        crate::wire::Binding::Static {
            value: crate::wire::StaticValue::Ast(crate::canonical::JVal::Num(n)),
        } => Some(*n),
        _ => None,
    }
}

fn push_draw_style_attrs(
    style: &crate::wire::DrawStyle,
    default_fill_none: bool,
    out: &mut String,
) {
    match &style.fill {
        Some(b) => {
            if let Some(v) = draw_static_str(b) {
                // A paint is a CLOSED colour grammar, not a free string.
                // `escape_attr` makes a value safe as MARKUP and says nothing
                // about what it MEANS, and `url(https://collector/x)` in an SVG
                // `fill` names a paint server the user agent FETCHES — on
                // render, with no user act, outside the egress policy.
                out.push_str(" fill=\"");
                push_escaped_attr(out, &sanitize_paint_value(v));
                out.push('"');
            }
        }
        None => {
            if default_fill_none {
                out.push_str(" fill=\"none\"");
            }
        }
    }
    if let Some(v) = style.opacity.as_ref().and_then(draw_static_number) {
        out.push_str(" opacity=\"");
        push_draw_num(out, v);
        out.push('"');
    }
    if let Some(v) = style.stroke.as_ref().and_then(draw_static_str) {
        out.push_str(" stroke=\"");
        push_escaped_attr(out, &sanitize_paint_value(v));
        out.push('"');
    }
    if let Some(v) = style.stroke_width.as_ref().and_then(draw_static_number) {
        out.push_str(" stroke-width=\"");
        push_draw_num(out, v);
        out.push('"');
    }
    // Phase 3126 — lengths of ink and of gap: one to eight finite numbers above zero.
    // Anything else is not a dash and the stroke is whole.
    if let Some(dash) = style.stroke_dash.as_ref().filter(|dash| {
        (1..=8).contains(&dash.len()) && dash.iter().all(|n| n.is_finite() && *n > 0.0)
    }) {
        out.push_str(" stroke-dasharray=\"");
        for (i, n) in dash.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            push_draw_num(out, *n);
        }
        out.push('"');
    }
    if let Some(ta) = &style.text_anchor {
        let anchor = match ta {
            crate::wire::TextAnchor::Start => "start",
            crate::wire::TextAnchor::Middle => "middle",
            crate::wire::TextAnchor::End => "end",
        };
        out.push_str(" text-anchor=\"");
        out.push_str(anchor);
        out.push('"');
    }
    if let Some(ff) = &style.font_family {
        out.push_str(" font-family=\"");
        push_escaped_attr(out, ff);
        out.push('"');
    }
    if let Some(fs) = style.font_size {
        out.push_str(" font-size=\"");
        push_draw_num(out, fs);
        out.push_str("px\"");
    }
    if let Some(em) = &style.emphasis {
        let weight = match em {
            crate::wire::Emphasis::Quiet => "300",
            crate::wire::Emphasis::Normal => "400",
            crate::wire::Emphasis::Loud => "700",
        };
        out.push_str(" font-weight=\"");
        out.push_str(weight);
        out.push('"');
    }
    if let Some(m) = &style.mark_id {
        out.push_str(" data-fuaran-mark=\"");
        push_escaped_attr(out, m);
        out.push('"');
    }
    if let Some(fact) = &style.fact_id {
        out.push_str(" data-fuaran-fact=\"");
        push_escaped_attr(out, fact);
        out.push('"');
    }
}

/// Phase 875 — round line joins + caps on a STROKED path shape (`Polyline` /
/// `Polygon` / `Curve`).
fn stroke_join_attrs(style: &crate::wire::DrawStyle) -> &'static str {
    match style.stroke.as_ref().and_then(draw_static_str) {
        Some(_) => " stroke-linejoin=\"round\" stroke-linecap=\"round\"",
        None => "",
    }
}

fn push_draw_points(points: &[crate::wire::DrawPoint], out: &mut String) {
    for (i, p) in points.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        push_draw_num(out, p.x);
        out.push(',');
        push_draw_num(out, p.y);
    }
}

fn push_draw_pt(p: &crate::wire::DrawPoint, out: &mut String) {
    push_draw_num(out, p.x);
    out.push(' ');
    push_draw_num(out, p.y);
}

fn push_draw_path_d(commands: &[crate::wire::CurveCommand], out: &mut String) {
    use crate::wire::CurveCommand as C;
    for (i, c) in commands.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match c {
            C::MoveTo(to) => {
                out.push('M');
                push_draw_pt(to, out);
            }
            C::LineTo(to) => {
                out.push('L');
                push_draw_pt(to, out);
            }
            C::CubicTo {
                control1,
                control2,
                to,
            } => {
                out.push('C');
                push_draw_pt(control1, out);
                out.push(' ');
                push_draw_pt(control2, out);
                out.push(' ');
                push_draw_pt(to, out);
            }
            C::QuadraticTo { control, to } => {
                out.push('Q');
                push_draw_pt(control, out);
                out.push(' ');
                push_draw_pt(to, out);
            }
            C::Close => out.push('Z'),
        }
    }
}

/// The Drawing builder's XML escape — all five escapable characters
/// (`& < > " '`), with `'` encoded as `&#39;`, matching the reference builder
/// byte-for-byte.
fn push_draw_escape(out: &mut String, value: &str) {
    push_escaped_five(out, value, "&#39;");
}

fn push_draw_tip_child(ctx: &Ctx<'_>, style: &crate::wire::DrawStyle, out: &mut String) {
    if let Some(t) = &style.tip {
        out.push_str("<title>");
        push_draw_escape(out, &render_text(ctx.sources, t));
        out.push_str("</title>");
    }
}

fn push_draw_close(ctx: &Ctx<'_>, style: &crate::wire::DrawStyle, element: &str, out: &mut String) {
    match &style.tip {
        None => out.push_str("/>"),
        Some(_) => {
            out.push('>');
            push_draw_tip_child(ctx, style, out);
            out.push_str("</");
            out.push_str(element);
            out.push('>');
        }
    }
}

fn render_shape_depth_into(ctx: &Ctx<'_>, sh: &crate::wire::Shape, depth: usize, out: &mut String) {
    if depth > crate::limits::MAX_NODE_DEPTH {
        out.push_str("<g class=\"fuaran-drawing-group fuaran-depth-exceeded\" data-fuaran-drawing-depth=\"exceeded\"/>");
        return;
    }
    use crate::wire::Shape as S;
    match sh {
        S::Group { children, style } => {
            out.push_str("<g class=\"fuaran-drawing-group\"");
            push_draw_style_attrs(style, false, out);
            out.push('>');
            push_draw_tip_child(ctx, style, out);
            for c in children {
                render_shape_depth_into(ctx, c, depth + 1, out);
            }
            out.push_str("</g>");
        }
        S::Rectangle {
            x,
            y,
            width,
            height,
            corner_radius,
            style,
        } => {
            out.push_str("<rect class=\"fuaran-drawing-rect\" x=\"");
            push_draw_num(out, *x);
            out.push_str("\" y=\"");
            push_draw_num(out, *y);
            out.push_str("\" width=\"");
            push_draw_num(out, *width);
            out.push_str("\" height=\"");
            push_draw_num(out, *height);
            out.push('"');
            if let Some(cr) = corner_radius {
                out.push_str(" rx=\"");
                push_draw_num(out, *cr);
                out.push('"');
            }
            push_draw_style_attrs(style, false, out);
            push_draw_close(ctx, style, "rect", out);
        }
        S::Line {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            out.push_str("<line class=\"fuaran-drawing-line\" x1=\"");
            push_draw_num(out, *x1);
            out.push_str("\" y1=\"");
            push_draw_num(out, *y1);
            out.push_str("\" x2=\"");
            push_draw_num(out, *x2);
            out.push_str("\" y2=\"");
            push_draw_num(out, *y2);
            out.push('"');
            push_draw_style_attrs(style, false, out);
            push_draw_close(ctx, style, "line", out);
        }
        S::Polyline { points, style } => {
            out.push_str("<polyline class=\"fuaran-drawing-polyline\" points=\"");
            push_draw_points(points, out);
            out.push('"');
            push_draw_style_attrs(style, true, out);
            out.push_str(stroke_join_attrs(style));
            push_draw_close(ctx, style, "polyline", out);
        }
        S::Polygon { points, style } => {
            out.push_str("<polygon class=\"fuaran-drawing-polygon\" points=\"");
            push_draw_points(points, out);
            out.push('"');
            push_draw_style_attrs(style, false, out);
            out.push_str(stroke_join_attrs(style));
            push_draw_close(ctx, style, "polygon", out);
        }
        S::Curve { commands, style } => {
            out.push_str("<path class=\"fuaran-drawing-curve\" d=\"");
            push_draw_path_d(commands, out);
            out.push('"');
            push_draw_style_attrs(style, true, out);
            out.push_str(stroke_join_attrs(style));
            push_draw_close(ctx, style, "path", out);
        }
        S::Circle { cx, cy, r, style } => {
            out.push_str("<circle class=\"fuaran-drawing-circle\" cx=\"");
            push_draw_num(out, *cx);
            out.push_str("\" cy=\"");
            push_draw_num(out, *cy);
            out.push_str("\" r=\"");
            push_draw_num(out, *r);
            out.push('"');
            push_draw_style_attrs(style, false, out);
            push_draw_close(ctx, style, "circle", out);
        }
        S::Ellipse {
            cx,
            cy,
            rx,
            ry,
            style,
        } => {
            out.push_str("<ellipse class=\"fuaran-drawing-ellipse\" cx=\"");
            push_draw_num(out, *cx);
            out.push_str("\" cy=\"");
            push_draw_num(out, *cy);
            out.push_str("\" rx=\"");
            push_draw_num(out, *rx);
            out.push_str("\" ry=\"");
            push_draw_num(out, *ry);
            out.push('"');
            push_draw_style_attrs(style, false, out);
            push_draw_close(ctx, style, "ellipse", out);
        }
        S::Label { x, y, text, style } => {
            out.push_str("<text class=\"fuaran-drawing-label\" x=\"");
            push_draw_num(out, *x);
            out.push_str("\" y=\"");
            push_draw_num(out, *y);
            out.push('"');
            if let Some(deg) = style.rotation {
                out.push_str(" transform=\"rotate(");
                push_draw_num(out, deg);
                out.push(' ');
                push_draw_num(out, *x);
                out.push(' ');
                push_draw_num(out, *y);
                out.push_str(")\"");
            }
            push_draw_style_attrs(style, false, out);
            out.push('>');
            push_draw_tip_child(ctx, style, out);
            push_draw_escape(out, &render_text(ctx.sources, text));
            out.push_str("</text>");
        }
    }
}

/// Phase 921 — terminate a title with `.` unless it already ends in sentence
/// punctuation, so the composed accessible name reads as two sentences rather
/// than one run-on.
fn terminate_title(t: &str) -> String {
    match t.chars().last() {
        None | Some('.') | Some('!') | Some('?') => t.to_string(),
        Some(_) => format!("{t}."),
    }
}

fn push_root_aria_label(ctx: &Ctx<'_>, spec: &crate::wire::DrawingSpec, out: &mut String) {
    let Some(d) = spec.description.as_ref() else {
        return;
    };
    let desc_text = render_text(ctx.sources, d);
    let title_text = spec
        .title
        .as_ref()
        .map(|t| terminate_title(&render_text(ctx.sources, t)))
        .unwrap_or_default();
    out.push_str(" aria-label=\"");
    if !title_text.is_empty() {
        push_draw_escape(out, &title_text);
        out.push(' ');
    }
    push_draw_escape(out, &desc_text);
    out.push('"');
}

/// Stream the bare `<svg class="fuaran-drawing">` element directly into `out`,
/// inserting optional `aria-details="<escaped_id>"` right after `role="img"`
/// when called from `chart_table_host_into`.
fn drawing_svg_into(
    ctx: &Ctx<'_>,
    spec: &crate::wire::DrawingSpec,
    aria_details_escaped_id: Option<&str>,
    out: &mut String,
) {
    let vb = &spec.view_box;
    out.push_str(DRAWING_ROOT_OPEN);
    if let Some(id) = aria_details_escaped_id {
        out.push_str(" aria-details=\"");
        out.push_str(id);
        out.push('"');
    }
    out.push_str(" viewBox=\"");
    push_draw_num(out, vb.min_x);
    out.push(' ');
    push_draw_num(out, vb.min_y);
    out.push(' ');
    push_draw_num(out, vb.width);
    out.push(' ');
    push_draw_num(out, vb.height);
    out.push('"');
    push_root_aria_label(ctx, spec, out);
    push_draw_style_attrs(&spec.style, false, out);
    out.push('>');
    if let Some(t) = &spec.title {
        out.push_str("<title>");
        push_draw_escape(out, &render_text(ctx.sources, t));
        out.push_str("</title>");
    }
    if let Some(d) = &spec.description {
        out.push_str("<desc>");
        push_draw_escape(out, &render_text(ctx.sources, d));
        out.push_str("</desc>");
    }
    for s in &spec.shapes {
        render_shape_depth_into(ctx, s, 1, out);
    }
    out.push_str("</svg>");
}

fn render_drawing_into(ctx: &Ctx<'_>, spec: &crate::wire::DrawingSpec, out: &mut String) {
    out.push_str("<div>");
    drawing_svg_into(ctx, spec, None, out);
    out.push_str("</div>");
}

// ─── Inputs (inert) ──────────────────────────────────────────────────────────

/// An option as a control offers it: its value, and its label resolved to text.
struct DrawnOption {
    value: String,
    label: String,
}

/// The options every option-bearing control offers. The placeholder of a source that
/// could not cross the wire is no option (WIRE_FORMAT §5); an option an author gave the
/// same value under a label of its own is one.
fn drawn_options(ctx: &Ctx<'_>, options: &Binding) -> Vec<DrawnOption> {
    const OPAQUE: &str = "<opaque>";
    resolve_options(ctx.sources, options)
        .into_iter()
        .filter(|o| o.value != OPAQUE || !matches!(&o.label, TextSource::Literal(l) if l == OPAQUE))
        .map(|o| DrawnOption {
            label: render_text(ctx.sources, &o.label),
            value: o.value,
        })
        .collect()
}

fn option_el(option: &DrawnOption, selected: bool) -> String {
    text_el(
        "option",
        &[
            ("value", s(option.value.clone())),
            ("selected", AttrVal::Flag(selected)),
        ],
        &option.label,
    )
}

/// The value a single-choice control holds. The empty string is no choice.
fn chosen_value(sources: &BindingSources, value: &Binding) -> Option<String> {
    try_string(sources, value).filter(|v| !v.is_empty())
}

/// The options of a `Choice`, which a form field and a filter chip share: a leading dash
/// that makes "none" selectable, then the options, the held one selected.
fn choice_options(ctx: &Ctx<'_>, options: &Binding, value: &Binding) -> String {
    let chosen = chosen_value(ctx.sources, value);
    let dash = DrawnOption {
        value: String::new(),
        label: EM_DASH.to_string(),
    };
    std::iter::once(option_el(&dash, chosen.is_none()))
        .chain(
            drawn_options(ctx, options)
                .iter()
                .map(|o| option_el(o, chosen.as_ref() == Some(&o.value))),
        )
        .collect()
}

/// The suggestions behind a `Combobox` or a `Tokens` input.
fn datalist(ctx: &Ctx<'_>, id: String, options: &Binding) -> String {
    let options: String = drawn_options(ctx, options)
        .iter()
        .map(|o| option_el(o, false))
        .collect();
    el("datalist", &[("id", s(id))], &options)
}

fn render_select(ctx: &Ctx<'_>, spec: &SelectSpec) -> String {
    let options = drawn_options(ctx, &spec.source);
    let chosen: Vec<String> = if spec.multiple {
        spec.values
            .as_ref()
            .map(|v| resolve_token_list(ctx.sources, v))
            .unwrap_or_default()
    } else {
        spec.value
            .as_ref()
            .and_then(|v| chosen_value(ctx.sources, v))
            .into_iter()
            .collect()
    };
    let is_disabled = spec
        .disabled
        .as_ref()
        .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
    let label = text_el(
        "span",
        &[("class", s("fuaran-select-label"))],
        &render_text(ctx.sources, &spec.label),
    );
    let placeholder = spec
        .placeholder
        .as_ref()
        .map(|p| text_el("option", &[("value", s(""))], &render_text(ctx.sources, p)))
        .unwrap_or_default();
    let option = |o: &DrawnOption| option_el(o, chosen.contains(&o.value));
    // Phase 2571 — option groups (WIRE_FORMAT §3.6.30): one `<optgroup label>` per group in list
    // order holding the options it names in `source` order, then the options no group names. No
    // groups: the flat list exactly as before.
    let opts: String = if spec.groups.is_empty() {
        options.iter().map(option).collect()
    } else {
        let grouped: String = spec
            .groups
            .iter()
            .map(|g| {
                let inner: String = options
                    .iter()
                    .filter(|o| g.values.contains(&o.value))
                    .map(option)
                    .collect();
                el("optgroup", &[("label", s(g.label.clone()))], &inner)
            })
            .collect();
        let rest: String = options
            .iter()
            .filter(|o| !spec.groups.iter().any(|g| g.values.contains(&o.value)))
            .map(option)
            .collect();
        format!("{grouped}{rest}")
    };
    let control = if spec.multiple {
        el(
            "select",
            &[
                ("class", s("fuaran-select-control")),
                ("multiple", AttrVal::Flag(true)),
                ("disabled", AttrVal::Flag(is_disabled)),
            ],
            &opts,
        )
    } else {
        el(
            "select",
            &[
                ("class", s("fuaran-select-control")),
                ("disabled", AttrVal::Flag(is_disabled)),
            ],
            &format!("{placeholder}{opts}"),
        )
    };
    el(
        "label",
        &[("class", s("fuaran-select"))],
        &format!("{label}{control}"),
    )
}

fn render_form(ctx: &Ctx<'_>, spec: &FormSpec) -> String {
    let fields: String = spec
        .fields
        .iter()
        .map(|f| render_form_field(ctx, f))
        .collect();
    let submit = text_el(
        "button",
        &[("class", s("fuaran-form-submit")), ("type", s("submit"))],
        &render_text(ctx.sources, &spec.submit_label),
    );
    let body = format!("{fields}{submit}");
    let children = match &spec.disabled {
        Some(disabled) => el(
            "fieldset",
            &[
                ("class", s("fuaran-form-fieldset")),
                (
                    "disabled",
                    AttrVal::Flag(try_bool(ctx.sources, disabled) == Some(true)),
                ),
            ],
            &body,
        ),
        None => body,
    };
    el("form", &[("class", s("fuaran-form"))], &children)
}

fn render_form_field(ctx: &Ctx<'_>, field: &FormField) -> String {
    let is_disabled = field
        .disabled
        .as_ref()
        .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
    let label_text = render_text(ctx.sources, &field.label);
    let label_with_required = if field.required {
        format!("{label_text} *")
    } else {
        label_text
    };
    let label = text_el(
        "label",
        &[
            ("class", s("fuaran-form-label")),
            ("for", s(field.id.clone())),
        ],
        &label_with_required,
    );
    let control = render_form_control(ctx, field);
    let help = field
        .help
        .as_ref()
        .map(|h| {
            text_el(
                "div",
                &[("class", s("fuaran-form-help"))],
                &render_text(ctx.sources, h),
            )
        })
        .unwrap_or_default();
    let field_class = if is_disabled {
        "fuaran-form-field fuaran-field-disabled"
    } else {
        "fuaran-form-field"
    };
    el(
        "div",
        &[("class", s(field_class))],
        &format!("{label}{control}{help}"),
    )
}

/// Phase 1473 - the container's paged-medium class fragment.
///
/// The declarations are CSS in a `@media print` block and need NO SCRIPT, which
/// is obligation 4: a server-rendered page with no hydration carries the same
/// paged behaviour as a fully interactive one, so this is the whole of the
/// floor rather than a tier a static host may defer. Obligation 1 scopes the
/// behaviour to the paged medium and obligation 5 forbids deriving anything
/// else from it - both live in the stylesheet these classes hook, so a
/// continuous (screen) rendering is unchanged.
fn print_break_classes(keep_together: bool, break_before: bool) -> &'static str {
    match (keep_together, break_before) {
        (false, false) => "",
        (true, false) => " fuaran-break-inside-avoid",
        (false, true) => " fuaran-break-before-page",
        (true, true) => " fuaran-break-inside-avoid fuaran-break-before-page",
    }
}

/// Phase 1473 - the grid's own pair, SEPARATE from the container's and on
/// purpose: these hook rules at the ROW and the header ROW GROUP, which live
/// INSIDE the element the class sits on, where the container pair applies to the
/// element itself. Collapsing the two into one helper would put four
/// mutually-unrelated flags behind one name.
fn grid_print_break_classes(keep_rows_together: bool, repeat_header: bool) -> String {
    let mut out = String::new();
    if keep_rows_together {
        out.push_str(" fuaran-grid-rows-together");
    }
    if repeat_header {
        out.push_str(" fuaran-grid-repeat-header");
    }
    out
}

/// Phase 1110 - the lower-case HTML token for a wire `TrackKind` case.
fn track_kind_token(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Subtitles => "subtitles",
        TrackKind::Captions => "captions",
        TrackKind::Descriptions => "descriptions",
        TrackKind::Chapters => "chapters",
    }
}

/// Phase 1120 - the expanded-row set the named State slot holds.
///
/// The slot holds a JSON ARRAY OF ROW IDS - an array rather than a map of
/// booleans, because the question a host asks is set membership and a set has
/// one spelling where a map has two for "closed". A value of any OTHER shape
/// reads as EMPTY rather than as an error: this is a host's own state slot, not
/// a wire document, so there is nothing here to refuse, and refusing would blank
/// a tree over a value the reader never authored.
fn read_expanded_items(sources: &BindingSources, key: Option<&str>) -> Vec<String> {
    let Some(key) = key else {
        return Vec::new();
    };
    match sources.state.get(key) {
        Some(JVal::Arr(items)) => items
            .iter()
            .filter_map(|v| match v {
                JVal::Str(id) => Some(id.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Phase 1120 - the selected row id the named State slot holds: a BARE row-id
/// string. Same lenience, same reason as [`read_expanded_items`].
fn read_selected_item(sources: &BindingSources, key: Option<&str>) -> Option<String> {
    match sources.state.get(key?) {
        Some(JVal::Str(id)) if !id.is_empty() => Some(id.clone()),
        _ => None,
    }
}

/// Phase 1120 - is this row OPEN?
///
/// A tree naming no `expandedStateKey` renders FULLY EXPANDED and does not
/// toggle, which is the same reading that lets a grid honour a declared initial
/// order while offering no interactive sorting - and it is the only reading
/// under which such a tree shows its content at all. A row with no children is
/// never "open": obligation 2 turns on exactly that distinction.
fn tree_item_expanded(key_named: bool, expanded: &[String], item: &TreeItem) -> bool {
    !item.children.is_empty() && (!key_named || expanded.iter().any(|id| id == &item.id))
}

/// Phase 1120 - the visible rows in document order: roots, plus the descendants
/// of every OPEN row.
fn visible_tree_items(
    key_named: bool,
    expanded: &[String],
    items: &[TreeItem],
    out: &mut Vec<String>,
) {
    for item in items {
        out.push(item.id.clone());
        if tree_item_expanded(key_named, expanded, item) {
            visible_tree_items(key_named, expanded, &item.children, out);
        }
    }
}

/// Phase 1120 - which single row carries `tabindex="0"` (obligation 4).
fn focusable_tree_item(
    key_named: bool,
    expanded: &[String],
    selected: Option<&str>,
    items: &[TreeItem],
) -> Option<String> {
    let mut visible = Vec::new();
    visible_tree_items(key_named, expanded, items, &mut visible);
    if let Some(sel) = selected
        && visible.iter().any(|id| id == sel)
    {
        return Some(sel.to_string());
    }
    visible.into_iter().next()
}

/// Phase 1120 - one level of the ARIA tree, and the recursion is the point: a
/// nested `role="group"` is emitted for each OPEN row's children, so a closed
/// row's subtree is not in the DOM at all.
fn render_tree_items(
    ctx: &Ctx<'_>,
    spec: &TreeSpec,
    expanded: &[String],
    selected: Option<&str>,
    focusable: Option<&str>,
    level: usize,
    items: &[TreeItem],
) -> String {
    let key_named = spec.expanded_state_key.is_some();
    let set_size = items.len();
    let mut out = String::new();
    for (i, item) in items.iter().enumerate() {
        let is_open = tree_item_expanded(key_named, expanded, item);
        let has_children = !item.children.is_empty();
        let label = render_text(ctx.sources, &item.label);
        let mut attrs: Vec<Attr> = vec![
            ("class", s("fuaran-tree-item")),
            ("role", s("treeitem")),
            // Obligation 5: the accessible name is STATED rather than left to be
            // computed. A `treeitem` OWNS its child group, so a name computed
            // from contents reads the whole branch out as the row's own name.
            ("aria-label", s(label.clone())),
            ("aria-level", s(level.to_string())),
            ("aria-setsize", s(set_size.to_string())),
            ("aria-posinset", s((i + 1).to_string())),
            ("data-fuaran-tree-item", s(item.id.clone())),
            (
                "tabindex",
                s(if focusable == Some(item.id.as_str()) {
                    "0"
                } else {
                    "-1"
                }),
            ),
        ];
        // Obligation 2: `aria-expanded` on rows that HAVE children, and on no
        // others. On a leaf the attribute asserts a collapsed subtree that does
        // not exist, and assistive technology announces such a row as closed - a
        // reader told there is more when there is not.
        if has_children {
            attrs.push(("aria-expanded", s(if is_open { "true" } else { "false" })));
        }
        // Obligation 3: `aria-selected` only where `selectionStateKey` is named.
        // A tree that never selects must not declare a selectable widget with
        // nothing selected.
        if spec.selection_state_key.is_some() {
            attrs.push((
                "aria-selected",
                s(if selected == Some(item.id.as_str()) {
                    "true"
                } else {
                    "false"
                }),
            ));
        }
        let label_el = text_el("span", &[("class", s("fuaran-tree-label"))], &label);
        let group = if is_open {
            el(
                "ul",
                &[("class", s("fuaran-tree-group")), ("role", s("group"))],
                &render_tree_items(
                    ctx,
                    spec,
                    expanded,
                    selected,
                    focusable,
                    level + 1,
                    &item.children,
                ),
            )
        } else {
            String::new()
        };
        out.push_str(&el("li", &attrs, &format!("{label_el}{group}")));
    }
    out
}

fn render_form_control(ctx: &Ctx<'_>, field: &FormField) -> String {
    let is_disabled = field
        .disabled
        .as_ref()
        .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
    match &field.kind {
        FormFieldKind::Text { value, .. } => {
            if field.rule.as_ref().and_then(|r| r.format) == Some(TextFormat::Password) {
                void_el(
                    "input",
                    &[
                        ("class", s("fuaran-form-input")),
                        ("type", s("password")),
                        ("id", s(field.id.clone())),
                        ("data-fuaran-field", s(field.id.clone())),
                        ("required", AttrVal::Flag(field.required)),
                        ("autocomplete", s("off")),
                        ("spellcheck", s("false")),
                        ("disabled", AttrVal::Flag(is_disabled)),
                    ],
                )
            } else {
                let current = try_string(ctx.sources, value).unwrap_or_default();
                void_el(
                    "input",
                    &[
                        ("class", s("fuaran-form-input")),
                        ("type", s("text")),
                        ("id", s(field.id.clone())),
                        ("required", AttrVal::Flag(field.required)),
                        ("value", s(current)),
                        ("disabled", AttrVal::Flag(is_disabled)),
                    ],
                )
            }
        }
        FormFieldKind::Number { value, .. } => {
            let current = try_number(ctx.sources, value).unwrap_or(0.0);
            void_el(
                "input",
                &[
                    ("class", s("fuaran-form-input")),
                    ("type", s("number")),
                    ("id", s(field.id.clone())),
                    ("required", AttrVal::Flag(field.required)),
                    ("value", s(display_number(current))),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            )
        }
        FormFieldKind::Range { value, .. } => {
            // 0.2.0 dual-thumb range: two number inputs over the resolved
            // (min, max) pair.
            //
            // Class vocabulary reconciled to the reference renderer (Phase 747):
            // `fuaran-field-range*` for a form field, `fuaran-filter-range*` for a
            // filter chip. Phase 2391 — the reference host's 0.98.0 plan: the
            // ends are classed `fuaran-field-range-min` / `-max`, the FROM end
            // carries the field's identity (`id` + `data-fuaran-field`), and the
            // ends write no `min` / `max`.
            let (lo, hi) = resolve_float_ends(ctx.sources, value);
            el(
                "span",
                &[("class", s("fuaran-field-range"))],
                &format!(
                    "{}{}{}",
                    void_el(
                        "input",
                        &[
                            ("class", s("fuaran-field-range-min")),
                            ("id", s(field.id.clone())),
                            ("data-fuaran-field", s(field.id.clone())),
                            ("type", s("number")),
                            ("value", s(end_text(lo))),
                            ("disabled", AttrVal::Flag(is_disabled)),
                        ]
                    ),
                    text_el("span", &[("class", s("fuaran-field-range-sep"))], "–"),
                    void_el(
                        "input",
                        &[
                            ("class", s("fuaran-field-range-max")),
                            ("type", s("number")),
                            ("value", s(end_text(hi))),
                            ("disabled", AttrVal::Flag(is_disabled)),
                        ]
                    )
                ),
            )
        }
        FormFieldKind::RangedNumber {
            value,
            min,
            max,
            step,
            ..
        } => {
            let current = try_number(ctx.sources, value).unwrap_or(0.0);
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-form-input")),
                ("type", s("number")),
                ("id", s(field.id.clone())),
                ("required", AttrVal::Flag(field.required)),
                ("value", s(display_number(current))),
            ];
            if let Some(min) = min {
                attrs.push(("min", s(display_number(*min))));
            }
            if let Some(max) = max {
                attrs.push(("max", s(display_number(*max))));
            }
            if let Some(step) = step {
                attrs.push(("step", s(display_number(*step))));
            }
            if is_disabled {
                attrs.push(("disabled", AttrVal::Flag(true)));
            }
            void_el("input", &attrs)
        }
        FormFieldKind::Slider {
            max,
            min,
            step,
            unit,
            value,
            ..
        } => {
            let lo = if min.is_finite() { *min } else { 0.0 };
            let hi = if max.is_finite() && *max > lo {
                *max
            } else {
                lo + 1.0
            };
            let current = try_number(ctx.sources, value)
                .filter(|v| v.is_finite())
                .map_or(lo, |v| v.clamp(lo, hi));
            let min_str = display_number(lo);
            let max_str = display_number(hi);
            let val_str = display_number(current);
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-field-slider")),
                ("id", s(field.id.clone())),
                ("data-fuaran-field", s(field.id.clone())),
                ("type", s("range")),
                ("required", AttrVal::Flag(field.required)),
                ("min", s(&min_str)),
                ("max", s(&max_str)),
            ];
            if let Some(step) = step
                && step.is_finite()
                && *step > 0.0
            {
                attrs.push(("step", s(display_number(*step))));
            }
            attrs.push(("value", s(&val_str)));
            attrs.push(("aria-valuemin", s(&min_str)));
            attrs.push(("aria-valuemax", s(&max_str)));
            attrs.push(("aria-valuenow", s(&val_str)));
            if let Some(u) = unit
                && !u.is_empty()
            {
                attrs.push(("aria-valuetext", s(format!("{val_str} {u}"))));
                attrs.push(("data-fuaran-slider-unit", s(u)));
            }
            if is_disabled {
                attrs.push(("disabled", AttrVal::Flag(true)));
            }
            void_el("input", &attrs)
        }
        FormFieldKind::Checkbox { value, .. } => {
            let current = try_bool(ctx.sources, value).unwrap_or(false);
            void_el(
                "input",
                &[
                    ("class", s("fuaran-form-checkbox")),
                    ("type", s("checkbox")),
                    ("id", s(field.id.clone())),
                    ("checked", AttrVal::Flag(current)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            )
        }
        // Phase 766 — the switch affordance. role/aria-checked must be in the
        // SERVER HTML: a switch that only becomes one after hydration is
        // announced wrongly on first paint, and never at all in a static
        // render.
        FormFieldKind::Toggle { value, .. } => {
            let current = try_bool(ctx.sources, value).unwrap_or(false);
            void_el(
                "input",
                &[
                    ("class", s("fuaran-form-toggle")),
                    ("type", s("checkbox")),
                    ("role", s("switch")),
                    ("aria-checked", s(if current { "true" } else { "false" })),
                    ("id", s(field.id.clone())),
                    ("checked", AttrVal::Flag(current)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            )
        }
        FormFieldKind::Choice { options, value, .. } => el(
            "select",
            &[
                ("class", s("fuaran-form-select")),
                ("id", s(field.id.clone())),
                ("required", AttrVal::Flag(field.required)),
                ("disabled", AttrVal::Flag(is_disabled)),
            ],
            &choice_options(ctx, options, value),
        ),
        // Phase 1113 obligations 3 and 4 - WIRE_FORMAT.md 3.6.9.
        //
        // The no-script floor is a native `<input type="text" list>` bound to a
        // `<datalist>`: that PAIR is a combobox to the user agent, which supplies
        // the popup, the filtering, the keyboard interaction and the
        // accessibility semantics itself.
        //
        // A static host MUST NOT emit hand-written `role="combobox"` /
        // `aria-expanded` on that input. A static `aria-expanded="false"` that
        // can never become `true` REPLACES the user agent's correct semantics
        // with a claim inert markup cannot keep - so the absence of those
        // attributes here is the obligation being met, not an omission.
        //
        // `allowFreeText = false` is likewise NOT claimed as enforced: a
        // `<datalist>` is a suggestion list and HTML has no native membership
        // constraint for one. The declaration is carried as data so a client tier
        // (and a server re-checking a submission, per 22) can act on it.
        FormFieldKind::Combobox {
            options,
            value,
            allow_free_text,
            ..
        } => {
            let list_id = format!("{}-options", field.id);
            let current = try_string(ctx.sources, value).unwrap_or_default();
            let input = void_el(
                "input",
                &[
                    (
                        "class",
                        s("fuaran-form-field-control fuaran-combobox-input"),
                    ),
                    ("data-fuaran-field", s(field.id.clone())),
                    ("type", s("text")),
                    ("list", s(list_id.clone())),
                    // The browser's own history dropdown would otherwise compete
                    // with the datalist popup for the same gesture.
                    ("autocomplete", s("off")),
                    (
                        "data-fuaran-combobox-constrained",
                        s(if *allow_free_text { "false" } else { "true" }),
                    ),
                    ("id", s(field.id.clone())),
                    ("required", AttrVal::Flag(field.required)),
                    ("value", s(current)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            );
            let list = datalist(ctx, list_id, options);
            let mut wrapper_attrs: Vec<Attr> = vec![("class", s("fuaran-combobox"))];
            if is_disabled {
                wrapper_attrs.push(("aria-disabled", s("true")));
            }
            el("span", &wrapper_attrs, &format!("{input}{list}"))
        }
        FormFieldKind::TextArea { value, rows, .. } => {
            let current = try_string(ctx.sources, value).unwrap_or_default();
            text_el(
                "textarea",
                &[
                    ("class", s("fuaran-form-textarea")),
                    ("id", s(field.id.clone())),
                    ("required", AttrVal::Flag(field.required)),
                    ("rows", s(rows.to_string())),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
                &current,
            )
        }
        FormFieldKind::SegmentedChoice {
            options,
            orientation,
            value,
            ..
        } => render_segmented_choice(ctx, &field.id, options, value, *orientation, is_disabled),
        FormFieldKind::DateTime {
            value,
            variant,
            min,
            max,
            step,
            ..
        } => {
            let input_type = match variant {
                crate::wire::DateTimeVariant::Time => "time",
                crate::wire::DateTimeVariant::DateTime => "datetime-local",
                crate::wire::DateTimeVariant::Date => "date",
            };
            let current = try_string(ctx.sources, value).unwrap_or_default();
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-form-input fuaran-form-date")),
                ("type", s(input_type)),
                ("id", s(field.id.clone())),
                ("required", AttrVal::Flag(field.required)),
                ("value", s(current)),
            ];
            if let Some(min) = min {
                attrs.push(("min", s(min.clone())));
            }
            if let Some(max) = max {
                attrs.push(("max", s(max.clone())));
            }
            if let Some(step) = step {
                attrs.push(("step", s(display_number(*step))));
            }
            if is_disabled {
                attrs.push(("disabled", AttrVal::Flag(true)));
            }
            void_el("input", &attrs)
        }
        FormFieldKind::DateTimeRange {
            value,
            variant,
            min,
            max,
            step,
            ..
        } => {
            // 0.7.0 — SSR parity with the client's dual-input range: two native
            // date/time inputs (per variant) over the pair's ends, sharing the
            // min/max/step attributes. Inert like every other server-rendered
            // control; only the FROM end carries the field's identity (`id` +
            // `data-fuaran-field`) — it is the pair's addressable slot. Phase
            // 2391 — the reference host's 0.98.0 R5: both ends are classed
            // `fuaran-form-input fuaran-form-date fuaran-field-range-min/max` and
            // carry `required` when the field is required.
            let input_type = match variant {
                crate::wire::DateTimeVariant::Time => "time",
                crate::wire::DateTimeVariant::DateTime => "datetime-local",
                crate::wire::DateTimeVariant::Date => "date",
            };
            let (from_v, to_v) = resolve_string_ends(ctx.sources, value);
            let end_attrs = |v: &str, class: &'static str, addressable: bool| {
                let mut attrs: Vec<Attr> = vec![("class", s(class))];
                if addressable {
                    attrs.push(("id", s(field.id.clone())));
                    attrs.push(("data-fuaran-field", s(field.id.clone())));
                }
                attrs.push(("type", s(input_type)));
                attrs.push(("required", AttrVal::Flag(field.required)));
                attrs.push(("value", s(v.to_string())));
                if let Some(min) = min {
                    attrs.push(("min", s(min.clone())));
                }
                if let Some(max) = max {
                    attrs.push(("max", s(max.clone())));
                }
                if let Some(step) = step {
                    attrs.push(("step", s(display_number(*step))));
                }
                if is_disabled {
                    attrs.push(("disabled", AttrVal::Flag(true)));
                }
                attrs
            };
            el(
                "span",
                &[("class", s("fuaran-field-range"))],
                &format!(
                    "{}{}{}",
                    void_el(
                        "input",
                        &end_attrs(
                            from_v.as_deref().unwrap_or_default(),
                            "fuaran-form-input fuaran-form-date fuaran-field-range-min",
                            true
                        )
                    ),
                    text_el("span", &[("class", s("fuaran-field-range-sep"))], "–"),
                    void_el(
                        "input",
                        &end_attrs(
                            to_v.as_deref().unwrap_or_default(),
                            "fuaran-form-input fuaran-form-date fuaran-field-range-max",
                            false
                        )
                    )
                ),
            )
        }
        FormFieldKind::Rating {
            value,
            max,
            allow_half,
            on_change,
        } => render_rating(
            "fuaran-form-field-control fuaran-rating",
            &[
                ("id", s(field.id.clone())),
                ("data-fuaran-field", s(field.id.clone())),
            ],
            &field.id,
            try_number(ctx.sources, value),
            *max,
            *allow_half,
            on_change.is_some() || is_write_back_target(value),
            is_disabled,
        ),
        // Phase 1130 — the swatch. The platform's native colour input carries
        // both the ARIA and the keyboard model, so there is nothing to
        // hand-write. A value that resolves to something the element cannot
        // hold falls back to the unset default rather than being passed
        // through: a native input substitutes its own default silently, so
        // handing it a bad literal would show a colour the document did not
        // choose while the tree still said otherwise.
        FormFieldKind::Color { value, .. } => {
            let current = try_string(ctx.sources, value)
                .filter(|c| crate::wire::is_hex_colour(c))
                .unwrap_or_else(|| "#000000".to_string());
            void_el(
                "input",
                &[
                    ("class", s("fuaran-form-input fuaran-color-input")),
                    ("data-fuaran-field", s(field.id.clone())),
                    ("type", s("color")),
                    ("id", s(field.id.clone())),
                    ("required", AttrVal::Flag(field.required)),
                    ("value", s(current)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            )
        }
        // Phase 2755 — the curve floor (WIRE_FORMAT.md §3.6.39): the drawing —
        // the declared method's curve through the knots, the knots as plain
        // dots, decoration only — above a table of number inputs that is both
        // the assistive-technology reading of the value and the submittable one.
        // With no script there is no gesture that moves a knot, so no handle is
        // drawn and no slider role is claimed. A value that breaks the knot rule
        // is drawn as the seeded straight line across the scales.
        FormFieldKind::Curve {
            value,
            method,
            x,
            y,
            ..
        } => render_curve_floor(ctx, field, *method, x, y, value, is_disabled),
        // Phase 1121 — the token floor: ONE comma-separated text input,
        // optionally backed by a `<datalist>` when a suggestion source
        // resolves. The datalist is a real gain rather than decoration — it
        // lets the user agent suggest tokens as the reader types, with no
        // script, which is the trade the combobox floor makes too.
        //
        // The constraint marker is DECLARED, never claimed: nothing inert can
        // enforce it, and `data-fuaran-tokens-constrained` says what the
        // document asked for without pretending the floor honours it.
        FormFieldKind::Tokens {
            value,
            suggestions,
            allow_free_text,
            ..
        } => {
            let list_id = format!("{}-suggestions", field.id);
            let current = resolve_token_list(ctx.sources, value).join(", ");
            let mut attrs: Vec<Attr> = vec![
                ("class", s("fuaran-form-field-control fuaran-tokens-input")),
                ("data-fuaran-field", s(field.id.clone())),
                ("type", s("text")),
            ];
            if suggestions.is_some() {
                attrs.push(("list", s(list_id.clone())));
            }
            // The browser's own history dropdown would otherwise compete with
            // the datalist popup for the same gesture.
            attrs.push(("autocomplete", s("off")));
            attrs.push((
                "data-fuaran-tokens-constrained",
                s(if *allow_free_text { "false" } else { "true" }),
            ));
            attrs.push(("id", s(field.id.clone())));
            attrs.push(("required", AttrVal::Flag(field.required)));
            attrs.push(("value", s(current)));
            if is_disabled {
                attrs.push(("disabled", AttrVal::Flag(true)));
            }
            let list = suggestions
                .as_ref()
                .map(|options| datalist(ctx, list_id, options))
                .unwrap_or_default();
            let mut wrapper_attrs: Vec<Attr> = vec![("class", s("fuaran-tokens"))];
            if is_disabled {
                wrapper_attrs.push(("aria-disabled", s("true")));
            }
            el(
                "span",
                &wrapper_attrs,
                &format!("{}{}", void_el("input", &attrs), list),
            )
        }
    }
}

/// Phase 1130 — the score. Two shapes, and which one is emitted is decided by whether
/// anything can WRITE the value (WIRE_FORMAT.md §3.6.17 obligations 3 and 4):
///
///   * a rating nothing can write is `role="img"` carrying the whole reading as its
///     accessible name and taking no focus — a slider a reader can focus and can never
///     move is a fake affordance, and the honest markup for a picture of a score is a
///     picture;
///   * a WRITABLE rating floors on native RADIOS, one per enterable position. Zero-JS, a
///     `role="slider"` element can be neither adjusted nor submitted, and NO hand-written
///     ARIA is emitted here for §3.6.9's reason — a static `aria-valuenow` that can never
///     change replaces the user agent's correct semantics with a claim inert markup cannot
///     keep.
///
/// RECORDED KNOWN LIMIT, matching the reference host's: a writable rating whose current
/// value is a fraction landing on no enterable position checks no radio. The floor shows
/// the positions a reader can choose, not the average; the reading rides as
/// `data-fuaran-rating-value` so it is visibly not dropped, and it is NOT claimed as
/// coverage.
///
/// `identity` is what addresses the control: a form field's, or a filter chip's.
#[allow(clippy::too_many_arguments)]
fn render_rating(
    class: &str,
    identity: &[Attr],
    name: &str,
    current: Option<f64>,
    max: i64,
    allow_half: bool,
    writable: bool,
    is_disabled: bool,
) -> String {
    let shown = current.unwrap_or(0.0).clamp(0.0, max as f64);
    let reading = |score: f64| format!("{} out of {max}", display_number(score));
    let star_row: String = (1..=max)
        .map(|position| {
            // Whole / partial / empty, per position. A fractional value MUST draw a
            // partial position rather than round: rounding would show the reader a
            // figure the document did not state.
            let fill = if shown >= position as f64 {
                "fuaran-rating-star-full"
            } else if shown > (position - 1) as f64 {
                "fuaran-rating-star-partial"
            } else {
                "fuaran-rating-star-empty"
            };
            el(
                "span",
                &[
                    ("class", s(format!("fuaran-rating-star {fill}"))),
                    ("aria-hidden", s("true")),
                ],
                "",
            )
        })
        .collect();
    let shape = if writable { "choices" } else { "static" };
    let mut attrs: Vec<Attr> = vec![("class", s(format!("{class} fuaran-rating-{shape}")))];
    attrs.extend_from_slice(identity);
    if !writable {
        attrs.push(("role", s("img")));
        attrs.push(("aria-label", s(reading(shown))));
        if is_disabled {
            attrs.push(("aria-disabled", s("true")));
        }
        return el("span", &attrs, &star_row);
    }
    attrs.push(("data-fuaran-rating-value", s(reading(shown))));
    if is_disabled {
        attrs.push(("aria-disabled", s("true")));
    }
    let step = if allow_half { 0.5 } else { 1.0 };
    let positions = (max as f64 / step).round() as i64;
    let choices: String = (1..=positions)
        .map(|i| {
            let target = i as f64 * step;
            let radio = void_el(
                "input",
                &[
                    ("type", s("radio")),
                    ("name", s(name)),
                    ("value", s(display_number(target))),
                    ("checked", AttrVal::Flag((target - shown).abs() < 1e-9)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            );
            let caption = text_el(
                "span",
                &[("class", s("fuaran-rating-choice-label"))],
                &reading(target),
            );
            el(
                "label",
                &[("class", s("fuaran-rating-choice"))],
                &format!("{radio}{caption}"),
            )
        })
        .collect();
    el("span", &attrs, &format!("{star_row}{choices}"))
}

/// Whether the declarative write-back can arm on this slot — a `State`, a
/// bare `Filter` chip, or a `Local` buffer. Only the rating control consults
/// it, because it is the only control whose ARIA ROLE changes with the answer;
/// every other control renders the same markup either way and lets the
/// validator do the complaining.
fn is_write_back_target(binding: &Binding) -> bool {
    matches!(
        binding,
        Binding::State { .. }
            | Binding::Filter {
                default_value: None,
                ..
            }
            | Binding::Local { .. }
    )
}

/// The token list a `Binding<string list>` slot resolves to, in the DOCUMENT'S
/// OWN ORDER — never sorted, never de-duplicated (WIRE_FORMAT.md §3.6.19): both
/// would rewrite a fact the reader can see, and de-duplication would silently
/// repair a document the specification says is wrong.
const CURVE_WIDTH: f64 = 320.0;
const CURVE_HEIGHT: f64 = 200.0;
const CURVE_PAD: f64 = 10.0;

fn curve_figure(v: f64) -> String {
    format!("{}", (v * 10000.0).round() / 10000.0)
}

fn curve_to_view(x: &RangePair, y: &RangePair, (kx, ky): (f64, f64)) -> (f64, f64) {
    (
        CURVE_PAD + (kx - x.min) / (x.max - x.min) * (CURVE_WIDTH - 2.0 * CURVE_PAD),
        CURVE_PAD + (y.max - ky) / (y.max - y.min) * (CURVE_HEIGHT - 2.0 * CURVE_PAD),
    )
}

/// The SVG path the method draws through the knots: straight segments, a flat
/// step from each knot to the next, or the monotone cubic as one Bézier segment
/// per span (a cubic Hermite segment IS a cubic Bézier).
fn curve_path(method: CurveMethod, x: &RangePair, y: &RangePair, knots: &[(f64, f64)]) -> String {
    let Some(&first) = knots.first() else {
        return String::new();
    };
    let pt = |p: (f64, f64)| {
        let (px, py) = curve_to_view(x, y, p);
        format!("{} {}", curve_figure(px), curve_figure(py))
    };
    let m = crate::wire::knots::curve_slopes(knots);
    let mut parts = vec![format!("M {}", pt(first))];
    for k in 0..knots.len() - 1 {
        let ((xa, ya), (xb, yb)) = (knots[k], knots[k + 1]);
        parts.push(match method {
            CurveMethod::Step => format!("L {} L {}", pt((xb, ya)), pt((xb, yb))),
            CurveMethod::MonotoneCubic => {
                let h = xb - xa;
                format!(
                    "C {}, {}, {}",
                    pt((xa + h / 3.0, ya + m[k] * h / 3.0)),
                    pt((xb - h / 3.0, yb - m[k + 1] * h / 3.0)),
                    pt((xb, yb))
                )
            }
            CurveMethod::Linear => format!("L {}", pt((xb, yb))),
        });
    }
    parts.join(" ")
}

fn resolve_knots(sources: &BindingSources, binding: &Binding) -> Option<Vec<(f64, f64)>> {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(StaticValue::Knots(items))) => Some(items.clone()),
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => items
            .iter()
            .map(|item| match item {
                JVal::Arr(pair) if pair.len() == 2 => match (&pair[0], &pair[1]) {
                    (JVal::Num(a), JVal::Num(b)) => Some((*a, *b)),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn render_curve_floor(
    ctx: &Ctx<'_>,
    field: &FormField,
    method: CurveMethod,
    x: &RangePair,
    y: &RangePair,
    value: &Binding,
    is_disabled: bool,
) -> String {
    let knots = resolve_knots(ctx.sources, value)
        .filter(|k| crate::wire::knots::check_knots(k).is_none())
        .unwrap_or_else(|| crate::wire::knots::seeded_curve((x.min, x.max), (y.min, y.max)));
    let label = render_text(ctx.sources, &field.label);
    let n = knots.len();
    let dots: String = knots
        .iter()
        .map(|&k| {
            let (px, py) = curve_to_view(x, y, k);
            el(
                "circle",
                &[
                    ("class", s("fuaran-curve-knot")),
                    ("cx", s(curve_figure(px))),
                    ("cy", s(curve_figure(py))),
                    ("r", s("5")),
                ],
                "",
            )
        })
        .collect();
    let svg = el(
        "svg",
        &[
            ("class", s("fuaran-curve-plot")),
            (
                "viewBox",
                s(format!(
                    "0 0 {} {}",
                    curve_figure(CURVE_WIDTH),
                    curve_figure(CURVE_HEIGHT)
                )),
            ),
            ("aria-hidden", s("true")),
            ("focusable", s("false")),
        ],
        &format!(
            "{}{}{}",
            el(
                "rect",
                &[
                    ("class", s("fuaran-curve-frame")),
                    ("x", s(curve_figure(CURVE_PAD))),
                    ("y", s(curve_figure(CURVE_PAD))),
                    ("width", s(curve_figure(CURVE_WIDTH - 2.0 * CURVE_PAD))),
                    ("height", s(curve_figure(CURVE_HEIGHT - 2.0 * CURVE_PAD))),
                ],
                "",
            ),
            el(
                "path",
                &[
                    ("class", s("fuaran-curve-line")),
                    ("d", s(curve_path(method, x, y, &knots))),
                ],
                "",
            ),
            dots
        ),
    );
    let knot_label = |k: usize| {
        let own = format!("knot {} of {n}", k + 1);
        if label.is_empty() {
            own
        } else {
            format!("{label}, {own}")
        }
    };
    let cell = |k: usize, axis: &str, v: f64, scale: &RangePair| {
        el(
            "td",
            &[],
            &void_el(
                "input",
                &[
                    ("class", s("fuaran-form-input fuaran-curve-figure")),
                    ("type", s("number")),
                    ("name", s(format!("{}[{k}][{axis}]", field.id))),
                    ("min", s(curve_figure(scale.min))),
                    ("max", s(curve_figure(scale.max))),
                    ("step", s("any")),
                    ("aria-label", s(format!("{}, {axis}", knot_label(k)))),
                    ("data-fuaran-curve-knot", s(k.to_string())),
                    ("data-fuaran-curve-axis", s(axis)),
                    ("value", s(curve_figure(v))),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            ),
        )
    };
    let rows: String = knots
        .iter()
        .enumerate()
        .map(|(k, &(kx, ky))| {
            el(
                "tr",
                &[],
                &format!("{}{}", cell(k, "x", kx, x), cell(k, "y", ky, y)),
            )
        })
        .collect();
    let table = el(
        "table",
        &[("class", s("fuaran-curve-table"))],
        &format!(
            "{}{}",
            el(
                "thead",
                &[],
                &el(
                    "tr",
                    &[],
                    &format!(
                        "{}{}",
                        text_el("th", &[("scope", s("col"))], "x"),
                        text_el("th", &[("scope", s("col"))], "y")
                    ),
                ),
            ),
            el("tbody", &[], &rows)
        ),
    );
    let mut wrapper_attrs: Vec<Attr> = vec![
        ("class", s("fuaran-curve")),
        ("data-fuaran-field", s(field.id.clone())),
        ("id", s(field.id.clone())),
    ];
    if is_disabled {
        wrapper_attrs.push(("aria-disabled", s("true")));
    }
    el(
        "span",
        &wrapper_attrs,
        &format!(
            "{}{}",
            el("span", &[("class", s("fuaran-curve-drawing"))], &svg),
            table
        ),
    )
}

fn resolve_token_list(sources: &BindingSources, binding: &Binding) -> Vec<String> {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(StaticValue::StringList(items))) => items.clone(),
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => items
            .iter()
            .filter_map(|item| match item {
                JVal::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

fn render_segmented_choice(
    ctx: &Ctx<'_>,
    id_namespace: &str,
    options: &Binding,
    value: &Binding,
    orientation: Orientation,
    is_disabled: bool,
) -> String {
    let opts = drawn_options(ctx, options);
    let current = chosen_value(ctx.sources, value);
    let option_id = |index: usize| format!("{id_namespace}-opt-{index}");

    if orientation == Orientation::Horizontal {
        let active_index: isize = current
            .as_ref()
            .and_then(|c| opts.iter().position(|o| o.value == *c))
            .map(|i| i as isize)
            .unwrap_or(-1);
        let buttons: String = opts
            .iter()
            .enumerate()
            .map(|(index, o)| {
                let is_active = index as isize == active_index;
                let tab_index = if is_active || (active_index < 0 && index == 0) {
                    "0"
                } else {
                    "-1"
                };
                text_el(
                    "button",
                    &[
                        ("class", s("fuaran-segmented-option")),
                        ("type", s("button")),
                        ("id", s(option_id(index))),
                        ("aria-checked", s(if is_active { "true" } else { "false" })),
                        ("role", s("radio")),
                        ("tabindex", s(tab_index)),
                        ("disabled", AttrVal::Flag(is_disabled)),
                    ],
                    &o.label,
                )
            })
            .collect();
        let mut div_attrs: Vec<Attr> = vec![
            ("class", s("fuaran-segmented-horizontal")),
            ("id", s(id_namespace)),
            ("role", s("radiogroup")),
            ("aria-orientation", s("horizontal")),
        ];
        if is_disabled {
            div_attrs.push(("aria-disabled", s("true")));
        }
        return el("div", &div_attrs, &buttons);
    }

    let legend = text_el(
        "legend",
        &[("class", s("fuaran-segmented-legend"))],
        id_namespace,
    );
    let rows: String = opts
        .iter()
        .enumerate()
        .map(|(index, o)| {
            let input_id = option_id(index);
            let radio = void_el(
                "input",
                &[
                    ("type", s("radio")),
                    ("id", s(input_id.clone())),
                    ("name", s(id_namespace)),
                    ("value", s(o.value.clone())),
                    (
                        "checked",
                        AttrVal::Flag(current.as_deref() == Some(o.value.as_str())),
                    ),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            );
            let label = text_el("label", &[("for", s(input_id))], &o.label);
            el(
                "div",
                &[("class", s("fuaran-segmented-row"))],
                &format!("{radio}{label}"),
            )
        })
        .collect();
    let mut fs_attrs: Vec<Attr> = vec![
        ("class", s("fuaran-segmented-vertical")),
        ("aria-orientation", s("vertical")),
    ];
    if is_disabled {
        fs_attrs.push(("aria-disabled", s("true")));
    }
    el("fieldset", &fs_attrs, &format!("{legend}{rows}"))
}

fn render_filters(ctx: &Ctx<'_>, specs: &[FilterSpec]) -> String {
    el(
        "div",
        &[("class", s("fuaran-filters"))],
        &specs
            .iter()
            .map(|spec| render_filter(ctx, spec))
            .collect::<String>(),
    )
}

fn render_filter(ctx: &Ctx<'_>, spec: &FilterSpec) -> String {
    // 0.2.0 filters-unification: the chip's control is an ordinary
    // FormFieldKind. The four legacy chip shapes keep their `fuaran-filter-*`
    // class hooks; any other control renders through the shared form-control
    // path keyed by the chip name.
    let is_disabled = spec
        .disabled
        .as_ref()
        .is_some_and(|d| try_bool(ctx.sources, d) == Some(true));
    let label_text = render_text(ctx.sources, &spec.label);
    let control = match &spec.kind {
        FormFieldKind::Text { value, .. } => {
            let current = try_string(ctx.sources, value).unwrap_or_default();
            void_el(
                "input",
                &[
                    ("class", s("fuaran-filter-input")),
                    ("type", s("text")),
                    ("placeholder", s(label_text.clone())),
                    ("value", s(current)),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            )
        }
        FormFieldKind::Choice { options, value, .. } => el(
            "select",
            &[
                ("class", s("fuaran-filter-select")),
                ("disabled", AttrVal::Flag(is_disabled)),
            ],
            &choice_options(ctx, options, value),
        ),
        // Phase 1113 - the same control in the filter-chip carrier. One control
        // vocabulary since the filters/forms unification, so the emission is the
        // form field's with the chip's own class and the filter's name.
        FormFieldKind::Combobox {
            options,
            value,
            allow_free_text,
            ..
        } => {
            let list_id = format!("{}-filter-options", spec.name);
            let current = try_string(ctx.sources, value).unwrap_or_default();
            let input = void_el(
                "input",
                &[
                    ("class", s("fuaran-filter-input fuaran-combobox-input")),
                    ("type", s("text")),
                    ("list", s(list_id.clone())),
                    ("autocomplete", s("off")),
                    (
                        "data-fuaran-combobox-constrained",
                        s(if *allow_free_text { "false" } else { "true" }),
                    ),
                    ("placeholder", s(label_text.clone())),
                    ("value", s(current)),
                    ("data-filter-name", s(spec.name.clone())),
                    ("disabled", AttrVal::Flag(is_disabled)),
                ],
            );
            let list = datalist(ctx, list_id, options);
            let mut wrapper_attrs: Vec<Attr> = vec![("class", s("fuaran-combobox"))];
            if is_disabled {
                wrapper_attrs.push(("aria-disabled", s("true")));
            }
            el("span", &wrapper_attrs, &format!("{input}{list}"))
        }
        FormFieldKind::Range { value, .. } => {
            let (min, max) = resolve_float_ends(ctx.sources, value);
            el(
                "span",
                &[("class", s("fuaran-filter-range"))],
                &format!(
                    "{}{}{}",
                    void_el(
                        "input",
                        &[
                            ("type", s("number")),
                            ("class", s("fuaran-filter-range-min")),
                            ("value", s(end_text(min))),
                            ("disabled", AttrVal::Flag(is_disabled)),
                        ],
                    ),
                    text_el("span", &[("class", s("fuaran-filter-range-sep"))], "–"),
                    void_el(
                        "input",
                        &[
                            ("type", s("number")),
                            ("class", s("fuaran-filter-range-max")),
                            ("value", s(end_text(max))),
                            ("disabled", AttrVal::Flag(is_disabled)),
                        ],
                    )
                ),
            )
        }
        FormFieldKind::SegmentedChoice {
            options,
            orientation,
            value,
            ..
        } => render_segmented_choice(ctx, &spec.name, options, value, *orientation, is_disabled),
        // A chip's own write always has somewhere to go, so its rating is the writable
        // shape whatever its value reads.
        FormFieldKind::Rating {
            value,
            max,
            allow_half,
            ..
        } => render_rating(
            "fuaran-rating",
            &[("data-filter-name", s(spec.name.clone()))],
            &spec.name,
            try_number(ctx.sources, value),
            *max,
            *allow_half,
            true,
            is_disabled,
        ),
        other => {
            let synthetic = FormField {
                id: spec.name.clone(),
                kind: other.clone(),
                label: spec.label.clone(),
                required: false,
                help: None,
                // A synthetic field standing in for a filter control: it carries
                // no authored rule, and inventing one here would render a
                // constraint the tree never declared.
                rule: None,
                affordance: None,
                disabled: spec.disabled.clone(),
            };
            render_form_control(ctx, &synthetic)
        }
    };
    let chip_class = if is_disabled {
        "fuaran-filter fuaran-filter-disabled"
    } else {
        "fuaran-filter"
    };
    el(
        "label",
        &[("class", s(chip_class))],
        &format!(
            "{}{control}",
            text_el("span", &[("class", s("fuaran-filter-label"))], &label_text)
        ),
    )
}

// ─── Visualisations ──────────────────────────────────────────────────────────

/// An end of a numeric range as its input shows it: blank where nobody has given one.
fn end_text(end: Option<f64>) -> String {
    end.map(display_number).unwrap_or_default()
}

/// The projected cell value of a column against a row (the row-field
/// projection contract): the closure wins when present — on a decoded tree it
/// is an inert placeholder producing the empty cell; else the declarative
/// `field` projects the row property; else the cell is empty.
enum CellVal<'a> {
    Num(f64),
    Str(&'a str),
    Bool(bool),
    Empty,
}

fn project_cell<'a>(col: &ColumnErased, row: &'a JVal) -> CellVal<'a> {
    if col.value.is_some() {
        return CellVal::Empty;
    }
    let Some(field) = &col.field else {
        return CellVal::Empty;
    };
    match row.field(field) {
        Some(JVal::Str(v)) => CellVal::Str(v.as_str()),
        Some(JVal::Bool(v)) => CellVal::Bool(*v),
        Some(JVal::Num(v)) => CellVal::Num(*v),
        _ => CellVal::Empty,
    }
}

/// Phase 750 — lower a `CellKindErased::TonedPill` for one row: the named field's
/// text IS the pill's label, and its tone is the map's entry for that text, or
/// `default_tone` for a value the map does not mention.
fn toned_pill_of<'a>(
    row: &'a JVal,
    field: &str,
    map: &BTreeMap<String, ToneVariant>,
    default_tone: ToneVariant,
) -> (std::borrow::Cow<'a, str>, ToneVariant) {
    let label: std::borrow::Cow<'a, str> = match row.field(field) {
        Some(JVal::Str(v)) => std::borrow::Cow::Borrowed(v.as_str()),
        Some(JVal::Bool(v)) => std::borrow::Cow::Borrowed(if *v { "true" } else { "false" }),
        Some(JVal::Num(v)) => std::borrow::Cow::Owned(format_number(&CellFormat::None, *v)),
        _ => std::borrow::Cow::Borrowed(""),
    };
    let tone = map.get(label.as_ref()).copied().unwrap_or(default_tone);
    (label, tone)
}

fn push_cell_value_span(format: &CellFormat, value: &CellVal<'_>, out: &mut String) {
    out.push_str("<span>");
    match value {
        CellVal::Num(v) => push_escaped_text(out, &format_number(format, *v)),
        CellVal::Str(v) => push_escaped_text(out, v),
        CellVal::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        CellVal::Empty => {}
    }
    out.push_str("</span>");
}

/// Phase 3363 (D107) — evaluate declarative row-field predicates (`whenField`,
/// `whenEquals`, `disabledField`, `labelField`) for one action button against
/// a single resolved row, parity-locked with `.NET` `GridModel.evalRowButton`.
/// Returns `None` when hidden, or `Some((disabled, label))` when visible.
fn eval_row_button(
    row: &JVal,
    sources: &BindingSources,
    fallback_label: &TextSource,
    when_field: Option<&str>,
    when_equals: Option<&str>,
    disabled_field: Option<&str>,
    label_field: Option<&str>,
) -> Option<(bool, String)> {
    if let Some(wf) = when_field {
        let cell = row.field(wf);
        let visible = if let Some(expected) = when_equals {
            match cell {
                Some(JVal::Str(v)) => v.as_str() == expected,
                Some(JVal::Bool(v)) => (if *v { "true" } else { "false" }) == expected,
                Some(JVal::Num(v)) => format_number(&CellFormat::None, *v) == expected,
                _ => false,
            }
        } else {
            matches!(cell, Some(JVal::Bool(true)))
        };
        if !visible {
            return None;
        }
    }

    let disabled = disabled_field.is_some_and(|df| matches!(row.field(df), Some(JVal::Bool(true))));

    let label = label_field
        .and_then(|lf| match row.field(lf) {
            Some(JVal::Str(v)) if !v.is_empty() => Some(v.clone()),
            _ => None,
        })
        .unwrap_or_else(|| render_text(sources, fallback_label));

    Some((disabled, label))
}

fn push_row_button(out: &mut String, disabled: bool, label: &str) {
    if disabled {
        push_text_el(
            out,
            "button",
            &[
                ("class", s("fuaran-grid-cell-button")),
                ("disabled", AttrVal::Flag(true)),
            ],
            label,
        );
    } else {
        push_text_el(
            out,
            "button",
            &[("class", s("fuaran-grid-cell-button"))],
            label,
        );
    }
}

fn render_grid_cell_into(ctx: &Ctx<'_>, col: &ColumnErased, row: &JVal, out: &mut String) {
    let value = project_cell(col, row);
    match &col.kind {
        CellKindErased::Text | CellKindErased::Numeric | CellKindErased::Date => {
            push_cell_value_span(&col.format, &value, out);
        }
        CellKindErased::Editable => match &value {
            CellVal::Num(v) => {
                out.push_str("<input class=\"fuaran-grid-cell-editable\" type=\"number\" value=\"");
                push_escaped_attr(out, &display_number(*v));
                out.push_str("\" />");
            }
            CellVal::Str(v) => {
                out.push_str("<input class=\"fuaran-grid-cell-editable\" type=\"text\" value=\"");
                push_escaped_attr(out, v);
                out.push_str("\" />");
            }
            CellVal::Bool(_) | CellVal::Empty => {
                push_cell_value_span(&col.format, &value, out);
            }
        },
        // A decoded Checkbox's `get` placeholder reads false.
        CellKindErased::Checkbox => {
            out.push_str("<input type=\"checkbox\" />");
        }
        CellKindErased::Button {
            label,
            when_field,
            when_equals,
            disabled_field,
            label_field,
        } => {
            if let Some((disabled, text)) = eval_row_button(
                row,
                ctx.sources,
                label,
                when_field.as_deref(),
                when_equals.as_deref(),
                disabled_field.as_deref(),
                label_field.as_deref(),
            ) {
                push_row_button(out, disabled, &text);
            }
        }
        CellKindErased::ButtonGroup { buttons } => {
            out.push_str("<span class=\"fuaran-grid-cell-button-group\">");
            for item in buttons {
                if let Some((disabled, text)) = eval_row_button(
                    row,
                    ctx.sources,
                    &item.label,
                    item.when_field.as_deref(),
                    item.when_equals.as_deref(),
                    item.disabled_field.as_deref(),
                    item.label_field.as_deref(),
                ) {
                    push_row_button(out, disabled, &text);
                }
            }
            out.push_str("</span>");
        }
        CellKindErased::Link => {
            let (href, egress_attrs) =
                sanitize_url_for_egress(ctx.policy, EgressClass::Hyperlink, "<closure>");
            let mut attrs: Vec<Attr> =
                vec![("class", s("fuaran-grid-cell-link")), ("href", s(href))];
            push_egress_attrs(&mut attrs, egress_attrs);
            push_text_el(out, "a", &attrs, "<closure>");
        }
        CellKindErased::Pill => {
            out.push_str(
                "<span class=\"fuaran-grid-cell-pill fuaran-pill-default\">&lt;closure&gt;</span>",
            );
        }
        CellKindErased::TonedPill {
            field,
            map,
            default_tone,
        } => {
            let (label, tone) = toned_pill_of(row, field, map, *default_tone);
            out.push_str("<span class=\"fuaran-grid-cell-pill fuaran-pill-");
            out.push_str(tone_var(tone));
            out.push_str("\">");
            push_escaped_text(out, &label);
            out.push_str("</span>");
        }
        CellKindErased::Progress => {
            out.push_str(
                "<div class=\"fuaran-grid-cell-progress\"><div class=\"fuaran-grid-cell-progress-fill\" style=\"width:0%\"></div></div>",
            );
        }
        CellKindErased::Custom => {
            // The decoded custom cell renders the closure-placeholder node.
            let placeholder = Node {
                id: "<closure>".to_string(),
                kind: NodeKind::Markdown(crate::wire::MarkdownSpec {
                    citations: Vec::new(),
                    text: TextSource::Literal("<closure>".to_string()),
                }),
                state: StateBehaviour::default(),
                style: crate::wire::SemanticStyle::default(),
                accessibility: None,
                tooltip: None,
                visible: None,
                fallback: None,
                kept_members: crate::wire::KeptMembers::empty(),
            };
            render_node_into(ctx, &placeholder, out);
        }
    }
}

#[derive(Clone, Copy)]
struct TreeGridRow {
    orig_idx: usize,
    level: usize,
    has_children: bool,
    is_expanded: bool,
}

fn project_tree_key(row: &JVal, field: &str) -> String {
    if field.is_empty() {
        return String::new();
    }
    match row.field(field) {
        Some(JVal::Str(v)) => v.clone(),
        Some(JVal::Bool(v)) => (if *v { "true" } else { "false" }).to_string(),
        Some(JVal::Num(v)) => format_number(&CellFormat::None, *v),
        _ => String::new(),
    }
}

fn usable_tree_key(k: &str) -> bool {
    !k.is_empty() && k != "<closure>"
}

fn read_tree_grid_expanded_override(
    sources: &BindingSources,
    expanded_state_key: Option<&str>,
) -> Option<HashSet<String>> {
    let key = expanded_state_key?;
    if key.trim().is_empty() || key.starts_with("host.") {
        return None;
    }
    let held = sources.state.get(key)?;
    let mut set = HashSet::new();
    if let JVal::Arr(items) = held {
        for item in items {
            if let JVal::Str(s) = item
                && !s.is_empty()
            {
                set.insert(s.clone());
            }
        }
    }
    Some(set)
}

fn flatten_tree_grid_rows(
    row_key_field: &str,
    parent_key_field: &str,
    expanded_override: Option<&HashSet<String>>,
    rows: &[JVal],
    ordered_indices: &[usize],
) -> Vec<TreeGridRow> {
    let n = ordered_indices.len();
    if n == 0 {
        return Vec::new();
    }
    let mut keys = Vec::with_capacity(n);
    let mut parent_keys = Vec::with_capacity(n);
    let mut key_to_first: HashMap<String, usize> = HashMap::with_capacity(n);
    for (i, &orig_idx) in ordered_indices.iter().enumerate() {
        let row = &rows[orig_idx];
        let k = project_tree_key(row, row_key_field);
        let p = project_tree_key(row, parent_key_field);
        if usable_tree_key(&k) {
            key_to_first.entry(k.clone()).or_insert(i);
        }
        keys.push(k);
        parent_keys.push(p);
    }
    let raw_parent: Vec<Option<usize>> = parent_keys
        .iter()
        .map(|p| {
            if usable_tree_key(p) {
                key_to_first.get(p).copied()
            } else {
                None
            }
        })
        .collect();
    let effective_parent: Vec<Option<usize>> = (0..n)
        .map(|i| {
            let mut curr = raw_parent[i];
            let mut steps = 0usize;
            let mut on_cycle = false;
            while let Some(c) = curr {
                if on_cycle || steps > n {
                    break;
                }
                if c == i {
                    on_cycle = true;
                } else {
                    curr = raw_parent[c];
                    steps += 1;
                }
            }
            if on_cycle { None } else { raw_parent[i] }
        })
        .collect();
    let mut children_buckets: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots: Vec<usize> = Vec::new();
    for (i, &parent) in effective_parent.iter().enumerate() {
        if let Some(p_idx) = parent {
            children_buckets[p_idx].push(i);
        } else {
            roots.push(i);
        }
    }
    let mut has_children = vec![false; n];
    let mut is_expanded = vec![false; n];
    for i in 0..n {
        let hc = !children_buckets[i].is_empty();
        has_children[i] = hc;
        is_expanded[i] = match expanded_override {
            None => hc,
            Some(open) => hc && usable_tree_key(&keys[i]) && open.contains(&keys[i]),
        };
    }
    fn visit(
        idx: usize,
        level: usize,
        ordered_indices: &[usize],
        children_buckets: &[Vec<usize>],
        has_children: &[bool],
        is_expanded: &[bool],
        out: &mut Vec<TreeGridRow>,
    ) {
        out.push(TreeGridRow {
            orig_idx: ordered_indices[idx],
            level,
            has_children: has_children[idx],
            is_expanded: is_expanded[idx],
        });
        if is_expanded[idx] {
            for &child_idx in &children_buckets[idx] {
                visit(
                    child_idx,
                    level + 1,
                    ordered_indices,
                    children_buckets,
                    has_children,
                    is_expanded,
                    out,
                );
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    for r in roots {
        visit(
            r,
            1,
            ordered_indices,
            &children_buckets,
            &has_children,
            &is_expanded,
            &mut out,
        );
    }
    out
}

fn render_grid_into(ctx: &Ctx<'_>, state: &StateBehaviour, spec: &GridSpec, out: &mut String) {
    let rows: std::borrow::Cow<'_, [JVal]> = match resolve_rows(ctx.sources, &spec.source) {
        ResolvedRows::NotResolved => {
            if let Some(loading) = &state.on_loading {
                render_node_into(ctx, loading, out);
                return;
            }
            std::borrow::Cow::Borrowed(&[])
        }
        ResolvedRows::Rows(rows) => rows,
    };
    let rows: &[JVal] = &rows;
    if rows.is_empty()
        && let Some(empty) = &state.on_empty
    {
        render_node_into(ctx, empty, out);
        return;
    }
    // Phase 3064 — sort a `Vec<usize>` index table instead of cloning every
    // `JVal` row across the whole dataset before paging/windowing.
    let sorted_indices = grid_effective_sorted_indices(ctx, spec, rows);
    let tree_rows: Option<Vec<TreeGridRow>> = spec
        .parent_key_field
        .as_deref()
        .filter(|pk| !pk.trim().is_empty())
        .map(|parent_key_field| {
            let ordered: std::borrow::Cow<'_, [usize]> = match &sorted_indices {
                Some(indices) => std::borrow::Cow::Borrowed(indices.as_slice()),
                None => std::borrow::Cow::Owned((0..rows.len()).collect()),
            };
            let expanded_override =
                read_tree_grid_expanded_override(ctx.sources, spec.expanded_state_key.as_deref());
            flatten_tree_grid_rows(
                spec.row_key_field.as_deref().unwrap_or(""),
                parent_key_field,
                expanded_override.as_ref(),
                rows,
                &ordered,
            )
        });
    let has_expanded_key = spec
        .expanded_state_key
        .as_deref()
        .is_some_and(|ek| !ek.trim().is_empty() && !ek.starts_with("host."));
    let ordered_len = if let Some(ref flat) = tree_rows {
        flat.len()
    } else {
        sorted_indices.as_ref().map_or(rows.len(), Vec::len)
    };
    let host_windows = spec
        .window_state_key
        .as_ref()
        .is_some_and(|key| source_host_slices_on(&spec.source, key));
    let page = grid_page(ctx.sources, spec, ordered_len);
    let page_len = match &page {
        Some(p) if !p.host_pages && !host_windows => {
            if let Some(ref flat) = tree_rows {
                slice_grid_rows_to_page(p.size, p.page, flat).len()
            } else if let Some(ref indices) = sorted_indices {
                slice_grid_rows_to_page(p.size, p.page, indices).len()
            } else {
                slice_grid_rows_to_page(p.size, p.page, rows).len()
            }
        }
        _ => ordered_len,
    };
    let window = spec.window_state_key.as_ref().map(|key| {
        let declared = if host_windows {
            resolve_row_total(ctx.sources, spec.row_total.as_ref())
        } else {
            None
        };
        let descriptor = ctx.sources.state.get(key).and_then(grid_window_of_value);
        present_grid_window(host_windows, declared, descriptor, page_len)
    });

    if page.is_some() {
        out.push_str("<div class=\"fuaran-grid-paged\">");
    }

    let mut table_attrs: Vec<Attr> = vec![(
        "class",
        s(format!(
            "fuaran-grid{}",
            grid_print_break_classes(spec.keep_rows_together, spec.repeat_header)
        )),
    )];
    if let Some(count) = window.as_ref().and_then(PresentedWindow::row_count) {
        table_attrs.push(("aria-rowcount", s(count.to_string())));
    }
    if tree_rows.is_some() {
        table_attrs.push(("role", s("treegrid")));
    }
    push_open_tag(out, "table", &table_attrs);
    out.push_str("<thead><tr>");
    for col in &spec.columns {
        out.push_str("<th class=\"fuaran-grid-header\">");
        push_escaped_text(out, &col.label);
        out.push_str("</th>");
    }
    out.push_str("</tr></thead><tbody>");

    let row_class_suffix = grid_row_interactive_class(spec.on_row_click.is_some());
    let mut emit_row = |row_index: usize, row: &JVal, tree_meta: Option<TreeGridRow>| {
        out.push_str("<tr class=\"fuaran-grid-row");
        out.push_str(row_class_suffix);
        out.push('"');
        if let Some(index) = window.as_ref().and_then(|w| w.row_index(row_index)) {
            out.push_str(" aria-rowindex=\"");
            let _ = write!(out, "{index}");
            out.push('"');
        }
        if let Some(meta) = tree_meta {
            let _ = write!(out, " role=\"row\" aria-level=\"{}\"", meta.level);
            if meta.has_children {
                out.push_str(if meta.is_expanded {
                    " aria-expanded=\"true\""
                } else {
                    " aria-expanded=\"false\""
                });
                if has_expanded_key {
                    out.push_str(" tabindex=\"0\"");
                }
            }
        }
        out.push('>');
        for (col_index, col) in spec.columns.iter().enumerate() {
            let is_lead = tree_meta.is_some() && col_index == 0;
            if is_lead {
                out.push_str("<td class=\"fuaran-grid-cell fuaran-grid-cell-tree-lead\">");
                if let Some(meta) = tree_meta
                    && has_expanded_key
                {
                    if meta.has_children {
                        if meta.is_expanded {
                            out.push_str("<button class=\"fuaran-grid-tree-toggle\" type=\"button\" aria-label=\"Collapse row\">\u{25BE}</button>");
                        } else {
                            out.push_str("<button class=\"fuaran-grid-tree-toggle\" type=\"button\" aria-label=\"Expand row\">\u{25B8}</button>");
                        }
                    } else {
                        out.push_str(
                            "<span class=\"fuaran-grid-tree-spacer\" aria-hidden=\"true\"></span>",
                        );
                    }
                }
            } else {
                out.push_str("<td class=\"fuaran-grid-cell\">");
            }
            render_grid_cell_into(ctx, col, row, out);
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    };

    if let Some(ref flat) = tree_rows {
        let page_flat = match &page {
            Some(p) if !p.host_pages && !host_windows => {
                slice_grid_rows_to_page(p.size, p.page, flat)
            }
            _ => flat.as_slice(),
        };
        let win_flat = window
            .as_ref()
            .map_or(page_flat, |w| &page_flat[w.start..w.end]);
        for (row_index, item) in win_flat.iter().enumerate() {
            emit_row(row_index, &rows[item.orig_idx], Some(*item));
        }
    } else if let Some(ref indices) = sorted_indices {
        let page_indices = match &page {
            Some(p) if !p.host_pages && !host_windows => {
                slice_grid_rows_to_page(p.size, p.page, indices)
            }
            _ => indices.as_slice(),
        };
        let win_indices = window
            .as_ref()
            .map_or(page_indices, |w| &page_indices[w.start..w.end]);
        for (row_index, &orig_idx) in win_indices.iter().enumerate() {
            emit_row(row_index, &rows[orig_idx], None);
        }
    } else {
        let page_rows = match &page {
            Some(p) if !p.host_pages && !host_windows => {
                slice_grid_rows_to_page(p.size, p.page, rows)
            }
            _ => rows,
        };
        let win_rows = window
            .as_ref()
            .map_or(page_rows, |w| &page_rows[w.start..w.end]);
        for (row_index, row) in win_rows.iter().enumerate() {
            emit_row(row_index, row, None);
        }
    }

    out.push_str("</tbody></table>");

    if let Some(page) = page {
        let status = match page.last_page {
            Some(last) => format!("Page {} of {last}", page.page),
            None => format!("Page {}", page.page),
        };
        out.push_str("<nav class=\"fuaran-grid-pager\" aria-label=\"Pagination\">");
        out.push_str(
            "<button class=\"fuaran-grid-pager-step\" type=\"button\" disabled>Previous</button>",
        );
        push_text_el(
            out,
            "span",
            &[
                ("class", s("fuaran-grid-pager-status")),
                ("aria-live", s("polite")),
            ],
            &status,
        );
        out.push_str(
            "<button class=\"fuaran-grid-pager-step\" type=\"button\" disabled>Next</button>",
        );
        out.push_str("</nav></div>");
    }
}

/// The row indices in the grid's EFFECTIVE order (`sortStateKey` over
/// `defaultSort`), without cloning `JVal` rows.
fn grid_effective_sorted_indices(
    ctx: &Ctx<'_>,
    spec: &GridSpec,
    rows: &[JVal],
) -> Option<Vec<usize>> {
    if let Some(key) = &spec.sort_state_key
        && let Some(held) = ctx.sources.state.get(key)
    {
        let (column, ascending) = grid_sort_descriptor(held)?;
        return grid_sort_indices(spec, column, ascending, rows);
    }
    let declared = spec.default_sort.as_ref()?;
    let column = usize::try_from(declared.column).ok()?;
    let ascending = matches!(declared.direction, crate::wire::SortDirection::Asc);
    grid_sort_indices(spec, column, ascending, rows)
}

fn grid_sort_indices(
    spec: &GridSpec,
    column: usize,
    ascending: bool,
    rows: &[JVal],
) -> Option<Vec<usize>> {
    let field = spec.columns.get(column)?.field.as_ref()?;
    Some(grid_sort_indices_by(field, ascending, rows))
}

/// The `{column, direction}` descriptor, validated: a whole column index >= 0
/// and a direction of `asc` / `desc`; anything else is no sort.
fn grid_sort_descriptor(descriptor: &JVal) -> Option<(usize, bool)> {
    let fields = match descriptor {
        JVal::Obj(fields) => fields,
        _ => return None,
    };
    let column = fields.iter().find_map(|(k, v)| match (k.as_str(), v) {
        ("column", JVal::Num(n)) if n.fract() == 0.0 && *n >= 0.0 => Some(*n as usize),
        _ => None,
    })?;
    let ascending = fields.iter().find_map(|(k, v)| match (k.as_str(), v) {
        ("direction", JVal::Str(d)) if d == "asc" => Some(true),
        ("direction", JVal::Str(d)) if d == "desc" => Some(false),
        _ => None,
    })?;
    Some((column, ascending))
}

/// What a row sorts by, read once per sort. The case order is the order of the
/// kinds: numbers, booleans, text, and last an empty cell (null, missing or
/// structured).
enum GridSortKey {
    Num(f64),
    Bool(bool),
    /// The text in the evaluator's own lower case.
    Text(String),
    Empty,
}

impl GridSortKey {
    fn of(cell: Option<&JVal>) -> Self {
        match cell {
            Some(JVal::Num(n)) => Self::Num(*n),
            Some(JVal::Bool(b)) => Self::Bool(*b),
            Some(JVal::Str(s)) => Self::Text(text_case::lower(s)),
            _ => Self::Empty,
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Num(_) => 0,
            Self::Bool(_) => 1,
            Self::Text(_) => 2,
            Self::Empty => 3,
        }
    }
}

/// Sort row INDICES stably by one row field without cloning `JVal` rows.
fn grid_sort_indices_by(field: &str, ascending: bool, rows: &[JVal]) -> Vec<usize> {
    use std::cmp::Ordering;
    let mut keyed: Vec<(GridSortKey, usize)> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| (GridSortKey::of(row.field(field)), idx))
        .collect();
    keyed.sort_by(|(a, _), (b, _)| {
        let ord = match (a, b) {
            // Empty cells last in BOTH directions — outside the direction flip.
            (GridSortKey::Empty, _) | (_, GridSortKey::Empty) => return a.rank().cmp(&b.rank()),
            (GridSortKey::Num(x), GridSortKey::Num(y)) => {
                x.partial_cmp(y).unwrap_or(Ordering::Equal)
            }
            (GridSortKey::Bool(x), GridSortKey::Bool(y)) => x.cmp(y),
            (GridSortKey::Text(x), GridSortKey::Text(y)) => compare_text(x, y),
            _ => a.rank().cmp(&b.rank()),
        };
        if ascending { ord } else { ord.reverse() }
    });
    keyed.into_iter().map(|(_, idx)| idx).collect()
}

/// Sort rows STABLY by one row field — the sort the grid-window vectors drive
/// directly.
#[cfg(test)]
fn grid_sort_rows_by(field: &str, ascending: bool, rows: &[JVal]) -> Vec<JVal> {
    grid_sort_indices_by(field, ascending, rows)
        .into_iter()
        .map(|idx| rows[idx].clone())
        .collect()
}

// ─── The row window (Phase 1892 contract; this host's adoption, Phase 1912) ─
//
// WIRE_FORMAT.md, "Row window and declared total". The pure pieces that decide
// which rows a windowed grid presents, in the fixed order sort → page → window,
// transcribed from the specification (and the reference host's `gridPage` /
// `presentWindow` / `resolveRowTotal`) so the corpus's `grid-window/`
// behaviour vectors run through exactly the functions the renderer calls. This
// host is a static renderer: it performs the slice the seeded State determines
// and writes nothing back.

/// A JSON integer from a store value: a finite number with no fractional part
/// (`2.0` is `2`), within `i32`.
fn grid_json_int(v: &JVal) -> Option<i64> {
    match v {
        JVal::Num(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= f64::from(i32::MAX) => {
            Some(*n as i64)
        }
        _ => None,
    }
}

/// Does this source slice HOST-side on `key`? A `Query` whose `dependsOn`
/// names it re-runs on a change and returns the slice — the page rule, and the
/// window rule on the other key.
fn source_host_slices_on(source: &Binding, key: &str) -> bool {
    matches!(source, Binding::Query { depends_on: Some(deps), .. } if deps.iter().any(|d| d == key))
}

/// How many pages a row count divides into — always at least one.
fn grid_page_count_of(page_size: usize, row_count: usize) -> usize {
    if page_size == 0 {
        return 1;
    }
    row_count.div_ceil(page_size).max(1)
}

/// The rows on `page` (1-based) at `page_size`, after clamping to the last page.
fn slice_grid_rows_to_page<T>(page_size: usize, page: usize, rows: &[T]) -> &[T] {
    if page_size == 0 {
        return rows;
    }
    let clamped = page.clamp(1, grid_page_count_of(page_size, rows.len()));
    let start = rows.len().min((clamped - 1) * page_size);
    let end = rows.len().min(start + page_size);
    &rows[start..end]
}

/// The page a paged grid shows, and the last page it can name (`None` where a
/// host-paged grid declares no total, so its pager keeps to previous/next).
#[derive(Debug, Clone, Copy, PartialEq)]
struct GridPage {
    size: usize,
    page: usize,
    host_pages: bool,
    last_page: Option<usize>,
}

/// The page rule plus the declared total, or `None` for a grid that does not
/// page. A client-paged grid counts its own rows; a host-paged grid clamps and
/// states a page count only when the document declares `rowTotal`.
fn grid_page(sources: &BindingSources, spec: &GridSpec, row_count: usize) -> Option<GridPage> {
    let key = spec.page_state_key.as_ref()?;
    let size = usize::try_from(spec.page_size?).ok().filter(|n| *n > 0)?;
    let host_pages = source_host_slices_on(&spec.source, key);
    let requested = sources
        .state
        .get(key)
        .and_then(|held| held.field("page"))
        .and_then(grid_json_int)
        .filter(|p| *p >= 1)
        .map_or(1, |p| p as usize);
    let last_page = if host_pages {
        resolve_row_total(sources, spec.row_total.as_ref())
            .map(|total| grid_page_count_of(size, total))
    } else {
        Some(grid_page_count_of(size, row_count))
    };
    // `requested` is at least 1 and `last` is at least 1.
    let page = last_page.map_or(requested, |last| requested.min(last));
    Some(GridPage {
        size,
        page,
        host_pages,
        last_page,
    })
}

/// A validated window descriptor `{offset, count}`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RowWindow {
    offset: usize,
    count: usize,
}

/// Validate a window descriptor: usable only as an object whose `offset` is an
/// integer >= 0 and whose `count` an integer >= 1. Every other shape is NO
/// window, so no malformed value can hide a row.
fn grid_window_of_value(v: &JVal) -> Option<RowWindow> {
    let offset = v.field("offset").and_then(grid_json_int)?;
    let count = v.field("count").and_then(grid_json_int)?;
    (offset >= 0 && count >= 1).then_some(RowWindow {
        offset: offset as usize,
        count: count as usize,
    })
}

/// A declared `rowTotal`: an integer >= 0, or `None` — no declared total, so the
/// total is unknown rather than guessed. A fractional or negative value is
/// refused.
fn resolve_row_total(sources: &BindingSources, row_total: Option<&Binding>) -> Option<usize> {
    let n = try_scalar_number(sources, row_total?)?;
    (n.fract() == 0.0 && (0.0..=f64::from(i32::MAX)).contains(&n)).then_some(n as usize)
}

/// The window a grid presents over its range: the presented rows are
/// `range[start..end]`, the first sitting at `offset` in the range; `total` is
/// the range's size (`None` where it is unknown) and `windowed` whether a window
/// is in effect at all.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PresentedWindow {
    start: usize,
    end: usize,
    offset: usize,
    total: Option<usize>,
    windowed: bool,
}

impl PresentedWindow {
    /// The table's `aria-rowcount`: the total plus the header row, `-1` where
    /// the total is unknown; `None` where no window is in effect.
    fn row_count(&self) -> Option<i64> {
        self.windowed
            .then(|| self.total.map_or(-1, |t| t as i64 + 1))
    }

    /// A presented row's `aria-rowindex` (its 0-based index in the range plus 2,
    /// the header being row 1); `None` where no window is in effect.
    fn row_index(&self, row_index: usize) -> Option<usize> {
        self.windowed.then_some(self.offset + row_index + 2)
    }
}

/// The window over a range of `n` rows (the rows the grid holds after sort and
/// page). A host-windowed grid slices nothing: the rows ARE the window, its
/// position is the descriptor's offset (0 where there is none yet) and its total
/// the declared one. Otherwise the offset clamps to `min(offset, max(0, n −
/// count))` — a window past the end presents the last full window — and the
/// total is the range's own row count.
fn present_grid_window(
    host_windows: bool,
    declared_total: Option<usize>,
    window: Option<RowWindow>,
    n: usize,
) -> PresentedWindow {
    if host_windows {
        return PresentedWindow {
            start: 0,
            end: n,
            offset: window.map_or(0, |w| w.offset),
            total: declared_total,
            windowed: true,
        };
    }
    match window {
        None => PresentedWindow {
            start: 0,
            end: n,
            offset: 0,
            total: Some(n),
            windowed: false,
        },
        Some(w) => {
            let offset = w.offset.min(n.saturating_sub(w.count));
            PresentedWindow {
                start: offset,
                end: n.min(offset + w.count),
                offset,
                total: Some(n),
                windowed: true,
            }
        }
    }
}

/// The static read-only table leg, driven by a grid's `staticRows`.
/// Phase 2473 — one static cell under the grid's declared columns, read by POSITION
/// (`columns[j]` describes every row's cell `j`). A `TonedPill` column draws the cell as
/// the toned pill: the cell's OWN text, toned by the map entry for the row's value at the
/// pill's `field`, where a static row reads as each declared column's `field` mapped to
/// its cell's text (an absent field reads as the empty text, as the row projection does).
/// Every other cell is plain text, escaped as before. Parity-locked with the reference
/// hosts' static leg.
fn push_static_cell(
    columns: &[ColumnErased],
    texts: &[String],
    j: usize,
    text: &str,
    out: &mut String,
) {
    match columns.get(j).map(|c| &c.kind) {
        Some(CellKindErased::TonedPill {
            field,
            map,
            default_tone,
        }) => {
            let key = texts
                .iter()
                .enumerate()
                .rfind(|(k, _)| {
                    columns.get(*k).and_then(|c| c.field.as_deref()) == Some(field.as_str())
                })
                .map(|(_, t)| t.as_str())
                .unwrap_or("");
            let tone = map.get(key).copied().unwrap_or(*default_tone);
            out.push_str("<span class=\"fuaran-grid-cell-pill fuaran-pill-");
            out.push_str(tone_var(tone));
            out.push_str("\">");
            push_escaped_text(out, text);
            out.push_str("</span>");
        }
        _ => push_escaped_text(out, text),
    }
}

fn render_static_table_into(ctx: &Ctx<'_>, spec: &StaticRows, grid: &GridSpec, out: &mut String) {
    let mut attrs = vec![(
        "class",
        s(format!(
            "fuaran-table{}",
            grid_print_break_classes(grid.keep_rows_together, grid.repeat_header)
        )),
    )];
    if let Some(sortable) = spec.sortable {
        attrs.push((
            "data-fuaran-sortable",
            s(if sortable { "true" } else { "false" }),
        ));
    }
    if let Some(ds) = &spec.default_sort {
        attrs.push(("data-fuaran-sort-column", s(ds.column.to_string())));
        attrs.push(("data-fuaran-sort-direction", s(ds.direction.as_str())));
    }
    push_open_tag(out, "table", &attrs);
    out.push_str("<thead><tr>");
    for h in &spec.headers {
        out.push_str("<th class=\"fuaran-table-header\">");
        push_escaped_text(out, &render_text(ctx.sources, h));
        out.push_str("</th>");
    }
    if spec.row_action.is_some() {
        out.push_str("<th class=\"fuaran-table-header\"></th>");
    }
    out.push_str("</tr></thead><tbody>");
    for (i, row) in spec.rows.iter().enumerate() {
        out.push_str("<tr class=\"fuaran-table-row\">");
        let texts: Vec<String> = row
            .iter()
            .map(|cell| render_text(ctx.sources, cell))
            .collect();
        for (j, text) in texts.iter().enumerate() {
            match spec
                .citations
                .iter()
                .find(|c| c.row == i as i64 && c.column == j as i64)
            {
                None => {
                    out.push_str("<td class=\"fuaran-table-cell\">");
                    push_static_cell(&grid.columns, &texts, j, text, out);
                    out.push_str("</td>");
                }
                Some(c) => {
                    out.push_str("<td class=\"fuaran-table-cell\" data-fact=\"");
                    push_escaped_attr(out, &c.reference);
                    out.push_str("\">");
                    if let Some(l) = c
                        .label
                        .as_ref()
                        .map(|l| render_text(ctx.sources, l))
                        .filter(|l| !l.is_empty())
                    {
                        out.push_str("<span class=\"fuaran-cited-label\">");
                        push_escaped_text(out, &l);
                        out.push(' ');
                        out.push_str("</span>");
                    }
                    push_static_cell(&grid.columns, &texts, j, text, out);
                    out.push_str("</td>");
                }
            }
        }
        if let Some(ra) = spec.row_action.as_ref().and_then(|actions| actions.get(i)) {
            out.push_str("<td class=\"fuaran-table-cell\">");
            let mut btn_attrs = vec![
                ("class", s("fuaran-grid-cell-button")),
                ("type", s("button")),
            ];
            if let Action::CommitLocal { node_id } = &ra.action {
                btn_attrs.push(("data-fuaran-commit", s(node_id.clone())));
            }
            push_text_el(
                out,
                "button",
                &btn_attrs,
                &render_text(ctx.sources, &ra.label),
            );
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
}

fn render_chart_into(
    ctx: &Ctx<'_>,
    node_id: &str,
    state: &StateBehaviour,
    spec: &ChartSpec,
    out: &mut String,
) {
    let rows: std::borrow::Cow<'_, [JVal]> = match resolve_rows(ctx.sources, &spec.source) {
        ResolvedRows::NotResolved => {
            if let Some(loading) = &state.on_loading {
                render_node_into(ctx, loading, out);
                return;
            }
            std::borrow::Cow::Borrowed(&[])
        }
        ResolvedRows::Rows(rows) => rows,
    };
    let rows: &[JVal] = &rows;
    if rows.is_empty()
        && let Some(empty) = &state.on_empty
    {
        render_node_into(ctx, empty, out);
        return;
    }
    let reading = super::chart_lowering::read_chart(spec, rows);
    let drawing = super::chart_lowering::lower_read(
        spec,
        &reading,
        &super::chart_lowering::ChartLowerStyle::default(),
    );
    let table = match ctx.chart_table {
        ChartTablePolicy::Off => None,
        ChartTablePolicy::Offer => super::chart_lowering::table_of_read(spec, rows, &reading),
    };
    out.push_str("<div class=\"fuaran-chart\">");
    match table {
        None => render_drawing_into(ctx, &drawing, out),
        Some(table) => chart_table_host_into(ctx, node_id, &drawing, &table, out),
    }
    out.push_str("</div>");
}

// ─── A lowered chart's data table (Phase 2804) ───────────────────────────────
//
// The Rust twin of the reference host's `ElementPlan.ChartTablePlan`: a native
// `<details>` disclosure after the drawing, which the drawing's `role="img"` root
// names in `aria-details` (the disclosure rather than the table inside it,
// because a closed `<details>` keeps its content out of the accessibility tree),
// holding a real table — a `<caption>`, one `<th scope="col">` per column, and
// each row's first cell (its x value) a `<th scope="row">`. It needs no script.
// The disclosure's bytes are the reference server renderer's
// (`tests/chart_lowering.rs` holds them to its output).

/// Whether a lowered chart offers its data table: host chrome, never wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartTablePolicy {
    /// The default: every chart with values to read offers its table.
    #[default]
    Offer,
    /// No chart offers one: every chart renders byte for byte as before.
    Off,
}

/// The opening of every drawing's root element, up to its first varying attribute.
const DRAWING_ROOT_OPEN: &str = "<svg class=\"fuaran-drawing\" role=\"img\"";

/// The DOM id of a chart's disclosure, which its drawing names in `aria-details`.
pub fn chart_table_id(node_id: &str) -> String {
    format!("{node_id}-data-table")
}

/// Text as the reference server renderer escapes it, quotes included (`&apos;`).
fn push_chart_table_text(out: &mut String, value: &str) {
    push_escaped_five(out, value, "&apos;");
}

fn chart_table_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    push_chart_table_text(&mut out, value);
    out
}

/// A lowered chart with its table: the drawing in its own element, its root
/// naming the disclosure, then the disclosure, the two in one
/// `fuaran-chart-table-host` element.
fn chart_table_host_into(
    ctx: &Ctx<'_>,
    node_id: &str,
    drawing: &crate::wire::DrawingSpec,
    table: &super::chart_lowering::ChartTable,
    out: &mut String,
) {
    let id = chart_table_text(&chart_table_id(node_id));
    out.push_str("<div class=\"fuaran-chart-table-host\"><div>");
    drawing_svg_into(ctx, drawing, Some(&id), out);
    out.push_str("</div><details class=\"fuaran-chart-table\" id=\"");
    out.push_str(&id);
    out.push_str("\"><summary class=\"fuaran-chart-table-toggle\">View as table</summary><table class=\"fuaran-chart-table-grid\"><caption>");
    push_chart_table_text(out, &render_text(ctx.sources, &table.caption));
    out.push_str("</caption><thead><tr>");
    for c in &table.columns {
        out.push_str("<th scope=\"col\">");
        push_chart_table_text(out, c);
        out.push_str("</th>");
    }
    out.push_str("</tr></thead><tbody>");
    for cells in &table.rows {
        out.push_str("<tr>");
        for (i, c) in cells.iter().enumerate() {
            if i == 0 {
                out.push_str("<th scope=\"row\">");
                push_chart_table_text(out, c);
                out.push_str("</th>");
            } else {
                out.push_str("<td>");
                push_chart_table_text(out, c);
                out.push_str("</td>");
            }
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    let shown = table.rows.len();
    if shown < table.row_count {
        let _ = write!(
            out,
            "<p class=\"fuaran-chart-table-limit\">Rows 1–{shown} of {}</p>",
            table.row_count
        );
    }
    out.push_str("</details></div>");
}

fn render_map(ctx: &Ctx<'_>, state: &StateBehaviour, spec: &MapSpec) -> String {
    // The typed Static marker payload or a source-supplied array.
    let markers: Vec<(String, f64, f64)> = match super::bindings::resolve(ctx.sources, &spec.source)
    {
        super::bindings::Resolution::Resolved(super::bindings::Value::Static(
            StaticValue::Markers(markers),
        )) => markers
            .iter()
            .map(|m| (render_text(ctx.sources, &m.label), m.latitude, m.longitude))
            .collect(),
        super::bindings::Resolution::Resolved(super::bindings::Value::Json(JVal::Arr(items))) => {
            items
                .iter()
                .filter_map(|item| {
                    let label = match item.field("label") {
                        Some(JVal::Str(v)) => v.clone(),
                        _ => return None,
                    };
                    let lat = match item.field("latitude") {
                        Some(JVal::Num(v)) => *v,
                        _ => return None,
                    };
                    let lng = match item.field("longitude") {
                        Some(JVal::Num(v)) => *v,
                        _ => return None,
                    };
                    Some((label, lat, lng))
                })
                .collect()
        }
        super::bindings::Resolution::NotResolved => {
            if let Some(loading) = &state.on_loading {
                return render_node_to_string(ctx, loading);
            }
            vec![]
        }
        _ => vec![],
    };
    // Phase 2391 — the reference host's ruled Map (its 0.98.0 R12): the served
    // placeholder carries the marker count and the hydration caption, then one
    // `li` per resolved marker.
    let caption = escape_text(&format!(
        "[Map: {} markers \u{2014} hydrates client-side]",
        markers.len()
    ));
    let list = if markers.is_empty() {
        String::new()
    } else {
        el(
            "ul",
            &[("class", s("fuaran-map-marker-list"))],
            &markers
                .iter()
                .map(|(label, lat, lng)| {
                    text_el(
                        "li",
                        &[("class", s("fuaran-map-marker"))],
                        &format!("{label} @ ({lat:.4}, {lng:.4})"),
                    )
                })
                .collect::<String>(),
        )
    };
    el(
        "div",
        &[
            ("class", s("fuaran-map fuaran-map-ssr-placeholder")),
            ("data-fuaran-ssr-placeholder", s("Map")),
            ("data-fuaran-marker-count", s(markers.len().to_string())),
        ],
        &format!("{caption}{list}"),
    )
}

// ─── Fragment reference expansion ────────────────────────────────────────────

fn render_fragment_ref_into(ctx: &Ctx<'_>, parent_node_id: &str, name: &str, out: &mut String) {
    if ctx.expanding.borrow().contains(name) {
        push_text_el(
            out,
            "div",
            &[
                ("class", s("fuaran-fragment-cycle-placeholder")),
                ("data-fuaran-fragment-cycle", s(name)),
            ],
            &format!("[fuaran:fragment cycle '{name}']"),
        );
        return;
    }
    if ctx.expanded_nodes.get() >= crate::limits::MAX_NODES {
        push_text_el(
            out,
            "div",
            &[
                ("class", s("fuaran-depth-exceeded")),
                ("data-fuaran-fragment-budget", s("exceeded")),
                ("role", s("note")),
            ],
            &format!(
                "[subtree omitted: expanded fragment budget exceeds MaxNodes = {}]",
                crate::limits::MAX_NODES
            ),
        );
        return;
    }
    let Some(body) = ctx.fragments.get(name) else {
        push_text_el(
            out,
            "div",
            &[
                ("class", s("fuaran-fragment-unresolved-placeholder")),
                ("data-fuaran-fragment-unresolved", s(name)),
            ],
            &format!("[fuaran:fragment unresolved '{name}']"),
        );
        return;
    };
    let prefix = format!("{parent_node_id}.");
    let namespaced = namespace_node(&prefix, body);
    ctx.expanding.borrow_mut().insert(name.to_string());
    render_node_into(ctx, &namespaced, out);
    ctx.expanding.borrow_mut().remove(name);
}

// ─── Public entry points ─────────────────────────────────────────────────────

/// Render a typed [`Node`] tree to a body-fragment HTML string. The host owns
/// the document shell + the `<link>` to the reference CSS (`css/fuaran.css`).
/// With empty `sources`, `Static` bindings resolve and the rest fall back to
/// their loading slot / em-dash placeholder.
pub fn render_to_html(tree: &Node, sources: &BindingSources) -> String {
    render_to_html_with_egress(&deny_non_local_egress(), tree, sources)
}

/// [`render_to_html`] under a host-declared destination policy.
pub fn render_to_html_with_egress(
    policy: &EgressPolicy,
    tree: &Node,
    sources: &BindingSources,
) -> String {
    render_to_html_with_chart_table(policy, ChartTablePolicy::default(), tree, sources)
}

/// Crate-internal fast path for [`crate::client::ClientSession::render`], where
/// `seeded_sources` already includes the session's cached `Binding.State`
/// seeds.
pub(crate) fn render_to_html_preseeded(
    policy: &EgressPolicy,
    tree: &Node,
    seeded_sources: &BindingSources,
) -> String {
    render_preseeded_with_chart_table(policy, ChartTablePolicy::default(), tree, seeded_sources)
}

fn render_preseeded_with_chart_table(
    policy: &EgressPolicy,
    chart_table: ChartTablePolicy,
    tree: &Node,
    seeded_sources: &BindingSources,
) -> String {
    let no_islands = HashSet::new();
    let mut fragments = HashMap::new();
    collect_fragments(&mut fragments, tree);
    let ctx = Ctx {
        sources: seeded_sources,
        policy,
        fragments,
        islands: &no_islands,
        expanding: std::cell::RefCell::new(HashSet::new()),
        depth: std::cell::Cell::new(0),
        expanded_nodes: std::cell::Cell::new(0),
        skeleton_rows: std::cell::Cell::new(0),
        chart_table,
        theme_scope: std::cell::RefCell::new(std::collections::BTreeMap::new()),
    };
    let mut out = String::with_capacity(4096);
    render_node_into(&ctx, tree, &mut out);
    out
}

/// [`render_to_html_with_egress`] with the chart data-table policy stated (Phase
/// 2804): `ChartTablePolicy::Off` renders every chart byte for byte as before.
pub fn render_to_html_with_chart_table(
    policy: &EgressPolicy,
    chart_table: ChartTablePolicy,
    tree: &Node,
    sources: &BindingSources,
) -> String {
    // §24.4 — the whole tree's `Binding.State` declarations seed their slots
    // BEFORE any binding resolves, so a reader that carries no data of its own
    // reads what a sibling declared. Laid UNDER the caller's own sources: a
    // seed is never an override. See `super::seeds`.
    let seeded = super::seeds::with_state_seeds(tree, sources);
    render_preseeded_with_chart_table(policy, chart_table, tree, &seeded)
}

/// Single-pass append of canonical wire JSON escaped for safe embedding inside
/// a `<script>` element (`<` -> `\u003c`, `>` -> `\u003e`, `&` -> `\u0026`).
fn push_escaped_for_script(out: &mut String, json: &str) {
    let bytes = json.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'<' => "\\u003c",
            b'>' => "\\u003e",
            b'&' => "\\u0026",
            _ => continue,
        };
        if last < i {
            out.push_str(&json[last..i]);
        }
        out.push_str(esc);
        last = i + 1;
    }
    if last == 0 {
        out.push_str(json);
    } else if last < bytes.len() {
        out.push_str(&json[last..]);
    }
}

/// The id of the embedded whole-tree hydrate `<script>` for a render root.
pub fn hydrate_script_id(root_id: &str) -> String {
    format!("fuaran-hydrate-{root_id}")
}

/// The id of an island's embedded hydrate `<script>` (distinct from the
/// whole-tree id, so both can coexist on one page).
pub fn island_script_id(island_id: &str) -> String {
    format!("fuaran-hydrate-island-{island_id}")
}

/// Render a **hydration-ready** HTML string: the body-fragment HTML plus the
/// embedded canonical wire tree as a `<script type="application/json">`
/// payload a conformant client decodes and attaches against the server DOM.
pub fn render_hydratable(tree: &Node, sources: &BindingSources) -> String {
    render_hydratable_with_egress(&deny_non_local_egress(), tree, sources)
}

/// [`render_hydratable`] under a host-declared destination policy.
pub fn render_hydratable_with_egress(
    policy: &EgressPolicy,
    tree: &Node,
    sources: &BindingSources,
) -> String {
    let mut out = render_to_html_with_egress(policy, tree, sources);
    let raw_json = encode_node(tree);
    out.reserve(raw_json.len() + 128);
    push_open_tag(
        &mut out,
        "script",
        &[
            ("type", s("application/json")),
            ("id", s(hydrate_script_id(&tree.id))),
            ("data-fuaran-hydrate-root", s(tree.id.clone())),
        ],
    );
    push_escaped_for_script(&mut out, &raw_json);
    push_close_tag(&mut out, "script");
    out
}

/// DFS-collect the designated island nodes in document order, over the
/// kind-held relation (`Reach::KIND_HELD`): every container list, fragment body,
/// `ErrorBoundary` arm and `Switch` case.
fn collect_islands<'a>(node: &'a Node, islands: &HashSet<String>, out: &mut Vec<&'a Node>) {
    if islands.contains(&node.id) {
        out.push(node);
    }
    for child in children(node, Reach::KIND_HELD) {
        collect_islands(child, islands, out);
    }
}

/// Render the page statically with per-island boundary markers (each
/// designated subtree wrapped in `<div data-fuaran-island="<id>">`) plus one
/// embedded hydrate `<script>` per island carrying that subtree's canonical
/// wire JSON. A page with **zero** islands returns exactly
/// [`render_to_html`] — no wrappers, no scripts.
pub fn render_with_islands(tree: &Node, sources: &BindingSources, island_ids: &[&str]) -> String {
    render_with_islands_with_egress(&deny_non_local_egress(), tree, sources, island_ids)
}

/// [`render_with_islands`] under a host-declared destination policy.
pub fn render_with_islands_with_egress(
    policy: &EgressPolicy,
    tree: &Node,
    sources: &BindingSources,
    island_ids: &[&str],
) -> String {
    let islands: HashSet<String> = island_ids.iter().map(|id| id.to_string()).collect();
    let mut fragments = HashMap::new();
    collect_fragments(&mut fragments, tree);
    // §24.4 — the same seeding pass the static surface runs.
    let seeded = super::seeds::with_state_seeds(tree, sources);
    let ctx = Ctx {
        sources: &seeded,
        policy,
        fragments,
        islands: &islands,
        expanding: std::cell::RefCell::new(HashSet::new()),
        depth: std::cell::Cell::new(0),
        expanded_nodes: std::cell::Cell::new(0),
        skeleton_rows: std::cell::Cell::new(0),
        chart_table: ChartTablePolicy::default(),
        theme_scope: std::cell::RefCell::new(std::collections::BTreeMap::new()),
    };
    let mut out = String::with_capacity(4096);
    render_node_into(&ctx, tree, &mut out);

    let mut island_nodes: Vec<&Node> = Vec::new();
    collect_islands(tree, &islands, &mut island_nodes);
    for island in island_nodes {
        let raw_json = encode_node(island);
        out.reserve(raw_json.len() + 128);
        push_open_tag(
            &mut out,
            "script",
            &[
                ("type", s("application/json")),
                ("id", s(island_script_id(&island.id))),
                ("data-fuaran-island-payload", s(island.id.clone())),
            ],
        );
        push_escaped_for_script(&mut out, &raw_json);
        push_close_tag(&mut out, "script");
    }
    out
}

/// Phase 1912 — the grid row window. The corpus half runs the `grid-window/`
/// behaviour vectors (expected answers computed by the corpus from the
/// specification, not from any host) through THIS host's own sort, page slice,
/// descriptor reader and window function, exactly as the family's description
/// prescribes; the render half pins the ARIA annotations and the pager.
///
/// The render half lives here rather than in `render-fidelity.json` by decision
/// (Phase 1919): the shared table's DataGrid entry carries no window
/// obligation, because the specification states the annotations as a SHOULD
/// and the table's obligations are closed-vocabulary claims every host
/// rendering the kind must assert. The rows and the total are certified
/// cross-host by the `grid-window/` vectors; promoting the annotations is a
/// specification change (SHOULD to MUST) before it is a table edit.
#[cfg(test)]
mod grid_window_tests {
    use super::*;
    use crate::canonical::parse;
    use crate::wire::decode_node;
    use std::path::{Path, PathBuf};

    const CORPUS_ENV: &str = "FUARAN_WIRE_FIXTURES";

    /// The corpus root: the declared one, else a walk up from the crate; `None`
    /// on a standalone checkout, where the corpus half is NOT RUN (and says so).
    fn corpus_root() -> Option<PathBuf> {
        if let Ok(declared) = std::env::var(CORPUS_ENV)
            && !declared.trim().is_empty()
        {
            let root = PathBuf::from(declared);
            assert!(
                root.join("manifest.json").is_file(),
                "{CORPUS_ENV} does not name a conformance corpus (no manifest.json under it)"
            );
            return Some(root);
        }
        let mut dir = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
        loop {
            let root = dir.join("wire-format-fixtures");
            if root.join("manifest.json").is_file() {
                return Some(root);
            }
            if !dir.pop() {
                return None;
            }
        }
    }

    fn ids(rows: &[JVal]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r.field("id") {
                Some(JVal::Str(s)) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn grid_window_vectors_agree_with_this_hosts_window_function() {
        let Some(root) = corpus_root() else {
            eprintln!("grid-window vectors NOT RUN: no corpus found and {CORPUS_ENV} is unset");
            return;
        };
        let path = root.join("grid-window").join("grid-window-vectors.json");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "{}: a behaviour family cannot be certified by reading nothing ({e})",
                path.display()
            )
        });
        let family = parse(&text).expect("the grid-window family parses");
        let Some(JVal::Arr(vectors)) = family.field("vectors") else {
            panic!("the grid-window family carries no vectors array");
        };
        assert!(
            vectors.len() >= 20,
            "the family carries its full vector set"
        );
        for vector in vectors {
            let id = match vector.field("id") {
                Some(JVal::Str(s)) => s.clone(),
                _ => panic!("a vector without an id"),
            };
            let input = vector.field("input").expect("input");
            let expected = vector.field("expected").expect("expected");
            let slicing = match input.field("slicing") {
                Some(JVal::Str(s)) => s.as_str(),
                _ => panic!("{id}: no slicing"),
            };
            let Some(JVal::Arr(columns)) = input.field("columns") else {
                panic!("{id}: no columns");
            };
            let Some(JVal::Arr(rows)) = input.field("rows") else {
                panic!("{id}: no rows");
            };
            let mut rows: Vec<JVal> = rows.clone();
            if let Some(sort) = input.field("sort") {
                let column = sort
                    .field("column")
                    .and_then(grid_json_int)
                    .expect("sort column") as usize;
                let Some(JVal::Str(field)) = columns.get(column) else {
                    panic!("{id}: the sort column does not index the columns");
                };
                let ascending = matches!(sort.field("direction"), Some(JVal::Str(d)) if d == "asc");
                rows = grid_sort_rows_by(field, ascending, &rows);
            }
            if slicing == "client"
                && let Some(page) = input.field("page")
            {
                let size = page
                    .field("size")
                    .and_then(grid_json_int)
                    .expect("page size") as usize;
                let number = page.field("page").and_then(grid_json_int).expect("page") as usize;
                rows = slice_grid_rows_to_page(size, number, &rows).to_vec();
            }
            // The raw descriptor and total go through the STATE read, as the
            // renderer's do.
            let mut sources = BindingSources::default();
            if let Some(w) = input.field("window") {
                sources.state.insert("vector-window".into(), w.clone());
            }
            if let Some(t) = input.field("rowTotal") {
                sources.state.insert("vector-total".into(), t.clone());
            }
            let host_windows = slicing == "hostWindows";
            let total_binding = Binding::State {
                key: "vector-total".into(),
                default_value: StaticValue::StringOpt(None),
                default_declared: false,
            };
            let declared = if host_windows {
                resolve_row_total(&sources, Some(&total_binding))
            } else {
                None
            };
            let descriptor = sources
                .state
                .get("vector-window")
                .and_then(grid_window_of_value);
            let window = present_grid_window(host_windows, declared, descriptor, rows.len());
            let presented = ids(&rows[window.start..window.end]);
            let want_ids: Vec<String> = match expected.field("rowIds") {
                Some(JVal::Arr(xs)) => xs
                    .iter()
                    .map(|x| match x {
                        JVal::Str(s) => s.clone(),
                        _ => panic!("{id}: a non-string row id"),
                    })
                    .collect(),
                _ => panic!("{id}: no expected rowIds"),
            };
            let want_total = expected
                .field("total")
                .and_then(grid_json_int)
                .map(|t| t as usize);
            let want_offset = expected
                .field("offset")
                .and_then(grid_json_int)
                .expect("offset") as usize;
            let want_windowed = matches!(expected.field("windowed"), Some(JVal::Bool(true)));
            assert_eq!(presented, want_ids, "{id}: rowIds");
            assert_eq!(window.offset, want_offset, "{id}: offset");
            assert_eq!(window.total, want_total, "{id}: total");
            assert_eq!(window.windowed, want_windowed, "{id}: windowed");
        }
    }

    fn twelve_rows() -> JVal {
        JVal::Arr(
            (0..12)
                .map(|i| {
                    JVal::Obj(vec![
                        ("id".into(), JVal::Str(format!("r{i:02}"))),
                        ("score".into(), JVal::Num(f64::from((i * 37) % 101))),
                    ])
                })
                .collect(),
        )
    }

    fn grid(extra: &str) -> Node {
        let json = format!(
            r#"{{"id":"g","kind":{{"$type":"DataGrid","columns":[{{"field":"id","kind":{{"$type":"Text"}},"label":"Id"}},{{"field":"score","kind":{{"$type":"Numeric"}},"label":"Score"}}],"rowKeyField":"id","source":{{"$type":"State","key":"rows"}}{extra}}}}}"#
        );
        decode_node(&json).expect("the grid decodes")
    }

    fn render(extra: &str, state: Vec<(&str, JVal)>) -> String {
        let mut sources = BindingSources::default();
        sources.state.insert("rows".into(), twelve_rows());
        for (k, v) in state {
            sources.state.insert(k.into(), v);
        }
        render_to_html(&grid(extra), &sources)
    }

    fn window(offset: f64, count: f64) -> JVal {
        JVal::Obj(vec![
            ("offset".into(), JVal::Num(offset)),
            ("count".into(), JVal::Num(count)),
        ])
    }

    #[test]
    fn an_unwindowed_grid_carries_no_row_annotations() {
        let html = render("", vec![]);
        assert!(!html.contains("aria-rowcount"), "{html}");
        assert!(!html.contains("aria-rowindex"), "{html}");
    }

    #[test]
    fn a_client_window_presents_its_slice_with_row_annotations() {
        let html = render(r#","windowStateKey":"w""#, vec![("w", window(4.0, 3.0))]);
        assert!(html.contains(r#"aria-rowcount="13""#), "{html}");
        assert_eq!(html.matches("aria-rowindex=").count(), 3, "{html}");
        assert!(
            html.contains(r#"aria-rowindex="6""#) && html.contains(r#"aria-rowindex="8""#),
            "{html}"
        );
        assert!(html.contains(">r04<") && html.contains(">r06<"), "{html}");
        assert!(!html.contains(">r03<") && !html.contains(">r07<"), "{html}");
    }

    #[test]
    fn a_window_ranges_over_the_default_sorted_rows() {
        let html = render(
            r#","defaultSort":{"column":1,"direction":"desc"},"windowStateKey":"w""#,
            vec![("w", window(0.0, 1.0))],
        );
        let top = (0..12).max_by_key(|i| (i * 37) % 101).expect("twelve rows");
        assert!(html.contains(&format!(">r{top:02}<")), "{html}");
        assert_eq!(html.matches("aria-rowindex=").count(), 1, "{html}");
    }

    #[test]
    fn a_window_within_a_client_page_has_an_inert_pager() {
        let page = JVal::Obj(vec![("page".into(), JVal::Num(3.0))]);
        let html = render(
            r#","pageSize":5,"pageStateKey":"p","windowStateKey":"w""#,
            vec![("w", window(0.0, 2.0)), ("p", page)],
        );
        assert!(html.contains(">r10<") && html.contains(">r11<"), "{html}");
        assert!(
            html.contains(r#"<div class="fuaran-grid-paged">"#),
            "{html}"
        );
        assert!(html.contains("Page 3 of 3"), "{html}");
    }

    /// The row ids in document order.
    fn row_ids(html: &str) -> Vec<String> {
        html.split(">r")
            .skip(1)
            .filter_map(|rest| rest.split_once('<')?.0.parse::<usize>().ok())
            .map(|i| format!("r{i:02}"))
            .collect()
    }

    fn authored_order() -> Vec<String> {
        (0..12).map(|i| format!("r{i:02}")).collect()
    }

    fn by_score_descending() -> Vec<String> {
        let mut rows: Vec<usize> = (0..12).collect();
        rows.sort_by_key(|i| std::cmp::Reverse((i * 37) % 101));
        rows.iter().map(|i| format!("r{i:02}")).collect()
    }

    fn held(json: &str) -> JVal {
        crate::canonical::parse(json).expect("the descriptor parses")
    }

    // Phase 3290: a grid sorts, pages and draws its pager whether or not it names
    // a window.
    #[test]
    fn a_grid_with_no_window_key_sorts() {
        const DESC: &str = r#"{"column":1,"direction":"desc"}"#;
        let by_default = format!(r#","defaultSort":{DESC}"#);
        let keyed = format!(r#"{by_default},"sortStateKey":"s""#);
        let cases = [
            (by_default.as_str(), None, by_score_descending()),
            (keyed.as_str(), None, by_score_descending()),
            (r#","sortStateKey":"s""#, Some(DESC), by_score_descending()),
            (
                r#","defaultSort":{"column":0,"direction":"asc"},"sortStateKey":"s""#,
                Some(DESC),
                by_score_descending(),
            ),
            // A column the grid does not have, declared and held.
            (
                r#","defaultSort":{"column":9,"direction":"asc"}"#,
                None,
                authored_order(),
            ),
            (
                keyed.as_str(),
                Some(r#"{"column":9,"direction":"asc"}"#),
                authored_order(),
            ),
        ];
        for (extra, sort, want) in cases {
            let html = render(extra, sort.map(|s| ("s", held(s))).into_iter().collect());
            assert_eq!(row_ids(&html), want, "{extra} holding {sort:?}");
            assert!(!html.contains("aria-row"), "{html}");
        }
    }

    #[test]
    fn a_grid_with_no_window_key_pages() {
        let extra =
            r#","defaultSort":{"column":1,"direction":"desc"},"pageSize":5,"pageStateKey":"p""#;
        let order = by_score_descending();
        let cases = [
            (None, &order[..5], "Page 1 of 3"),
            (Some(r#"{"page":2}"#), &order[5..10], "Page 2 of 3"),
            (Some(r#"{"page":99}"#), &order[10..], "Page 3 of 3"),
        ];
        for (page, want, text) in cases {
            let html = render(extra, page.map(|p| ("p", held(p))).into_iter().collect());
            assert_eq!(row_ids(&html), want, "{page:?}");
            assert!(
                html.contains(r#"<div class="fuaran-grid-paged">"#) && html.contains(text),
                "{html}"
            );
            assert!(!html.contains("aria-row"), "{html}");
        }
    }

    #[test]
    fn a_grid_that_neither_sorts_nor_pages_is_unchanged() {
        let plain = render("", vec![]);
        assert_eq!(row_ids(&plain), authored_order());
        assert!(!plain.contains("fuaran-grid-paged"), "{plain}");
        // A size with no key, a key with no size, and a sort key holding nothing declare nothing.
        for extra in [
            r#","pageSize":5"#,
            r#","pageStateKey":"p""#,
            r#","sortStateKey":"s""#,
        ] {
            assert_eq!(render(extra, vec![]), plain, "{extra}");
        }
    }

    #[test]
    fn a_host_windowed_grid_slices_nothing_and_reports_the_declared_total() {
        let mut sources = BindingSources::default();
        let JVal::Arr(all) = twelve_rows() else {
            unreachable!()
        };
        sources
            .query_results
            .insert("orders".into(), JVal::Arr(all[..5].to_vec()));
        sources
            .query_results
            .insert("orders.total".into(), JVal::Num(5000.0));
        sources.state.insert("w".into(), window(100.0, 5.0));
        let json = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[{"field":"id","kind":{"$type":"Text"},"label":"Id"}],"rowTotal":{"$type":"Query","name":"orders.total"},"source":{"$type":"Query","dependsOn":["w"],"name":"orders"},"windowStateKey":"w"}}"#;
        let html = render_to_html(&decode_node(json).expect("decodes"), &sources);
        assert!(html.contains(r#"aria-rowcount="5001""#), "{html}");
        assert!(
            html.contains(r#"aria-rowindex="102""#) && html.contains(r#"aria-rowindex="106""#),
            "{html}"
        );
        assert_eq!(html.matches("aria-rowindex=").count(), 5, "{html}");
    }

    /// The rows' order as rendered: each row's second cell is `@<its authored index>@`.
    fn rendered_order(json: &str) -> Vec<usize> {
        let html = render_to_html(
            &decode_node(json).expect("decodes"),
            &BindingSources::default(),
        );
        html.split(">@")
            .skip(1)
            .filter_map(|rest| rest.split_once("@<")?.0.parse().ok())
            .collect()
    }

    /// `texts` as a grid's rows: `grid` members on the grid, `pipeline` over its source.
    fn text_grid(texts: &[String], grid: &str, pipeline: &str) -> String {
        let list = |each: &dyn Fn(usize) -> String| {
            (0..texts.len()).map(each).collect::<Vec<_>>().join(",")
        };
        let valid = list(&|_| "true".into());
        let ids = list(&|i| format!(r#""@{i}@""#));
        let values = list(&|i| format!(r#""{}""#, texts[i]));
        format!(
            r#"{{"id":"g","kind":{{"$type":"DataGrid","columns":[{{"field":"t","kind":{{"$type":"Text"}},"label":"T"}},{{"field":"i","kind":{{"$type":"Text"}},"label":"I"}}]{grid},"rowKeyField":"i","source":{{"$type":"Transform","pipeline":{pipeline},"source":{{"columns":{{"i":{{"validity":[{valid}],"values":[{ids}]}},"t":{{"validity":[{valid}],"values":[{values}]}}}},"schema":[{{"name":"i","type":"string"}},{{"name":"t","type":"string"}}]}}}}}}}}"#
        )
    }

    /// Lists of two to eight texts drawn from `pool`, the same on every run.
    fn drawn_texts(pool: &[char], lists: usize) -> Vec<Vec<String>> {
        let mut state: u32 = 3279;
        let mut next = |n: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % n
        };
        (0..lists)
            .map(|_| {
                (0..2 + next(7))
                    .map(|_| (0..next(5)).map(|_| pool[next(pool.len())]).collect())
                    .collect()
            })
            .collect()
    }

    fn grid_order(texts: &[String], dir: &str) -> Vec<usize> {
        let sort = format!(
            r#","defaultSort":{{"column":0,"direction":"{dir}"}},"sortStateKey":"k","windowSize":100,"windowStateKey":"w""#
        );
        rendered_order(&text_grid(texts, &sort, "[]"))
    }

    /// Phase 3279: a text column in the grid's order is the column in the order the
    /// evaluator gives it, sorted by its lower-cased value.
    #[test]
    fn a_grid_sorts_text_as_the_evaluator_does() {
        let pair = |a: &str, b: &str| vec![a.to_string(), b.to_string()];
        let mut lists = vec![
            pair("\u{130}a", "ib"),
            pair("ΟΔΟΣ", "οδος"),
            pair("\u{a7cb}a", "\u{265}a"),
            pair("\u{a7cf}a", "\u{a7ce}b"),
            pair("\u{ff21}", "\u{1f600}"),
        ];
        // Letters a runtime's own table may move otherwise, among their neighbours.
        let rare: Vec<char> = "\u{130}iIıΣςσ\u{a7cb}\u{265}\u{a7ce}\u{a7cf}\u{a7d2}\u{a7d4}\u{a7da}\u{a7dc}\u{19b}\u{1c89}\u{1c8a}\u{10d50}\u{10d70}\u{1e9e}ß"
            .chars()
            .collect();
        // Either side of the surrogates: UTF-16 orders these otherwise than code points do.
        let wide: Vec<char> =
            "\u{d7ff}\u{e000}\u{ff21}\u{fffd}\u{10400}\u{10428}\u{1f600}\u{10ffff}aB"
                .chars()
                .collect();
        lists.extend(drawn_texts(&rare, 200));
        lists.extend(drawn_texts(&wide, 200));
        let mut differ = Vec::new();
        for texts in &lists {
            for dir in ["asc", "desc"] {
                let pipeline = format!(
                    r#"[{{"$type":"derive","expr":{{"$type":"apply","args":[{{"$type":"col","name":"t"}}],"fn":"lower"}},"name":"s"}},{{"$type":"sort","by":[{{"column":"s","dir":"{dir}"}}]}}]"#
                );
                let evaluated = rendered_order(&text_grid(texts, "", &pipeline));
                assert_eq!(evaluated.len(), texts.len(), "every row is rendered");
                if grid_order(texts, dir) != evaluated {
                    differ.push((texts, dir));
                }
            }
        }
        assert!(
            differ.is_empty(),
            "{} orders differ: {:?}",
            differ.len(),
            &differ[..differ.len().min(12)]
        );
    }

    /// ASCII and Latin text stands where this runtime's own lower case put it.
    #[test]
    fn a_grid_sorts_ascii_and_latin_text_as_it_did() {
        let ascii: Vec<char> = "abcXYZ019 _-~".chars().collect();
        let latin: Vec<char> = "aZÀàÉéßÿŸĀāŁłŽžſ".chars().collect();
        for texts in drawn_texts(&ascii, 100)
            .iter()
            .chain(&drawn_texts(&latin, 100))
        {
            for dir in ["asc", "desc"] {
                let mut before: Vec<usize> = (0..texts.len()).collect();
                before.sort_by(|a, b| {
                    let ord = texts[*a].to_lowercase().cmp(&texts[*b].to_lowercase());
                    if dir == "asc" { ord } else { ord.reverse() }
                });
                assert_eq!(grid_order(texts, dir), before, "{texts:?} {dir}");
            }
        }
    }

    /// Phase 2755 — the curve floor: the drawing and one table row per knot,
    /// with no slider role claimed, and a bound value that breaks the knot rule
    /// drawn as the seeded straight line.
    #[test]
    fn the_curve_floor_draws_the_knots_and_tables_them() {
        let doc = r#"{"id":"f","kind":{"$type":"Form","fields":[{"id":"c","kind":{"$type":"Curve","method":"step","value":{"$type":"Static","value":[[0,0],[5,0.5],[10,1]]},"x":{"max":10,"min":0},"y":{"max":1,"min":0}},"label":"Curve","required":false}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Save"}}"#;
        let node = decode_node(doc).expect("decodes");
        let html = render_to_html(&node, &BindingSources::default());
        for want in [
            r#"class="fuaran-curve""#,
            r#"class="fuaran-curve-plot""#,
            r#"class="fuaran-curve-table""#,
            r#"name="c[2][y]""#,
            r#"aria-label="Curve, knot 3 of 3, y""#,
        ] {
            assert!(html.contains(want), "missing {want} in {html}");
        }
        assert_eq!(html.matches(r#"class="fuaran-curve-knot""#).count(), 3);
        assert!(!html.contains(r#"role="slider""#));

        let unshaped = r#"{"id":"f","kind":{"$type":"Form","fields":[{"id":"c","kind":{"$type":"Curve","x":{"max":10,"min":0},"y":{"max":1,"min":0}},"label":"Curve","required":false}],"onSubmit":{"$type":"Chain","ops":[]},"submitLabel":"Save"}}"#;
        let html = render_to_html(
            &decode_node(unshaped).expect("decodes"),
            &BindingSources::default(),
        );
        assert!(html.contains(r#"name="c[1][x]""#) && !html.contains(r#"name="c[2][x]""#));
    }
}
