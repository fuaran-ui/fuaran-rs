//! The `Binding.State` SEEDING pass — `WIRE_FORMAT.md` §24.4.
//!
//! §24.1 says what a declared default resolves to *for the reader that carries
//! it*. §24.4 says what it means for every OTHER reader of the same slot: a
//! `Binding.State` carrying a `defaultValue` DECLARES the value of its slot, so
//! a grid bound to `$state.members` and carrying the rows, beside a badge whose
//! `Transform` derives over the same key and carries nothing, read the same
//! rows.
//!
//! It is a RENDER-parity obligation, not a codec one (§24.6): the bytes
//! round-trip identically with or without the rule, which is exactly why no
//! codec family catches a host that has not adopted it.
//!
//! The five rules, ported from the SPECIFICATION rather than from either
//! reference implementation, each answering a question two readers of one key
//! raise that one does not:
//!
//! 1. **Who declares** — any `Binding.State` with a PRESENT, slot-readable
//!    `defaultValue`, in any binding slot. There is no separate declaration form
//!    and no new namespace.
//! 2. **Precedence: host value > written value > seed.** A seed is the value of
//!    a slot before anything else has said anything, never an override. It is
//!    laid UNDER `BindingSources::state`, so a host value and a `set_state`
//!    write both win.
//! 3. **Order-independence** — seeding happens over the WHOLE tree before any
//!    binding resolves, so a badge that appears before the grid declaring the
//!    rows is not a special case.
//! 4. **Two declarations of one key** — a disagreement is `FUARAN106` (a
//!    validator concern, not this module's), but a renderer must still be
//!    deterministic and takes the FIRST declaration in canonical wire tree
//!    order. An EMPTY declaration declares nothing: it is the value an unseeded
//!    slot already has.
//! 5. **A host-reserved key is never seeded** — a seed is a tree-originated
//!    write, and §12's reserved `host.` namespace refuses those on every path.
//!    Such a declaration still resolves for its OWN reader exactly as §24.1
//!    says, because the reader's own `default_value` is what `resolve` falls
//!    back to; it simply fills nothing for anyone else.
//!
//! ## Direct typed `&Node` walk (Phase 3064)
//!
//! Walks the decoded `&Node` tree directly with zero JSON encode/parse/decode
//! round-trips. Every `Node`, `NodeKind` spec, record, and union variant is
//! destructured exhaustively (no `..` field rest patterns and no `_ =>` enum
//! wildcard arms), so any future IDL field or variant added to `generated.rs`
//! fails compilation here until placed in its canonical wire member order
//! (UTF-16 code-unit field order).
//!
//! Two structural properties already established at decode time (`Phases 2945,
//! 2960, 3290`) come for free from `&Node`:
//!
//! * **Literal JSON positions hold no `Binding::State`.** `CustomSpec::props`,
//!   `Action::SetState::value`, `Action::Notify::payload`, `Action::AiTool::args`,
//!   `I18nArg::Literal`, and `Node::kept_members` are `JVal` data and are never
//!   entered.
//! * **Unreadable defaults have `default_declared == false`.** The decoder's
//!   slot reader sets `default_declared = true` only when the slot accepted the
//!   declared `defaultValue` (unwrapping any `Static` envelope at decode).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use crate::canonical::JVal;
use crate::render::BindingSources;
use crate::wire::{
    Accessibility, Action, BadgeSpec, Binding, BoxSpec, ButtonMenuItem, ButtonSpec, CalloutSpec,
    CellKindErased, ChartAnnotation, ChartHandle, ChartRegion, ChartSeriesSpec, ChartSpec,
    CodeBlockSpec, ColumnErased, CompareRule, CustomSpec, DataSource, DisclosureSpec, DividerSpec,
    DrawStyle, DrawingHandle, DrawingSpec, EmbedSpec, ErrorBoundarySpec, FactSpec, FieldRule,
    FileUploadSpec, FilterSpec, FormField, FormFieldKind, FormSpec, FragmentArg, FragmentDeclSpec,
    FragmentRefSpec, GridSpec, HeadingSpec, I18nArg, IconSpec, ImageSpec, KeyBinding,
    LabelValueRowSpec, LinkSpec, ListSpec, MapMarker, MapSpec, MarkdownCitation, MarkdownSpec,
    MathSpec, MediaKind, MediaSpec, MetricComparison, MetricSpec, ModalSpec, MountSpec, Node,
    NodeKind, ProgressSpec, Row, RowAction, ScrollAreaSpec, SelectOption, SelectSpec, Shape,
    SkeletonSpec, SparklineSpec, SplitPanelSpec, SrcSetEntry, StateBehaviour, StaticRows,
    StaticValue, StepperSpec, SummaryListSpec, SwitchCase, SwitchCondition, SwitchSpec, TabHeader,
    TableCitation, TabsSpec, TextSource, TextSpec, ToastSpec, ToggleSpec, TrackEntry,
    TransformParam, TransformSource, TreeItem, TreeSpec,
};

/// The HOST-OWNED state namespace (§12). A tree-originated write naming one of
/// these keys is refused, so a tree-originated SEED naming one must be too.
pub const HOST_RESERVED_STATE_PREFIX: &str = "host.";

/// The value each `$state.<key>` slot carries before anything else has said
/// anything — rule 1 filtered by rules 4 and 5.
///
/// Empty when the tree declares nothing.
pub fn collect_state_seeds(tree: &Node) -> HashMap<String, JVal> {
    let mut seeds = HashMap::new();
    walk_node(tree, &mut seeds);
    seeds
}

/// Lay a tree's seeds UNDER a caller's own binding sources (rule 2: the caller
/// wins every key it names).
///
/// Returns the caller's own sources BORROWED when the tree declares nothing, so
/// an unseeded tree costs no clone.
pub fn with_state_seeds<'a>(tree: &Node, sources: &'a BindingSources) -> Cow<'a, BindingSources> {
    let seeds = collect_state_seeds(tree);
    if seeds.is_empty() || seeds.keys().all(|k| sources.state.contains_key(k)) {
        return Cow::Borrowed(sources);
    }
    let mut seeded = sources.clone();
    for (key, value) in seeds {
        seeded.state.entry(key).or_insert(value);
    }
    Cow::Owned(seeded)
}

/// Lay pre-collected `seeds` UNDER `sources` (used by `ClientSession`'s
/// per-tree seed cache so repeated renders/queries over an unchanged tree skip
/// re-walking `&Node`).
pub(crate) fn apply_cached_state_seeds<'a>(
    seeds: &HashMap<String, JVal>,
    sources: &'a BindingSources,
) -> Cow<'a, BindingSources> {
    if seeds.is_empty() {
        return Cow::Borrowed(sources);
    }
    if seeds.keys().all(|k| sources.state.contains_key(k)) {
        return Cow::Borrowed(sources);
    }
    let mut seeded = sources.clone();
    for (key, value) in seeds {
        if !seeded.state.contains_key(key) {
            seeded.state.insert(key.clone(), value.clone());
        }
    }
    Cow::Owned(seeded)
}

#[inline]
fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn walk_sorted_map<V>(entries: &[(String, V)], mut visit: impl FnMut(&V)) {
    match entries {
        [] => {}
        [(_, v)] => visit(v),
        [a, b] => {
            if utf16_cmp(&a.0, &b.0) != Ordering::Greater {
                visit(&a.1);
                visit(&b.1);
            } else {
                visit(&b.1);
                visit(&a.1);
            }
        }
        many => {
            let mut order: Vec<usize> = (0..many.len()).collect();
            order.sort_by(|&i, &j| utf16_cmp(&many[i].0, &many[j].0));
            for idx in order {
                visit(&many[idx].1);
            }
        }
    }
}

fn walk_node(node: &Node, seeds: &mut HashMap<String, JVal>) {
    let Node {
        id: _,
        kind,
        accessibility,
        fallback,
        kept_members: _,
        state,
        style: _,
        tooltip,
        visible,
    } = node;
    // Canonical wire member order on Node:
    // "accessibility" < "fallback" < "id" < "kind" < "state" < "style" < "tooltip" < "visible"
    if let Some(a) = accessibility {
        walk_accessibility(a, seeds);
    }
    if let Some(fb) = fallback {
        walk_node(fb, seeds);
    }
    walk_node_kind(kind, seeds);
    walk_state_behaviour(state, seeds);
    if let Some(tt) = tooltip {
        walk_text_source(tt, seeds);
    }
    if let Some(vis) = visible {
        walk_binding(vis, seeds);
    }
}

fn walk_accessibility(a: &Accessibility, seeds: &mut HashMap<String, JVal>) {
    let Accessibility {
        described_by: _,
        hidden,
        label,
        labelled_by: _,
        live_region: _,
        role: _,
        speak,
    } = a;
    // "describedBy" < "hidden" < "label" < "labelledBy" < "liveRegion" < "role" < "speak"
    if let Some(h) = hidden {
        walk_binding(h, seeds);
    }
    if let Some(l) = label {
        walk_binding(l, seeds);
    }
    if let Some(sp) = speak {
        walk_text_source(sp, seeds);
    }
}

fn walk_state_behaviour(s: &StateBehaviour, seeds: &mut HashMap<String, JVal>) {
    let StateBehaviour {
        on_empty,
        on_error: _,
        on_loading,
    } = s;
    // "onEmpty" < "onError" < "onLoading"
    if let Some(n) = on_empty {
        walk_node(n, seeds);
    }
    if let Some(n) = on_loading {
        walk_node(n, seeds);
    }
}

fn walk_node_kind(kind: &NodeKind, seeds: &mut HashMap<String, JVal>) {
    match kind {
        NodeKind::Badge(BadgeSpec { label }) => walk_text_source(label, seeds),
        NodeKind::Box(BoxSpec {
            children,
            heading,
            layout: _,
            role: _,
            keep_together: _,
            break_before: _,
            theme_scope: _,
            key_bindings,
        }) => {
            // "breakBefore" < "children" < "heading" < "keepTogether" < "keyBindings" < "layout" < "role" < "themeScope"
            for child in children {
                walk_node(child, seeds);
            }
            if let Some(h) = heading {
                walk_text_source(h, seeds);
            }
            for KeyBinding { action, key: _ } in key_bindings {
                walk_action(action, seeds);
            }
        }
        NodeKind::Button(ButtonSpec {
            label,
            on_click,
            icon: _,
            disabled,
            affordance: _,
            menu,
        }) => {
            // "affordance" < "disabled" < "icon" < "label" < "menu" < "onClick"
            if let Some(d) = disabled {
                walk_binding(d, seeds);
            }
            walk_text_source(label, seeds);
            for ButtonMenuItem {
                action,
                disabled: _,
                icon: _,
                label: item_label,
                tone: _,
            } in menu
            {
                // "action" < "disabled" < "icon" < "label" < "tone"
                walk_action(action, seeds);
                walk_text_source(item_label, seeds);
            }
            if let Some(a) = on_click {
                walk_action(a, seeds);
            }
        }
        NodeKind::Callout(CalloutSpec {
            body,
            dismissable: _,
            heading,
            icon: _,
            on_dismiss,
        }) => {
            // "body" < "dismissable" < "heading" < "icon" < "onDismiss"
            walk_text_source(body, seeds);
            if let Some(h) = heading {
                walk_text_source(h, seeds);
            }
            if let Some(a) = on_dismiss {
                walk_action(a, seeds);
            }
        }
        NodeKind::Chart(ChartSpec {
            kind: _,
            source,
            stacked: _,
            x_field: _,
            y_fields: _,
            title,
            value_format: _,
            x_title,
            y_title,
            subtitle,
            legend_position: _,
            data_labels: _,
            x_scale: _,
            annotations,
            scale: _,
            withheld_field: _,
            interval: _,
            size_field: _,
            sort_by: _,
            path_field: _,
            orientation: _,
            facet_field: _,
            exportable: _,
            series,
            normalized: _,
            y2_title,
            y2_format: _,
            fact_field: _,
            y_scale: _,
            y2_scale: _,
            curve: _,
            markers: _,
            inner_radius: _,
            centre_label,
            bin_end_field: _,
            viewport_state_key: _,
            brush_state_key: _,
            show_navigator: _,
            handles,
            outlier_field: _,
            group_field: _,
            regions,
            series2: _,
            stages: _,
            funnel_base: _,
            steps: _,
            mover_threshold: _,
            row_field: _,
            column_field: _,
            inertia: _,
            on_point_click: _,
        }) => {
            // "annotations" < "centreLabel" < "handles" < "regions" < "series" < "source"
            // < "subtitle" < "title" < "xTitle" < "y2Title" < "yTitle"
            if let Some(anns) = annotations {
                for ann in anns {
                    let label = match ann {
                        ChartAnnotation::ReferenceLine { value: _, label }
                        | ChartAnnotation::EventMarker { at: _, label }
                        | ChartAnnotation::RangeBand { range: _, label }
                        | ChartAnnotation::ReferenceLineX { value: _, label } => label,
                    };
                    if let Some(l) = label {
                        walk_text_source(l, seeds);
                    }
                }
            }
            if let Some(cl) = centre_label {
                walk_text_source(cl, seeds);
            }
            for ChartHandle {
                label,
                moves: _,
                state_key: _,
                step: _,
            } in handles
            {
                walk_text_source(label, seeds);
            }
            for ChartRegion {
                key: _,
                outline: _,
                label,
                label_at: _,
            } in regions
            {
                if let Some(l) = label {
                    walk_text_source(l, seeds);
                }
            }
            if let Some(ser) = series {
                for ChartSeriesSpec {
                    field: _,
                    label,
                    kind: _,
                    axis: _,
                    stack_group: _,
                    interval: _,
                    role: _,
                    fact_field: _,
                } in ser
                {
                    if let Some(l) = label {
                        walk_text_source(l, seeds);
                    }
                }
            }
            walk_binding(source, seeds);
            if let Some(st) = subtitle {
                walk_text_source(st, seeds);
            }
            if let Some(t) = title {
                walk_text_source(t, seeds);
            }
            if let Some(xt) = x_title {
                walk_text_source(xt, seeds);
            }
            if let Some(y2t) = y2_title {
                walk_text_source(y2t, seeds);
            }
            if let Some(yt) = y_title {
                walk_text_source(yt, seeds);
            }
        }
        NodeKind::CodeBlock(CodeBlockSpec {
            code: _,
            copyable: _,
            highlight_lines: _,
            language: _,
            line_numbers: _,
        }) => {}
        NodeKind::Custom(CustomSpec {
            module_id: _,
            component_id: _,
            props: _,
            content_hash: _,
            exposed_node_ids: _,
        }) => {}
        NodeKind::DataGrid(GridSpec {
            columns,
            editable: _,
            row_key: _,
            row_key_field: _,
            sort_state_key: _,
            page_size: _,
            page_state_key: _,
            default_sort: _,
            edit_state_key: _,
            edit_op_key: _,
            reorderable: _,
            transfer_in_key: _,
            transfer_out_key: _,
            keep_rows_together: _,
            repeat_header: _,
            exportable: _,
            window_state_key: _,
            row_total,
            source,
            static_rows,
            on_row_click: _,
            parent_key_field: _,
            expanded_state_key: _,
        }) => {
            // "columns" < "rowTotal" < "source" < "staticRows"
            for ColumnErased {
                field: _,
                sortable: _,
                editable: _,
                format: _,
                kind,
                label: _,
                value: _,
                width: _,
            } in columns
            {
                match kind {
                    CellKindErased::Button { label, .. } => walk_text_source(label, seeds),
                    CellKindErased::ButtonGroup { buttons } => {
                        for item in buttons {
                            walk_text_source(&item.label, seeds);
                        }
                    }
                    CellKindErased::Text
                    | CellKindErased::Numeric
                    | CellKindErased::Date
                    | CellKindErased::Editable
                    | CellKindErased::Checkbox
                    | CellKindErased::Link
                    | CellKindErased::Pill
                    | CellKindErased::TonedPill { .. }
                    | CellKindErased::Progress
                    | CellKindErased::Custom => {}
                }
            }
            if let Some(rt) = row_total {
                walk_binding(rt, seeds);
            }
            walk_binding(source, seeds);
            if let Some(StaticRows {
                citations,
                default_sort: _,
                headers,
                row_action,
                rows,
                sortable: _,
            }) = static_rows
            {
                // "citations" < "defaultSort" < "headers" < "rowAction" < "rows" < "sortable"
                for TableCitation {
                    column: _,
                    label,
                    reference: _,
                    row: _,
                } in citations
                {
                    if let Some(l) = label {
                        walk_text_source(l, seeds);
                    }
                }
                for h in headers {
                    walk_text_source(h, seeds);
                }
                if let Some(actions) = row_action {
                    for RowAction { action, label } in actions {
                        // "action" < "label"
                        walk_action(action, seeds);
                        walk_text_source(label, seeds);
                    }
                }
                for row in rows {
                    for cell in row {
                        walk_text_source(cell, seeds);
                    }
                }
            }
        }
        NodeKind::Disclosure(DisclosureSpec {
            children,
            default_open: _,
            heading,
            on_toggle: _,
            open,
        }) => {
            // "children" < "defaultOpen" < "heading" < "onToggle" < "open"
            for child in children {
                walk_node(child, seeds);
            }
            walk_text_source(heading, seeds);
            walk_binding(open, seeds);
        }
        NodeKind::Divider(DividerSpec {
            label,
            orientation: _,
        }) => {
            if let Some(l) = label {
                walk_text_source(l, seeds);
            }
        }
        NodeKind::Drawing(DrawingSpec {
            description,
            handles,
            manipulation: _,
            shapes,
            style,
            title,
            view_box: _,
        }) => {
            // "description" < "handles" < "manipulation" < "shapes" < "style" < "title" < "viewBox"
            if let Some(d) = description {
                walk_text_source(d, seeds);
            }
            for DrawingHandle {
                hit_radius: _,
                id: _,
                label,
                step: _,
                x: _,
                x_bounds: _,
                x_scale: _,
                x_state_key: _,
                y: _,
                y_bounds: _,
                y_scale: _,
                y_state_key: _,
            } in handles
            {
                walk_text_source(label, seeds);
            }
            for sh in shapes {
                walk_shape(sh, seeds);
            }
            walk_draw_style(style, seeds);
            if let Some(t) = title {
                walk_text_source(t, seeds);
            }
        }
        NodeKind::Embed(EmbedSpec {
            aspect_ratio: _,
            permissions: _,
            src,
            src_doc: _,
            title,
        }) => {
            // "aspectRatio" < "permissions" < "src" < "srcDoc" < "title"
            if let Some(s) = src {
                walk_binding(s, seeds);
            }
            walk_text_source(title, seeds);
        }
        NodeKind::ErrorBoundary(ErrorBoundarySpec { child, fallback }) => {
            // "child" < "fallback"
            walk_node(child, seeds);
            walk_node(fallback, seeds);
        }
        NodeKind::Fact(FactSpec {
            help,
            icon: _,
            label,
            value,
            reference: _,
        }) => {
            // "help" < "icon" < "label" < "reference" < "value"
            if let Some(h) = help {
                walk_text_source(h, seeds);
            }
            walk_text_source(label, seeds);
            walk_text_source(value, seeds);
        }
        NodeKind::FileUpload(FileUploadSpec {
            accept: _,
            label,
            multiple: _,
            on_select: _,
            disabled,
            accept_paste: _,
            drop_target: _,
            capture: _,
            destination: _,
            max_bytes: _,
            max_files: _,
        }) => {
            // "disabled" < "label"
            if let Some(d) = disabled {
                walk_binding(d, seeds);
            }
            walk_text_source(label, seeds);
        }
        NodeKind::Filters(items) => {
            for FilterSpec {
                kind,
                label,
                name: _,
                disabled,
            } in items
            {
                // "disabled" < "kind" < "label" < "name"
                if let Some(d) = disabled {
                    walk_binding(d, seeds);
                }
                walk_form_field_kind(None, kind, seeds);
                walk_text_source(label, seeds);
            }
        }
        NodeKind::Form(FormSpec {
            fields,
            on_submit,
            submit_label,
            disabled,
        }) => {
            // "disabled" < "fields" < "onSubmit" < "submitLabel"
            if let Some(d) = disabled {
                walk_binding(d, seeds);
            }
            for ff in fields {
                walk_form_field(ff, seeds);
            }
            walk_action(on_submit, seeds);
            walk_text_source(submit_label, seeds);
        }
        NodeKind::FragmentDecl(FragmentDeclSpec {
            body,
            name: _,
            holes: _,
            effect: _,
        }) => walk_node(body, seeds),
        NodeKind::FragmentRef(FragmentRefSpec { name: _, args }) => {
            walk_sorted_map(args, |arg| match arg {
                FragmentArg::Value(_) => {}
                FragmentArg::Slot { tree } => walk_node(tree, seeds),
            });
        }
        NodeKind::Heading(HeadingSpec { level: _, text }) => walk_text_source(text, seeds),
        NodeKind::Icon(IconSpec {
            icon: _,
            size: _,
            label: _,
        }) => {}
        NodeKind::Image(ImageSpec {
            alt,
            src,
            variant: _,
            fit: _,
            aspect_ratio: _,
            loading: _,
            src_set,
            expandable: _,
            caption,
        }) => {
            // "alt" < "aspectRatio" < "caption" < "expandable" < "fit" < "loading" < "src" < "srcSet" < "variant"
            walk_text_source(alt, seeds);
            if let Some(c) = caption {
                walk_text_source(c, seeds);
            }
            walk_binding(src, seeds);
            for SrcSetEntry { src, width: _ } in src_set {
                walk_binding(src, seeds);
            }
        }
        NodeKind::LabelValueRow(LabelValueRowSpec {
            format: _,
            label,
            value,
            help,
        }) => {
            // "format" < "help" < "label" < "value"
            if let Some(h) = help {
                walk_text_source(h, seeds);
            }
            walk_text_source(label, seeds);
            walk_binding(value, seeds);
        }
        NodeKind::Link(LinkSpec {
            href,
            label,
            download: _,
            rel: _,
            target: _,
            protection: _,
        }) => {
            // "download" < "href" < "label" < ...
            walk_binding(href, seeds);
            walk_text_source(label, seeds);
        }
        NodeKind::List(ListSpec { items, ordered: _ }) => {
            for item in items {
                walk_text_source(item, seeds);
            }
        }
        NodeKind::Map(MapSpec {
            centre_latitude: _,
            centre_longitude: _,
            source,
            zoom: _,
            on_marker_click: _,
        }) => walk_binding(source, seeds),
        NodeKind::Markdown(MarkdownSpec { citations, text }) => {
            // "citations" < "text"
            for MarkdownCitation {
                label,
                name: _,
                reference: _,
            } in citations
            {
                if let Some(l) = label {
                    walk_text_source(l, seeds);
                }
            }
            walk_text_source(text, seeds);
        }
        NodeKind::Math(MathSpec {
            source: _,
            display: _,
        }) => {}
        NodeKind::Media(MediaSpec {
            controls: _,
            kind,
            label,
            r#loop: _,
            src,
            tracks,
            transcript,
        }) => {
            // "controls" < "kind" < "label" < "loop" < "src" < "tracks" < "transcript"
            match kind {
                MediaKind::Video {
                    autoplay: _,
                    poster,
                } => {
                    if let Some(p) = poster {
                        walk_binding(p, seeds);
                    }
                }
                MediaKind::Audio => {}
            }
            walk_text_source(label, seeds);
            walk_binding(src, seeds);
            for TrackEntry {
                default: _,
                kind: _,
                label,
                src,
                src_lang: _,
            } in tracks
            {
                // "default" < "kind" < "label" < "src" < "srcLang"
                walk_text_source(label, seeds);
                walk_binding(src, seeds);
            }
            if let Some(tr) = transcript {
                walk_text_source(tr, seeds);
            }
        }
        NodeKind::Metric(MetricSpec {
            label,
            value,
            format: _,
            trend,
            trend_format: _,
            trend_polarity: _,
            comparisons,
            icon: _,
            subtext,
        }) => {
            // "comparisons" < "format" < "icon" < "label" < "subtext" < "trend" < ... < "value"
            for MetricComparison {
                label,
                value,
                format: _,
                polarity: _,
            } in comparisons
            {
                // "format" < "label" < "polarity" < "value"
                walk_text_source(label, seeds);
                walk_binding(value, seeds);
            }
            walk_text_source(label, seeds);
            if let Some(st) = subtext {
                walk_text_source(st, seeds);
            }
            if let Some(tr) = trend {
                walk_binding(tr, seeds);
            }
            walk_binding(value, seeds);
        }
        NodeKind::Modal(ModalSpec {
            children,
            dismissable: _,
            on_dismiss,
            open,
            heading,
            modality: _,
            anchor: _,
        }) => {
            // "anchor" < "children" < "dismissable" < "heading" < "modality" < "onDismiss" < "open"
            for child in children {
                walk_node(child, seeds);
            }
            if let Some(h) = heading {
                walk_text_source(h, seeds);
            }
            if let Some(od) = on_dismiss {
                walk_action(od, seeds);
            }
            walk_binding(open, seeds);
        }
        NodeKind::Mount(MountSpec {
            capabilities: _,
            channel: _,
            inputs,
            on_bubble: _,
            scope_id: _,
        }) => {
            walk_sorted_map(inputs, |arg| match arg {
                FragmentArg::Value(_) => {}
                FragmentArg::Slot { tree } => walk_node(tree, seeds),
            });
        }
        NodeKind::Progress(ProgressSpec {
            fraction,
            indeterminate: _,
            label,
            caveat,
        }) => {
            // "caveat" < "fraction" < "indeterminate" < "label"
            if let Some(c) = caveat {
                walk_text_source(c, seeds);
            }
            walk_binding(fraction, seeds);
            if let Some(l) = label {
                walk_text_source(l, seeds);
            }
        }
        NodeKind::ScrollArea(ScrollAreaSpec {
            children,
            orientation: _,
            max_height: _,
            max_width: _,
            follow_end: _,
        }) => {
            for child in children {
                walk_node(child, seeds);
            }
        }
        NodeKind::Select(SelectSpec {
            label,
            on_change: _,
            on_change_multi: _,
            source,
            value,
            placeholder,
            disabled,
            multiple: _,
            values,
            affordance: _,
            groups: _,
        }) => {
            // "affordance" < "disabled" < "groups" < "label" < "multiple" < "onChange" < "onChangeMulti"
            // < "placeholder" < "source" < "value" < "values"
            if let Some(d) = disabled {
                walk_binding(d, seeds);
            }
            walk_text_source(label, seeds);
            if let Some(ph) = placeholder {
                walk_text_source(ph, seeds);
            }
            walk_binding(source, seeds);
            if let Some(v) = value {
                walk_binding(v, seeds);
            }
            if let Some(vs) = values {
                walk_binding(vs, seeds);
            }
        }
        NodeKind::Skeleton(SkeletonSpec { rows: _ }) => {}
        NodeKind::Sparkline(SparklineSpec { source }) => walk_binding(source, seeds),
        NodeKind::SplitPanel(SplitPanelSpec {
            children,
            weight: _,
            weight_state_key: _,
            collapsed_state_key: _,
            min_weight: _,
            max_weight: _,
        }) => {
            for child in children {
                walk_node(child, seeds);
            }
        }
        NodeKind::Stepper(StepperSpec {
            active_step,
            children,
            on_select: _,
        }) => {
            // "activeStep" < "children" < "onSelect"
            walk_binding(active_step, seeds);
            for child in children {
                walk_node(child, seeds);
            }
        }
        NodeKind::SummaryList(SummaryListSpec { children, heading }) => {
            // "children" < "heading"
            for child in children {
                walk_node(child, seeds);
            }
            if let Some(h) = heading {
                walk_text_source(h, seeds);
            }
        }
        NodeKind::Switch(SwitchSpec {
            auto_advance_ms: _,
            cases,
            default,
            on,
        }) => {
            // "autoAdvanceMs" < "cases" < "default" < "on"/"stateKey"
            for SwitchCase { child, condition } in cases {
                // "child" < "match"/"when"
                walk_node(child, seeds);
                match condition {
                    SwitchCondition::Match(_) => {}
                    SwitchCondition::When(b) => walk_binding(b, seeds),
                }
            }
            walk_node(default, seeds);
            walk_binding(on, seeds);
        }
        NodeKind::Tabs(TabsSpec {
            active_index,
            children,
            orientation: _,
            on_select: _,
            on_select_tag: _,
            tab_headers,
            tab_tags: _,
            active_tag,
        }) => {
            // "activeIndex" < "activeTag" < "children" < ... < "tabHeaders" < "tabTags"
            walk_binding(active_index, seeds);
            if let Some(at) = active_tag {
                walk_binding(at, seeds);
            }
            for child in children {
                walk_node(child, seeds);
            }
            if let Some(headers) = tab_headers {
                for TabHeader {
                    label,
                    icon: _,
                    disabled,
                } in headers
                {
                    // "disabled" < "icon" < "label"
                    if let Some(d) = disabled {
                        walk_binding(d, seeds);
                    }
                    walk_text_source(label, seeds);
                }
            }
        }
        NodeKind::Text(TextSpec { text }) => walk_text_source(text, seeds),
        NodeKind::Toast(ToastSpec {
            dismissable: _,
            message,
            open,
        }) => {
            // "dismissable" < "message" < "open"
            walk_text_source(message, seeds);
            walk_binding(open, seeds);
        }
        NodeKind::Toggle(ToggleSpec {
            label,
            value,
            on_change: _,
            disabled,
            appearance: _,
            affordance: _,
        }) => {
            // "affordance" < "appearance" < "disabled" < "label" < "onChange" < "value"
            if let Some(d) = disabled {
                walk_binding(d, seeds);
            }
            walk_text_source(label, seeds);
            walk_binding(value, seeds);
        }
        NodeKind::Tree(TreeSpec {
            expanded_state_key: _,
            items,
            on_select: _,
            selection_state_key: _,
        }) => {
            for item in items {
                walk_tree_item(item, seeds);
            }
        }
    }
}

fn walk_tree_item(item: &TreeItem, seeds: &mut HashMap<String, JVal>) {
    let TreeItem {
        children,
        icon: _,
        id: _,
        label,
    } = item;
    // "children" < "icon" < "id" < "label"
    for child in children {
        walk_tree_item(child, seeds);
    }
    walk_text_source(label, seeds);
}

fn walk_shape(sh: &Shape, seeds: &mut HashMap<String, JVal>) {
    match sh {
        Shape::Group { children, style } => {
            // "children" < "style"
            for child in children {
                walk_shape(child, seeds);
            }
            walk_draw_style(style, seeds);
        }
        Shape::Label {
            x: _,
            y: _,
            text,
            style,
        } => {
            // "style" < "text" < "x" < "y"
            walk_draw_style(style, seeds);
            walk_text_source(text, seeds);
        }
        Shape::Rectangle {
            x: _,
            y: _,
            width: _,
            height: _,
            corner_radius: _,
            style,
        }
        | Shape::Line {
            x1: _,
            y1: _,
            x2: _,
            y2: _,
            style,
        }
        | Shape::Polyline { points: _, style }
        | Shape::Polygon { points: _, style }
        | Shape::Curve { commands: _, style }
        | Shape::Circle {
            cx: _,
            cy: _,
            r: _,
            style,
        }
        | Shape::Ellipse {
            cx: _,
            cy: _,
            rx: _,
            ry: _,
            style,
        } => walk_draw_style(style, seeds),
    }
}

fn walk_draw_style(style: &DrawStyle, seeds: &mut HashMap<String, JVal>) {
    let DrawStyle {
        emphasis: _,
        fact_id: _,
        fill,
        font_family: _,
        font_size: _,
        mark_id: _,
        opacity,
        rotation: _,
        stroke,
        stroke_dash: _,
        stroke_width,
        text_anchor: _,
        tip,
    } = style;
    // "fill" < "opacity" < "stroke" < "strokeWidth" < "tip"
    if let Some(f) = fill {
        walk_binding(f, seeds);
    }
    if let Some(op) = opacity {
        walk_binding(op, seeds);
    }
    if let Some(st) = stroke {
        walk_binding(st, seeds);
    }
    if let Some(sw) = stroke_width {
        walk_binding(sw, seeds);
    }
    if let Some(t) = tip {
        walk_text_source(t, seeds);
    }
}

fn walk_form_field(ff: &FormField, seeds: &mut HashMap<String, JVal>) {
    let FormField {
        id,
        kind,
        label,
        required: _,
        help,
        rule,
        affordance: _,
        disabled,
    } = ff;
    // "affordance" < "disabled" < "help" < "id" < "kind" < "label" < "required" < "rule"
    if let Some(d) = disabled {
        walk_binding(d, seeds);
    }
    if let Some(h) = help {
        walk_text_source(h, seeds);
    }
    walk_form_field_kind(Some(id.as_str()), kind, seeds);
    walk_text_source(label, seeds);
    if let Some(FieldRule {
        compare,
        format: _,
        max_length: _,
        message,
        min_length: _,
        pattern: _,
    }) = rule
    {
        // "compare" < "format" < "maxLength" < "message" < "minLength" < "pattern"
        if let Some(CompareRule { against, op: _ }) = compare {
            walk_binding(against, seeds);
        }
        if let Some(msg) = message {
            walk_text_source(msg, seeds);
        }
    }
}

fn is_omitted_auto_state_value(
    form_field_id: Option<&str>,
    value: &Binding,
    placeholder_eq: impl FnOnce(&StaticValue) -> bool,
) -> bool {
    let Some(id) = form_field_id else {
        return false;
    };
    matches!(
        value,
        Binding::State {
            key,
            default_value,
            default_declared: true,
        } if key == id && placeholder_eq(default_value)
    )
}

fn walk_control_value(
    form_field_id: Option<&str>,
    value: &Binding,
    placeholder_eq: impl FnOnce(&StaticValue) -> bool,
    seeds: &mut HashMap<String, JVal>,
) {
    if !is_omitted_auto_state_value(form_field_id, value, placeholder_eq) {
        walk_binding(value, seeds);
    }
}

fn walk_form_field_kind(
    form_field_id: Option<&str>,
    kind: &FormFieldKind,
    seeds: &mut HashMap<String, JVal>,
) {
    let is_empty_str =
        |v: &StaticValue| matches!(v, StaticValue::Ast(JVal::Str(s)) if s.is_empty());
    let is_zero_num = |v: &StaticValue| matches!(v, StaticValue::Ast(JVal::Num(n)) if *n == 0.0);
    let is_false_bool = |v: &StaticValue| matches!(v, StaticValue::Ast(JVal::Bool(false)));
    let is_choice_none = |v: &StaticValue| matches!(v, StaticValue::StringOpt(None));

    match kind {
        FormFieldKind::Text {
            value,
            on_change: _,
        }
        | FormFieldKind::TextArea {
            rows: _,
            value,
            on_change: _,
        }
        | FormFieldKind::DateTime {
            value,
            variant: _,
            min: _,
            max: _,
            step: _,
            on_change: _,
        } => walk_control_value(form_field_id, value, is_empty_str, seeds),

        FormFieldKind::Number {
            value,
            on_change: _,
        }
        | FormFieldKind::RangedNumber {
            value,
            min: _,
            max: _,
            step: _,
            on_change: _,
        }
        | FormFieldKind::Slider {
            max: _,
            min: _,
            on_change: _,
            step: _,
            unit: _,
            value,
        }
        | FormFieldKind::Rating {
            value,
            max: _,
            allow_half: _,
            on_change: _,
        } => walk_control_value(form_field_id, value, is_zero_num, seeds),

        FormFieldKind::Checkbox {
            value,
            on_change: _,
        }
        | FormFieldKind::Toggle {
            value,
            on_change: _,
        } => walk_control_value(form_field_id, value, is_false_bool, seeds),

        FormFieldKind::Choice {
            options,
            value,
            on_change: _,
        }
        | FormFieldKind::Combobox {
            options,
            value,
            allow_free_text: _,
            on_change: _,
        }
        | FormFieldKind::SegmentedChoice {
            options,
            orientation: _,
            value,
            on_change: _,
        } => {
            // "options" < "value"
            walk_binding(options, seeds);
            walk_control_value(form_field_id, value, is_choice_none, seeds);
        }

        FormFieldKind::Range {
            value,
            min: _,
            max: _,
            step: _,
            on_change: _,
        } => {
            walk_control_value(
                form_field_id,
                value,
                |v| matches!(v, StaticValue::FloatPair(a, b) if *a == 0.0 && *b == 0.0),
                seeds,
            );
        }

        FormFieldKind::DateTimeRange {
            value,
            variant: _,
            min: _,
            max: _,
            step: _,
            on_change: _,
        } => {
            walk_control_value(
                form_field_id,
                value,
                |v| matches!(v, StaticValue::StringPair(a, b) if a.is_empty() && b.is_empty()),
                seeds,
            );
        }

        FormFieldKind::Tokens {
            value,
            suggestions,
            allow_free_text: _,
            on_change: _,
        } => {
            // "suggestions" < "value"
            if let Some(s) = suggestions {
                walk_binding(s, seeds);
            }
            walk_control_value(
                form_field_id,
                value,
                |v| matches!(v, StaticValue::StringList(items) if items.is_empty()),
                seeds,
            );
        }

        FormFieldKind::Curve {
            value,
            method: _,
            x,
            y,
            on_change: _,
        } => {
            walk_control_value(
                form_field_id,
                value,
                |v| {
                    matches!(
                        v,
                        StaticValue::Knots(k)
                            if *k == crate::wire::knots::seeded_curve((x.min, x.max), (y.min, y.max))
                    )
                },
                seeds,
            );
        }

        FormFieldKind::Color {
            value,
            on_change: _,
        } => {
            walk_control_value(
                form_field_id,
                value,
                |v| matches!(v, StaticValue::Ast(JVal::Str(s)) if s == "#000000"),
                seeds,
            );
        }
    }
}

fn walk_action(action: &Action, seeds: &mut HashMap<String, JVal>) {
    match action {
        Action::Chain(ops) => {
            for op in ops {
                walk_action(op, seeds);
            }
        }
        Action::WriteToClipboard { text } => walk_text_source(text, seeds),
        Action::Navigate { route, target: _ } => walk_text_source(route, seeds),
        Action::SetState {
            key: _,
            value: _,
            value_from,
        } => {
            if let Some(vf) = value_from {
                walk_binding(vf, seeds);
            }
        }
        Action::Confirm {
            prompt,
            on_confirm,
            on_cancel,
        } => {
            // "onCancel" < "onConfirm" < "prompt"
            if let Some(cancel) = on_cancel {
                walk_action(cancel, seeds);
            }
            walk_action(on_confirm, seeds);
            walk_text_source(prompt, seeds);
        }
        Action::Choose {
            condition,
            when_true,
            when_false,
            exit,
        } => {
            // "condition" < "exit" < "whenFalse" < "whenTrue"
            walk_binding(condition, seeds);
            if let Some(ex) = exit {
                walk_binding(ex, seeds);
            }
            if let Some(wf) = when_false {
                walk_action(wf, seeds);
            }
            walk_action(when_true, seeds);
        }
        Action::Require { condition } => walk_binding(condition, seeds),
        Action::Dispatch
        | Action::Invoke {
            capability_id: _,
            args: _,
        }
        | Action::ReadFileBody {
            file_ref: _,
            encoding: _,
        }
        | Action::Call {
            endpoint: _,
            on_result: _,
            into: _,
        }
        | Action::CommitLocal { node_id: _ }
        | Action::Notify {
            channel: _,
            payload: _,
        }
        | Action::AiTool {
            tool_name: _,
            args: _,
        }
        | Action::Print
        | Action::Focus { node_id: _ } => {}
    }
}

fn walk_text_source(ts: &TextSource, seeds: &mut HashMap<String, JVal>) {
    match ts {
        TextSource::Literal(_) => {}
        TextSource::Bound(b) => walk_binding(b, seeds),
        TextSource::I18n { key: _, args } => {
            walk_sorted_map(args, |arg| match arg {
                I18nArg::Literal(_) => {}
                I18nArg::Bound(b) => walk_binding(b, seeds),
            });
        }
    }
}

fn walk_static_value(v: &StaticValue, seeds: &mut HashMap<String, JVal>) {
    match v {
        StaticValue::Options(opts) => {
            for SelectOption { label, value: _ } in opts {
                walk_text_source(label, seeds);
            }
        }
        StaticValue::Markers(markers) => {
            for MapMarker {
                label,
                latitude: _,
                longitude: _,
            } in markers
            {
                walk_text_source(label, seeds);
            }
        }
        StaticValue::Ast(_)
        | StaticValue::StringOpt(_)
        | StaticValue::StringList(_)
        | StaticValue::FloatSeq(_)
        | StaticValue::Rows(_)
        | StaticValue::FloatPair(_, _)
        | StaticValue::StringPair(_, _)
        | StaticValue::Knots(_) => {}
    }
}

fn walk_binding(binding: &Binding, seeds: &mut HashMap<String, JVal>) {
    match binding {
        Binding::Static { value } => walk_static_value(value, seeds),
        Binding::Filter {
            name: _,
            default_value,
        }
        | Binding::Selection {
            node_id: _,
            default_value,
            field: _,
        } => {
            if let Some(dv) = default_value {
                walk_static_value(dv, seeds);
            }
        }
        Binding::State {
            key,
            default_value,
            default_declared,
        } => {
            if *default_declared {
                record_typed_seed(key, default_value, seeds);
                walk_static_value(default_value, seeds);
            }
        }
        Binding::Local {
            flush_on: _,
            initial_from,
            on_commit: _,
            codec: _,
            commit_to: _,
        } => walk_binding(initial_from, seeds),
        Binding::Format {
            source,
            format: _,
            locale: _,
        } => walk_binding(source, seeds),
        Binding::I18n { key: _, args } => {
            if let Some(entries) = args {
                walk_sorted_map(entries, |b| walk_binding(b, seeds));
            }
        }
        Binding::Transform {
            source,
            pipeline: _,
            params,
        } => {
            // "params" < "pipeline" < "source"
            if let Some(ps) = params {
                for TransformParam {
                    from,
                    name: _,
                    field: _,
                } in ps
                {
                    walk_binding(from, seeds);
                }
            }
            match source {
                TransformSource::Data(DataSource::Ref { .. } | DataSource::Embedded { .. }) => {}
                TransformSource::Live {
                    binding,
                    initial: _,
                } => walk_binding(binding, seeds),
            }
        }
        Binding::Expr { expr: _, params } => {
            if let Some(ps) = params {
                for TransformParam {
                    from,
                    name: _,
                    field: _,
                } in ps
                {
                    walk_binding(from, seeds);
                }
            }
        }
        Binding::Query {
            name: _,
            depends_on: _,
        }
        | Binding::Now { grain: _ }
        | Binding::Computed
        | Binding::Invoke {
            capability_id: _,
            args: _,
        } => {}
    }
}

fn record_typed_seed(key: &str, declared: &StaticValue, seeds: &mut HashMap<String, JVal>) {
    if key.starts_with(HOST_RESERVED_STATE_PREFIX) {
        return; // rule 5.
    }
    if is_empty_static_declaration(declared) {
        return; // rule 4 — an empty declaration declares nothing.
    }
    if seeds.contains_key(key) {
        return; // rule 4 — the FIRST declaration in tree order wins.
    }
    let jval = static_value_to_jval(declared);
    if is_empty_jval_declaration(&jval) {
        return;
    }
    seeds.insert(key.to_string(), jval);
}

fn is_empty_static_declaration(v: &StaticValue) -> bool {
    match v {
        StaticValue::Options(items) => items.is_empty(),
        StaticValue::StringList(items) => items.is_empty(),
        StaticValue::FloatSeq(items) => items.is_empty(),
        StaticValue::Markers(items) => items.is_empty(),
        StaticValue::Rows(items) => items.is_empty(),
        StaticValue::Knots(items) => items.is_empty(),
        StaticValue::Ast(j) => is_empty_jval_declaration(j),
        StaticValue::StringOpt(_)
        | StaticValue::FloatPair(_, _)
        | StaticValue::StringPair(_, _) => false,
    }
}

fn is_empty_jval_declaration(value: &JVal) -> bool {
    match value {
        JVal::Arr(items) => items.is_empty(),
        JVal::Obj(fields) => fields
            .iter()
            .find(|(k, _)| k == "columns")
            .is_some_and(|(_, v)| matches!(v, JVal::Obj(cols) if cols.is_empty())),
        _ => false,
    }
}

fn num_to_jval(n: f64) -> JVal {
    if n.is_nan() {
        JVal::Str("NaN".to_string())
    } else if n.is_infinite() {
        JVal::Str(
            if n.is_sign_positive() {
                "Infinity"
            } else {
                "-Infinity"
            }
            .to_string(),
        )
    } else if n == 0.0 {
        JVal::Num(0.0)
    } else {
        JVal::Num(n)
    }
}

fn obj_cell_to_jval(v: &JVal) -> JVal {
    match v {
        JVal::Null => JVal::Null,
        JVal::Str(s) => JVal::Str(s.clone()),
        JVal::Bool(b) => JVal::Bool(*b),
        JVal::Num(n) => num_to_jval(*n),
        JVal::Arr(_) | JVal::Obj(_) => JVal::Str("<opaque>".to_string()),
    }
}

fn holds_null(v: &JVal) -> bool {
    match v {
        JVal::Null => true,
        JVal::Arr(items) => items.iter().any(holds_null),
        JVal::Obj(fields) => fields.iter().any(|(_, x)| holds_null(x)),
        _ => false,
    }
}

fn canonicalize_carried(v: &JVal) -> Option<JVal> {
    fn prune_and_sort(v: &JVal) -> JVal {
        match v {
            JVal::Null => JVal::Null,
            JVal::Bool(b) => JVal::Bool(*b),
            JVal::Num(n) => num_to_jval(*n),
            JVal::Str(s) => JVal::Str(s.clone()),
            JVal::Arr(items) => JVal::Arr(items.iter().map(prune_and_sort).collect()),
            JVal::Obj(members) => {
                let mut kept: Vec<(String, JVal)> = members
                    .iter()
                    .filter(|(_, x)| !holds_null(x))
                    .map(|(k, x)| (k.clone(), prune_and_sort(x)))
                    .collect();
                kept.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
                JVal::Obj(kept)
            }
        }
    }
    let pruned = prune_and_sort(v);
    (!holds_null(&pruned)).then_some(pruned)
}

fn row_to_jval(row: &Row) -> JVal {
    let mut fields: Vec<(String, JVal)> = row
        .iter()
        .filter(|(_, v)| !matches!(v, JVal::Null))
        .map(|(k, v)| (k.clone(), obj_cell_to_jval(v)))
        .collect();
    fields.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    JVal::Obj(fields)
}

fn text_source_to_jval(ts: &TextSource) -> JVal {
    match ts {
        TextSource::Literal(s) => JVal::Str(s.clone()),
        // Non-literal TextSource inside a SelectOption/MapMarker State default:
        // render via a tiny single-node wrapper only for that inner label.
        other => {
            let wrapper = Node {
                id: "t".to_string(),
                kind: NodeKind::Text(TextSpec {
                    text: other.clone(),
                }),
                state: StateBehaviour::default(),
                style: crate::wire::SemanticStyle::default(),
                accessibility: None,
                tooltip: None,
                visible: None,
                fallback: None,
                kept_members: crate::wire::KeptMembers::empty(),
            };
            if let Ok(JVal::Obj(fields)) =
                crate::canonical::parse(&crate::wire::encode_node(&wrapper))
                && let Some((_, JVal::Obj(kind_fields))) = fields.iter().find(|(k, _)| k == "kind")
                && let Some((_, text_jval)) = kind_fields.iter().find(|(k, _)| k == "text")
            {
                return text_jval.clone();
            }
            JVal::Str(String::new())
        }
    }
}

fn static_value_to_jval(v: &StaticValue) -> JVal {
    match v {
        StaticValue::Ast(j @ (JVal::Arr(_) | JVal::Obj(_))) => {
            canonicalize_carried(j).unwrap_or_else(|| JVal::Str("<opaque>".to_string()))
        }
        StaticValue::Ast(j) => obj_cell_to_jval(j),
        StaticValue::Options(opts) => JVal::Arr(
            opts.iter()
                .map(|SelectOption { label, value }| {
                    JVal::Obj(vec![
                        ("label".to_string(), text_source_to_jval(label)),
                        ("value".to_string(), JVal::Str(value.clone())),
                    ])
                })
                .collect(),
        ),
        StaticValue::StringOpt(None) => JVal::Null,
        StaticValue::StringOpt(Some(s)) => JVal::Str(s.clone()),
        StaticValue::StringList(items) => {
            JVal::Arr(items.iter().map(|s| JVal::Str(s.clone())).collect())
        }
        StaticValue::FloatSeq(items) => JVal::Arr(items.iter().map(|&n| num_to_jval(n)).collect()),
        StaticValue::Knots(items) => JVal::Arr(
            items
                .iter()
                .map(|&(x, y)| JVal::Arr(vec![num_to_jval(x), num_to_jval(y)]))
                .collect(),
        ),
        StaticValue::Markers(items) => JVal::Arr(
            items
                .iter()
                .map(
                    |MapMarker {
                         label,
                         latitude,
                         longitude,
                     }| {
                        JVal::Obj(vec![
                            ("label".to_string(), text_source_to_jval(label)),
                            ("latitude".to_string(), num_to_jval(*latitude)),
                            ("longitude".to_string(), num_to_jval(*longitude)),
                        ])
                    },
                )
                .collect(),
        ),
        StaticValue::Rows(rows) => JVal::Arr(rows.iter().map(row_to_jval).collect()),
        StaticValue::FloatPair(min, max) => JVal::Obj(vec![
            ("max".to_string(), num_to_jval(*max)),
            ("min".to_string(), num_to_jval(*min)),
        ]),
        StaticValue::StringPair(from, to) => JVal::Obj(vec![
            ("from".to_string(), JVal::Str(from.clone())),
            ("to".to_string(), JVal::Str(to.clone())),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{ReadBindings, decode_node, encode_node, read_bindings};
    use std::path::{Path, PathBuf};

    fn legacy_collect_state_seeds(tree: &Node) -> HashMap<String, JVal> {
        fn field<'a>(fields: &'a [(String, JVal)], name: &str) -> Option<&'a JVal> {
            fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
        }
        fn record(fields: &[(String, JVal)], seeds: &mut HashMap<String, JVal>) {
            let Some(JVal::Str(key)) = field(fields, "key") else {
                return;
            };
            let Some(declared) = field(fields, "defaultValue") else {
                return;
            };
            if key.starts_with(HOST_RESERVED_STATE_PREFIX) || is_empty_jval_declaration(declared) {
                return;
            }
            seeds.entry(key.clone()).or_insert_with(|| declared.clone());
        }
        fn walk(value: &JVal, read: &ReadBindings, seeds: &mut HashMap<String, JVal>) {
            match value {
                JVal::Arr(items) => {
                    for item in items {
                        walk(item, read, seeds);
                    }
                }
                JVal::Obj(fields) => {
                    let unread = read.is_unreadable(fields);
                    if !unread && read.is_state(fields) {
                        record(fields, seeds);
                    }
                    for (k, v) in fields {
                        if !(unread && k == "defaultValue") {
                            walk(v, read, seeds);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut seeds = HashMap::new();
        if let Some((doc, read)) = read_bindings(&encode_node(tree)) {
            walk(&doc, &read, &mut seeds);
        }
        seeds
    }

    fn corpus_root() -> Option<PathBuf> {
        if let Ok(declared) = std::env::var("FUARAN_WIRE_FIXTURES")
            && !declared.trim().is_empty()
        {
            return Some(PathBuf::from(declared));
        }
        let mut dir = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
        loop {
            let candidate = dir.join("wire-format-fixtures");
            if candidate.join("manifest.json").is_file() {
                return Some(candidate);
            }
            if !dir.pop() {
                return None;
            }
        }
    }

    #[test]
    fn typed_walk_matches_legacy_json_walk_on_every_corpus_fixture_and_precedence_edge() {
        let Some(root) = corpus_root() else {
            eprintln!("typed_walk differential test NOT RUN: no wire-format-fixtures found");
            return;
        };
        let mut checked = 0usize;
        for subdir in ["nodes", "lenient"] {
            let dir = root.join(subdir);
            if !dir.is_dir() {
                continue;
            }
            let mut entries: Vec<_> = std::fs::read_dir(&dir)
                .expect("read fixture subdir")
                .filter_map(|e| e.ok())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("read fixture");
                if let Ok(node) = decode_node(&text) {
                    let typed = collect_state_seeds(&node);
                    let legacy = legacy_collect_state_seeds(&node);
                    assert_eq!(
                        typed,
                        legacy,
                        "typed seed walk diverged from legacy JSON walk on {}/{}",
                        subdir,
                        path.file_name().unwrap().to_string_lossy()
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked >= 300,
            "expected >=300 corpus fixtures, checked {checked}"
        );

        // Synthetic canonical field-order precedence checks (Node envelope, Transform params vs source,
        // Action::Confirm onCancel vs onConfirm vs prompt, Action::Choose condition vs exit vs whenFalse vs whenTrue,
        // FormField auto-binding omission vs explicit non-auto State).
        let precedence_docs = [
            // Node.fallback ("fallback") precedes Node.kind ("kind") precedes Node.tooltip ("tooltip") precedes Node.visible ("visible")
            r#"{"fallback":{"id":"fb","kind":{"$type":"Metric","label":"F","value":{"$type":"State","defaultValue":11,"key":"k"}}},"id":"r","kind":{"$type":"Metric","label":"M","value":{"$type":"State","defaultValue":22,"key":"k"}},"tooltip":{"$type":"Bound","binding":{"$type":"State","defaultValue":"tt","key":"k"}},"visible":{"$type":"State","defaultValue":true,"key":"k"}}"#,
            // Transform.params ("params") precedes Transform.source ("source")
            r#"{"id":"g","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"Transform","params":[{"from":{"$type":"State","defaultValue":"from-param","key":"shared"},"name":"p"}],"pipeline":[],"source":{"$type":"State","defaultValue":[{"a":"from-source"}],"key":"shared"}}}}}"#,
            // Action::Confirm: onCancel < onConfirm < prompt
            r#"{"id":"b","kind":{"$type":"Button","label":"Go","onClick":{"$type":"Confirm","onCancel":{"$type":"SetState","key":"x","valueFrom":{"$type":"State","defaultValue":"cancel","key":"c"}},"onConfirm":{"$type":"SetState","key":"x","valueFrom":{"$type":"State","defaultValue":"confirm","key":"c"}},"prompt":{"$type":"Bound","binding":{"$type":"State","defaultValue":"prompt","key":"c"}}}}}"#,
            // Auto-bound FormField omits value on canonical wire vs explicit non-placeholder default seeds
            r#"{"id":"f","kind":{"$type":"Form","fields":[{"id":"auto_f","kind":{"$type":"Text"},"label":"Auto"},{"id":"seeded_f","kind":{"$type":"Text","value":{"$type":"State","defaultValue":"hi","key":"seeded_f"}},"label":"Seeded"}],"onSubmit":{"$type":"Print"},"submitLabel":"Save"}}"#,
        ];
        for (idx, doc) in precedence_docs.iter().enumerate() {
            let node = decode_node(doc).expect("synthetic precedence doc decodes");
            assert_eq!(
                collect_state_seeds(&node),
                legacy_collect_state_seeds(&node),
                "synthetic precedence case #{idx} diverged"
            );
        }
    }
}
