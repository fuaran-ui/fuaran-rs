//! Binding re-resolution — the pass that makes a state write **visible**.
//!
//! A `State` binding encodes identically whatever the store holds: it carries
//! the key and the default, never the resolved value. So the tree a program
//! starts from is byte-stable across every state write, and a consumer diffing
//! or re-rendering the raw tree would see nothing change. This pass substitutes
//! every *resolvable* binding with the concrete value it resolves to, against
//! the store as the interpreter left it — which is what turns a store write into
//! an observable difference in the tree.
//!
//! It is applied to the **fixed** tree the program started from, never to the
//! previous step's output. Resolving a resolved tree would fold each step's
//! substitutions into the next one's input, so a later step could not recover a
//! binding an earlier step happened to resolve — the store would stop being the
//! only thing that carries state. This is now **normative** rather than
//! inherited: the specification's §10.5 states it, and the corpus's
//! `fixed-base-reresolution` scenario is the multi-event trace that tells the
//! two readings apart — every one-event scenario passes under both.
//!
//! ## The coverage floor is deliberate, and it is recorded rather than implied
//!
//! Not every kind's bindings re-resolve. The covered set is the state-reactive
//! display, input and layout slots; a kind outside it passes through with its
//! bindings intact, and a state write inside one is therefore not yet visible.
//! That is a **negative result the conformance corpus pins**, not an accident: a
//! scenario records the kinds the pass does not reach, so widening the floor
//! changes a recorded expectation rather than moving behaviour silently.
//!
//! §10.5 rules that arrangement normative and puts the membership where it
//! already was: a floor exists and is neither everything nor nothing — the part
//! a host cannot derive — while *which* kinds are in it is enumerated by the
//! corpus rather than tabulated in a document that does not own the tree
//! vocabulary. For a kind no scenario reaches, this module's floor is this
//! host's own, and the two paragraphs above are the declaration §10.5 requires
//! of it.
//!
//! Structure is never lost. The walk is the generic Program core's
//! (`fuaran_program::resolve::resolve_tree`): it re-resolves each node's OWN slots through
//! [`resolve_node`] and recurses through [`structural_children`], rebuilding with
//! [`replace_children`], so an uncovered container still has its covered descendants resolved.

use crate::canonical::JVal;
use crate::ops::children::{self, Reach, kind_children};
use crate::render::BindingSources;
use crate::render::bindings::{Resolution, Value, resolve, try_scalar_string};
use crate::wire::{Binding, Node, NodeKind, StaticValue, TextSource};

use super::witness::{UiFold, UiWalk};

/// The child nodes a kind carries as an ordered structural list — a container's
/// children and a `FragmentDecl`'s body, the enumeration's `Reach::STRUCTURAL`.
/// A kind holding child nodes in an arm (a switch's cases, an error boundary's
/// two arms) or an argument (a mount's inputs) answers with none here: those
/// positions are not the structural surface the loop's walks descend.
pub fn structural_children(kind: &NodeKind) -> Vec<&Node> {
    kind_children(kind, Reach::STRUCTURAL)
}

/// Substitute a binding with the concrete value it resolves to; leave it exactly
/// as it was when it does not resolve. An unresolved binding is a real state a
/// renderer distinguishes (still loading, versus resolved-to-nothing), so this
/// pass never fabricates a value to fill it.
///
/// Phase 1667 — an ERRORED binding is left alone for a sharper form of the same
/// reason: baking it into a `Static` would DISCARD the error, and the tree this
/// pass hands on would then render a plausible empty slot with nothing left to
/// say why. Kept as it was, the binding errors again at the slot, where the
/// renderer can surface it.
fn subst(sources: &BindingSources, binding: &Binding) -> Binding {
    match resolve(sources, binding) {
        Resolution::Resolved(value) => Binding::Static {
            value: to_static(&value),
        },
        Resolution::NotResolved | Resolution::I18nUnresolved(_) | Resolution::Errored(_) => {
            binding.clone()
        }
    }
}

/// `subst` for a slot a CONTROL writes back to (a Select's value, a Tabs' active
/// index / tag, a Disclosure's open flag). The renderer writes a change only to a
/// `State` / `Filter` binding on the control, so baking that binding into a
/// `Static` would leave a later pick nowhere to go after one re-resolution. The
/// binding is kept, its default carrying the resolved value: a binding-blind
/// diff still sees the value change, and a live store read wins over the default.
/// Every other shape substitutes as `subst` does.
fn subst_writable(sources: &BindingSources, binding: &Binding) -> Binding {
    match (binding, resolve(sources, binding)) {
        (Binding::State { key, .. }, Resolution::Resolved(value)) => Binding::State {
            key: key.clone(),
            default_value: to_static(&value),
            default_declared: true,
        },
        (Binding::Filter { name, .. }, Resolution::Resolved(value)) => Binding::Filter {
            name: name.clone(),
            default_value: Some(to_static(&value)),
        },
        (Binding::State { .. } | Binding::Filter { .. }, _) => binding.clone(),
        _ => subst(sources, binding),
    }
}

fn subst_writable_opt(sources: &BindingSources, binding: &Option<Binding>) -> Option<Binding> {
    binding.as_ref().map(|b| subst_writable(sources, b))
}
fn subst_opt(sources: &BindingSources, binding: &Option<Binding>) -> Option<Binding> {
    binding.as_ref().map(|b| subst(sources, b))
}

/// A resolved value's `Static` payload form.
fn to_static(value: &Value<'_>) -> StaticValue {
    match value {
        Value::Static(payload) => (*payload).clone(),
        Value::Json(json) => StaticValue::Ast((*json).clone()),
        Value::Text(text) => StaticValue::Ast(JVal::Str(text.clone())),
    }
}

/// Resolve a bound text slot to its literal; a literal or an i18n key passes
/// through (neither moves under a state write).
fn resolve_text(sources: &BindingSources, text: &TextSource) -> TextSource {
    match text {
        TextSource::Bound(binding) => match try_scalar_string(sources, binding) {
            Some(resolved) => TextSource::Literal(resolved),
            None => text.clone(),
        },
        TextSource::Literal(_) | TextSource::I18n { .. } => text.clone(),
    }
}

fn resolve_text_opt(sources: &BindingSources, text: &Option<TextSource>) -> Option<TextSource> {
    text.as_ref().map(|t| resolve_text(sources, t))
}

/// Re-resolve a whole tree's bindings against the store. Structure is preserved
/// — no node added, removed or re-identified; only leaf binding and text values
/// change.
pub fn resolve_tree(sources: &BindingSources, node: &Node) -> Node {
    fuaran_program::resolve::resolve_tree(&UiWalk, &UiFold::default(), sources, node)
}

/// Re-resolve ONE node's own slots, leaving its structural children exactly as they are — the
/// core walks those.
pub(crate) fn resolve_node(sources: &BindingSources, node: &Node) -> Node {
    Node {
        id: node.id.clone(),
        kind: resolve_kind(sources, &node.kind),
        state: node.state.clone(),
        style: node.style,
        accessibility: node.accessibility.clone(),
        // Phase 1112 - the hint is CONTENT, so it resolves like every other
        // TextSource slot rather than travelling through unread: a `Bound`
        // tooltip must show the store's value, not its binding.
        tooltip: resolve_text_opt(sources, &node.tooltip),
        // Phase 1535 — the presence predicate is a BINDING, not content: it is
        // resolved at render, where a `false` removes the node, so re-resolving
        // it here would substitute an answer for the question.
        visible: node.visible.clone(),
        fallback: node.fallback.clone(),
        // Phase 2883 — the node's kept members travel with it (WIRE_FORMAT 15.8).
        kept_members: node.kept_members.clone(),
    }
}

/// The node with its structural children replaced — the inverse of [`structural_children`],
/// over exactly the positions it reaches. A kind with no structural child takes none and is
/// returned as it was.
pub(crate) fn replace_children(node: &Node, children: Vec<Node>) -> Node {
    children::replace_children(node, Reach::STRUCTURAL, children)
}

/// The per-kind pass. Exhaustive with **no catch-all arm**, so a kind added to
/// the vocabulary is a build error here until somebody decides whether it is
/// inside the floor or outside it — which is the decision this module exists to
/// keep explicit.
fn resolve_kind(sources: &BindingSources, kind: &NodeKind) -> NodeKind {
    match kind {
        // ── Layout: covered chrome; the core walks the children ──────────────
        NodeKind::Box(spec) => {
            let mut spec = spec.clone();
            spec.heading = resolve_text_opt(sources, &spec.heading);
            NodeKind::Box(spec)
        }
        NodeKind::Tabs(spec) => {
            let mut spec = spec.clone();
            spec.active_index = subst_writable(sources, &spec.active_index);
            spec.active_tag = subst_writable_opt(sources, &spec.active_tag);
            NodeKind::Tabs(spec)
        }
        NodeKind::Stepper(spec) => {
            let mut spec = spec.clone();
            spec.active_step = subst(sources, &spec.active_step);
            NodeKind::Stepper(spec)
        }
        NodeKind::SummaryList(spec) => {
            let mut spec = spec.clone();
            spec.heading = resolve_text_opt(sources, &spec.heading);
            NodeKind::SummaryList(spec)
        }
        NodeKind::Disclosure(spec) => {
            let mut spec = spec.clone();
            spec.open = subst_writable(sources, &spec.open);
            spec.heading = resolve_text(sources, &spec.heading);
            NodeKind::Disclosure(spec)
        }
        // Outside the floor for their own slots, but still containers: their
        // descendants resolve.
        NodeKind::SplitPanel(_) => kind.clone(),
        NodeKind::Modal(_) => kind.clone(),
        NodeKind::ScrollArea(_) => kind.clone(),
        NodeKind::FragmentDecl(_) => kind.clone(),

        // ── Display: the state-reactive text and scalar slots ────────────────
        NodeKind::Heading(spec) => {
            let mut spec = spec.clone();
            spec.text = resolve_text(sources, &spec.text);
            NodeKind::Heading(spec)
        }
        NodeKind::Markdown(spec) => {
            let mut spec = spec.clone();
            spec.text = resolve_text(sources, &spec.text);
            // Phase 2591 — each citation's label.
            for c in &mut spec.citations {
                c.label = resolve_text_opt(sources, &c.label);
            }
            NodeKind::Markdown(spec)
        }
        // Phase 2536 — the plain running-text node.
        NodeKind::Text(spec) => NodeKind::Text(crate::wire::TextSpec {
            text: resolve_text(sources, &spec.text),
        }),
        NodeKind::Badge(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            NodeKind::Badge(spec)
        }
        NodeKind::Toggle(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            spec.value = subst(sources, &spec.value);
            spec.disabled = subst_opt(sources, &spec.disabled);
            NodeKind::Toggle(spec)
        }
        NodeKind::Metric(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            spec.value = subst(sources, &spec.value);
            spec.trend = subst_opt(sources, &spec.trend);
            // fuaran#2472 — each further comparison's label and value.
            for c in &mut spec.comparisons {
                c.label = resolve_text(sources, &c.label);
                c.value = subst(sources, &c.value);
            }
            spec.subtext = resolve_text_opt(sources, &spec.subtext);
            NodeKind::Metric(spec)
        }
        NodeKind::Callout(spec) => {
            let mut spec = spec.clone();
            spec.heading = resolve_text_opt(sources, &spec.heading);
            spec.body = resolve_text(sources, &spec.body);
            NodeKind::Callout(spec)
        }
        NodeKind::Progress(spec) => {
            let mut spec = spec.clone();
            spec.fraction = subst(sources, &spec.fraction);
            spec.label = resolve_text_opt(sources, &spec.label);
            spec.caveat = resolve_text_opt(sources, &spec.caveat);
            NodeKind::Progress(spec)
        }
        NodeKind::LabelValueRow(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            spec.value = subst(sources, &spec.value);
            spec.help = resolve_text_opt(sources, &spec.help);
            NodeKind::LabelValueRow(spec)
        }
        NodeKind::Link(spec) => {
            let mut spec = spec.clone();
            spec.href = subst(sources, &spec.href);
            spec.label = resolve_text(sources, &spec.label);
            NodeKind::Link(spec)
        }
        NodeKind::Sparkline(spec) => {
            let mut spec = spec.clone();
            spec.source = subst(sources, &spec.source);
            NodeKind::Sparkline(spec)
        }

        // ── Input: the two kinds whose own chrome is state-reactive ──────────
        NodeKind::Button(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            spec.disabled = subst_opt(sources, &spec.disabled);
            for item in &mut spec.menu {
                item.label = resolve_text(sources, &item.label);
            }
            NodeKind::Button(spec)
        }
        NodeKind::Select(spec) => {
            let mut spec = spec.clone();
            spec.label = resolve_text(sources, &spec.label);
            spec.source = subst(sources, &spec.source);
            spec.value = subst_writable_opt(sources, &spec.value);
            spec.placeholder = resolve_text_opt(sources, &spec.placeholder);
            NodeKind::Select(spec)
        }

        // ── Outside the floor, and carrying no structural child list ─────────
        //
        // Each of these is passed through whole. Several DO carry reactive
        // bindings (a grid's or chart's row source, a form's field values, a
        // switch's selector), and a state write inside one is not yet visible —
        // which is exactly the negative result the corpus records. Widening the
        // floor means moving a kind up out of this arm and re-recording the
        // expectation that pins it.
        NodeKind::Skeleton(_)
        | NodeKind::Icon(_)
        | NodeKind::Divider(_)
        | NodeKind::Fact(_)
        | NodeKind::Image(_)
        // Phase 1076 — `Media` sits beside `Image` for the same reason: it
        // carries reactive bindings (`src`, and `Video`'s `poster`) and no
        // structural child list, so a state write inside one is not yet
        // visible. Same recorded negative result, same remedy if it moves.
        | NodeKind::Media(_)
        // Phase 1111 / 1120 — beside `Media` for the same reason, and recorded
        // rather than implied. `Embed` carries a reactive `src` and no
        // structural child list. `Tree`'s rows are `TreeItem` RECORDS, not
        // `Node`s, so `structural_children` does not reach them at all and its
        // labels are the only reactive surface it has; its two State slots are
        // read by the RENDERER from the store, never substituted into the tree,
        // so there is nothing here for this pass to make visible either way.
        // A state write inside either is therefore not yet visible — the same
        // negative result, and the same remedy if the floor widens.
        | NodeKind::Embed(_)
        | NodeKind::Tree(_)
        | NodeKind::List(_)
        | NodeKind::Toast(_)
        | NodeKind::CodeBlock(_)
        | NodeKind::Math(_)
        | NodeKind::Drawing(_)
        | NodeKind::Form(_)
        | NodeKind::Filters(_)
        | NodeKind::FileUpload(_)
        | NodeKind::DataGrid(_)
        | NodeKind::Chart(_)
        | NodeKind::Map(_)
        | NodeKind::Custom(_)
        | NodeKind::ErrorBoundary(_)
        | NodeKind::Switch(_)
        | NodeKind::FragmentRef(_)
        | NodeKind::Mount(_) => kind.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{decode_node, encode_node};

    const TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[{"id":"readout","kind":{"$type":"Markdown","text":{"$type":"Bound","binding":{"$type":"State","defaultValue":"init","key":"msg"}}}}],"layout":{"$type":"Auto"},"role":"Dashboard"}}"#;

    #[test]
    fn a_bound_text_slot_resolves_to_the_store_value_and_falls_back_to_its_default() {
        let tree = decode_node(TREE).expect("the fixture decodes");

        let empty = BindingSources::default();
        assert!(encode_node(&resolve_tree(&empty, &tree)).contains("\"text\":\"init\""));

        let mut sources = BindingSources::default();
        sources
            .state
            .insert("msg".into(), JVal::Str("updated".into()));
        assert!(encode_node(&resolve_tree(&sources, &tree)).contains("\"text\":\"updated\""));
    }

    #[test]
    fn an_unresolvable_binding_is_left_exactly_as_it_was() {
        let tree = decode_node(
            r#"{"id":"m","kind":{"$type":"Metric","label":"l","value":{"$type":"Query","name":"__absent__"}}}"#,
        )
        .expect("the fixture decodes");
        let resolved = resolve_tree(&BindingSources::default(), &tree);
        assert_eq!(encode_node(&resolved), encode_node(&tree));
    }

    #[test]
    fn the_pass_reaches_a_covered_slot_inside_an_uncovered_container() {
        // A modal is outside the floor for its own chrome and still recurses,
        // so structure never hides a covered descendant.
        let tree = decode_node(
            r#"{"id":"root","kind":{"$type":"Modal","children":[{"id":"readout","kind":{"$type":"Markdown","text":{"$type":"Bound","binding":{"$type":"State","defaultValue":"init","key":"msg"}}}}],"dismissable":true,"open":{"$type":"Static","value":true}}}"#,
        )
        .expect("the fixture decodes");
        let mut sources = BindingSources::default();
        sources.state.insert("msg".into(), JVal::Str("deep".into()));
        assert!(encode_node(&resolve_tree(&sources, &tree)).contains("\"text\":\"deep\""));
    }

    fn state_sources(pairs: &[(&str, JVal)]) -> BindingSources {
        let mut sources = BindingSources::default();
        for (k, v) in pairs {
            sources.state.insert((*k).into(), v.clone());
        }
        sources
    }

    fn resolved_json(tree: &str, sources: &BindingSources) -> String {
        encode_node(&resolve_tree(
            sources,
            &decode_node(tree).expect("the fixture decodes"),
        ))
    }

    #[test]
    fn a_state_bound_select_keeps_a_writable_binding_carrying_the_resolved_value() {
        let tree = r#"{"id":"s","kind":{"$type":"Select","label":"l","source":{"$type":"Static","value":[]},"value":{"$type":"State","key":"choice","defaultValue":"a"}}}"#;
        let out = resolved_json(tree, &state_sources(&[("choice", JVal::Str("b".into()))]));
        assert!(
            out.contains(r#""value":{"$type":"State","defaultValue":"b","key":"choice"}"#),
            "the pick still has somewhere to go, showing the resolved value: {out}"
        );
        // The next re-resolution of the same base tree reads a later pick.
        let out = resolved_json(tree, &state_sources(&[("choice", JVal::Str("c".into()))]));
        assert!(out.contains(r#""defaultValue":"c""#), "{out}");
    }

    #[test]
    fn a_filter_bound_select_keeps_a_writable_binding() {
        let tree = r#"{"id":"s","kind":{"$type":"Select","label":"l","source":{"$type":"Static","value":[]},"value":{"$type":"Filter","name":"region","defaultValue":"n"}}}"#;
        let mut sources = BindingSources::default();
        sources
            .filters
            .insert("region".into(), JVal::Str("s".into()));
        let out = resolved_json(tree, &sources);
        assert!(out.contains(r#""$type":"Filter""#), "{out}");
        assert!(out.contains(r#""defaultValue":"s""#), "{out}");
    }

    #[test]
    fn tabs_and_disclosure_keep_their_writable_bindings() {
        let sources = state_sources(&[("tab", JVal::Num(1.0)), ("open", JVal::Bool(true))]);
        let tabs = r#"{"id":"t","kind":{"$type":"Tabs","activeIndex":{"$type":"State","key":"tab","defaultValue":0},"children":[]}}"#;
        let out = resolved_json(tabs, &sources);
        assert!(
            out.contains(r#""activeIndex":{"$type":"State","defaultValue":1,"key":"tab"}"#),
            "{out}"
        );
        let disc = r#"{"id":"d","kind":{"$type":"Disclosure","defaultOpen":false,"heading":"h","open":{"$type":"State","key":"open","defaultValue":false},"children":[]}}"#;
        let out = resolved_json(disc, &sources);
        assert!(
            out.contains(r#""open":{"$type":"State","defaultValue":true,"key":"open"}"#),
            "{out}"
        );
    }

    #[test]
    fn a_non_writable_binding_shape_still_substitutes_as_a_static() {
        let tree = r#"{"id":"m","kind":{"$type":"Metric","label":"l","value":{"$type":"State","key":"n","defaultValue":0}}}"#;
        let out = resolved_json(tree, &state_sources(&[("n", JVal::Num(7.0))]));
        assert!(
            out.contains(r#""value":{"$type":"Static","value":7}"#),
            "{out}"
        );
    }
}
