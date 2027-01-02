//! The pre-emit structural validator: a default-deny-posture walk over the
//! decoded typed tree, surfacing the canonical `FUARAN###` defect codes the
//! sibling hosts share so a Rust service can validate a tree *before* it emits
//! or drives it.
//!
//! Two of the sibling validators' rule families are enforced **by
//! construction** in this host and therefore have no runtime rule here:
//! unrecognised kinds and missing required slots cannot exist on a decoded
//! tree (the typed model's exhaustive decode refuses them with the six-code
//! `DecodeError` envelope). What remains is the tree-decidable rule subset —
//! node identity, bounded primitives, shape coherence, and the
//! wire-survivability / write-back lints:
//!
//! | Code | Severity | Rule |
//! |---|---|---|
//! | `FUARAN-EMPTY-ID` | Error | a node id is the empty string (the §8 identity invariant, re-checked pre-emit) |
//! | `FUARAN-DUP-ID` | Error | duplicate NodeId within the tree (op-target stability), one finding per occurrence after the first |
//! | `FUARAN047` | Error | Tabs `tabHeaders` length ≠ children length |
//! | `FUARAN048` | Error | Tabs `tabTags` length ≠ children length |
//! | `FUARAN049` | Warning | Tabs `activeTag` set without `tabTags` |
//! | `FUARAN050` | Warning | Progress fraction static literal outside `[0, 1]` |
//! | `FUARAN061` | Error | `Binding.Format` Currency with a blank ISO-4217 code |
//! | `FUARAN063` | Warning | Link with a blank static href |
//! | `FUARAN064` | Warning | Button `disabled` bound to `Static(false)` (no-op) |
//! | `FUARAN069` | Warning | inert control: omitted handler over a non-writable value binding (write-back default cannot arm; `Local` exempt) |
//! | `FUARAN073` | Warning | fire-and-forget `Action.Call` (no `into`, no `onResult`) |
//! | `FUARAN075` | Error | a DECLARED filter edge (`Query.dependsOn`, or a `Transform` / `Expr` param whose `from` is a `Filter`) naming a chip no `Filters` node in the tree declares (Phase 1836) |
//! | `FUARAN082` | Error | duplicate `Switch` case match values (first-match-wins shadows the rest), one finding per case after the first that repeats a value |
//! | `FUARAN083` | Warning | ungrounded `Switch` selector: an empty-key `State` binding can never resolve a case (any other `Binding` names its source and is grounded by construction) |
//! | `FUARAN086` | Error | chart field reference absent from the statically-known data schema (Phase 640) |
//! | `FUARAN087` | Error | grounded chart value field of a non-numeric column type (silently flat series; Phase 640) |
//! | `FUARAN088` | Error | Pie with other than exactly one `yFields` series (the lowering refuses; Phase 638/640) |
//! | `FUARAN089` | Warning | `stacked` on a kind where stacking is meaningless (every kind but Bar and Area; Phase 637/640) |
//! | `FUARAN097` | Error | a declared TEMPORAL x-axis over a grounded non-date column (Phase 882) |
//! | `FUARAN108` | Error | a `Media` node with an empty literal label — a transport has no decorative case (Phase 1076) |
//! | `FUARAN084` | Warning / Error | `Binding.Computed` — host-only, erases on the wire (Error in orchestrated runs) |
//! | `FUARAN175` | Warning | a member the node's JSON carried that its shape does not declare: kept on re-encode and never read (WIRE_FORMAT 15.8; Phase 2883), one finding per kept member |
//! | `FUARAN184` | Error | `Drawing.manipulation` present with all five channels (`x`, `y`, `panX`, `panY`, `zoom`) absent (Phase 3076) |
//! | `FUARAN185` | Error | `Drawing.manipulation` channel `stateKey` empty/whitespace or starting with `"host."` (Phase 3076) |
//! | `FUARAN186` | Error | `Drawing.manipulation` channel bounds non-finite, inverted, non-positive for `zoom`, or excluding `initial` (Phase 3076) |
//! | `FUARAN187` | Error | `Drawing.manipulation` channel `sensitivity` non-finite/zero or `step` non-finite/non-positive (Phase 3076) |
//! | `FUARAN188` | Error | two or more channels in `Drawing.manipulation` bind the same `stateKey` (Phase 3076) |
//! | `FUARAN189` | Error | `Drawing` declares `manipulation` over a degenerate `viewBox` (non-finite or `width <= 0` / `height <= 0`) (Phase 3076) |
//! | `FUARAN190` | Error | `Drawing.handles` exceeds the bounded ceiling of 64 handles (Phase 3077) |
//! | `FUARAN191` | Error | `Drawing.handles[i].id` is empty/whitespace or duplicates another handle `id` on the same drawing (Phase 3077) |
//! | `FUARAN192` | Error | `Drawing.handles[i].label` is an empty/whitespace `TextSource::Literal` (Phase 3077) |
//! | `FUARAN193` | Error | `Drawing.handles[i]` omits both `xStateKey` and `yStateKey` (Phase 3077) |
//! | `FUARAN194` | Error | `Drawing.handles[i]` has an empty/whitespace `xStateKey`/`yStateKey` or one starting with `"host."` (Phase 3077) |
//! | `FUARAN195` | Error | `Drawing.handles[i]` has non-finite coordinates/bounds, inverted `xBounds`/`yBounds`, or an explicit coordinate outside its bounds (Phase 3077) |
//! | `FUARAN196` | Error | `Drawing.handles[i]` has non-finite or non-positive `step` or `hitRadius` (Phase 3077) |
//! | `FUARAN197` | Error | two or more handle axes share a `stateKey` (including `xStateKey == yStateKey`) or collide with `Drawing.manipulation` on the same drawing (Phase 3077) |
//! | `FUARAN198` | Error | `Drawing` declares non-empty `handles` over a degenerate `viewBox` (non-finite or `width <= 0` / `height <= 0`) (Phase 3077) |
//! | `FUARAN216` | Error | `Drawing.handles[i].xScale`/`yScale` cannot be turned back into a value: one value or one place where it needs two, or no place for one of them or for the lower bound (Phase 3129) |
//! | `FUARAN217` | Error | `Chart.handles[i]` could not be dragged on this chart, or its value could not be held (Phase 3129) |
//! | `FUARAN218` | Error | a `BoxPlot`, `RangeBar`, `Treemap`, `Sankey` or `Choropleth` names columns, states regions, or holds rows, it cannot be drawn from (Phases 3130 and 3131) |
//! | `FUARAN199` | Error | Duplicate or nested statically non-hidden `BoxRole.Main` within a document / `Mount` scope (Phase 3159 / D78) |
//! | `FUARAN200` | Error | `Embed` violates `src XOR srcDoc` (both set or both absent) (Phase 3179 / D80) |
//! | `FUARAN201` | Error | `Embed` declares non-empty `permissions` alongside inline `srcDoc` (Phase 3179 / D80) |
//! | `FUARAN202` | Error | `Embed.srcDoc` contains unsafe active HTML (`<script`, `on*=`, `javascript:`/`vbscript:`) (Phase 3179 / D80) |
//! | `FUARAN203` | Error | `Box.themeScope` key does not match `^--fuaran-[a-z0-9-]+$` or value fails CSS custom-property safety (Phase 3179 / D80) |
//! | `FUARAN204` | Error | `Box.keyBindings` declares duplicate `BoxKey` bindings (Phase 3180 / D81) |
//! | `FUARAN205` | Error | `FormFieldKind.Slider` declares non-finite `min`/`max`, `min >= max`, or non-finite/non-positive `step` (Phase 3180 / D81) |
//! | `FUARAN206` | Warning | `FormFieldKind.Slider` `Static` numeric literal falls outside `[min, max]` (Phase 3180 / D81) |
//! | `FUARAN226` | Error | `DataGrid` declares invalid treegrid `parentKeyField` (blank, missing `rowKeyField`, or equal to `rowKeyField`) or `expandedStateKey` (blank or `host.*`) (Phase 3340 / D117) |

use std::collections::HashSet;

use crate::canonical::{JVal, ordinal_cmp, parse};
use crate::ops::children::{Reach, children};
use crate::render::chart_handles::{ValueScales, handle_problem, scale_problem};
use crate::render::chart_lowering::mark_rows::{
    draws_marks, ends_on_time, is_promoted_kind, mark_field_problem, mark_rows_problem,
    promoted_spec_problem, region_problem,
};
use crate::render::sanitize::{
    find_src_doc_unsafe_reason, is_fuaran_custom_property_name, is_safe_theme_scope_value,
};
use crate::wire::{
    Action, Binding, BoxRole, FormFieldKind, FragmentArg, GridSpec, MediaKind, Node, NodeKind,
    StaticValue, SwitchCondition, TextSource, TreeOp, encode_node,
};

/// The code of a repeated node id, one finding per occurrence after the first
/// (the vocabulary's `FUARAN-DUP-ID`).
pub(crate) const DUPLICATE_ID: &str = "FUARAN-DUP-ID";

/// The code of an empty node id (the vocabulary's `FUARAN-EMPTY-ID`). The
/// decoder refuses one as `EMPTY_NODE_ID`; this is the pre-emit re-check of a
/// tree built by hand.
pub(crate) const EMPTY_ID: &str = "FUARAN-EMPTY-ID";

/// The code of a kept member (WIRE_FORMAT §15.8, the vocabulary's `KeptMember`).
/// Always a warning: a kept member is valid, and a validator judges declared
/// content only. It names the member so an author's mistaken one (a misspelt
/// or misplaced member) does not round-trip unremarked.
pub(crate) const KEPT_MEMBER: &str = "FUARAN175";

/// The code of a duplicate or nested statically non-hidden `BoxRole::Main`
/// landmark within a document or `Mount` scope (Phase 3159 / D78).
pub(crate) const MAIN_LANDMARK: &str = "FUARAN199";

/// Finding severity, matching the sibling validators' two-level surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

/// One validator finding: a stable code + the node it anchors to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    /// The stable, cross-host defect code from the corpus vocabulary
    /// (`FUARAN###`, or `FUARAN-EMPTY-ID` / `FUARAN-DUP-ID` for the §8
    /// identity re-check).
    pub code: &'static str,
    /// The id of the node the finding anchors to.
    pub node_id: String,
    pub message: String,
}

/// Validation options. `orchestrated` matches the sibling validators'
/// `--orchestrated` mode: wire-survivability escapes (`FUARAN084`) harden from
/// advisory to Error in an AI-emitted / orchestrated run.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidateOptions {
    pub orchestrated: bool,
}

struct Walker {
    orchestrated: bool,
    findings: Vec<Finding>,
    seen_ids: std::collections::HashMap<String, usize>,
}

impl Walker {
    fn push(&mut self, severity: Severity, code: &'static str, node_id: &str, message: String) {
        self.findings.push(Finding {
            severity,
            code,
            node_id: node_id.to_string(),
            message,
        });
    }

    fn walk(&mut self, n: &Node) {
        // ── FUARAN-EMPTY-ID / FUARAN-DUP-ID — node identity ──
        if n.id.is_empty() {
            self.push(
                Severity::Error,
                EMPTY_ID,
                &n.id,
                "Node id is the empty string — every node carries a non-empty stable id."
                    .to_string(),
            );
        }
        *self.seen_ids.entry(n.id.clone()).or_insert(0) += 1;

        // ── FUARAN175 — a kept member, one finding each (§15.8) ──
        // An unreadable `defaultValue` rides the slot too (§5; Phase 2911,
        // ruled 2026-11-30), and it is a DECLARED member, so it is not reported.
        // It is told apart by its place: the `defaultValue` of a `State`,
        // `Filter` or `Selection` binding, a declared member's path no
        // undeclared member can hold.
        let encoded = std::cell::OnceCell::new();
        let carried_default = |m: &crate::wire::KeptMember| {
            m.key() == "defaultValue"
                && encoded
                    .get_or_init(|| parse(&encode_node(n)).ok())
                    .as_ref()
                    .and_then(|doc: &JVal| {
                        m.at().iter().try_fold(doc, |v, step| match (v, step) {
                            (JVal::Obj(_), crate::wire::KeptStep::Key(k)) => v.field(k),
                            (JVal::Arr(items), crate::wire::KeptStep::Index(i)) => items.get(*i),
                            _ => None,
                        })
                    })
                    .and_then(|parent| parent.field("$type"))
                    .is_some_and(|t| {
                        matches!(t, JVal::Str(s) if s == "State" || s == "Filter" || s == "Selection")
                    })
        };
        for m in n.kept_members.iter().filter(|m| !carried_default(m)) {
            let path = m.path();
            self.push(
                Severity::Warning,
                KEPT_MEMBER,
                &n.id,
                format!(
                    "node '{}' carries '{path}', a member its shape does not declare — it is kept on re-encode and never read here (WIRE_FORMAT 15.8); drop it, or check the spelling against the declared members (Phase 2880)",
                    n.id
                ),
            );
        }

        self.check_kind(&n.id, &n.kind);

        for child in child_nodes(n) {
            self.walk(child);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn check_kind(&mut self, id: &str, kind: &NodeKind) {
        match kind {
            NodeKind::Tabs(s) => {
                if let Some(headers) = &s.tab_headers
                    && headers.len() != s.children.len()
                {
                    self.push(
                        Severity::Error,
                        "FUARAN047",
                        id,
                        format!(
                            "Tabs declares tabHeaders with {} entries but {} children — headers align 1:1 with children by index.",
                            headers.len(),
                            s.children.len()
                        ),
                    );
                }
                if let Some(tags) = &s.tab_tags
                    && tags.len() != s.children.len()
                {
                    self.push(
                        Severity::Error,
                        "FUARAN048",
                        id,
                        format!(
                            "Tabs declares tabTags with {} entries but {} children — the tag overlay maps tags to children by index.",
                            tags.len(),
                            s.children.len()
                        ),
                    );
                }
                if s.active_tag.is_some() && s.tab_tags.is_none() {
                    self.push(
                        Severity::Warning,
                        "FUARAN049",
                        id,
                        "Tabs sets activeTag but has no tabTags — the tag binding has nothing to resolve against; the renderer falls back to activeIndex.".to_string(),
                    );
                }
                // Write-back: an omitted onSelect needs a writable activeIndex.
                if s.on_select.is_none() {
                    self.check_writable(id, "activeIndex", &s.active_index);
                }
                self.check_binding(id, &s.active_index);
                if let Some(active_tag) = &s.active_tag {
                    self.check_binding(id, active_tag);
                }
                if let Some(headers) = &s.tab_headers {
                    for h in headers {
                        if let Some(disabled) = &h.disabled {
                            self.check_binding(id, disabled);
                        }
                    }
                }
            }
            NodeKind::Progress(s) => {
                if let Binding::Static {
                    value: StaticValue::Ast(JVal::Num(fraction)),
                } = &s.fraction
                    && !(0.0..=1.0).contains(fraction)
                {
                    self.push(
                        Severity::Warning,
                        "FUARAN050",
                        id,
                        format!(
                            "Progress fraction literal {fraction} is outside the bounded domain [0, 1] — declare an honest 0..1 value, or set indeterminate with a caveat."
                        ),
                    );
                }
                self.check_binding(id, &s.fraction);
            }
            NodeKind::Link(s) => {
                if let Binding::Static {
                    value: StaticValue::Ast(JVal::Str(href)),
                } = &s.href
                    && href.trim().is_empty()
                {
                    self.push(
                        Severity::Warning,
                        "FUARAN063",
                        id,
                        "Link has a blank href — an empty href navigates to the current page; provide a real destination URL.".to_string(),
                    );
                }
                self.check_binding(id, &s.href);
            }
            NodeKind::Button(s) => {
                if let Some(Binding::Static {
                    value: StaticValue::Ast(JVal::Bool(false)),
                }) = &s.disabled
                {
                    self.push(
                        Severity::Warning,
                        "FUARAN064",
                        id,
                        "Button disabled is bound to Static(false) — a constant-false disabled binding never disables the button; point it at live state or remove it.".to_string(),
                    );
                }
                self.check_text(id, &s.label);
                if let Some(on_click) = &s.on_click {
                    self.check_action(id, on_click);
                }
                for item in &s.menu {
                    self.check_text(id, &item.label);
                    self.check_action(id, &item.action);
                }
                if let Some(disabled) = &s.disabled {
                    self.check_binding(id, disabled);
                }
                self.check_button_menu(id, s);
            }
            NodeKind::Toggle(s) => {
                if s.on_change.is_none() {
                    self.check_writable(id, "value", &s.value);
                }
                self.check_binding(id, &s.value);
                if let Some(disabled) = &s.disabled {
                    self.check_binding(id, disabled);
                }
            }
            NodeKind::Form(s) => {
                for field in &s.fields {
                    self.check_form_field(id, &field.kind);
                }
                self.check_action(id, &s.on_submit);
                if let Some(disabled) = &s.disabled {
                    self.check_binding(id, disabled);
                }
            }
            NodeKind::Filters(specs) => {
                // 0.2.0 filters-unification: a chip's control is an ordinary
                // FormFieldKind; its auto/explicit Filter binding writes the
                // filter store itself when the handler is omitted, so the
                // same control walk applies.
                for spec in specs {
                    self.check_form_field(id, &spec.kind);
                }
            }
            NodeKind::Select(s) => {
                if let Some(value) = &s.value
                    && s.on_change.is_none()
                    && !s.multiple
                {
                    self.check_writable(id, "value", value);
                }
                if let Some(values) = &s.values
                    && s.on_change_multi.is_none()
                {
                    self.check_writable(id, "values", values);
                }
                self.check_binding(id, &s.source);
                if let Some(value) = &s.value {
                    self.check_binding(id, value);
                }
                if let Some(values) = &s.values {
                    self.check_binding(id, values);
                }
                if let Some(disabled) = &s.disabled {
                    self.check_binding(id, disabled);
                }
            }
            NodeKind::Disclosure(s) => {
                if s.on_toggle.is_none() {
                    self.check_writable(id, "open", &s.open);
                }
                self.check_binding(id, &s.open);
            }
            NodeKind::Modal(s) => {
                if s.on_dismiss.is_none() && s.dismissable {
                    self.check_writable(id, "open", &s.open);
                }
                if let Some(on_dismiss) = &s.on_dismiss {
                    self.check_action(id, on_dismiss);
                }
                self.check_binding(id, &s.open);
            }
            NodeKind::Switch(s) => {
                // FUARAN083 — an empty-key State selector is ungrounded: the
                // switch can never resolve a case, so it is stuck on its
                // `default` forever. Any other Binding selector names its
                // source and is grounded by construction.
                if let Binding::State { key, .. } = &s.on
                    && key.is_empty()
                {
                    self.push(
                        Severity::Warning,
                        "FUARAN083",
                        id,
                        "Switch has an empty stateKey — it can never resolve a case and is stuck on its default; name the state key the switch selects on.".to_string(),
                    );
                }
                // Only the literal spelling can DUPLICATE: two predicate cases
                // are two different questions even where they happen to resolve
                // alike, and a pre-emit walk cannot tell whether they do.
                let mut seen = std::collections::HashSet::new();
                for case in &s.cases {
                    match &case.condition {
                        SwitchCondition::Match(value) => {
                            if !seen.insert(value) {
                                self.push(
                                    Severity::Error,
                                    "FUARAN082",
                                    id,
                                    format!(
                                        "Switch declares duplicate case match \"{value}\" — first-match-wins shadows the later case; give each case a distinct match value."
                                    ),
                                );
                            }
                        }
                        SwitchCondition::When(binding) => self.check_binding(id, binding),
                    }
                }
            }
            NodeKind::Metric(s) => {
                self.check_binding(id, &s.value);
                self.check_text(id, &s.label);
                if let Some(trend) = &s.trend {
                    self.check_binding(id, trend);
                }
                // fuaran#2472 — each further comparison reads a label and a value.
                for c in &s.comparisons {
                    self.check_binding(id, &c.value);
                    self.check_text(id, &c.label);
                }
                if let Some(subtext) = &s.subtext {
                    self.check_text(id, subtext);
                }
            }
            NodeKind::Sparkline(s) => self.check_binding(id, &s.source),
            NodeKind::LabelValueRow(s) => {
                self.check_binding(id, &s.value);
                self.check_text(id, &s.label);
                if let Some(help) = &s.help {
                    self.check_text(id, help);
                }
            }
            NodeKind::Fact(s) => {
                self.check_text(id, &s.label);
                self.check_text(id, &s.value);
                if let Some(help) = &s.help {
                    self.check_text(id, help);
                }
            }
            NodeKind::Image(s) => {
                self.check_binding(id, &s.src);
                self.check_text(id, &s.alt);
                // Phase 1078/1080 — the caption is a TextSource and every
                // srcSet candidate's `src` is a Binding, so both carry the same
                // lints the primary slots do.
                if let Some(caption) = &s.caption {
                    self.check_text(id, caption);
                }
                for entry in &s.src_set {
                    self.check_binding(id, &entry.src);
                }
            }
            NodeKind::Media(s) => {
                // **FUARAN108 (Error)**. A `Media` node whose label resolves to
                // nothing. This is `ImageSpec.alt`'s a11y floor WITHOUT the
                // decorative escape, and the absence of that escape is the whole
                // of the rule: an image can honestly declare `alt=""` — a
                // spacer, a rule, a background texture adds nothing a
                // screen-reader user needs — whereas a media element is a
                // TRANSPORT a reader focuses, plays, pauses and seeks, so it is
                // never decorative, and an unnamed one is announced as "video"
                // or "audio" and nothing else.
                //
                // Error rather than Warning because there is no legitimate shape
                // it refuses. Every other reading of an empty label is a defect:
                // an author who filled the source and not the name, an emitter
                // that dropped a slot, a translation key that resolved empty. A
                // Warning would be advice about a document that cannot be used,
                // which is what the pre-emit gate exists to stop.
                //
                // Only a LITERAL empty label is judged: a `Bound` or `I18n`
                // label resolves at render time, and refusing one on the
                // evidence available here would accuse a document that names its
                // transport perfectly well.
                if matches!(&s.label, TextSource::Literal(text) if text.trim().is_empty()) {
                    self.push(
                        Severity::Error,
                        "FUARAN108",
                        id,
                        "media node has an EMPTY label — a media element is a transport, not a picture, so it is never decorative and there is no honest empty case the way there is for an image's alt; without a name it is announced to a screen reader as \"video\" or \"audio\" and nothing more, telling the reader that a player exists and not what it plays. Give 'label' the text a listener needs to decide whether to play it.".to_string(),
                    );
                }
                self.check_binding(id, &s.src);
                self.check_text(id, &s.label);
                if let MediaKind::Video {
                    poster: Some(poster),
                    ..
                } = &s.kind
                {
                    self.check_binding(id, poster);
                }
            }
            NodeKind::Toast(s) => {
                self.check_binding(id, &s.open);
                self.check_text(id, &s.message);
            }
            NodeKind::DataGrid(s) => {
                self.check_binding(id, &s.source);
                self.check_tree_grid(id, s);
            }
            NodeKind::Chart(s) => {
                self.check_binding(id, &s.source);
                self.check_chart(id, s);
            }
            NodeKind::Drawing(s) => self.check_drawing(id, s),
            NodeKind::Map(s) => self.check_binding(id, &s.source),
            NodeKind::Stepper(s) => self.check_binding(id, &s.active_step),
            NodeKind::FileUpload(s) => {
                if let Some(disabled) = &s.disabled {
                    self.check_binding(id, disabled);
                }
            }
            // Text-slot-only kinds: bound text sources still carry bindings
            // worth linting.
            NodeKind::Heading(s) => self.check_text(id, &s.text),
            NodeKind::Markdown(s) => {
                self.check_text(id, &s.text);
                // Phase 2591 — each citation's label is a text like any other.
                for label in s.citations.iter().filter_map(|c| c.label.as_ref()) {
                    self.check_text(id, label);
                }
            }
            NodeKind::Text(s) => self.check_text(id, &s.text),
            NodeKind::Badge(s) => self.check_text(id, &s.label),
            NodeKind::Callout(s) => {
                self.check_text(id, &s.body);
                if let Some(heading) = &s.heading {
                    self.check_text(id, heading);
                }
            }
            NodeKind::List(s) => {
                for item in &s.items {
                    self.check_text(id, item);
                }
            }
            NodeKind::Box(s) => {
                if let Some(heading) = &s.heading {
                    self.check_text(id, heading);
                }
                if let Some(scope) = &s.theme_scope {
                    let mut entries: Vec<(&str, &str)> = scope
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    entries.sort_by(|(a, _), (b, _)| ordinal_cmp(a, b));
                    for (key, value) in entries {
                        if !is_fuaran_custom_property_name(key) {
                            self.push(
                                Severity::Error,
                                "FUARAN203",
                                id,
                                format!(
                                    "Box '{id}' themeScope key '{key}' must match '^--fuaran-[a-z0-9-]+$' — container theme overrides are restricted to Fuaran custom properties (Phase 3179)."
                                ),
                            );
                        } else if !is_safe_theme_scope_value(value) {
                            self.push(
                                Severity::Error,
                                "FUARAN203",
                                id,
                                format!(
                                    "Box '{id}' themeScope value for '{key}' is empty or contains unsafe CSS syntax (Phase 3179)."
                                ),
                            );
                        }
                    }
                }
                if !s.key_bindings.is_empty() {
                    let mut seen_keys: Vec<(&str, usize)> =
                        Vec::with_capacity(s.key_bindings.len());
                    for (i, kb) in s.key_bindings.iter().enumerate() {
                        let k = kb.key.as_str();
                        if let Some((_, first)) = seen_keys.iter().find(|(prev, _)| *prev == k) {
                            self.push(
                                Severity::Error,
                                "FUARAN204",
                                id,
                                format!(
                                    "Box '{id}' keyBindings[{i}] duplicates BoxKey '{k}' already bound at keyBindings[{first}] (Phase 3180)."
                                ),
                            );
                        } else {
                            seen_keys.push((k, i));
                        }
                        self.check_action(id, &kb.action);
                    }
                }
            }
            NodeKind::SummaryList(s) => {
                if let Some(heading) = &s.heading {
                    self.check_text(id, heading);
                }
            }
            NodeKind::Divider(s) => {
                if let Some(label) = &s.label {
                    self.check_text(id, label);
                }
            }
            // No bounded-primitive / binding surface to lint (children are
            // walked by the caller).
            // Phase 1111 / 1120 — no bounded-primitive or binding surface this
            // gate lints today. `Embed.title` is REQUIRED by the codec, so the
            // FUARAN108-shaped empty-name defect cannot reach here; `Tree`'s
            // duplicate-row-id obligation (FUARAN126) is a whole-tree property
            // this host has not ported, and it is covered by the declared
            // abstention default in `validator-coverage.json` rather than
            // silently by this arm.
            NodeKind::Embed(s) => {
                match (&s.src, &s.src_doc) {
                    (Some(_), Some(_)) => self.push(
                        Severity::Error,
                        "FUARAN200",
                        id,
                        format!(
                            "Embed '{id}' sets both src and srcDoc — specify exactly one of src (external URL binding) or srcDoc (sandboxed inline HTML) (Phase 3179)."
                        ),
                    ),
                    (None, None) => self.push(
                        Severity::Error,
                        "FUARAN200",
                        id,
                        format!(
                            "Embed '{id}' omits both src and srcDoc — specify exactly one of src (external URL binding) or srcDoc (sandboxed inline HTML) (Phase 3179)."
                        ),
                    ),
                    _ => {}
                }
                if let Some(doc) = &s.src_doc {
                    if !s.permissions.is_empty() {
                        self.push(
                            Severity::Error,
                            "FUARAN201",
                            id,
                            format!(
                                "Embed '{id}' declares permissions alongside inline srcDoc — inline document embeds are unconditionally locked down to sandbox=\"\" with no allow grants (Phase 3179)."
                            ),
                        );
                    }
                    if let Some(reason) = find_src_doc_unsafe_reason(doc) {
                        self.push(
                            Severity::Error,
                            "FUARAN202",
                            id,
                            format!(
                                "Embed '{id}' inline srcDoc contains unsafe active HTML ({reason}) (Phase 3179)."
                            ),
                        );
                    }
                }
            }
            NodeKind::SplitPanel(s) => self.check_split_panel(id, s),
            NodeKind::Tree(_)
            | NodeKind::ScrollArea(_)
            | NodeKind::Skeleton(_)
            | NodeKind::Icon(_)
            | NodeKind::CodeBlock(_)
            | NodeKind::Math(_)
            | NodeKind::Custom(_)
            | NodeKind::ErrorBoundary(_)
            | NodeKind::FragmentDecl(_)
            | NodeKind::FragmentRef(_)
            | NodeKind::Mount(_) => {}
        }
    }

    fn check_form_field(&mut self, id: &str, kind: &FormFieldKind) {
        match kind {
            FormFieldKind::Text { value, on_change }
            | FormFieldKind::Number { value, on_change }
            | FormFieldKind::TextArea {
                value, on_change, ..
            }
            | FormFieldKind::RangedNumber {
                value, on_change, ..
            }
            | FormFieldKind::DateTime {
                value, on_change, ..
            }
            | FormFieldKind::DateTimeRange {
                value, on_change, ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
            }
            FormFieldKind::Range {
                value, on_change, ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
            }
            FormFieldKind::Checkbox { value, on_change }
            | FormFieldKind::Toggle { value, on_change } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
            }
            FormFieldKind::Choice {
                options,
                value,
                on_change,
            }
            | FormFieldKind::SegmentedChoice {
                options,
                value,
                on_change,
                ..
            }
            // Phase 1113 — the combobox IS a searchable select, sharing
            // `Choice`'s value contract exactly, so it shares its lint too: an
            // omitted handler arms the write-back default and therefore needs a
            // WRITABLE value slot.
            | FormFieldKind::Combobox {
                options,
                value,
                on_change,
                ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, options);
                self.check_binding(id, value);
            }
            // Phase 1130 — `Rating` and `Color` carry the same handler/write-back
            // lint as every other single-slot control: an omitted handler arms
            // the write-back default and so needs a WRITABLE value slot.
            FormFieldKind::Rating {
                value, on_change, ..
            }
            | FormFieldKind::Color { value, on_change } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
            }
            // Phase 2755 — the curve's value is an ordinary binding; its own rule
            // (the knot rule, the scales) is the decoder's and the floor's.
            FormFieldKind::Curve {
                value, on_change, ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
            }
            FormFieldKind::Slider {
                min,
                max,
                step,
                value,
                on_change,
                ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                self.check_binding(id, value);
                let min_ok = min.is_finite();
                let max_ok = max.is_finite();
                if !min_ok {
                    self.push(
                        Severity::Error,
                        "FUARAN205",
                        id,
                        format!("Slider on '{id}' declares non-finite min bound (Phase 3180)."),
                    );
                }
                if !max_ok {
                    self.push(
                        Severity::Error,
                        "FUARAN205",
                        id,
                        format!("Slider on '{id}' declares non-finite max bound (Phase 3180)."),
                    );
                }
                if min_ok && max_ok && min >= max {
                    self.push(
                        Severity::Error,
                        "FUARAN205",
                        id,
                        format!(
                            "Slider on '{id}' requires min ({min}) < max ({max}) (Phase 3180)."
                        ),
                    );
                }
                if let Some(st) = step
                    && (!st.is_finite() || *st <= 0.0)
                {
                    self.push(
                        Severity::Error,
                        "FUARAN205",
                        id,
                        format!(
                            "Slider on '{id}' requires finite strictly-positive step (> 0) (Phase 3180)."
                        ),
                    );
                }
                if min_ok
                    && max_ok
                    && min < max
                    && let Binding::Static {
                        value: StaticValue::Ast(JVal::Num(v)),
                    } = value
                    && v.is_finite()
                    && (*v < *min || *v > *max)
                {
                    self.push(
                        Severity::Warning,
                        "FUARAN206",
                        id,
                        format!(
                            "Slider on '{id}' static value {v} is outside [{min}, {max}] (Phase 3180)."
                        ),
                    );
                }
            }
            // Phase 1121 — `suggestions` is OPTIONAL (the difference from
            // `Combobox.options`), so it is checked only when present.
            FormFieldKind::Tokens {
                value,
                suggestions,
                on_change,
                ..
            } => {
                if on_change.is_none() {
                    self.check_writable(id, "value", value);
                }
                if let Some(suggestions) = suggestions {
                    self.check_binding(id, suggestions);
                }
                self.check_binding(id, value);
            }
        }
    }

    /// FUARAN184–FUARAN189 (Phase 3076) & FUARAN190–FUARAN198 (Phase 3077) —
    /// pre-emit validation for `DrawingSpec.manipulation` and
    /// `DrawingSpec.handles` (R1–R10, degenerate `viewBox`, empty literal
    /// handle label, and cross-slot state-key collisions).
    fn check_drawing(&mut self, id: &str, spec: &crate::wire::DrawingSpec) {
        let vb = &spec.view_box;
        let vb_degenerate = !vb.min_x.is_finite()
            || !vb.min_y.is_finite()
            || !vb.width.is_finite()
            || !vb.height.is_finite()
            || vb.width <= 0.0
            || vb.height <= 0.0;

        let mut manip_seen_keys: Vec<(&str, Vec<&str>)> = Vec::new();
        if let Some(m) = &spec.manipulation {
            if vb_degenerate {
                self.push(
                    Severity::Error,
                    "FUARAN189",
                    id,
                    format!(
                        "drawing '{id}' declares manipulation over a degenerate viewBox (width={}, height={}) — coordinate inversion requires a finite viewBox with strictly positive width and height (Phase 3076)",
                        vb.width, vb.height
                    ),
                );
            }

            let channels: [(&str, Option<&crate::wire::DrawingAxisBinding>); 5] = [
                ("x", m.x.as_ref()),
                ("y", m.y.as_ref()),
                ("panX", m.pan_x.as_ref()),
                ("panY", m.pan_y.as_ref()),
                ("zoom", m.zoom.as_ref()),
            ];

            let active: Vec<(&str, &crate::wire::DrawingAxisBinding)> = channels
                .into_iter()
                .filter_map(|(name, opt)| opt.map(|b| (name, b)))
                .collect();

            if active.is_empty() {
                self.push(
                    Severity::Error,
                    "FUARAN184",
                    id,
                    format!(
                        "drawing '{id}' declares manipulation with no active channels (x, y, panX, panY and zoom are all absent) — declare at least one channel or omit manipulation (Phase 3076)"
                    ),
                );
            } else {
                for (channel, b) in active {
                    self.check_drawing_axis(id, channel, b, &mut manip_seen_keys);
                }

                for (key, dup_channels) in &manip_seen_keys {
                    if dup_channels.len() > 1 {
                        self.push(
                            Severity::Error,
                            "FUARAN188",
                            id,
                            format!(
                                "drawing '{id}' manipulation binds stateKey '{key}' on multiple channels ({}) — each manipulation channel on a drawing must target a distinct state key (Phase 3076)",
                                dup_channels.join(", ")
                            ),
                        );
                    }
                }
            }
        }

        if spec.handles.is_empty() {
            return;
        }

        if vb_degenerate {
            self.push(
                Severity::Error,
                "FUARAN198",
                id,
                format!(
                    "drawing '{id}' declares handles over a degenerate viewBox (width={}, height={}) — coordinate inversion requires a finite viewBox with strictly positive width and height (Phase 3077)",
                    vb.width, vb.height
                ),
            );
        }

        if spec.handles.len() > crate::wire::MAX_DRAWING_HANDLES {
            self.push(
                Severity::Error,
                "FUARAN190",
                id,
                format!(
                    "drawing '{id}' declares {} handles, exceeding the ceiling of {} — keep handles within the bounded limit (Phase 3077)",
                    spec.handles.len(),
                    crate::wire::MAX_DRAWING_HANDLES
                ),
            );
        }

        let mut seen_ids: HashSet<&str> = HashSet::with_capacity(spec.handles.len());
        let mut handle_seen_keys: Vec<(&str, Vec<String>)> = Vec::new();

        for (idx, h) in spec.handles.iter().enumerate() {
            self.check_text(id, &h.label);

            if h.id.trim().is_empty() {
                self.push(
                    Severity::Error,
                    "FUARAN191",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] has invalid id '{}': handle id must be non-empty — supply a unique non-empty handle id (Phase 3077)",
                        h.id
                    ),
                );
            } else if !seen_ids.insert(h.id.as_str()) {
                self.push(
                    Severity::Error,
                    "FUARAN191",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] has invalid id '{}': duplicate handle id on drawing — supply a unique non-empty handle id (Phase 3077)",
                        h.id
                    ),
                );
            }

            if matches!(&h.label, TextSource::Literal(s) if s.trim().is_empty()) {
                self.push(
                    Severity::Error,
                    "FUARAN192",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{}') has an empty literal accessible label — supply a non-empty accessible name (Phase 3077)",
                        h.id
                    ),
                );
            }

            if h.x_state_key.is_none() && h.y_state_key.is_none() {
                self.push(
                    Severity::Error,
                    "FUARAN193",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{}') binds neither xStateKey nor yStateKey — bind at least one coordinate axis (Phase 3077)",
                        h.id
                    ),
                );
            }

            for (axis_field, key_opt) in [
                ("xStateKey", h.x_state_key.as_deref()),
                ("yStateKey", h.y_state_key.as_deref()),
            ] {
                if let Some(key) = key_opt {
                    if key.trim().is_empty() {
                        self.push(
                            Severity::Error,
                            "FUARAN194",
                            id,
                            format!(
                                "drawing '{id}' handles[{idx}] ('{}') {axis_field} has invalid stateKey '{key}': stateKey must be non-empty — supply a non-empty state key outside the host-reserved 'host.' prefix (Phase 3077)",
                                h.id
                            ),
                        );
                    } else if key.starts_with(crate::render::HOST_RESERVED_STATE_PREFIX) {
                        self.push(
                            Severity::Error,
                            "FUARAN194",
                            id,
                            format!(
                                "drawing '{id}' handles[{idx}] ('{}') {axis_field} has invalid stateKey '{key}': stateKey must not start with 'host.' — supply a non-empty state key outside the host-reserved 'host.' prefix (Phase 3077)",
                                h.id
                            ),
                        );
                    } else {
                        let owner = format!("handles[{idx}].{axis_field}");
                        if let Some((_, list)) =
                            handle_seen_keys.iter_mut().find(|(k, _)| *k == key)
                        {
                            list.push(owner);
                        } else {
                            handle_seen_keys.push((key, vec![owner]));
                        }
                    }
                }
            }

            self.check_drawing_handle_axis_bounds(id, idx, &h.id, "x", h.x, h.x_bounds.as_ref());
            self.check_drawing_handle_axis_bounds(id, idx, &h.id, "y", h.y, h.y_bounds.as_ref());

            for (axis, scale, bounds) in [
                ("x", &h.x_scale, &h.x_bounds),
                ("y", &h.y_scale, &h.y_bounds),
            ] {
                let least = bounds.as_ref().map(|b| b.min);
                let problem = scale.as_ref().and_then(|s| scale_problem(s, least, axis));
                if let Some(detail) = problem {
                    self.push(
                        Severity::Error,
                        "FUARAN216",
                        id,
                        format!(
                            "drawing '{id}' handles[{idx}] ('{}') {axis}Scale cannot be turned back into a value: {detail} (Phase 3129)",
                            h.id
                        ),
                    );
                }
            }

            match h.step {
                Some(st) if !st.is_finite() => {
                    self.push(
                        Severity::Error,
                        "FUARAN196",
                        id,
                        format!(
                            "drawing '{id}' handles[{idx}] ('{}') has invalid parameter: step must be a finite strictly positive number (Phase 3077)",
                            h.id
                        ),
                    );
                }
                Some(st) if st <= 0.0 => {
                    self.push(
                        Severity::Error,
                        "FUARAN196",
                        id,
                        format!(
                            "drawing '{id}' handles[{idx}] ('{}') has invalid parameter: step ({st}) must be strictly positive (Phase 3077)",
                            h.id
                        ),
                    );
                }
                _ => {}
            }

            match h.hit_radius {
                Some(r) if !r.is_finite() => {
                    self.push(
                        Severity::Error,
                        "FUARAN196",
                        id,
                        format!(
                            "drawing '{id}' handles[{idx}] ('{}') has invalid parameter: hitRadius must be a finite strictly positive number (Phase 3077)",
                            h.id
                        ),
                    );
                }
                Some(r) if r <= 0.0 => {
                    self.push(
                        Severity::Error,
                        "FUARAN196",
                        id,
                        format!(
                            "drawing '{id}' handles[{idx}] ('{}') has invalid parameter: hitRadius ({r}) must be strictly positive (Phase 3077)",
                            h.id
                        ),
                    );
                }
                _ => {}
            }
        }

        for (key, handle_owners) in handle_seen_keys {
            let mut all_owners: Vec<String> = Vec::new();
            if let Some((_, m_channels)) = manip_seen_keys.iter().find(|(k, _)| *k == key) {
                for ch in m_channels {
                    all_owners.push(format!("manipulation.{ch}"));
                }
            }
            all_owners.extend(handle_owners);
            if all_owners.len() > 1 {
                self.push(
                    Severity::Error,
                    "FUARAN197",
                    id,
                    format!(
                        "drawing '{id}' binds stateKey '{key}' on multiple handle or manipulation slots ({}) — each handle axis and manipulation channel on a drawing must target a distinct state key (Phase 3077)",
                        all_owners.join(", ")
                    ),
                );
            }
        }
    }

    fn check_drawing_handle_axis_bounds(
        &mut self,
        id: &str,
        idx: usize,
        handle_id: &str,
        axis_name: &str,
        coord_opt: Option<f64>,
        bounds_opt: Option<&crate::wire::RangePair>,
    ) {
        let coord_finite = match coord_opt {
            Some(c) if !c.is_finite() => {
                self.push(
                    Severity::Error,
                    "FUARAN195",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{handle_id}') {axis_name} has invalid bounds: {axis_name} must be a finite number (Phase 3077)"
                    ),
                );
                false
            }
            _ => true,
        };

        if let Some(b) = bounds_opt {
            if !b.min.is_finite() || !b.max.is_finite() {
                self.push(
                    Severity::Error,
                    "FUARAN195",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{handle_id}') {axis_name} has invalid bounds: {axis_name}Bounds min and max must be finite numbers (Phase 3077)"
                    ),
                );
            } else if b.min > b.max {
                self.push(
                    Severity::Error,
                    "FUARAN195",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{handle_id}') {axis_name} has invalid bounds: {axis_name}Bounds min ({}) is greater than max ({}) (Phase 3077)",
                        b.min, b.max
                    ),
                );
            } else if let Some(c) = coord_opt
                && coord_finite
                && (c < b.min || c > b.max)
            {
                self.push(
                    Severity::Error,
                    "FUARAN195",
                    id,
                    format!(
                        "drawing '{id}' handles[{idx}] ('{handle_id}') {axis_name} has invalid bounds: {axis_name} ({c}) lies outside {axis_name}Bounds [{}, {}] (Phase 3077)",
                        b.min, b.max
                    ),
                );
            }
        }
    }

    fn check_drawing_axis<'a>(
        &mut self,
        id: &str,
        channel: &'a str,
        b: &'a crate::wire::DrawingAxisBinding,
        seen_keys: &mut Vec<(&'a str, Vec<&'a str>)>,
    ) {
        let key = b.state_key.as_str();
        if key.trim().is_empty() {
            self.push(
                Severity::Error,
                "FUARAN185",
                id,
                format!(
                    "drawing '{id}' manipulation.{channel} has invalid stateKey '{key}': stateKey must be non-empty — supply a non-empty state key outside the host-reserved 'host.' prefix (Phase 3076)"
                ),
            );
        } else if key.starts_with(crate::render::HOST_RESERVED_STATE_PREFIX) {
            self.push(
                Severity::Error,
                "FUARAN185",
                id,
                format!(
                    "drawing '{id}' manipulation.{channel} has invalid stateKey '{key}': stateKey must not start with 'host.' — supply a non-empty state key outside the host-reserved 'host.' prefix (Phase 3076)"
                ),
            );
        } else if let Some((_, list)) = seen_keys.iter_mut().find(|(k, _)| *k == key) {
            list.push(channel);
        } else {
            seen_keys.push((key, vec![channel]));
        }

        let mut check_finite_bound = |field_name: &str, v: Option<f64>| -> bool {
            if let Some(x) = v
                && !x.is_finite()
            {
                self.push(
                    Severity::Error,
                    "FUARAN186",
                    id,
                    format!(
                        "drawing '{id}' manipulation.{channel} has invalid bounds: {field_name} must be a finite number — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                    ),
                );
                return false;
            }
            true
        };

        let min_finite = check_finite_bound("min", b.min);
        let max_finite = check_finite_bound("max", b.max);
        let init_finite = check_finite_bound("initial", b.initial);

        if channel == "zoom" {
            let min_pos_ok = match b.min {
                Some(lo) if min_finite && lo <= 0.0 => {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: zoom min ({lo}) must be strictly positive — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                    false
                }
                _ => true,
            };
            let max_pos_ok = match b.max {
                Some(hi) if max_finite && hi <= 0.0 => {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: zoom max ({hi}) must be strictly positive — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                    false
                }
                _ => true,
            };
            if min_finite && max_finite && min_pos_ok && max_pos_ok {
                let eff_min = b.min.unwrap_or(0.25);
                let eff_max = b.max.unwrap_or(4.0);
                if eff_min > eff_max {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: effective zoom bounds [{eff_min}, {eff_max}] have min > max — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                } else if let Some(init) = b.initial
                    && init_finite
                    && (init < eff_min || init > eff_max)
                {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: initial ({init}) lies outside effective zoom bounds [{eff_min}, {eff_max}] — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                }
            }
        } else {
            let order_ok = match (b.min, b.max) {
                (Some(lo), Some(hi)) if min_finite && max_finite && lo > hi => {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: min ({lo}) is greater than max ({hi}) — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                    false
                }
                _ => true,
            };
            if order_ok
                && init_finite
                && let Some(init) = b.initial
            {
                let below_min = b.min.is_some_and(|lo| min_finite && init < lo);
                let above_max = b.max.is_some_and(|hi| max_finite && init > hi);
                if below_min || above_max {
                    self.push(
                        Severity::Error,
                        "FUARAN186",
                        id,
                        format!(
                            "drawing '{id}' manipulation.{channel} has invalid bounds: initial ({init}) lies outside declared bounds — supply finite ordered bounds (strictly positive for zoom) containing any explicit initial value (Phase 3076)"
                        ),
                    );
                }
            }
        }

        match b.sensitivity {
            Some(s) if !s.is_finite() => {
                self.push(
                    Severity::Error,
                    "FUARAN187",
                    id,
                    format!(
                        "drawing '{id}' manipulation.{channel} has invalid parameter: sensitivity must be a finite non-zero number — sensitivity must be finite and non-zero, and step must be finite and strictly positive (Phase 3076)"
                    ),
                );
            }
            Some(0.0) => {
                self.push(
                    Severity::Error,
                    "FUARAN187",
                    id,
                    format!(
                        "drawing '{id}' manipulation.{channel} has invalid parameter: sensitivity must be non-zero — sensitivity must be finite and non-zero, and step must be finite and strictly positive (Phase 3076)"
                    ),
                );
            }
            _ => {}
        }

        match b.step {
            Some(st) if !st.is_finite() => {
                self.push(
                    Severity::Error,
                    "FUARAN187",
                    id,
                    format!(
                        "drawing '{id}' manipulation.{channel} has invalid parameter: step must be a finite strictly positive number — sensitivity must be finite and non-zero, and step must be finite and strictly positive (Phase 3076)"
                    ),
                );
            }
            Some(st) if st <= 0.0 => {
                self.push(
                    Severity::Error,
                    "FUARAN187",
                    id,
                    format!(
                        "drawing '{id}' manipulation.{channel} has invalid parameter: step ({st}) must be strictly positive — sensitivity must be finite and non-zero, and step must be finite and strictly positive (Phase 3076)"
                    ),
                );
            }
            _ => {}
        }
    }

    /// FUARAN086–089 (Phase 640) + FUARAN097 (Phase 882) — schema-grounded
    /// ChartSpec validation. An
    /// ungrounded field reference is the language's defect to catch before
    /// lowering — a wrong field name otherwise lowers to a silently
    /// flat/empty chart. Grounding fires only where the schema is statically
    /// known: a `Binding.Transform` over an `Embedded` table with an EMPTY
    /// pipeline (a non-empty pipeline changes the column set; a `Ref` /
    /// `Query` / host `Static` source is unknowable pre-emit and deliberately
    /// passes ungrounded — only refuse what is PROVABLY wrong).
    fn check_chart(&mut self, id: &str, s: &crate::wire::ChartSpec) {
        use crate::wire::{ChartKind, ChartXScale, ColumnType, DataSource, TransformSource};

        // FUARAN088 — pie needs exactly one series (the lowering refuses
        // multi-series geometry rather than truncating).
        // Phase 3127 — so does a donut, which is the same chart.
        if matches!(s.kind, ChartKind::Pie | ChartKind::Donut) && s.y_fields.len() != 1 {
            let kind = s.kind.as_str().to_lowercase();
            self.push(
                Severity::Error,
                "FUARAN088",
                id,
                format!(
                    "{kind} chart '{id}' declares {} series — a pie or a donut is drawn from exactly one (no silent truncation; Phase 638/640)",
                    s.y_fields.len()
                ),
            );
        }

        // FUARAN089 — Stacked is dead intent outside Bar/Area.
        let stands_alone = matches!(
            s.kind,
            ChartKind::Line
                | ChartKind::Scatter
                | ChartKind::Pie
                | ChartKind::Donut
                | ChartKind::Histogram
        );
        if s.stacked && (stands_alone || draws_marks(s.kind) || is_promoted_kind(s.kind)) {
            self.push(
                Severity::Warning,
                "FUARAN089",
                id,
                format!(
                    "chart '{id}' sets Stacked=true on kind {} — the lowering ignores it (dead intent; Phase 637/640)",
                    s.kind.as_str()
                ),
            );
        }

        // FUARAN217 — a handle a reader could not drag, or whose value could not be held,
        // each for the first thing wrong with it.
        for i in 0..s.handles.len() {
            if let Some(problem) = handle_problem(s, ValueScales::stated(s), i) {
                self.push(
                    Severity::Error,
                    "FUARAN217",
                    id,
                    format!("chart '{id}' handles[{i}] {problem} (Phase 3129)"),
                );
            }
        }

        // FUARAN218 — what a box plot, a range bar, a treemap, a flow diagram or a map is given
        // to draw: its columns, its regions, and its rows where they are in the tree.
        let phase = if s.kind == ChartKind::Choropleth {
            3131
        } else if is_promoted_kind(s.kind) {
            2656
        } else {
            3130
        };
        let refuse_marks = |v: &mut Self, problem: &str| {
            v.push(
                Severity::Error,
                "FUARAN218",
                id,
                format!("chart '{id}' {problem} (Phase {phase})"),
            );
        };
        let dated_ends = ends_on_time(s);
        if dated_ends && s.value_format.is_some() {
            refuse_marks(
                self,
                "declares valueFormat for ends that are dates, which the axis writes itself; drop valueFormat",
            );
        }
        let outlines = || region_problem(s).filter(|_| s.series.is_none());
        let promoted_spec = || promoted_spec_problem(s).filter(|_| s.series.is_none());
        let problem = mark_field_problem(s)
            .or_else(outlines)
            .or_else(promoted_spec)
            .or_else(|| match &s.source {
                Binding::Static {
                    value: StaticValue::Rows(rows),
                } => {
                    let rows: Vec<JVal> = rows.iter().cloned().map(JVal::Obj).collect();
                    mark_rows_problem(s, &rows.iter().collect::<Vec<_>>())
                }
                _ => None,
            });
        if let Some(problem) = problem {
            refuse_marks(self, &problem);
        }

        // FUARAN086/087 — grounding, only where the schema is statically known
        // (a Phase-818 LIVE source's schema is runtime data, so it is not
        // judged here).
        let Binding::Transform {
            source: TransformSource::Data(DataSource::Embedded { schema, .. }),
            pipeline,
            ..
        } = &s.source
        else {
            return;
        };
        if !pipeline.is_empty() {
            return;
        }
        let col_type = |name: &str| -> Option<ColumnType> {
            schema
                .iter()
                .find(|e| e.name == name)
                .map(|e| e.column_type)
        };
        let numeric = |t: ColumnType| -> bool {
            matches!(t, ColumnType::Int | ColumnType::Float | ColumnType::Bool)
        };
        let ungrounded = |v: &mut Self, field: &str| {
            v.push(
                Severity::Error,
                "FUARAN086",
                id,
                format!(
                    "chart '{id}' references field '{field}' absent from its statically-known data schema — it would lower silently flat/empty (Phase 640)"
                ),
            );
        };
        let mismatch = |v: &mut Self, field: &str, t: ColumnType| {
            v.push(
                Severity::Error,
                "FUARAN087",
                id,
                format!(
                    "chart '{id}' plots field '{field}' of type '{}' — the lowering reads non-numeric cells as 0.0, a silently flat series (Phase 640)",
                    t.as_str()
                ),
            );
        };
        // FUARAN097 (Phase 882) — a temporal x-axis is a DECLARATION, and this is
        // where the language grounds it. `date` and `timestamp` are both honoured
        // (a timestamp's time-of-day is discarded by the lowering, a documented
        // narrowing rather than a mismatch); anything else cannot parse as a date,
        // so every row's x would read as the epoch and the chart would draw every
        // point stacked on one date.
        // Phase 3127 — an `Instant` axis asks the same of its column, and keeps the time.
        let temporal_x = matches!(
            s.x_scale,
            Some(ChartXScale::Temporal | ChartXScale::Instant)
        );
        let dated =
            |t: ColumnType| -> bool { t == ColumnType::Date || t.timestamp_digits().is_some() };
        let temporal_not_date = |v: &mut Self, field: &str, t: ColumnType| {
            v.push(
                Severity::Error,
                "FUARAN097",
                id,
                format!(
                    "chart '{id}' declares a temporal x-axis over field '{field}' of type '{}' — a date axis needs a date column, and every row's x would read as 1970-01-01; give the column type 'date' (canonical ISO-8601 YYYY-MM-DD cells), or drop xScale to plot the values as categories (Phase 882)",
                    t.as_str()
                ),
            );
        };
        match col_type(&s.x_field) {
            None => ungrounded(self, &s.x_field),
            Some(t) => {
                if temporal_x && !dated(t) {
                    temporal_not_date(self, &s.x_field, t);
                }
                // FUARAN087's x arm is NARROWED by a temporal declaration: a
                // temporal Scatter reads its x as dates, so a date column there is
                // correct rather than "not numeric", and FUARAN097 above is the
                // rule that governs it. Without the narrowing a correctly-authored
                // time-series scatter would raise a mismatch about the very column
                // it declared.
                // A histogram's x is a number whatever it declares: where each bin starts.
                let numeric_x = match s.kind {
                    ChartKind::Scatter => !temporal_x,
                    kind => matches!(kind, ChartKind::Histogram | ChartKind::CorrespondenceMap),
                };
                if numeric_x && !numeric(t) {
                    mismatch(self, &s.x_field, t);
                }
            }
        }
        // On a Heatmap, yFields[0] is the categorical row field and only yFields[1]
        // is the numeric value field: ground both (FUARAN086), exempting yFields[0]
        // from FUARAN087's numeric requirement. A Sankey's is the node its flow goes to, which
        // is a name as well, and a RangeBar's ends on an axis of dates are dates (Phase 3130).
        // Phase 3126 — a stated series names a value column the same way.
        // Phase 3127 — so does the column a histogram's bins end at.
        let stated = s.series.iter().flatten().map(|series| &series.field);
        let bin_end = s.bin_end_field.iter();
        let bin_end = bin_end.filter(|_| s.kind == ChartKind::Histogram);
        for (i, yf) in s.y_fields.iter().chain(stated).chain(bin_end).enumerate() {
            match col_type(yf) {
                None => ungrounded(self, yf),
                Some(t) => {
                    let named = matches!(s.kind, ChartKind::Heatmap | ChartKind::Sankey) && i == 0;
                    if dated_ends && !dated(t) {
                        let held = t.as_str();
                        refuse_marks(
                            self,
                            &format!(
                                "reads '{yf}' as dates, and that column holds {held}; name a date column, or drop yScale"
                            ),
                        );
                    } else if !dated_ends && !named && !numeric(t) {
                        mismatch(self, yf, t);
                    }
                }
            }
        }
    }

    /// FUARAN069 — the write-back default only arms when the control's own
    /// value binding is directly `State` or `Filter`.
    ///
    /// `Local` is exempt only when it carries a commit DESTINATION: an
    /// `onCommit` closure, a declared `commitTo` key, or a re-sync source that
    /// is itself writable. One carrying none of the three buffers a value and
    /// then has nowhere to put it, which is exactly the inert-control condition
    /// this rule is about — the blanket exemption predated `commitTo` and read
    /// "its commit pipeline carries the change" of a binding that might have no
    /// pipeline at all.
    fn check_writable(&mut self, id: &str, slot: &str, binding: &Binding) {
        match binding {
            Binding::Local {
                commit_to,
                on_commit,
                initial_from,
                ..
            } if commit_to.is_none()
                && on_commit.is_none()
                && !matches!(
                    **initial_from,
                    Binding::State { .. } | Binding::Filter { .. }
                ) =>
            {
                self.push(
                    Severity::Warning,
                    "FUARAN069",
                    id,
                    format!(
                        "Inert control: the '{slot}' binding is a Binding.Local with no commit destination — no onCommit closure, no declared commitTo key, and an initialFrom that is not itself a writable State/Filter slot — so the buffer holds an edit and has nowhere to put it. Declare 'commitTo', or re-sync from Binding.State / Binding.Filter."
                    ),
                );
            }
            Binding::State { .. } | Binding::Filter { .. } | Binding::Local { .. } => {}
            Binding::Static { .. }
            | Binding::Query { .. }
            | Binding::Selection { .. }
            | Binding::Computed
            | Binding::Now { .. }
            | Binding::I18n { .. }
            | Binding::Format { .. }
            | Binding::Transform { .. }
            // Phase 1534 — an `Expr` DERIVES a value; it is not a slot anything
            // can write back to, exactly as a `Transform` is not.
            | Binding::Expr { .. }
            | Binding::Invoke { .. } => {
                self.push(
                    Severity::Warning,
                    "FUARAN069",
                    id,
                    format!(
                        "Inert control: the '{slot}' handler is omitted but the binding is not a writable State/Filter slot — the write-back default cannot arm, so the control parses, renders, and does nothing. Bind '{slot}' to Binding.State / Binding.Filter, or supply a handler."
                    ),
                );
            }
        }
    }

    /// A text slot: a `Bound` text source carries a binding worth linting.
    fn check_text(&mut self, id: &str, t: &crate::wire::TextSource) {
        if let crate::wire::TextSource::Bound(b) = t {
            self.check_binding(id, b);
        }
    }

    /// Binding-level lints, recursing through composite bindings.
    fn check_binding(&mut self, id: &str, b: &Binding) {
        match b {
            Binding::Computed => {
                let severity = if self.orchestrated {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                self.push(
                    severity,
                    "FUARAN084",
                    id,
                    "Binding.Computed is host-only — the whole case erases to \"<closure>\" on the wire, so a decoded/replayed tree sees an inert placeholder. Use Binding.State / Binding.Filter for reactive values, Binding.Transform for derivation, or Binding.Format for formatting.".to_string(),
                );
            }
            Binding::Format { format, source, .. } => {
                if let crate::wire::Format::Currency { iso_code, .. } = format
                    && iso_code.trim().is_empty()
                {
                    self.push(
                        Severity::Error,
                        "FUARAN061",
                        id,
                        "Binding.Format Currency has a blank ISO-4217 currency code — the renderer's locale formatter throws at render time. Supply a valid code (e.g. \"GBP\", \"USD\").".to_string(),
                    );
                }
                self.check_binding(id, source);
            }
            Binding::Local { initial_from, .. } => self.check_binding(id, initial_from),
            Binding::I18n { args, .. } => {
                if let Some(args) = args {
                    for (_, arg) in args {
                        self.check_binding(id, arg);
                    }
                }
            }
            // Phase 1534 — an `Expr` carries the SAME params slot a `Transform`
            // does, so it owes the same recursion. Its own two well-formedness
            // rules (no `col`, no unbound `param`) are DECODE refusals, so a
            // decoded tree cannot carry either and there is nothing left for
            // the validator to say about the expression itself.
            Binding::Transform { params, .. } | Binding::Expr { params, .. } => {
                if let Some(params) = params {
                    for p in params {
                        self.check_binding(id, &p.from);
                    }
                }
            }
            Binding::Static { .. }
            | Binding::Query { .. }
            | Binding::Filter { .. }
            | Binding::Selection { .. }
            | Binding::State { .. }
            | Binding::Now { .. }
            | Binding::Invoke { .. } => {}
        }
    }

    /// Action-level lints, recursing through Chain.
    fn check_action(&mut self, id: &str, a: &Action) {
        match a {
            Action::Call {
                into, on_result, ..
            } => {
                if into.is_none() && on_result.is_none() {
                    self.push(
                        Severity::Warning,
                        "FUARAN073",
                        id,
                        "Fire-and-forget Action.Call: no 'into' result target and no onResult — the response is discarded. Add into: State/Query so the result lands in a readable slot, or supply an onResult.".to_string(),
                    );
                }
            }
            Action::Chain(actions) => {
                for inner in actions {
                    self.check_action(id, inner);
                }
            }
            // Phase 1537 — both continuations carry ordinary actions, so the
            // lints owed to them are owed inside a confirmation too.
            Action::Confirm {
                on_confirm,
                on_cancel,
                ..
            } => {
                self.check_action(id, on_confirm);
                if let Some(on_cancel) = on_cancel {
                    self.check_action(id, on_cancel);
                }
            }
            // Phase 2107 — a selection's arms carry ordinary actions too.
            Action::Choose {
                when_true,
                when_false,
                ..
            } => {
                self.check_action(id, when_true);
                if let Some(when_false) = when_false {
                    self.check_action(id, when_false);
                }
            }
            Action::Require { .. } => {}
            Action::Dispatch
            | Action::Notify { .. }
            | Action::Navigate { .. }
            | Action::SetState { .. }
            | Action::AiTool { .. }
            | Action::CommitLocal { .. }
            | Action::WriteToClipboard { .. }
            | Action::ReadFileBody { .. }
            | Action::Print
            | Action::Focus { .. }
            | Action::Invoke { .. } => {}
        }
    }
}

// ── FUARAN075 — the dangling-filter-reference rule (Phase 1836) ─────────────
//
// A node DECLARES a filter edge on a name no `Filters` chip in the tree
// declares. Two shapes carry such an edge: a `Query`'s `dependsOn` entry, and a
// `Transform` / `Expr` param whose `from` is a `Filter` binding. A plain
// `Binding.Filter` VALUE read elsewhere is NOT an edge and is not judged — a
// host may legitimately feed filter values without chips — and neither is a
// chip's own self-read, which is a declaration.
//
// An ERROR because nothing downstream of the tree can notice: an undeclared
// chip resolves exactly as an UNSET one does, the lenient "unset filter ⇒ no
// constraint" prune drops the dependent step, and the consumer silently shows
// the UNFILTERED set; on the `dependsOn` arm the name subscribes the consumer
// to a slot nothing can ever write. Both documents are legal wire and
// round-trip byte-identically, which is why the corpus carries each arm as a
// PAIR differing in one thing (`nodes/filters-param-source-{declared,undeclared}`
// and `nodes/filters-dependson-{declared,undeclared}`).
//
// Why the edges are found over the CANONICAL JSON, and the readers over the
// typed tree: before this rule the walker inspected bindings only where a
// named rule reached into a named slot, so the edge set had no operands here
// (Phase 1800's finding: `findings=0` on both twins). Reaching every binding in
// every slot of every `NodeKind` by typed `match` would carry the standing
// forward-coupling duty `render::seeds` records — a binding-bearing slot added
// tomorrow would stop being judged without failing to compile, and silence is
// the exact failure this rule exists to remove. So the edges and the declared
// chips are found STRUCTURALLY, by wire discriminator, over the tree's own
// canonical encoding: the same choice, for the same reason, as the seeding
// walk, and the same shape the Python and TypeScript hosts use.
//
// Attribution is by NEAREST ENCLOSING NODE, which is what the reference's
// binding walk calls the edge's READER. Node boundaries come from the typed
// tree, not from a JSON heuristic: an `{"id", "kind"}` object is not
// necessarily a node (a `Form`'s `FormField` has both), so a child's subtree is
// excluded from its parent's scan only when the object IS that child's
// encoding. A node slot `child_nodes` does not list degrades to attribution to
// the enclosing node — the finding still fires; it is never lost.
//
// Judged tree-wide, after the per-node walk: "names a chip this tree declares"
// is only answerable once the whole tree has been seen, since a consumer may
// precede its `Filters` sibling in document order.

impl Walker {
    fn push_tree_grid_defect(&mut self, id: &str, field: &str, problem: String) {
        self.push(
            Severity::Error,
            "FUARAN226",
            id,
            format!("grid '{id}' declares invalid treegrid {field}: {problem} (Phase 3340, D117)"),
        );
    }

    fn check_tree_grid(&mut self, id: &str, spec: &GridSpec) {
        if let Some(pk) = &spec.parent_key_field {
            if pk.trim().is_empty() {
                self.push_tree_grid_defect(
                    id,
                    "parentKeyField",
                    "parentKeyField must be a non-empty, non-whitespace field name".to_string(),
                );
            } else {
                match &spec.row_key_field {
                    Some(rk) if !rk.trim().is_empty() => {
                        if pk == rk {
                            self.push_tree_grid_defect(
                                id,
                                "parentKeyField",
                                format!("parentKeyField ('{pk}') must differ from rowKeyField"),
                            );
                        }
                    }
                    _ => {
                        self.push_tree_grid_defect(
                            id,
                            "parentKeyField",
                            "parentKeyField requires a non-empty rowKeyField".to_string(),
                        );
                    }
                }
            }
        }
        if let Some(ek) = &spec.expanded_state_key {
            if ek.trim().is_empty() {
                self.push_tree_grid_defect(
                    id,
                    "expandedStateKey",
                    "expandedStateKey must be a non-empty, non-whitespace State key".to_string(),
                );
            } else if ek.starts_with("host.") {
                self.push_tree_grid_defect(
                    id,
                    "expandedStateKey",
                    format!(
                        "expandedStateKey ('{ek}') must not start with the reserved 'host.' prefix"
                    ),
                );
            }
        }
    }

    fn push_button_menu_defect(&mut self, id: &str, problem: String) {
        self.push(
            Severity::Error,
            "FUARAN227",
            id,
            format!("button '{id}' declares invalid action menu: {problem} (Phase 3341, D118)"),
        );
    }

    fn check_button_menu(&mut self, id: &str, spec: &crate::wire::ButtonSpec) {
        if spec.on_click.is_none() && spec.menu.is_empty() {
            self.push_button_menu_defect(
                id,
                "button must declare either onClick or at least one menu item".to_string(),
            );
        }
        if spec.menu.len() > crate::limits::MAX_BUTTON_MENU_ITEMS {
            self.push_button_menu_defect(
                id,
                format!(
                    "menu length {} exceeds the maximum of {} items (WIRE_FORMAT 21.13)",
                    spec.menu.len(),
                    crate::limits::MAX_BUTTON_MENU_ITEMS
                ),
            );
        }
        for (i, item) in spec.menu.iter().enumerate() {
            if matches!(&item.label, TextSource::Literal(txt) if txt.trim().is_empty()) {
                self.push_button_menu_defect(
                    id,
                    format!("menu[{i}].label must be a non-empty, non-whitespace string"),
                );
            }
            if matches!(&item.icon, Some(ic) if ic.trim().is_empty()) {
                self.push_button_menu_defect(
                    id,
                    format!("menu[{i}].icon must be a non-empty, non-whitespace icon identifier"),
                );
            }
        }
    }

    fn push_split_panel_defect(&mut self, id: &str, field: &str, problem: String) {
        self.push(
            Severity::Error,
            "FUARAN228",
            id,
            format!("splitPanel '{id}' declares invalid {field}: {problem} (Phase 3342, D119)"),
        );
    }

    fn check_split_panel(&mut self, id: &str, spec: &crate::wire::SplitPanelSpec) {
        for (field, opt) in [
            ("weightStateKey", &spec.weight_state_key),
            ("collapsedStateKey", &spec.collapsed_state_key),
        ] {
            if let Some(k) = opt {
                if k.trim().is_empty() {
                    self.push_split_panel_defect(
                        id,
                        field,
                        format!("{field} must be a non-empty state key"),
                    );
                } else if k.starts_with("host.") {
                    self.push_split_panel_defect(
                        id,
                        field,
                        format!("{field} ('{k}') must not start with the reserved 'host.' prefix"),
                    );
                }
            }
        }
        let mut min_ok = true;
        if let Some(v) = spec.min_weight
            && (!v.is_finite() || !(0.05..=0.95).contains(&v))
        {
            self.push_split_panel_defect(
                id,
                "minWeight",
                "minWeight must be a finite number in [0.05, 0.95]".to_string(),
            );
            min_ok = false;
        }
        let mut max_ok = true;
        if let Some(v) = spec.max_weight
            && (!v.is_finite() || !(0.05..=0.95).contains(&v))
        {
            self.push_split_panel_defect(
                id,
                "maxWeight",
                "maxWeight must be a finite number in [0.05, 0.95]".to_string(),
            );
            max_ok = false;
        }
        if min_ok && max_ok {
            let eff_min = spec.min_weight.unwrap_or(0.05);
            let eff_max = spec.max_weight.unwrap_or(0.95);
            if eff_min > eff_max {
                self.push_split_panel_defect(
                    id,
                    "maxWeight",
                    format!("minWeight ({eff_min}) must not exceed maxWeight ({eff_max})"),
                );
            }
        }
    }

    fn check_filter_edges(&mut self, tree: &Node) {
        // The canonical encoding of a decoded tree is the document it was
        // decoded from, so this parse cannot fail on one. It CAN fail on a tree
        // built in code and nested past MAX_JSON_DEPTH — a document no host can
        // decode, so no emitter can ship it and there is no reader to protect.
        let Ok(doc) = parse(&encode_node(tree)) else {
            return;
        };
        let mut declared: HashSet<String> = HashSet::new();
        declared_filter_names(&doc, &mut declared);

        let mut uses: Vec<(String, String)> = Vec::new();
        filter_edge_uses(tree, &doc, &mut uses);

        for (reader, name) in uses {
            if !declared.contains(&name) {
                self.push(
                    Severity::Error,
                    "FUARAN075",
                    &reader,
                    format!(
                        "'{reader}' declares a filter edge on '{name}' (dependsOn / Transform param source) but no Filters chip declares that name — the edge can never fire, and the consumer silently reads the unfiltered set. Declare the chip in a Filters node, or fix the name."
                    ),
                );
            }
        }
    }
}

fn jfield<'a>(fields: &'a [(String, JVal)], name: &str) -> Option<&'a JVal> {
    fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn jtag(fields: &[(String, JVal)]) -> Option<&str> {
    match jfield(fields, "$type") {
        Some(JVal::Str(t)) => Some(t.as_str()),
        _ => None,
    }
}

/// Every chip name a `Filters` node anywhere in the document declares.
fn declared_filter_names(value: &JVal, out: &mut HashSet<String>) {
    match value {
        JVal::Arr(items) => {
            for item in items {
                declared_filter_names(item, out);
            }
        }
        JVal::Obj(fields) => {
            if jtag(fields) == Some("Filters")
                && let Some(JVal::Arr(items)) = jfield(fields, "items")
            {
                for item in items {
                    if let JVal::Obj(chip) = item
                        && let Some(JVal::Str(name)) = jfield(chip, "name")
                    {
                        out.insert(name.clone());
                    }
                }
            }
            for (_, v) in fields {
                declared_filter_names(v, out);
            }
        }
        _ => {}
    }
}

/// Every declared filter edge as `(reader node id, filter name)`, in document
/// order. `doc` is `node`'s own canonical encoding.
fn filter_edge_uses(node: &Node, doc: &JVal, out: &mut Vec<(String, String)>) {
    let children: Vec<(&Node, JVal)> = child_nodes(node)
        .into_iter()
        .filter_map(|c| parse(&encode_node(c)).ok().map(|d| (c, d)))
        .collect();
    let mut claimed = vec![false; children.len()];
    scan_edges(doc, &node.id, &children, &mut claimed, out);
    for (child, child_doc) in &children {
        filter_edge_uses(child, child_doc, out);
    }
}

fn scan_edges(
    value: &JVal,
    reader: &str,
    children: &[(&Node, JVal)],
    claimed: &mut [bool],
    out: &mut Vec<(String, String)>,
) {
    let fields = match value {
        JVal::Arr(items) => {
            for item in items {
                scan_edges(item, reader, children, claimed, out);
            }
            return;
        }
        JVal::Obj(fields) => fields,
        _ => return,
    };

    // A child node's subtree is its own reader's — it is scanned when that
    // child is visited, against its own children.
    if let Some(JVal::Str(id)) = jfield(fields, "id") {
        for (i, (child, child_doc)) in children.iter().enumerate() {
            if !claimed[i] && child.id == *id && child_doc == value {
                claimed[i] = true;
                return;
            }
        }
    }

    match jtag(fields) {
        Some("Query") => {
            if let Some(JVal::Arr(names)) = jfield(fields, "dependsOn") {
                for name in names {
                    if let JVal::Str(name) = name {
                        out.push((reader.to_string(), name.clone()));
                    }
                }
            }
        }
        Some("Transform" | "Expr") => {
            if let Some(JVal::Arr(params)) = jfield(fields, "params") {
                for param in params {
                    if let JVal::Obj(param) = param
                        && let Some(JVal::Obj(from)) = jfield(param, "from")
                        && jtag(from) == Some("Filter")
                        && let Some(JVal::Str(name)) = jfield(from, "name")
                    {
                        out.push((reader.to_string(), name.clone()));
                    }
                }
            }
        }
        _ => {}
    }

    for (_, v) in fields {
        scan_edges(v, reader, children, claimed, out);
    }
}

/// Every immediate sub-node the validator descends into — every position a node
/// holds another in (`Reach::KEYED`), the traversal the apply engine's lookup
/// and id checks run, so a defect held in a slot argument or an envelope
/// `fallback` is reported like any other.
fn child_nodes(n: &Node) -> Vec<&Node> {
    children(n, Reach::KEYED)
}

/// Validate a decoded tree pre-emit. Findings come back in walk order; an
/// empty list means the tree passes the structural surface.
pub fn validate_with(tree: &Node, options: ValidateOptions) -> Vec<Finding> {
    validate_scoped(tree, options, Scope::WholeTree)
}

/// What the tree handed to the validator IS — which decides whether a rule that
/// quantifies over the WHOLE document may run at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A complete document: every declaration it relies on is inside it.
    WholeTree,
    /// A subtree bound for insertion under a tree this call cannot see
    /// (`TreeOp::InsertChild`). A rule reasoning from what the document does NOT
    /// declare would be judging the fragment's host's declarations from outside
    /// it, so those rules do not run here.
    Fragment,
}

fn is_node_statically_hidden(n: &Node) -> bool {
    if matches!(
        &n.visible,
        Some(Binding::Static {
            value: StaticValue::Ast(JVal::Bool(false)),
        })
    ) {
        return true;
    }
    matches!(
        n.accessibility.as_ref().and_then(|a| a.hidden.as_ref()),
        Some(Binding::Static {
            value: StaticValue::Ast(JVal::Bool(true)),
        })
    )
}

impl Walker {
    fn check_main_landmarks(&mut self, root: &Node) {
        let mut first_main_id: Option<String> = None;
        self.walk_main_scope(root, &mut first_main_id, 0, None);
    }

    fn walk_main_scope(
        &mut self,
        n: &Node,
        first_main_id: &mut Option<String>,
        hidden_depth: usize,
        active_main_id: Option<&str>,
    ) {
        let self_hidden = is_node_statically_hidden(n);
        let effectively_hidden = hidden_depth > 0 || self_hidden;
        let is_non_hidden_main =
            !effectively_hidden && matches!(&n.kind, NodeKind::Box(bs) if bs.role == BoxRole::Main);
        if is_non_hidden_main {
            if let Some(ancestor_id) = active_main_id {
                self.push(
                    Severity::Error,
                    MAIN_LANDMARK,
                    &n.id,
                    format!(
                        "node '{}' declares BoxRole.Main which is nested inside ancestor main landmark '{ancestor_id}' — a document/mount scope may contain at most one statically non-hidden main landmark and it must not nest inside another main landmark (Phase 3159)",
                        n.id
                    ),
                );
            } else if let Some(first_id) = first_main_id.as_deref() {
                self.push(
                    Severity::Error,
                    MAIN_LANDMARK,
                    &n.id,
                    format!(
                        "node '{}' declares BoxRole.Main which duplicates main landmark '{first_id}' — a document/mount scope may contain at most one statically non-hidden main landmark and it must not nest inside another main landmark (Phase 3159)",
                        n.id
                    ),
                );
            } else {
                *first_main_id = Some(n.id.clone());
            }
        }
        let next_hidden = hidden_depth + usize::from(self_hidden);
        let next_active = if is_non_hidden_main {
            Some(n.id.as_str())
        } else {
            active_main_id
        };
        if let NodeKind::Mount(m) = &n.kind {
            let mut slots: Vec<(&str, &Node)> = m
                .inputs
                .iter()
                .filter_map(|(k, a)| match a {
                    FragmentArg::Slot { tree } => Some((k.as_str(), &**tree)),
                    FragmentArg::Value(_) => None,
                })
                .collect();
            slots.sort_by(|(a, _), (b, _)| ordinal_cmp(a, b));
            for (_, tree) in slots {
                let mut nested_first: Option<String> = None;
                self.walk_main_scope(tree, &mut nested_first, 0, None);
            }
            for opt_sub in [
                n.state.on_loading.as_deref(),
                n.state.on_empty.as_deref(),
                n.fallback.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                self.walk_main_scope(opt_sub, first_main_id, next_hidden, next_active);
            }
            return;
        }
        for child in child_nodes(n) {
            self.walk_main_scope(child, first_main_id, next_hidden, next_active);
        }
    }
}

fn validate_scoped(tree: &Node, options: ValidateOptions, scope: Scope) -> Vec<Finding> {
    let mut walker = Walker {
        orchestrated: options.orchestrated,
        findings: Vec::new(),
        seen_ids: std::collections::HashMap::new(),
    };
    walker.walk(tree);
    walker.check_main_landmarks(tree);
    if scope == Scope::WholeTree {
        walker.check_filter_edges(tree);
    }
    // FUARAN-DUP-ID — one finding at EACH occurrence of an id after the first
    // (WIRE_FORMAT §27.8.2): the count of findings is the count of nodes to
    // change. Each names the id.
    let mut duplicate_ids: Vec<(&String, usize)> = walker
        .seen_ids
        .iter()
        .filter(|&(_, &count)| count > 1)
        .map(|(id, &count)| (id, count))
        .collect();
    duplicate_ids.sort();
    let mut findings = walker.findings.clone();
    for (id, count) in duplicate_ids {
        for _ in 1..count {
            findings.push(Finding {
                severity: Severity::Error,
                code: DUPLICATE_ID,
                node_id: id.clone(),
                message: format!(
                    "Duplicate NodeId \"{id}\" within the tree — every NodeId must be unique (op-target stability)."
                ),
            });
        }
    }
    findings
}

/// Validate with default options (hand-authored posture: `FUARAN084` warns).
pub fn validate(tree: &Node) -> Vec<Finding> {
    validate_with(tree, ValidateOptions::default())
}

/// Validate a tree-op's payload trees pre-apply: `InsertChild.child` and
/// `ReplaceRoot.node` carry whole subtrees; `Batch` recurses.
pub fn validate_op(op: &TreeOp) -> Vec<Finding> {
    match op {
        TreeOp::InsertChild { child, .. } => {
            validate_scoped(child, ValidateOptions::default(), Scope::Fragment)
        }
        TreeOp::ReplaceRoot { node, .. } => validate(node),
        TreeOp::Batch(ops, _) => ops.iter().flat_map(validate_op).collect(),
        TreeOp::EditNode { .. }
        | TreeOp::UpdateProp { .. }
        | TreeOp::ReplaceBinding { .. }
        | TreeOp::UpdateStyle { .. }
        | TreeOp::PatchStyle { .. }
        | TreeOp::UpdateAccessibility { .. }
        | TreeOp::UpdateTooltip { .. }
        | TreeOp::AppendText { .. }
        | TreeOp::UpdateState { .. }
        | TreeOp::RemoveNode { .. }
        | TreeOp::MoveNode { .. }
        | TreeOp::ReorderChildren { .. } => vec![],
    }
}
