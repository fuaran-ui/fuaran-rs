//! The resolved projection (Phase 650): a tree rewrite that folds render-time
//! Transform resolution into the wire tree itself, so a **decode-only** consumer
//! (a native render surface over this core) renders already-resolved compute
//! values without carrying an evaluator.
//!
//! The core already resolves `Binding.Transform` at render time (Phase 649,
//! `render::bindings`). But a consumer that reads the session's *tree* JSON
//! (rather than the rendered HTML) sees the raw, unresolved `Transform` in every
//! scalar slot — and, having no evaluator, renders it empty. This module walks
//! the tree and, at exactly the scalar slots the renderer resolves through the
//! Phase 632/649 1×1 law, replaces a `Binding.Transform` with the concrete value
//! it evaluates to:
//!
//!   • every `TextSource::Bound(Transform)` → `TextSource::Literal(resolved)`
//!     (the [`render_text`](super::bindings::render_text) Bound arm — Badge
//!     label, Callout body, Fact value, Heading/Markdown text, List items, …);
//!   • the numeric scalar slots (`Metric.value` / `Metric.trend`,
//!     `LabelValueRow.value`) → `Binding::Static` carrying the resolved number,
//!     so the consumer still applies the slot's `CellFormat`.
//!
//! The rewrite is **deliberately scalar-only**. Row-context Transforms
//! (`DataGrid` / `Chart` / `Map` / `Sparkline` sources) resolve to *collections*,
//! which the wire's `Static` slot erases to `"<opaque>"` (§2 rule 11) — they
//! cannot ride a projected literal and are left as `Transform`. Every
//! non-`Transform` binding (`Static` / `State` / `Filter` / `Selection` / `Query`
//! / …) is left byte-identical, so a consumer's own reactive/selection seeding
//! and write-back interaction model are untouched: the projection resolves *only*
//! what a decode-only consumer cannot, and nothing else.
//!
//! A scalar `Transform` that does not cleanly resolve (ambiguous, errored, or
//! not-yet-resolvable) is left in place — the projection never fabricates a
//! value; the consumer renders its own unresolved floor there, exactly as it
//! would for any other unresolved binding.

use crate::canonical::JVal;
use crate::render::BindingSources;
use crate::render::bindings::{try_scalar_number, try_scalar_string};
use crate::wire::{
    Binding, BoxSpec, CalloutSpec, ChartAnnotation, ChartHandle, ChartRegion, ChartSeriesSpec,
    ChartSpec, DisclosureSpec, DividerSpec, DrawingHandle, DrawingSpec, ErrorBoundarySpec,
    FactSpec, FilterSpec, FormField, FormSpec, FragmentArg, FragmentDeclSpec, FragmentRefSpec,
    GridSpec, HeadingSpec, LabelValueRowSpec, LinkSpec, ListSpec, MarkdownSpec, MetricComparison,
    MetricSpec, ModalSpec, MountSpec, Node, NodeKind, ProgressSpec, RowAction, ScrollAreaSpec,
    SelectSpec, Shape, SplitPanelSpec, StaticRows, StaticValue, StepperSpec, SummaryListSpec,
    SwitchSpec, TabHeader, TableCitation, TabsSpec, TextSource, ToastSpec,
};

/// Project a resolved copy of `tree` against the live `sources` — the entry
/// point [`ClientSession::project_resolved`](crate::client::ClientSession::project_resolved)
/// encodes.
pub fn project_resolved(sources: &BindingSources, tree: &Node) -> Node {
    project_node(sources, tree, 1)
}

fn project_node(sources: &BindingSources, node: &Node, depth: usize) -> Node {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return node.clone();
    }
    Node {
        id: node.id.clone(),
        kind: project_kind(sources, &node.kind, depth),
        state: project_state(sources, &node.state, depth),
        style: node.style,
        accessibility: node.accessibility.clone(),
        // Phase 1112 - projected like every other content slot, so the resolved
        // tree a native surface reads carries the hint's TEXT, not its binding.
        tooltip: map_opt_text(sources, &node.tooltip),
        // Phase 1535 — carried through unresolved. The projection is what a
        // native surface DECODES; whether the node is present is decided by the
        // renderer that consumes it, and folding the answer in here would strip
        // a node from a tree that is also used for editing.
        visible: node.visible.clone(),
        fallback: node.fallback.clone(),
        // Phase 2883 — the node's kept members travel with it (WIRE_FORMAT 15.8).
        kept_members: node.kept_members.clone(),
    }
}

fn project_state(
    sources: &BindingSources,
    state: &crate::wire::StateBehaviour,
    depth: usize,
) -> crate::wire::StateBehaviour {
    crate::wire::StateBehaviour {
        on_loading: state
            .on_loading
            .as_ref()
            .map(|n| Box::new(project_node(sources, n, depth + 1))),
        on_empty: state
            .on_empty
            .as_ref()
            .map(|n| Box::new(project_node(sources, n, depth + 1))),
        on_error: state.on_error,
    }
}

/// Resolve a `TextSource::Bound(Transform)` to a literal; every other text source
/// (including `Bound` over a non-Transform binding) passes through unchanged.
fn map_text(sources: &BindingSources, text: &TextSource) -> TextSource {
    match text {
        // Phase 1534 - an `Expr` lowers to a literal exactly as a `Transform`
        // does: both derive an owned value the borrow-based `Resolution` cannot
        // carry, so the projection is where they resolve.
        TextSource::Bound(binding)
            if matches!(**binding, Binding::Transform { .. } | Binding::Expr { .. }) =>
        {
            TextSource::Literal(try_scalar_string(sources, binding).unwrap_or_default())
        }
        other => other.clone(),
    }
}

/// Phase 1120 - the recursive half of the `Tree` projection. Separate from the
/// arm because `TreeItem` is self-referential and the walk has to be too.
fn project_tree_item(
    sources: &BindingSources,
    item: &crate::wire::TreeItem,
    depth: usize,
) -> crate::wire::TreeItem {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return item.clone();
    }
    crate::wire::TreeItem {
        id: item.id.clone(),
        label: map_text(sources, &item.label),
        children: item
            .children
            .iter()
            .map(|c| project_tree_item(sources, c, depth + 1))
            .collect(),
        icon: item.icon.clone(),
    }
}

fn map_opt_text(sources: &BindingSources, text: &Option<TextSource>) -> Option<TextSource> {
    text.as_ref().map(|t| map_text(sources, t))
}

/// Resolve a numeric scalar-slot `Binding::Transform` to a `Static` number so the
/// consumer still applies the slot's format; a Transform that does not cleanly
/// resolve, and every non-Transform binding, passes through unchanged.
fn map_scalar_number(sources: &BindingSources, binding: &Binding) -> Binding {
    match binding {
        Binding::Transform { .. } | Binding::Expr { .. } => {
            match try_scalar_number(sources, binding) {
                Some(n) => Binding::Static {
                    value: StaticValue::Ast(JVal::Num(n)),
                },
                None => binding.clone(),
            }
        }
        other => other.clone(),
    }
}

fn map_opt_scalar_number(sources: &BindingSources, binding: &Option<Binding>) -> Option<Binding> {
    binding.as_ref().map(|b| map_scalar_number(sources, b))
}

fn project_children(sources: &BindingSources, nodes: &[Node], depth: usize) -> Vec<Node> {
    nodes
        .iter()
        .map(|n| project_node(sources, n, depth + 1))
        .collect()
}

fn project_kind(sources: &BindingSources, kind: &NodeKind, depth: usize) -> NodeKind {
    match kind {
        // ── Layout (recurse children; map headings) ──────────────────────────
        NodeKind::Box(spec) => NodeKind::Box(BoxSpec {
            children: project_children(sources, &spec.children, depth),
            heading: map_opt_text(sources, &spec.heading),
            layout: spec.layout.clone(),
            role: spec.role,
            // Phase 1473 — paged-medium declarations, not text: they project
            // through untouched, like every other non-TextSource slot.
            keep_together: spec.keep_together,
            break_before: spec.break_before,
            theme_scope: spec.theme_scope.clone(),
            key_bindings: spec.key_bindings.clone(),
        }),
        NodeKind::SplitPanel(spec) => NodeKind::SplitPanel(SplitPanelSpec {
            children: project_children(sources, &spec.children, depth),
            weight: spec.weight,
            weight_state_key: spec.weight_state_key.clone(),
            collapsed_state_key: spec.collapsed_state_key.clone(),
            min_weight: spec.min_weight,
            max_weight: spec.max_weight,
        }),
        NodeKind::Tabs(spec) => NodeKind::Tabs(TabsSpec {
            children: project_children(sources, &spec.children, depth),
            orientation: spec.orientation,
            active_index: spec.active_index.clone(),
            on_select: spec.on_select,
            tab_headers: spec.tab_headers.as_ref().map(|hs| {
                hs.iter()
                    .map(|h| TabHeader {
                        label: map_text(sources, &h.label),
                        icon: h.icon.clone(),
                        disabled: h.disabled.clone(),
                    })
                    .collect()
            }),
            tab_tags: spec.tab_tags.clone(),
            active_tag: spec.active_tag.clone(),
            on_select_tag: spec.on_select_tag,
        }),
        NodeKind::Stepper(spec) => NodeKind::Stepper(StepperSpec {
            active_step: spec.active_step.clone(),
            children: project_children(sources, &spec.children, depth),
            on_select: spec.on_select,
        }),
        NodeKind::SummaryList(spec) => NodeKind::SummaryList(SummaryListSpec {
            children: project_children(sources, &spec.children, depth),
            heading: map_opt_text(sources, &spec.heading),
        }),
        NodeKind::Disclosure(spec) => NodeKind::Disclosure(DisclosureSpec {
            children: project_children(sources, &spec.children, depth),
            default_open: spec.default_open,
            heading: map_text(sources, &spec.heading),
            open: spec.open.clone(),
            on_toggle: spec.on_toggle,
        }),
        NodeKind::Modal(spec) => NodeKind::Modal(ModalSpec {
            children: project_children(sources, &spec.children, depth),
            dismissable: spec.dismissable,
            open: spec.open.clone(),
            on_dismiss: spec.on_dismiss.clone(),
            heading: map_opt_text(sources, &spec.heading),
            modality: spec.modality,
            anchor: spec.anchor.clone(),
        }),
        NodeKind::ScrollArea(spec) => NodeKind::ScrollArea(ScrollAreaSpec {
            children: project_children(sources, &spec.children, depth),
            orientation: spec.orientation,
            max_height: spec.max_height,
            max_width: spec.max_width,
            follow_end: spec.follow_end,
        }),
        // ── Display (map scalar text / numeric slots) ────────────────────────
        NodeKind::Heading(spec) => NodeKind::Heading(HeadingSpec {
            level: spec.level,
            text: map_text(sources, &spec.text),
        }),
        NodeKind::Markdown(spec) => NodeKind::Markdown(MarkdownSpec {
            citations: spec
                .citations
                .iter()
                .map(|c| crate::wire::MarkdownCitation {
                    label: c.label.as_ref().map(|l| map_text(sources, l)),
                    name: c.name.clone(),
                    reference: c.reference.clone(),
                })
                .collect(),
            text: map_text(sources, &spec.text),
        }),
        NodeKind::Metric(spec) => NodeKind::Metric(MetricSpec {
            label: map_text(sources, &spec.label),
            value: map_scalar_number(sources, &spec.value),
            format: spec.format.clone(),
            trend: map_opt_scalar_number(sources, &spec.trend),
            trend_format: spec.trend_format.clone(),
            // Phase 867 — carried through UNRESOLVED, like `format`.
            // The projection resolves BINDINGS to literals; a polarity is a
            // static declaration about what the number means, not a value to
            // resolve, and the consuming surface still owes the composition
            // rule (§3.6.1). Projecting it away would hand a native surface a
            // trend it could only read one way.
            trend_polarity: spec.trend_polarity,
            comparisons: spec
                .comparisons
                .iter()
                .map(|c| MetricComparison {
                    label: map_text(sources, &c.label),
                    value: map_scalar_number(sources, &c.value),
                    format: c.format.clone(),
                    polarity: c.polarity,
                })
                .collect(),
            icon: spec.icon.clone(),
            subtext: map_opt_text(sources, &spec.subtext),
        }),
        NodeKind::Text(spec) => NodeKind::Text(crate::wire::TextSpec {
            text: map_text(sources, &spec.text),
        }),
        NodeKind::Badge(spec) => NodeKind::Badge(crate::wire::BadgeSpec {
            label: map_text(sources, &spec.label),
        }),
        // Sparkline.source is a float-sequence (collection) slot — left as-is.
        NodeKind::Sparkline(spec) => NodeKind::Sparkline(spec.clone()),
        NodeKind::Callout(spec) => NodeKind::Callout(CalloutSpec {
            body: map_text(sources, &spec.body),
            dismissable: spec.dismissable,
            heading: map_opt_text(sources, &spec.heading),
            icon: spec.icon.clone(),
            on_dismiss: spec.on_dismiss.clone(),
        }),
        NodeKind::Progress(spec) => NodeKind::Progress(ProgressSpec {
            fraction: spec.fraction.clone(),
            indeterminate: spec.indeterminate,
            label: map_opt_text(sources, &spec.label),
            caveat: map_opt_text(sources, &spec.caveat),
        }),
        NodeKind::Skeleton(spec) => NodeKind::Skeleton(spec.clone()),
        // Icon carries only scalar fields — no TextSource / scalar-number slot
        // to resolve.
        NodeKind::Icon(spec) => NodeKind::Icon(spec.clone()),
        NodeKind::Divider(spec) => NodeKind::Divider(DividerSpec {
            label: map_opt_text(sources, &spec.label),
            orientation: spec.orientation,
        }),
        NodeKind::LabelValueRow(spec) => NodeKind::LabelValueRow(LabelValueRowSpec {
            label: map_text(sources, &spec.label),
            value: map_scalar_number(sources, &spec.value),
            format: spec.format.clone(),
            help: map_opt_text(sources, &spec.help),
        }),
        NodeKind::Fact(spec) => NodeKind::Fact(FactSpec {
            label: map_text(sources, &spec.label),
            // Fact.value is a TextSource — a Bound(Transform) resolves here too.
            value: map_text(sources, &spec.value),
            help: map_opt_text(sources, &spec.help),
            icon: spec.icon.clone(),
            reference: spec.reference.clone(),
        }),
        NodeKind::Link(spec) => NodeKind::Link(LinkSpec {
            href: spec.href.clone(),
            label: map_text(sources, &spec.label),
            download: spec.download,
            rel: spec.rel.clone(),
            target: spec.target.clone(),
            protection: spec.protection,
        }),
        NodeKind::Image(spec) => NodeKind::Image(crate::wire::ImageSpec {
            alt: map_text(sources, &spec.alt),
            src: spec.src.clone(),
            variant: spec.variant,
            // Phase 1077/1079 — presentation tokens and the expansion
            // declaration carry no binding, so there is nothing to resolve.
            fit: spec.fit,
            aspect_ratio: spec.aspect_ratio,
            loading: spec.loading,
            // Phase 1078 — the caption IS a TextSource, so a `Bound` one
            // resolves here exactly as `alt` does.
            caption: map_opt_text(sources, &spec.caption),
            // Phase 1080 — each candidate's `src` is a Binding, left unresolved
            // for the same reason the primary `src` is: the render projection
            // hands a native surface the URL slot, not a fetched asset.
            src_set: spec.src_set.clone(),
            expandable: spec.expandable,
        }),
        // Phase 1076 — the label is the only TextSource on the record; `src`
        // and the variant's `poster` are Bindings, left as the primary `src` is.
        NodeKind::Media(spec) => NodeKind::Media(crate::wire::MediaSpec {
            src: spec.src.clone(),
            label: map_text(sources, &spec.label),
            controls: spec.controls,
            r#loop: spec.r#loop,
            kind: spec.kind.clone(),
            // Phase 1110 - a track's `label` IS a TextSource and reaches the
            // user agent's track menu, so a `Bound(Transform)` one resolves here
            // exactly as the media label does; `src` stays a Binding, left as
            // the primary `src` is. The AUTHORED order is preserved by mapping
            // in place rather than collecting through anything that reorders.
            tracks: spec
                .tracks
                .iter()
                .map(|t| crate::wire::TrackEntry {
                    kind: t.kind,
                    src: t.src.clone(),
                    src_lang: t.src_lang.clone(),
                    label: map_text(sources, &t.label),
                    default: t.default,
                })
                .collect(),
            transcript: map_opt_text(sources, &spec.transcript),
        }),
        // Phase 1111 - `title` is the only TextSource on the record; `src` is a
        // Binding, left as every other URL slot is.
        NodeKind::Embed(spec) => NodeKind::Embed(crate::wire::EmbedSpec {
            src: spec.src.clone(),
            src_doc: spec.src_doc.clone(),
            title: map_text(sources, &spec.title),
            aspect_ratio: spec.aspect_ratio,
            permissions: spec.permissions.clone(),
        }),
        // Phase 1120 - every row's `label` is a TextSource, at every depth, so
        // the projection recurses. A shallow map would hand a native surface
        // literal labels at the root and unresolved bindings one level down.
        NodeKind::Tree(spec) => NodeKind::Tree(crate::wire::TreeSpec {
            items: spec
                .items
                .iter()
                .map(|i| project_tree_item(sources, i, 1))
                .collect(),
            expanded_state_key: spec.expanded_state_key.clone(),
            selection_state_key: spec.selection_state_key.clone(),
            on_select: spec.on_select,
        }),
        NodeKind::List(spec) => NodeKind::List(ListSpec {
            items: spec.items.iter().map(|t| map_text(sources, t)).collect(),
            ordered: spec.ordered,
        }),
        NodeKind::Toast(spec) => NodeKind::Toast(ToastSpec {
            message: map_text(sources, &spec.message),
            open: spec.open.clone(),
            dismissable: spec.dismissable,
        }),
        NodeKind::CodeBlock(spec) => NodeKind::CodeBlock(spec.clone()),
        NodeKind::Math(spec) => NodeKind::Math(spec.clone()),
        NodeKind::Drawing(spec) => NodeKind::Drawing(DrawingSpec {
            view_box: spec.view_box.clone(),
            shapes: spec
                .shapes
                .iter()
                .map(|s| project_shape(sources, s, 1))
                .collect(),
            style: spec.style.clone(),
            title: map_opt_text(sources, &spec.title),
            description: map_opt_text(sources, &spec.description),
            handles: spec
                .handles
                .iter()
                .map(|h| DrawingHandle {
                    hit_radius: h.hit_radius,
                    id: h.id.clone(),
                    label: map_text(sources, &h.label),
                    step: h.step,
                    x: h.x,
                    x_bounds: h.x_bounds.clone(),
                    x_scale: h.x_scale.clone(),
                    x_state_key: h.x_state_key.clone(),
                    y: h.y,
                    y_bounds: h.y_bounds.clone(),
                    y_scale: h.y_scale.clone(),
                    y_state_key: h.y_state_key.clone(),
                })
                .collect(),
            manipulation: spec.manipulation.clone(),
        }),
        // ── Input (map labels / prompts) ─────────────────────────────────────
        NodeKind::Form(spec) => NodeKind::Form(FormSpec {
            fields: spec
                .fields
                .iter()
                .map(|f| FormField {
                    id: f.id.clone(),
                    kind: f.kind.clone(),
                    label: map_text(sources, &f.label),
                    required: f.required,
                    help: map_opt_text(sources, &f.help),
                    // The rule's `message` is a TextSource, but a source
                    // projection maps only the text a reader SEES; a constraint's
                    // prose is shown on violation, which this projection does not
                    // model. Carried through unchanged rather than silently mapped.
                    rule: f.rule.clone(),
                    affordance: f.affordance.clone(),
                    disabled: f.disabled.clone(),
                })
                .collect(),
            on_submit: spec.on_submit.clone(),
            submit_label: map_text(sources, &spec.submit_label),
            disabled: spec.disabled.clone(),
        }),
        NodeKind::Filters(specs) => NodeKind::Filters(
            specs
                .iter()
                .map(|f| FilterSpec {
                    kind: f.kind.clone(),
                    label: map_text(sources, &f.label),
                    name: f.name.clone(),
                    disabled: f.disabled.clone(),
                })
                .collect(),
        ),
        NodeKind::Button(spec) => NodeKind::Button(crate::wire::ButtonSpec {
            label: map_text(sources, &spec.label),
            on_click: spec.on_click.clone(),
            icon: spec.icon.clone(),
            disabled: spec.disabled.clone(),
            affordance: spec.affordance.clone(),
            menu: spec
                .menu
                .iter()
                .map(|item| crate::wire::ButtonMenuItem {
                    label: map_text(sources, &item.label),
                    ..item.clone()
                })
                .collect(),
        }),
        NodeKind::Toggle(spec) => NodeKind::Toggle(crate::wire::ToggleSpec {
            label: map_text(sources, &spec.label),
            value: spec.value.clone(),
            on_change: spec.on_change,
            disabled: spec.disabled.clone(),
            appearance: spec.appearance,
            affordance: spec.affordance.clone(),
        }),
        NodeKind::FileUpload(spec) => NodeKind::FileUpload(crate::wire::FileUploadSpec {
            accept: spec.accept.clone(),
            label: map_text(sources, &spec.label),
            multiple: spec.multiple,
            on_select: spec.on_select,
            disabled: spec.disabled.clone(),
            drop_target: spec.drop_target,
            accept_paste: spec.accept_paste,
            capture: spec.capture,
            destination: spec.destination.clone(),
            // Phase 1548 — the two declared ceilings are plain integers and
            // carry no bindable text; the projection is the identity on both.
            max_bytes: spec.max_bytes,
            max_files: spec.max_files,
        }),
        NodeKind::Select(spec) => NodeKind::Select(SelectSpec {
            label: map_text(sources, &spec.label),
            source: spec.source.clone(),
            value: spec.value.clone(),
            on_change: spec.on_change,
            placeholder: map_opt_text(sources, &spec.placeholder),
            disabled: spec.disabled.clone(),
            multiple: spec.multiple,
            values: spec.values.clone(),
            on_change_multi: spec.on_change_multi,
            affordance: spec.affordance.clone(),
            // Phase 2571 — option groups carry plain labels, no bindable text.
            groups: spec.groups.clone(),
        }),
        // ── Visualisation (map chrome text; collection sources left as-is) ───
        NodeKind::DataGrid(spec) => NodeKind::DataGrid(GridSpec {
            columns: spec.columns.clone(),
            editable: spec.editable,
            exportable: spec.exportable,
            // Phase 2750 — the edit record key, a state-key name: untouched.
            edit_op_key: spec.edit_op_key.clone(),
            transfer_in_key: spec.transfer_in_key.clone(),
            transfer_out_key: spec.transfer_out_key.clone(),
            source: spec.source.clone(),
            on_row_click: spec.on_row_click,
            row_key: spec.row_key,
            row_key_field: spec.row_key_field.clone(),
            // Phase 818 — a state-key name, not text; projects through untouched.
            sort_state_key: spec.sort_state_key.clone(),
            // Phase 861 / 862 / 863 / 934 — sort intent, paging, the edit
            // destination and the reorder flag are all declarations, not text;
            // this pass maps TextSource chrome only, so they project untouched.
            default_sort: spec.default_sort.clone(),
            page_size: spec.page_size,
            page_state_key: spec.page_state_key.clone(),
            edit_state_key: spec.edit_state_key.clone(),
            reorderable: spec.reorderable,
            static_rows: spec.static_rows.as_ref().map(|sr| StaticRows {
                headers: sr.headers.iter().map(|t| map_text(sources, t)).collect(),
                rows: sr
                    .rows
                    .iter()
                    .map(|r| r.iter().map(|t| map_text(sources, t)).collect())
                    .collect(),
                // Phase 801 — the sort declaration is not text, so it projects through
                // untouched (this pass maps TextSource chrome only).
                sortable: sr.sortable,
                default_sort: sr.default_sort.clone(),
                // Phase 2592 — a citation's label is text; the rest of it is not.
                citations: sr
                    .citations
                    .iter()
                    .map(|c| TableCitation {
                        label: c.label.as_ref().map(|t| map_text(sources, t)),
                        ..c.clone()
                    })
                    .collect(),
                // Phase 2549 (D105) — a row action's label is text; its action is not.
                row_action: sr.row_action.as_ref().map(|actions| {
                    actions
                        .iter()
                        .map(|ra| RowAction {
                            action: ra.action.clone(),
                            label: map_text(sources, &ra.label),
                        })
                        .collect()
                }),
            }),
            keep_rows_together: spec.keep_rows_together,
            repeat_header: spec.repeat_header,
            // Phase 1892 — a state-key name and an int binding, not text; both
            // project through untouched.
            window_state_key: spec.window_state_key.clone(),
            row_total: spec.row_total.clone(),
            parent_key_field: spec.parent_key_field.clone(),
            expanded_state_key: spec.expanded_state_key.clone(),
        }),
        NodeKind::Chart(spec) => NodeKind::Chart(ChartSpec {
            kind: spec.kind,
            source: spec.source.clone(),
            stacked: spec.stacked,
            x_field: spec.x_field.clone(),
            y_fields: spec.y_fields.clone(),
            title: map_opt_text(sources, &spec.title),
            value_format: spec.value_format.clone(),
            x_title: map_opt_text(sources, &spec.x_title),
            y_title: map_opt_text(sources, &spec.y_title),
            subtitle: spec
                .subtitle
                .as_deref()
                .map(|t| Box::new(map_text(sources, t))),
            // Phase 880 — a placement, not text; projects through untouched.
            legend_position: spec.legend_position,
            // Phase 881 — whether the values are written onto the picture.
            data_labels: spec.data_labels,
            // Phase 882 — a scale declaration, not text; projects through untouched.
            x_scale: spec.x_scale,
            // Phase 1490 — the data-addressed annotations. Their LABELS are text,
            // so they project through this pass like every other `TextSource`
            // chrome; the addresses are data coordinates and are untouched.
            annotations: spec.annotations.as_ref().map(|list| {
                list.iter()
                    .map(|a| match a {
                        ChartAnnotation::ReferenceLine { value, label } => {
                            ChartAnnotation::ReferenceLine {
                                value: *value,
                                label: map_opt_text(sources, label),
                            }
                        }
                        ChartAnnotation::EventMarker { at, label } => {
                            ChartAnnotation::EventMarker {
                                at: at.clone(),
                                label: map_opt_text(sources, label),
                            }
                        }
                        ChartAnnotation::RangeBand { range, label } => ChartAnnotation::RangeBand {
                            range: range.clone(),
                            label: map_opt_text(sources, label),
                        },
                        ChartAnnotation::ReferenceLineX { value, label } => {
                            ChartAnnotation::ReferenceLineX {
                                value: *value,
                                label: map_opt_text(sources, label),
                            }
                        }
                    })
                    .collect()
            }),
            // Phase 2655 — the colour scale is a declaration, not text; projects
            // through untouched.
            scale: spec.scale.clone(),
            // Phases 2809 / 2654 — column names and channel declarations, not
            // text; they project through untouched.
            withheld_field: spec.withheld_field.clone(),
            interval: spec.interval.clone(),
            size_field: spec.size_field.clone(),
            sort_by: spec.sort_by.clone(),
            path_field: spec.path_field.clone(),
            // Phase 2843 — the layout members: a declaration and a column name,
            // not text; they project through untouched.
            orientation: spec.orientation,
            facet_field: spec.facet_field.clone(),
            // Phase 2768 — a declaration, not text; it projects through untouched.
            exportable: spec.exportable,
            // Phase 3126 — a stated series' label and the right axis's title are text; the
            // rest of a series, and the other members, are declarations and column names.
            series: spec.series.as_ref().map(|series| {
                series
                    .iter()
                    .map(|s| ChartSeriesSpec {
                        label: map_opt_text(sources, &s.label),
                        ..s.clone()
                    })
                    .collect()
            }),
            normalized: spec.normalized,
            y2_title: spec
                .y2_title
                .as_deref()
                .map(|t| Box::new(map_text(sources, t))),
            y2_format: spec.y2_format.clone(),
            fact_field: spec.fact_field.clone(),
            // Phase 3127 — a donut's centre label is text; the rest are declarations.
            y_scale: spec.y_scale.clone(),
            y2_scale: spec.y2_scale.clone(),
            curve: spec.curve,
            markers: spec.markers,
            inner_radius: spec.inner_radius,
            centre_label: spec
                .centre_label
                .as_deref()
                .map(|t| Box::new(map_text(sources, t))),
            bin_end_field: spec.bin_end_field.clone(),
            // Phase 3128 — `State` keys and a flag, acted on by a live page. This host's page is
            // static: they project through untouched, and the whole axis is drawn.
            viewport_state_key: spec.viewport_state_key.clone(),
            brush_state_key: spec.brush_state_key.clone(),
            show_navigator: spec.show_navigator,
            // Phase 3130 — column names.
            outlier_field: spec.outlier_field.clone(),
            group_field: spec.group_field.clone(),
            // Phase 3131 — a region's label is text, written over it.
            regions: spec
                .regions
                .iter()
                .map(|region| ChartRegion {
                    label: map_opt_text(sources, &region.label),
                    ..region.clone()
                })
                .collect(),
            // Phase 2656 (D106) — six statistical and comparison chart kinds.
            series2: spec.series2.clone(),
            stages: spec.stages.clone(),
            funnel_base: spec.funnel_base,
            steps: spec.steps.clone(),
            mover_threshold: spec.mover_threshold,
            row_field: spec.row_field.clone(),
            column_field: spec.column_field.clone(),
            inertia: spec.inertia.clone(),
            // Phase 3129 — a handle's name is text, written beside the line it moves.
            handles: spec
                .handles
                .iter()
                .map(|h| ChartHandle {
                    label: map_text(sources, &h.label),
                    ..h.clone()
                })
                .collect(),
            on_point_click: spec.on_point_click,
        }),
        NodeKind::Map(spec) => NodeKind::Map(spec.clone()),
        // ── Structural (recurse subtrees) ────────────────────────────────────
        NodeKind::Custom(spec) => NodeKind::Custom(spec.clone()),
        NodeKind::ErrorBoundary(spec) => NodeKind::ErrorBoundary(ErrorBoundarySpec {
            child: Box::new(project_node(sources, &spec.child, depth + 1)),
            fallback: Box::new(project_node(sources, &spec.fallback, depth + 1)),
        }),
        NodeKind::Switch(spec) => NodeKind::Switch(SwitchSpec {
            on: spec.on.clone(),
            cases: spec
                .cases
                .iter()
                .map(|c| crate::wire::SwitchCase {
                    condition: c.condition.clone(),
                    child: project_node(sources, &c.child, depth + 1),
                })
                .collect(),
            default: Box::new(project_node(sources, &spec.default, depth + 1)),
            auto_advance_ms: spec.auto_advance_ms,
        }),
        NodeKind::FragmentDecl(spec) => NodeKind::FragmentDecl(FragmentDeclSpec {
            name: spec.name.clone(),
            body: Box::new(project_node(sources, &spec.body, depth + 1)),
            holes: spec.holes.clone(),
            effect: spec.effect.clone(),
        }),
        NodeKind::FragmentRef(spec) => NodeKind::FragmentRef(FragmentRefSpec {
            name: spec.name.clone(),
            args: spec
                .args
                .iter()
                .map(|(k, a)| (k.clone(), project_fragment_arg(sources, a, depth)))
                .collect(),
        }),
        NodeKind::Mount(spec) => NodeKind::Mount(MountSpec {
            scope_id: spec.scope_id.clone(),
            inputs: spec
                .inputs
                .iter()
                .map(|(k, a)| (k.clone(), project_fragment_arg(sources, a, depth)))
                .collect(),
            channel: spec.channel.clone(),
            capabilities: spec.capabilities.clone(),
            on_bubble: spec.on_bubble,
        }),
    }
}

fn project_fragment_arg(sources: &BindingSources, arg: &FragmentArg, depth: usize) -> FragmentArg {
    match arg {
        FragmentArg::Slot { tree } => FragmentArg::Slot {
            tree: Box::new(project_node(sources, tree, depth + 1)),
        },
        FragmentArg::Value(v) => FragmentArg::Value(v.clone()),
    }
}

fn project_shape(sources: &BindingSources, shape: &Shape, depth: usize) -> Shape {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return shape.clone();
    }
    match shape {
        Shape::Group { children, style } => Shape::Group {
            children: children
                .iter()
                .map(|c| project_shape(sources, c, depth + 1))
                .collect(),
            style: style.clone(),
        },
        Shape::Label { x, y, text, style } => Shape::Label {
            x: *x,
            y: *y,
            text: map_text(sources, text),
            style: style.clone(),
        },
        other => other.clone(),
    }
}
