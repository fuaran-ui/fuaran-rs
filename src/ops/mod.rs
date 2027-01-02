//! The tree-op apply engine: `apply(tree, op)` reduces a [`TreeOp`] against a
//! [`Node`] tree, returning either the new tree (plus per-leaf-op telemetry) or
//! a structured [`ApplyError`] — total, never a panic, and never a partial
//! mutation (the input tree is untouched on every error path; wrap an op list
//! in `TreeOp::Batch` for all-or-nothing atomicity).
//!
//! Structural child ops (Insert / Remove / Move / Reorder) address the
//! child-bearing layout kinds only; other kinds surface `ChildlessKind` with a
//! hint. `UpdateProp` implements the wire spec's nested-path grammar (§3.4) and
//! the v1 typed-traversal legs; grammar violations surface at apply time as
//! `PathInvalid` / `PathNotSupportedYet` / `FieldNotFound` /
//! `PositionOutOfRange` / `KindMismatch`, never at decode time.
//!
//! The dry-run entry [`can_apply`] obeys the apply-envelope law shared by the
//! sibling hosts: `can_apply(tree, op) ≡ apply(tree, op).is_ok()`.

/// The placement algebra — placed insert / move / nudge, and the clone verbs
/// (duplicate / paste). Every helper emits ops from the existing vocabulary and
/// pre-states this engine's own refusals, so an editor can refuse an illegal
/// drop without a dry-run apply.
pub mod placement;

/// What a node's children are — the one enumeration of the parent/child
/// relation, at an explicit [`Reach`](children::Reach) (Phase 2662).
pub mod children;

use self::children::Reach;
use crate::canonical::{JVal, ordinal_cmp};
use crate::limits::{MAX_NODE_DEPTH, MAX_NODES};
use crate::wire::coerce;
use crate::wire::{Accessibility, Binding, KeptMembers, KeptOp, KeptStep, Node, NodeKind, TreeOp};

// ─── Error + result surface ──────────────────────────────────────────────────

/// The canonical apply-failure codes (`ERROR_CODES.md` apply family).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyErrorCode {
    NodeNotFound,
    ParentNotFound,
    ChildlessKind,
    PositionOutOfRange,
    DuplicateNodeId,
    FieldNotFound,
    SlotNotFound,
    KindMismatch,
    PathInvalid,
    PathNotSupportedYet,
    OrderingMismatch,
    BatchAborted,
    /// The applied tree breaches a §21 wire limit (node depth or node count).
    /// Named identically on every host, so a client recovering from it need not
    /// know which engine refused.
    LimitExceeded,
}

impl ApplyErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ApplyErrorCode::NodeNotFound => "NodeNotFound",
            ApplyErrorCode::ParentNotFound => "ParentNotFound",
            ApplyErrorCode::ChildlessKind => "ChildlessKind",
            ApplyErrorCode::PositionOutOfRange => "PositionOutOfRange",
            ApplyErrorCode::DuplicateNodeId => "DuplicateNodeId",
            ApplyErrorCode::FieldNotFound => "FieldNotFound",
            ApplyErrorCode::SlotNotFound => "SlotNotFound",
            ApplyErrorCode::KindMismatch => "KindMismatch",
            ApplyErrorCode::PathInvalid => "PathInvalid",
            ApplyErrorCode::PathNotSupportedYet => "PathNotSupportedYet",
            ApplyErrorCode::OrderingMismatch => "OrderingMismatch",
            ApplyErrorCode::BatchAborted => "BatchAborted",
            ApplyErrorCode::LimitExceeded => "LimitExceeded",
        }
    }
}

/// The structured, recoverable failure an apply returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyError {
    pub code: ApplyErrorCode,
    pub message: String,
    /// Inner-op index when `code == BatchAborted`.
    pub batch_index: Option<usize>,
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for ApplyError {}

/// One record per applied leaf op (the telemetry contract the sibling hosts share).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpApplyTelemetryRecord {
    /// The op's wire discriminator (`"EditNode"`, `"InsertChild"`, …).
    pub op: &'static str,
    pub target_id: String,
}

/// A successful apply: the new tree + the emitted telemetry records.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyOutcome {
    pub new_tree: Node,
    pub emitted_telemetry: Vec<OpApplyTelemetryRecord>,
}

type AResult<T> = Result<T, ApplyError>;

fn fail<T>(code: ApplyErrorCode, message: impl Into<String>) -> AResult<T> {
    Err(ApplyError {
        code,
        message: message.into(),
        batch_index: None,
    })
}

// ─── Tree walkers ────────────────────────────────────────────────────────────
//
// Every walk below reads the one child enumeration (`children`) at the reach it
// means; none takes a `NodeKind` apart itself.

/// The resizable ordered `children` list of a container kind, or `None` — the
/// discriminator every structural child op checks.
pub(crate) fn layout_children(n: &Node) -> Option<&Vec<Node>> {
    children::ordered_list(&n.kind)
}

fn layout_children_mut(n: &mut Node) -> Option<&mut Vec<Node>> {
    children::ordered_list_mut(&mut n.kind)
}

/// A kind's short label for error messages (`ChildlessKind` hints).
fn kind_label(n: &Node) -> &'static str {
    match n.kind.category() {
        crate::wire::NodeCategory::Layout => "Layout",
        crate::wire::NodeCategory::Display => "Display",
        crate::wire::NodeCategory::Input => "Input",
        crate::wire::NodeCategory::Visualisation => "Visualisation",
        crate::wire::NodeCategory::Structural => "Structural",
    }
}

/// Every immediate sub-node, through every position a node holds another in
/// (`Reach::KEYED`, the reference's keyed walk, WIRE_FORMAT.md §34.2): what the
/// kind holds, then the `state` surfaces, then the envelope's author-declared
/// `fallback`. The node and parent lookups, the id census and the size limits
/// all walk this, so an op addressed to a node held in a slot argument or a
/// `fallback` applies (Phase 2706).
pub(crate) fn child_nodes(n: &Node) -> Vec<&Node> {
    children::children(n, Reach::KEYED)
}

/// The sub-nodes a KIND holds — `child_nodes` without the node's envelope
/// (`state` surfaces, `fallback`): the ordered child list, the single-node arms,
/// and the subtree of every slot argument. What an `EditNode` puts below the
/// node it rewrites, since the rewritten node keeps its existing envelope.
pub(crate) fn kind_child_nodes(kind: &NodeKind) -> Vec<&Node> {
    children::kind_children(kind, Reach::KEYED)
}

fn child_nodes_mut(n: &mut Node) -> Vec<&mut Node> {
    children::children_mut(n, Reach::KEYED)
}

fn find_node<'a>(n: &'a Node, target: &str) -> Option<&'a Node> {
    if n.id == target {
        return Some(n);
    }
    child_nodes(n)
        .into_iter()
        .find_map(|c| find_node(c, target))
}

fn find_node_mut<'a>(n: &'a mut Node, target: &str) -> Option<&'a mut Node> {
    if n.id == target {
        return Some(n);
    }
    child_nodes_mut(n)
        .into_iter()
        .find_map(|c| find_node_mut(c, target))
}

/// Every NodeId in `n`'s subtree, DFS order — the traversal the structural-op
/// duplicate checks run.
pub fn all_node_ids(n: &Node) -> Vec<String> {
    let mut out = vec![n.id.clone()];
    for c in child_nodes(n) {
        out.extend(all_node_ids(c));
    }
    out
}

/// The nearest child-bearing layout node whose `children` contain `target`.
fn find_layout_parent<'a>(n: &'a Node, target: &str) -> Option<&'a Node> {
    if let Some(children) = layout_children(n)
        && children.iter().any(|c| c.id == target)
    {
        return Some(n);
    }
    child_nodes(n)
        .into_iter()
        .find_map(|c| find_layout_parent(c, target))
}

fn is_ancestor(ancestor_id: &str, descendant_id: &str, root: &Node) -> bool {
    match find_node(root, ancestor_id) {
        None => false,
        Some(a) => child_nodes(a)
            .into_iter()
            .any(|c| all_node_ids(c).iter().any(|id| id == descendant_id)),
    }
}

// ─── UpdateProp path parser (WIRE_FORMAT.md §3.4 grammar) ────────────────────
//
//   path     := segment ( "." segment )*
//   segment  := field ( "[" index "]" )?
//   field    := [A-Za-z_][A-Za-z0-9_]*
//   index    := "0" | [1-9][0-9]*

struct PathSeg {
    field: String,
    index: Option<usize>,
}

fn is_field_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_field_char(c: char) -> bool {
    is_field_start(c) || c.is_ascii_digit()
}

fn parse_segment(raw: &str) -> Result<PathSeg, String> {
    if raw.is_empty() {
        return Err("empty segment".to_string());
    }
    let (field_part, index_part) = match raw.find('[') {
        None => (raw, None),
        Some(pos) => (&raw[..pos], Some(&raw[pos..])),
    };
    let mut chars = field_part.chars();
    let valid_field = match chars.next() {
        Some(first) => is_field_start(first) && chars.all(is_field_char),
        None => false,
    };
    if !valid_field {
        return Err(format!("segment '{raw}' is not a field name"));
    }
    let Some(index_part) = index_part else {
        return Ok(PathSeg {
            field: field_part.to_string(),
            index: None,
        });
    };
    if index_part.len() < 3 || !index_part.ends_with(']') {
        return Err(format!("malformed index in segment '{raw}'"));
    }
    let digits = &index_part[1..index_part.len() - 1];
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "index in segment '{raw}' must be a non-negative decimal integer"
        ));
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return Err(format!("index in segment '{raw}' has a leading zero"));
    }
    let index: usize = digits
        .parse()
        .map_err(|_| format!("index in segment '{raw}' is out of range"))?;
    Ok(PathSeg {
        field: field_part.to_string(),
        index: Some(index),
    })
}

fn parse_path(path: &str) -> Result<Vec<PathSeg>, String> {
    if path.trim().is_empty() {
        return Err("empty path".to_string());
    }
    path.split('.').map(parse_segment).collect()
}

// ─── UpdateProp field dispatch (top-level paths) ─────────────────────────────

enum UpdateOutcome {
    Updated(Box<NodeKind>),
    UnknownField,
    NotSupported,
    TypeMismatch(String),
    /// A value the slot can hold that a WIRE_FORMAT §21 bound refuses
    /// (Phase 1925) — the decoder's `LIMIT_EXCEEDED`, met on the write path.
    OverLimit(String),
}

/// Thread a coercion result into a spec patch.
fn patch<T>(r: Result<T, String>, build: impl FnOnce(T) -> NodeKind) -> UpdateOutcome {
    match r {
        Ok(v) => UpdateOutcome::Updated(Box::new(build(v))),
        Err(detail) => UpdateOutcome::TypeMismatch(detail),
    }
}

#[allow(clippy::too_many_lines)]
fn update_field(field: &str, value: &JVal, kind: &NodeKind) -> UpdateOutcome {
    use UpdateOutcome::{NotSupported, UnknownField};
    match kind {
        NodeKind::Metric(s) => match field {
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    label: x,
                    ..s.clone()
                })
            }),
            "Value" => patch(coerce::binding(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    value: x,
                    ..s.clone()
                })
            }),
            "Format" => patch(coerce::cell_format(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    format: x,
                    ..s.clone()
                })
            }),
            "Trend" => patch(coerce::binding(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    trend: Some(x),
                    ..s.clone()
                })
            }),
            "TrendFormat" => patch(coerce::cell_format(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    trend_format: Some(x),
                    ..s.clone()
                })
            }),
            // Phase 867 — rejection parity with the reference, which carries
            // this arm (`Fuaran.UI.Ops/Apply.fs`) and lists the field in its
            // introspection surface. The struct-update spread meant the
            // compiler did NOT force this arm when the field landed: the field
            // rode through untouched and `UpdateProp "TrendPolarity"` fell to
            // `UnknownField`, so this host would have refused an op the
            // reference accepts. Found by comparing the tables, not by a
            // failing build — the one place in this adoption where the
            // exhaustiveness property does not do the work for us.
            "TrendPolarity" => patch(coerce::trend_polarity(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    trend_polarity: x,
                    ..s.clone()
                })
            }),
            "Icon" => patch(coerce::icon_source(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    icon: Some(x),
                    ..s.clone()
                })
            }),
            "Subtext" => patch(coerce::text_source(value), |x| {
                NodeKind::Metric(crate::wire::MetricSpec {
                    subtext: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Heading(s) => match field {
            "Level" => patch(coerce::int(value), |x| {
                NodeKind::Heading(crate::wire::HeadingSpec {
                    level: x,
                    ..s.clone()
                })
            }),
            "Text" => patch(coerce::text_source(value), |x| {
                NodeKind::Heading(crate::wire::HeadingSpec {
                    text: x,
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Markdown(s) => match field {
            "Text" => patch(coerce::text_source(value), |x| {
                NodeKind::Markdown(crate::wire::MarkdownSpec {
                    citations: s.citations.clone(),
                    text: x,
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Text(_) => match field {
            "Text" => patch(coerce::text_source(value), |x| {
                NodeKind::Text(crate::wire::TextSpec { text: x })
            }),
            _ => UnknownField,
        },
        NodeKind::Badge(_s) => match field {
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Badge(crate::wire::BadgeSpec { label: x })
            }),
            _ => UnknownField,
        },
        NodeKind::Skeleton(_) => match field {
            "Rows" => match coerce::skeleton_rows(value) {
                Ok(rows) => UpdateOutcome::Updated(Box::new(NodeKind::Skeleton(crate::wire::SkeletonSpec {
                    rows,
                }))),
                Err(e) if e.code == crate::wire::DecodeErrorCode::LimitExceeded => {
                    UpdateOutcome::OverLimit(e.message)
                }
                Err(e) => UpdateOutcome::TypeMismatch(e.message),
            },
            _ => UnknownField,
        },
        // Phase 821 — the standalone Icon display kind's field surface.
        NodeKind::Icon(s) => match field {
            "Icon" => patch(coerce::string(value), |x| {
                NodeKind::Icon(crate::wire::IconSpec {
                    icon: x,
                    ..s.clone()
                })
            }),
            "Size" => patch(coerce::icon_size(value), |x| {
                NodeKind::Icon(crate::wire::IconSpec {
                    size: x,
                    ..s.clone()
                })
            }),
            "Label" => patch(coerce::string(value), |x| {
                NodeKind::Icon(crate::wire::IconSpec {
                    label: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Callout(s) => match field {
            "Body" => patch(coerce::text_source(value), |x| {
                NodeKind::Callout(crate::wire::CalloutSpec {
                    body: x,
                    ..s.clone()
                })
            }),
            "Dismissable" => patch(coerce::boolean(value), |x| {
                NodeKind::Callout(crate::wire::CalloutSpec {
                    dismissable: x,
                    ..s.clone()
                })
            }),
            "Heading" => patch(coerce::text_source(value), |x| {
                NodeKind::Callout(crate::wire::CalloutSpec {
                    heading: Some(x),
                    ..s.clone()
                })
            }),
            "Icon" => patch(coerce::icon_source(value), |x| {
                NodeKind::Callout(crate::wire::CalloutSpec {
                    icon: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Progress(s) => match field {
            "Fraction" => patch(coerce::binding(value), |x| {
                NodeKind::Progress(crate::wire::ProgressSpec {
                    fraction: x,
                    ..s.clone()
                })
            }),
            "Indeterminate" => patch(coerce::boolean(value), |x| {
                NodeKind::Progress(crate::wire::ProgressSpec {
                    indeterminate: x,
                    ..s.clone()
                })
            }),
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Progress(crate::wire::ProgressSpec {
                    label: Some(x),
                    ..s.clone()
                })
            }),
            "Caveat" => patch(coerce::text_source(value), |x| {
                NodeKind::Progress(crate::wire::ProgressSpec {
                    caveat: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::LabelValueRow(s) => match field {
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::LabelValueRow(crate::wire::LabelValueRowSpec {
                    label: x,
                    ..s.clone()
                })
            }),
            "Value" => patch(coerce::binding(value), |x| {
                NodeKind::LabelValueRow(crate::wire::LabelValueRowSpec {
                    value: x,
                    ..s.clone()
                })
            }),
            "Format" => patch(coerce::cell_format(value), |x| {
                NodeKind::LabelValueRow(crate::wire::LabelValueRowSpec {
                    format: x,
                    ..s.clone()
                })
            }),
            "Help" => patch(coerce::text_source(value), |x| {
                NodeKind::LabelValueRow(crate::wire::LabelValueRowSpec {
                    help: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Fact(s) => match field {
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Fact(crate::wire::FactSpec {
                    label: x,
                    ..s.clone()
                })
            }),
            "Value" => patch(coerce::text_source(value), |x| {
                NodeKind::Fact(crate::wire::FactSpec {
                    value: x,
                    ..s.clone()
                })
            }),
            "Help" => patch(coerce::text_source(value), |x| {
                NodeKind::Fact(crate::wire::FactSpec {
                    help: Some(x),
                    ..s.clone()
                })
            }),
            "Reference" => patch(coerce::string(value), |x| {
                NodeKind::Fact(crate::wire::FactSpec {
                    reference: Some(x),
                    ..s.clone()
                })
            }),
            "Icon" => patch(coerce::icon_source(value), |x| {
                NodeKind::Fact(crate::wire::FactSpec {
                    icon: Some(x),
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Link(s) => match field {
            "Href" => patch(coerce::binding(value), |x| {
                NodeKind::Link(crate::wire::LinkSpec {
                    href: x,
                    ..s.clone()
                })
            }),
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Link(crate::wire::LinkSpec {
                    label: x,
                    ..s.clone()
                })
            }),
            "Rel" => patch(coerce::string(value), |x| {
                NodeKind::Link(crate::wire::LinkSpec {
                    rel: Some(x),
                    ..s.clone()
                })
            }),
            "Target" => patch(coerce::string(value), |x| {
                NodeKind::Link(crate::wire::LinkSpec {
                    target: Some(x),
                    ..s.clone()
                })
            }),
            "Download" => patch(coerce::boolean(value), |x| {
                NodeKind::Link(crate::wire::LinkSpec {
                    download: x,
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::Sparkline(_) => NotSupported,
        // Remaining Display kinds carry no field-level surface yet.
        NodeKind::Image(_)
        | NodeKind::Media(_)
        // No field-level update surface yet, on the same terms as the Display
        // kinds beside them: `UpdateProp` reaches these through the structural
        // JSON path, not through a named field.
        | NodeKind::Embed(_)
        | NodeKind::Tree(_)
        | NodeKind::List(_)
        | NodeKind::Toast(_)
        | NodeKind::CodeBlock(_)
        | NodeKind::Math(_) => UnknownField,
        // The unified container: the field surface is layout-mode-dependent,
        // preserving the retired kinds' updatable fields.
        NodeKind::Box(s) => {
            use crate::wire::BoxLayout;
            match (field, &s.layout) {
                ("Orientation", BoxLayout::Flex { gap, wrap, .. }) => {
                    let (gap, wrap) = (*gap, *wrap);
                    patch(coerce::orientation(value), |x| {
                        NodeKind::Box(crate::wire::BoxSpec {
                            layout: BoxLayout::Flex {
                                direction: x,
                                gap,
                                wrap,
                            },
                            ..s.clone()
                        })
                    })
                }
                ("Wrap", BoxLayout::Flex { direction, gap, .. }) => {
                    let (direction, gap) = (*direction, *gap);
                    patch(coerce::boolean(value), |x| {
                        NodeKind::Box(crate::wire::BoxSpec {
                            layout: BoxLayout::Flex {
                                direction,
                                gap,
                                wrap: x,
                            },
                            ..s.clone()
                        })
                    })
                }
                (
                    "Cols",
                    BoxLayout::Grid {
                        gap,
                        template_columns,
                        ..
                    },
                ) => {
                    let (gap, template_columns) = (*gap, template_columns.clone());
                    patch(coerce::int(value), |x| {
                        NodeKind::Box(crate::wire::BoxSpec {
                            layout: BoxLayout::Grid {
                                cols: x,
                                gap,
                                template_columns,
                            },
                            ..s.clone()
                        })
                    })
                }
                // Phase 1082 — `Masonry` carries the same column count under the
                // same field name. Without this arm the introspection surface
                // would advertise `Cols` on a masonry box and the apply engine
                // would answer `unknownField`. Mirror of F# / fuaran-ts.
                ("Cols", BoxLayout::Masonry { gap, .. }) => {
                    let gap = *gap;
                    patch(coerce::int(value), |x| {
                        NodeKind::Box(crate::wire::BoxSpec {
                            layout: BoxLayout::Masonry { cols: x, gap },
                            ..s.clone()
                        })
                    })
                }
                ("TemplateColumns", BoxLayout::Grid { cols, gap, .. }) => {
                    let (cols, gap) = (*cols, *gap);
                    patch(coerce::string(value), |x| {
                        NodeKind::Box(crate::wire::BoxSpec {
                            layout: BoxLayout::Grid {
                                cols,
                                gap,
                                template_columns: Some(x),
                            },
                            ..s.clone()
                        })
                    })
                }
                ("Heading", _) => patch(coerce::text_source(value), |x| {
                    NodeKind::Box(crate::wire::BoxSpec {
                        heading: Some(x),
                        ..s.clone()
                    })
                }),
                ("Role", _) => patch(coerce::box_role(value), |x| {
                    NodeKind::Box(crate::wire::BoxSpec {
                        role: x,
                        ..s.clone()
                    })
                }),
                ("Children", _) => NotSupported,
                _ => UnknownField,
            }
        }
        NodeKind::SplitPanel(s) => match field {
            "Weight" => patch(coerce::float(value), |x| {
                NodeKind::SplitPanel(crate::wire::SplitPanelSpec {
                    weight: x,
                    ..s.clone()
                })
            }),
            "WeightStateKey" => {
                if matches!(value, JVal::Null) {
                    UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                        crate::wire::SplitPanelSpec {
                            weight_state_key: None,
                            ..s.clone()
                        },
                    )))
                } else {
                    match coerce::string(value) {
                        Ok(k) if k.trim().is_empty() => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'weightStateKey' must be a non-empty string".into(),
                        ),
                        Ok(k) if k.starts_with("host.") => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'weightStateKey' must not start with 'host.'".into(),
                        ),
                        Ok(k) => UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                            crate::wire::SplitPanelSpec {
                                weight_state_key: Some(k),
                                ..s.clone()
                            },
                        ))),
                        Err(e) => UpdateOutcome::TypeMismatch(e),
                    }
                }
            }
            "CollapsedStateKey" => {
                if matches!(value, JVal::Null) {
                    UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                        crate::wire::SplitPanelSpec {
                            collapsed_state_key: None,
                            ..s.clone()
                        },
                    )))
                } else {
                    match coerce::string(value) {
                        Ok(k) if k.trim().is_empty() => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'collapsedStateKey' must be a non-empty string".into(),
                        ),
                        Ok(k) if k.starts_with("host.") => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'collapsedStateKey' must not start with 'host.'".into(),
                        ),
                        Ok(k) => UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                            crate::wire::SplitPanelSpec {
                                collapsed_state_key: Some(k),
                                ..s.clone()
                            },
                        ))),
                        Err(e) => UpdateOutcome::TypeMismatch(e),
                    }
                }
            }
            "MinWeight" => {
                if matches!(value, JVal::Null) {
                    UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                        crate::wire::SplitPanelSpec {
                            min_weight: None,
                            ..s.clone()
                        },
                    )))
                } else {
                    match coerce::float(value) {
                        Ok(x) if !x.is_finite() || !(0.05..=0.95).contains(&x) => {
                            UpdateOutcome::TypeMismatch(
                                "SplitPanel 'minWeight' must be a finite number in [0.05, 0.95]"
                                    .into(),
                            )
                        }
                        Ok(x) if x > s.max_weight.unwrap_or(0.95) => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'minWeight' must not exceed 'maxWeight'".into(),
                        ),
                        Ok(x) => UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                            crate::wire::SplitPanelSpec {
                                min_weight: Some(x),
                                ..s.clone()
                            },
                        ))),
                        Err(e) => UpdateOutcome::TypeMismatch(e),
                    }
                }
            }
            "MaxWeight" => {
                if matches!(value, JVal::Null) {
                    UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                        crate::wire::SplitPanelSpec {
                            max_weight: None,
                            ..s.clone()
                        },
                    )))
                } else {
                    match coerce::float(value) {
                        Ok(x) if !x.is_finite() || !(0.05..=0.95).contains(&x) => {
                            UpdateOutcome::TypeMismatch(
                                "SplitPanel 'maxWeight' must be a finite number in [0.05, 0.95]"
                                    .into(),
                            )
                        }
                        Ok(x) if s.min_weight.unwrap_or(0.05) > x => UpdateOutcome::TypeMismatch(
                            "SplitPanel 'maxWeight' must not be less than 'minWeight'".into(),
                        ),
                        Ok(x) => UpdateOutcome::Updated(Box::new(NodeKind::SplitPanel(
                            crate::wire::SplitPanelSpec {
                                max_weight: Some(x),
                                ..s.clone()
                            },
                        ))),
                        Err(e) => UpdateOutcome::TypeMismatch(e),
                    }
                }
            }
            "Children" => NotSupported,
            _ => UnknownField,
        },
        NodeKind::Tabs(s) => match field {
            "Orientation" => patch(coerce::orientation(value), |x| {
                NodeKind::Tabs(crate::wire::TabsSpec {
                    orientation: x,
                    ..s.clone()
                })
            }),
            "Children" => NotSupported,
            _ => UnknownField,
        },
        NodeKind::Stepper(s) => match field {
            "ActiveStep" => patch(coerce::binding(value), |x| {
                NodeKind::Stepper(crate::wire::StepperSpec {
                    active_step: x,
                    ..s.clone()
                })
            }),
            "Children" => NotSupported,
            _ => UnknownField,
        },
        NodeKind::SummaryList(s) => match field {
            "Heading" => patch(coerce::text_source(value), |x| {
                NodeKind::SummaryList(crate::wire::SummaryListSpec {
                    heading: Some(x),
                    ..s.clone()
                })
            }),
            "Children" => NotSupported,
            _ => UnknownField,
        },
        NodeKind::Disclosure(s) => match field {
            "Heading" => patch(coerce::text_source(value), |x| {
                NodeKind::Disclosure(crate::wire::DisclosureSpec {
                    heading: x,
                    ..s.clone()
                })
            }),
            "Open" => patch(coerce::binding(value), |x| {
                NodeKind::Disclosure(crate::wire::DisclosureSpec {
                    open: x,
                    ..s.clone()
                })
            }),
            "DefaultOpen" => patch(coerce::boolean(value), |x| {
                NodeKind::Disclosure(crate::wire::DisclosureSpec {
                    default_open: x,
                    ..s.clone()
                })
            }),
            "Children" => NotSupported,
            _ => UnknownField,
        },
        NodeKind::Modal(_) | NodeKind::ScrollArea(_) => UnknownField,
        NodeKind::Divider(s) => match field {
            "Label" => patch(coerce::text_source(value), |x| {
                NodeKind::Divider(crate::wire::DividerSpec {
                    label: Some(x),
                    ..s.clone()
                })
            }),
            "Orientation" => patch(coerce::orientation(value), |x| {
                NodeKind::Divider(crate::wire::DividerSpec {
                    orientation: x,
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::FragmentDecl(s) => match field {
            "Name" => patch(coerce::string(value), |x| {
                NodeKind::FragmentDecl(crate::wire::FragmentDeclSpec {
                    name: x,
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        NodeKind::FragmentRef(s) => match field {
            "Name" => patch(coerce::string(value), |x| {
                NodeKind::FragmentRef(crate::wire::FragmentRefSpec {
                    name: x,
                    ..s.clone()
                })
            }),
            _ => UnknownField,
        },
        // Input / Visualisation / Custom / ErrorBoundary / Switch / Mount have
        // no top-level field surface.
        NodeKind::Form(_)
        | NodeKind::Filters(_)
        | NodeKind::Button(_)
        | NodeKind::Toggle(_)
        | NodeKind::FileUpload(_)
        | NodeKind::Select(_)
        | NodeKind::DataGrid(_)
        | NodeKind::Chart(_)
        | NodeKind::Map(_)
        | NodeKind::Custom(_)
        | NodeKind::ErrorBoundary(_)
        | NodeKind::Switch(_)
        | NodeKind::Drawing(_)
        | NodeKind::Mount(_) => NotSupported,
    }
}

// ─── UpdateProp nested dispatch — the v1 typed-traversal legs (§3.4) ─────────

enum NestedOutcome {
    Updated(Box<NodeKind>),
    FieldNotFound {
        segment: String,
        available: &'static [&'static str],
    },
    MissingIndex {
        list_field: &'static str,
        count: usize,
    },
    IndexOutOfRange {
        list_field: &'static str,
        count: usize,
        requested: usize,
    },
    NotSupported,
    TypeMismatch(String),
}

fn nested_patch<T>(r: Result<T, String>, build: impl FnOnce(T) -> NodeKind) -> NestedOutcome {
    match r {
        Ok(v) => NestedOutcome::Updated(Box::new(build(v))),
        Err(detail) => NestedOutcome::TypeMismatch(detail),
    }
}

/// The sole leaf shape the v1 legs accept: exactly one trailing un-indexed field.
fn leaf_of(rest: &[PathSeg]) -> Option<&str> {
    match rest {
        [seg] if seg.index.is_none() => Some(&seg.field),
        _ => None,
    }
}

fn update_nested(segs: &[PathSeg], value: &JVal, kind: &NodeKind) -> NestedOutcome {
    use NestedOutcome::{FieldNotFound, IndexOutOfRange, MissingIndex, NotSupported};
    let Some((head, rest)) = segs.split_first() else {
        return NotSupported;
    };

    match kind {
        NodeKind::DataGrid(s) => {
            if head.field != "Columns" {
                return FieldNotFound {
                    segment: head.field.clone(),
                    available: &["Columns"],
                };
            }
            let Some(i) = head.index else {
                return MissingIndex {
                    list_field: "Columns",
                    count: s.columns.len(),
                };
            };
            if i >= s.columns.len() {
                return IndexOutOfRange {
                    list_field: "Columns",
                    count: s.columns.len(),
                    requested: i,
                };
            }
            let rebuild = |col: crate::wire::ColumnErased| {
                let mut spec = s.clone();
                spec.columns[i] = col;
                NodeKind::DataGrid(spec)
            };
            let col = &s.columns[i];
            match leaf_of(rest) {
                None => NotSupported,
                Some("Label") => nested_patch(coerce::string(value), |x| {
                    rebuild(crate::wire::ColumnErased {
                        label: x,
                        ..col.clone()
                    })
                }),
                Some("Format") => nested_patch(coerce::cell_format(value), |x| {
                    rebuild(crate::wire::ColumnErased {
                        format: x,
                        ..col.clone()
                    })
                }),
                Some("Width") => nested_patch(coerce::column_width(value), |x| {
                    rebuild(crate::wire::ColumnErased {
                        width: x,
                        ..col.clone()
                    })
                }),
                Some("Field") => nested_patch(coerce::string(value), |x| {
                    rebuild(crate::wire::ColumnErased {
                        field: Some(x),
                        ..col.clone()
                    })
                }),
                // Closure-bearing — never addressable.
                Some("Value") | Some("Kind") => NotSupported,
                Some(other) => FieldNotFound {
                    segment: other.to_string(),
                    available: &["Label", "Field", "Format", "Width"],
                },
            }
        }
        NodeKind::Chart(s) => {
            if head.field != "YFields" {
                return FieldNotFound {
                    segment: head.field.clone(),
                    available: &["YFields"],
                };
            }
            let Some(i) = head.index else {
                return MissingIndex {
                    list_field: "YFields",
                    count: s.y_fields.len(),
                };
            };
            if i >= s.y_fields.len() {
                return IndexOutOfRange {
                    list_field: "YFields",
                    count: s.y_fields.len(),
                    requested: i,
                };
            }
            if !rest.is_empty() {
                return NotSupported;
            }
            nested_patch(coerce::string(value), |x| {
                let mut spec = s.clone();
                spec.y_fields[i] = x;
                NodeKind::Chart(spec)
            })
        }
        NodeKind::Tabs(s) => {
            // An absent header list addresses like an empty one.
            let headers = s.tab_headers.clone().unwrap_or_default();
            if head.field != "TabHeaders" {
                return FieldNotFound {
                    segment: head.field.clone(),
                    available: &["TabHeaders"],
                };
            }
            let Some(i) = head.index else {
                return MissingIndex {
                    list_field: "TabHeaders",
                    count: headers.len(),
                };
            };
            if i >= headers.len() {
                return IndexOutOfRange {
                    list_field: "TabHeaders",
                    count: headers.len(),
                    requested: i,
                };
            }
            let hdr = headers[i].clone();
            let rebuild = |h: crate::wire::TabHeader| {
                let mut hs = headers.clone();
                hs[i] = h;
                NodeKind::Tabs(crate::wire::TabsSpec {
                    tab_headers: Some(hs),
                    ..s.clone()
                })
            };
            match leaf_of(rest) {
                None => NotSupported,
                Some("Label") => nested_patch(coerce::text_source(value), |x| {
                    rebuild(crate::wire::TabHeader {
                        label: x,
                        ..hdr.clone()
                    })
                }),
                Some("Icon") => nested_patch(coerce::icon_source(value), |x| {
                    rebuild(crate::wire::TabHeader {
                        icon: Some(x),
                        ..hdr.clone()
                    })
                }),
                // Optional typed binding; replacing it installs the value.
                Some("Disabled") => nested_patch(coerce::binding(value), |x| {
                    rebuild(crate::wire::TabHeader {
                        disabled: Some(x),
                        ..hdr.clone()
                    })
                }),
                Some(other) => FieldNotFound {
                    segment: other.to_string(),
                    available: &["Label", "Icon", "Disabled"],
                },
            }
        }
        NodeKind::Form(s) => {
            if head.field != "Fields" {
                return FieldNotFound {
                    segment: head.field.clone(),
                    available: &["Fields"],
                };
            }
            let Some(i) = head.index else {
                return MissingIndex {
                    list_field: "Fields",
                    count: s.fields.len(),
                };
            };
            if i >= s.fields.len() {
                return IndexOutOfRange {
                    list_field: "Fields",
                    count: s.fields.len(),
                    requested: i,
                };
            }
            let fld = &s.fields[i];
            let rebuild = |f: crate::wire::FormField| {
                let mut spec = s.clone();
                spec.fields[i] = f;
                NodeKind::Form(spec)
            };
            match leaf_of(rest) {
                None => NotSupported,
                Some("Label") => nested_patch(coerce::text_source(value), |x| {
                    rebuild(crate::wire::FormField {
                        label: x,
                        ..fld.clone()
                    })
                }),
                Some("Required") => nested_patch(coerce::boolean(value), |x| {
                    rebuild(crate::wire::FormField {
                        required: x,
                        ..fld.clone()
                    })
                }),
                Some("Help") => nested_patch(coerce::text_source(value), |x| {
                    rebuild(crate::wire::FormField {
                        help: Some(x),
                        ..fld.clone()
                    })
                }),
                // Id is the form-store key; Kind is closure-bearing.
                Some("Id") | Some("Kind") => NotSupported,
                Some(other) => FieldNotFound {
                    segment: other.to_string(),
                    available: &["Label", "Required", "Help"],
                },
            }
        }
        _ => NotSupported,
    }
}

// ─── ReplaceBinding slot dispatch ────────────────────────────────────────────

/// A `ReplaceBinding`'s `Static` value read by the slot's own decode rule
/// (WIRE_FORMAT §3.4 and §5): the target node is re-encoded with the op's wire
/// binding at the member and decoded. An error AT that member is the refusal
/// (Phase 2943, `Err`); a value the slot reads is written as the typed value the
/// decoder makes of it (Phase 2955, `Ok(Some(kind))`, the decoded kind, as
/// `write_reached` writes an `UpdateProp`), so a `Sparkline.Source` holds a
/// `FloatSeq` rather than the op's untyped `Ast`. `Ok(None)` when nothing is
/// re-read: any binding but a `Static` (an unreadable default is carried, Phase
/// 2926), or a node that does not decode for a reason elsewhere.
fn read_static(
    op: &TreeOp,
    binding: &Binding,
    node: &Node,
    slot: &str,
) -> Result<Option<NodeKind>, String> {
    if !matches!(binding, Binding::Static { .. }) {
        return Ok(None);
    }
    let mut chars = slot.chars();
    let Some(first) = chars.next() else {
        return Ok(None);
    };
    let member = first.to_ascii_lowercase().to_string() + chars.as_str();
    let Ok(JVal::Obj(op_members)) = crate::canonical::parse(&crate::wire::encode_op(op)) else {
        return Err("the op does not re-encode".to_string());
    };
    let Some((_, wire_binding)) = op_members.into_iter().find(|(k, _)| k == "binding") else {
        return Ok(None);
    };
    let Ok(JVal::Obj(mut node_members)) = crate::canonical::parse(&crate::wire::encode_node(node))
    else {
        return Err("the node does not re-encode".to_string());
    };
    let Some((_, JVal::Obj(kind_members))) = node_members.iter_mut().find(|(k, _)| k == "kind")
    else {
        return Err("the node has no kind object".to_string());
    };
    // `Switch.On` is written either as `on` or as the compact `stateKey`;
    // `Embed.Src` clears any active inline `srcDoc` sibling.
    kind_members.retain(|(k, _)| {
        *k != member
            && !(member == "on" && k == "stateKey")
            && !(matches!(node.kind, NodeKind::Embed(_)) && member == "src" && k == "srcDoc")
    });
    kind_members.push((member.clone(), wire_binding));
    let written = crate::canonical::render_canonical(&JVal::Obj(node_members));
    match crate::wire::decode_node(&written) {
        Ok(decoded) => Ok(Some(decoded.kind)),
        Err(error) => {
            let at = format!("$.kind.{member}");
            let under = error.path.strip_prefix(&at).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with('.') || rest.starts_with('[')
            });
            if under { Err(error.message) } else { Ok(None) }
        }
    }
}

/// The §3.4 reach row a top-level `UpdateProp` path names, as its wire member
/// and whether it is binding-typed: every member the kind declares, named by its
/// PascalCase field name, except a closure-typed member and one that holds a
/// node. Read from the generated `UPDATE_PROP_REACH`, the rule applied to the
/// IDL at generation, so a member a later revision declares is reached as soon
/// as it is declared.
fn reached_member(kind: &NodeKind, path: &str) -> Option<(&'static str, bool)> {
    let (tag, camel) = (kind.type_name(), member_name(path)?);
    crate::wire::UPDATE_PROP_REACH
        .iter()
        .find(|(k, m, _)| *k == tag && *m == camel)
        .map(|(_, m, binding)| (*m, *binding))
}

/// Whether a top-level `UpdateProp` path names a member the kind declares and
/// §3.4's rule does not reach (a closure-typed one, or one that holds a node):
/// a refusal there is `PathNotSupportedYet`, and at a name the kind does not
/// declare `FieldNotFound` (ruled Phase 2950). Read from the generated
/// `UPDATE_PROP_EXCLUDED`.
fn excluded_member(kind: &NodeKind, path: &str) -> bool {
    let (tag, Some(camel)) = (kind.type_name(), member_name(path)) else {
        return false;
    };
    crate::wire::UPDATE_PROP_EXCLUDED
        .iter()
        .any(|(k, m)| *k == tag && *m == camel)
}

/// The wire member a top-level path names by its PascalCase field name.
fn member_name(path: &str) -> Option<String> {
    let mut chars = path.chars();
    let first = chars.next()?;
    first
        .is_ascii_uppercase()
        .then(|| first.to_ascii_lowercase().to_string() + chars.as_str())
}

/// Write a reached member the per-kind dispatch does not name. The node,
/// holding the op's value at the member (`null` clears it), is decoded by this
/// host's node decoder, and the decoded kind is the result: the value is read by
/// the member's own decode rule and an omitted default dropped, so the tree
/// holds only what a decode could have produced.
fn write_reached(member: &str, value: &JVal, node: &Node) -> UpdateOutcome {
    let Ok(JVal::Obj(mut node_members)) = crate::canonical::parse(&crate::wire::encode_node(node))
    else {
        return UpdateOutcome::TypeMismatch("the node does not re-encode".to_string());
    };
    let Some((_, JVal::Obj(kind_members))) = node_members.iter_mut().find(|(k, _)| k == "kind")
    else {
        return UpdateOutcome::TypeMismatch("the node has no kind object".to_string());
    };
    kind_members.retain(|(k, _)| {
        k != member
            && !(matches!(node.kind, NodeKind::Embed(_))
                && !matches!(value, JVal::Null)
                && ((member == "srcDoc" && k == "src") || (member == "src" && k == "srcDoc")))
    });
    if !matches!(value, JVal::Null) {
        kind_members.push((member.to_string(), value.clone()));
    }
    let written = crate::canonical::render_canonical(&JVal::Obj(node_members));
    match crate::wire::decode_node(&written) {
        Ok(decoded) => UpdateOutcome::Updated(Box::new(decoded.kind)),
        Err(e) if e.code == crate::wire::DecodeErrorCode::LimitExceeded => {
            UpdateOutcome::OverLimit(e.message)
        }
        Err(e) => UpdateOutcome::TypeMismatch(e.message),
    }
}

/// `UpdateProp` at a binding-typed member, as the `ReplaceBinding` naming the
/// member as its slot (§3.4): the value is read as the decoder reads that
/// member, a binding object as itself and any other value as a `Static`.
fn as_replace_binding(target: &str, slot: &str, value: &JVal) -> Result<TreeOp, String> {
    let is_binding = matches!(value.field("$type"), Some(JVal::Str(tag))
        if crate::wire::CONSTRUCT_TOKENS.contains(&format!("Binding.{tag}").as_str()));
    let binding = if is_binding {
        value.clone()
    } else {
        JVal::Obj(vec![
            ("$type".to_string(), JVal::Str("Static".to_string())),
            ("value".to_string(), value.clone()),
        ])
    };
    let op = JVal::Obj(vec![
        ("$type".to_string(), JVal::Str("ReplaceBinding".to_string())),
        ("binding".to_string(), binding),
        ("slot".to_string(), JVal::Str(slot.to_string())),
        ("target".to_string(), JVal::Str(target.to_string())),
    ]);
    crate::wire::decode_op(&crate::canonical::render_canonical(&op)).map_err(|e| e.message)
}

/// A kind's slots are exactly its binding-typed fields (WIRE_FORMAT §3.4,
/// Phase 2942), each named by its PascalCase field name; any other name, the
/// retired `Source` on `Metric` / `LabelValueRow` included, is `SlotNotFound`.
fn replace_binding(slot: &str, b: &Binding, kind: &NodeKind) -> Option<NodeKind> {
    match (kind, slot) {
        (NodeKind::Metric(s), "Value") => Some(NodeKind::Metric(crate::wire::MetricSpec {
            value: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Metric(s), "Trend") => Some(NodeKind::Metric(crate::wire::MetricSpec {
            trend: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::Sparkline(_), "Source") => {
            Some(NodeKind::Sparkline(crate::wire::SparklineSpec {
                source: b.clone(),
            }))
        }
        (NodeKind::Progress(s), "Fraction") => {
            Some(NodeKind::Progress(crate::wire::ProgressSpec {
                fraction: b.clone(),
                ..s.clone()
            }))
        }
        (NodeKind::LabelValueRow(s), "Value") => {
            Some(NodeKind::LabelValueRow(crate::wire::LabelValueRowSpec {
                value: b.clone(),
                ..s.clone()
            }))
        }
        (NodeKind::Stepper(s), "ActiveStep") => Some(NodeKind::Stepper(crate::wire::StepperSpec {
            active_step: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Button(s), "Disabled") => Some(NodeKind::Button(crate::wire::ButtonSpec {
            disabled: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::Toggle(s), "Value") => Some(NodeKind::Toggle(crate::wire::ToggleSpec {
            value: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Toggle(s), "Disabled") => Some(NodeKind::Toggle(crate::wire::ToggleSpec {
            disabled: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::Select(s), "Disabled") => Some(NodeKind::Select(crate::wire::SelectSpec {
            disabled: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::Form(s), "Disabled") => Some(NodeKind::Form(crate::wire::FormSpec {
            disabled: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::FileUpload(s), "Disabled") => {
            Some(NodeKind::FileUpload(crate::wire::FileUploadSpec {
                disabled: Some(b.clone()),
                ..s.clone()
            }))
        }
        (NodeKind::DataGrid(s), "Source") => Some(NodeKind::DataGrid(crate::wire::GridSpec {
            source: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Chart(s), "Source") => Some(NodeKind::Chart(crate::wire::ChartSpec {
            source: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Map(s), "Source") => Some(NodeKind::Map(crate::wire::MapSpec {
            source: b.clone(),
            ..s.clone()
        })),
        (NodeKind::DataGrid(s), "RowTotal") => Some(NodeKind::DataGrid(crate::wire::GridSpec {
            row_total: Some(b.clone()),
            ..s.clone()
        })),
        (NodeKind::Embed(s), "Src") => Some(NodeKind::Embed(crate::wire::EmbedSpec {
            src: Some(b.clone()),
            src_doc: None,
            ..s.clone()
        })),
        (NodeKind::Image(s), "Src") => Some(NodeKind::Image(crate::wire::ImageSpec {
            src: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Link(s), "Href") => Some(NodeKind::Link(crate::wire::LinkSpec {
            href: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Media(s), "Src") => Some(NodeKind::Media(crate::wire::MediaSpec {
            src: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Modal(s), "Open") => Some(NodeKind::Modal(crate::wire::ModalSpec {
            open: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Toast(s), "Open") => Some(NodeKind::Toast(crate::wire::ToastSpec {
            open: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Disclosure(s), "Open") => {
            Some(NodeKind::Disclosure(crate::wire::DisclosureSpec {
                open: b.clone(),
                ..s.clone()
            }))
        }
        (NodeKind::Select(s), "Source") => Some(NodeKind::Select(crate::wire::SelectSpec {
            source: b.clone(),
            ..s.clone()
        })),
        // A multi-select carries `values` and no `value` (WIRE_FORMAT 3.2), so it has
        // no `Value` slot, whatever the binding (3.4, ruled 2026-12-03, Phase 2954).
        (NodeKind::Select(s), "Value") if !s.multiple => {
            Some(NodeKind::Select(crate::wire::SelectSpec {
                value: Some(b.clone()),
                ..s.clone()
            }))
        }
        (NodeKind::Select(s), "Values") => Some(NodeKind::Select(crate::wire::SelectSpec {
            values: Some(b.clone()),
            ..s.clone()
        })),
        // The spec holds one selector; `stateKey` is only its compact wire
        // spelling, so writing `on` replaces a switch spelled either way.
        (NodeKind::Switch(s), "On") => Some(NodeKind::Switch(crate::wire::SwitchSpec {
            on: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Tabs(s), "ActiveIndex") => Some(NodeKind::Tabs(crate::wire::TabsSpec {
            active_index: b.clone(),
            ..s.clone()
        })),
        (NodeKind::Tabs(s), "ActiveTag") => Some(NodeKind::Tabs(crate::wire::TabsSpec {
            active_tag: Some(b.clone()),
            ..s.clone()
        })),
        _ => None,
    }
}

// ─── Single-op apply ─────────────────────────────────────────────────────────

fn set_kind(root: &Node, target: &str, kind: NodeKind) -> Option<Node> {
    let mut new_tree = root.clone();
    let node = find_node_mut(&mut new_tree, target)?;
    node.kind = kind;
    Some(new_tree)
}

// ─── Kept members (WIRE_FORMAT §15.8, Phase 2883) ────────────────────────────
//
// No op writes or names a kept member. An op that writes a declared member
// replaces that member's whole value, so the kept members under it go and the
// op's own value brings the kept members its bytes carry; `EditNode` replaces the
// kind's. `RemoveNode` takes the node's slot with the node, and the structural
// ops (`InsertChild`, `MoveNode`, `ReorderChildren`) and `PatchStyle` touch no
// kept member of any node. Every other object keeps its kept members through
// every op. No structural op here rebuilds a list that holds no nodes (the
// parallel `Tabs` lists are written only by `UpdateProp`), so no kept member is
// ever re-keyed.

/// `ActiveStep` → `activeStep`: the wire name of a field or slot an op names.
fn wire_key(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) => c.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// The member an op writes whole.
struct Written<'a> {
    /// The node the op writes.
    target: &'a str,
    /// The member's place inside the node.
    place: Vec<KeptStep>,
    /// Where the op's own JSON holds the value it writes; `None` for an
    /// `UpdateProp`, whose value is a payload judged against the written member.
    from_op: Option<Vec<KeptStep>>,
}

fn written(op: &TreeOp) -> Option<Written<'_>> {
    let key = |k: &str| KeptStep::Key(k.to_string());
    let w = |target, place, from_op| Written {
        target,
        place,
        from_op,
    };
    match op {
        TreeOp::EditNode { target, .. } => {
            Some(w(target, vec![key("kind")], Some(vec![key("newKind")])))
        }
        TreeOp::UpdateAccessibility { target, .. } => Some(w(
            target,
            vec![key("accessibility")],
            Some(vec![key("accessibility")]),
        )),
        TreeOp::UpdateStyle { target, .. } => {
            Some(w(target, vec![key("style")], Some(vec![key("style")])))
        }
        TreeOp::UpdateTooltip { target, .. } => {
            Some(w(target, vec![key("tooltip")], Some(vec![key("tooltip")])))
        }
        TreeOp::UpdateState { target, .. } => {
            Some(w(target, vec![key("state")], Some(vec![key("state")])))
        }
        TreeOp::ReplaceBinding { target, slot, .. } => Some(w(
            target,
            vec![key("kind"), KeptStep::Key(wire_key(slot))],
            Some(vec![key("binding")]),
        )),
        TreeOp::UpdateProp { target, path, .. } => {
            let mut place = vec![key("kind")];
            for seg in parse_path(path).ok()? {
                place.push(KeptStep::Key(wire_key(&seg.field)));
                if let Some(i) = seg.index {
                    place.push(KeptStep::Index(i));
                }
            }
            Some(w(target, place, None))
        }
        TreeOp::PatchStyle { .. }
        | TreeOp::InsertChild { .. }
        | TreeOp::RemoveNode { .. }
        | TreeOp::MoveNode { .. }
        | TreeOp::ReorderChildren { .. }
        | TreeOp::ReplaceRoot { .. }
        | TreeOp::AppendText { .. }
        | TreeOp::Batch(_, _) => None,
    }
}

/// [`apply_one`] under the object-local rule, over the op's own kept slot.
fn apply_one_kept(
    op: &TreeOp,
    root: &Node,
    telem: &mut Vec<OpApplyTelemetryRecord>,
) -> AResult<Node> {
    let (result, carried) = match op {
        // The value is a payload: what it carries undeclared is measured by
        // decoding it into the member it writes.
        TreeOp::UpdateProp { value, .. } => {
            let (r, k) = KeptMembers::of_value(value, || apply_one(op, root, telem));
            (r, Some(k))
        }
        _ => (apply_one(op, root, telem), None),
    };
    let mut tree = result?;
    if let Some(Written {
        target,
        place,
        from_op,
    }) = written(op)
    {
        let incoming = match (carried, from_op) {
            (Some(k), _) => k,
            (None, Some(at)) => op.kept_members().under(&at),
            (None, None) => KeptMembers::empty(),
        };
        if let Some(node) = find_node_mut(&mut tree, target) {
            node.kept_members = node.kept_members.replaced_under(&place, &incoming);
        }
    }
    Ok(tree)
}

fn apply_one(op: &TreeOp, root: &Node, telem: &mut Vec<OpApplyTelemetryRecord>) -> AResult<Node> {
    match op {
        TreeOp::EditNode {
            target, new_kind, ..
        } => {
            let Some(new_tree) = set_kind(root, target, new_kind.clone()) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            telem.push(OpApplyTelemetryRecord {
                op: "EditNode",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::UpdateProp {
            target,
            path,
            value,
            ..
        } => {
            let segs = parse_path(path).map_err(|e| ApplyError {
                code: ApplyErrorCode::PathInvalid,
                message: format!("Path '{path}' is structurally invalid: {e}."),
                batch_index: None,
            })?;
            let Some(target_node) = find_node(root, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            let finish = |kind: NodeKind, telem: &mut Vec<OpApplyTelemetryRecord>| {
                let Some(new_tree) = set_kind(root, target, kind) else {
                    return fail(
                        ApplyErrorCode::NodeNotFound,
                        format!("Node '{target}' not found in tree."),
                    );
                };
                telem.push(OpApplyTelemetryRecord {
                    op: "UpdateProp",
                    target_id: target.clone(),
                });
                Ok(new_tree)
            };
            if segs.len() == 1 && segs[0].index.is_none() {
                // Top-level path — the per-kind field dispatch answers first; a
                // member it does not name is reached by §3.4's derived rule.
                let mut outcome = update_field(path, value, &target_node.kind);
                let reached = match outcome {
                    UpdateOutcome::UnknownField | UpdateOutcome::NotSupported => {
                        reached_member(&target_node.kind, path)
                    }
                    _ => None,
                };
                if let Some((member, binding)) = reached {
                    if binding && !matches!(value, JVal::Null) {
                        let rb = match as_replace_binding(target, path, value) {
                            Ok(rb) => rb,
                            Err(detail) => {
                                return fail(
                                    ApplyErrorCode::KindMismatch,
                                    format!(
                                        "UpdateProp value for '{path}' on node '{target}' does not match the field's expected type: {detail}"
                                    ),
                                );
                            }
                        };
                        return match apply_one(&rb, root, &mut Vec::new()) {
                            Ok(tree) => {
                                telem.push(OpApplyTelemetryRecord {
                                    op: "UpdateProp",
                                    target_id: target.clone(),
                                });
                                Ok(tree)
                            }
                            Err(e) if e.code == ApplyErrorCode::SlotNotFound => fail(
                                ApplyErrorCode::FieldNotFound,
                                format!(
                                    "Field '{path}' not found on node '{target}': {}",
                                    e.message
                                ),
                            ),
                            Err(e) => Err(e),
                        };
                    }
                    outcome = write_reached(member, value, target_node);
                } else if matches!(
                    outcome,
                    UpdateOutcome::UnknownField | UpdateOutcome::NotSupported
                ) {
                    // Refused: a declared member the rule does not reach is
                    // PathNotSupportedYet, an undeclared name FieldNotFound.
                    outcome = if excluded_member(&target_node.kind, path) {
                        UpdateOutcome::NotSupported
                    } else {
                        UpdateOutcome::UnknownField
                    };
                }
                match outcome {
                    UpdateOutcome::Updated(kind) => finish(*kind, telem),
                    UpdateOutcome::UnknownField => fail(
                        ApplyErrorCode::FieldNotFound,
                        format!("Field '{path}' not found on node '{target}'."),
                    ),
                    UpdateOutcome::NotSupported => fail(
                        ApplyErrorCode::PathNotSupportedYet,
                        format!(
                            "Path '{path}' on node '{target}' is not yet supported by the apply engine."
                        ),
                    ),
                    UpdateOutcome::TypeMismatch(detail) => fail(
                        ApplyErrorCode::KindMismatch,
                        format!(
                            "UpdateProp value for '{path}' on node '{target}' does not match the field's expected type: {detail}"
                        ),
                    ),
                    UpdateOutcome::OverLimit(detail) => fail(
                        ApplyErrorCode::LimitExceeded,
                        format!(
                            "UpdateProp value for '{path}' on node '{target}' is past a wire limit: {detail}"
                        ),
                    ),
                }
            } else {
                // Nested path — the per-kind typed traversal.
                match update_nested(&segs, value, &target_node.kind) {
                    NestedOutcome::Updated(kind) => finish(*kind, telem),
                    NestedOutcome::MissingIndex { list_field, count } => fail(
                        ApplyErrorCode::PathInvalid,
                        format!(
                            "Field '{list_field}' on node '{target}' is a list — address an element with a 0-based index (the list has {count} element(s))."
                        ),
                    ),
                    NestedOutcome::IndexOutOfRange {
                        list_field,
                        count,
                        requested,
                    } => {
                        let range = if count == 0 {
                            "the list is empty".to_string()
                        } else {
                            format!("valid: 0..{}", count - 1)
                        };
                        fail(
                            ApplyErrorCode::PositionOutOfRange,
                            format!(
                                "Index {requested} is out of range for '{list_field}' on node '{target}' ({range})."
                            ),
                        )
                    }
                    NestedOutcome::FieldNotFound { segment, available } => fail(
                        ApplyErrorCode::FieldNotFound,
                        format!(
                            "Field '{segment}' (in path '{path}') not found on node '{target}'. Available at this segment: {}.",
                            available.join(", ")
                        ),
                    ),
                    NestedOutcome::NotSupported => fail(
                        ApplyErrorCode::PathNotSupportedYet,
                        format!(
                            "Path '{path}' on node '{target}' is not yet supported by the apply engine."
                        ),
                    ),
                    NestedOutcome::TypeMismatch(detail) => fail(
                        ApplyErrorCode::KindMismatch,
                        format!(
                            "UpdateProp value for '{path}' on node '{target}' does not match the field's expected type: {detail}"
                        ),
                    ),
                }
            }
        }
        TreeOp::ReplaceBinding {
            target,
            slot,
            binding,
            ..
        } => {
            let Some(target_node) = find_node(root, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            let Some(new_kind) = replace_binding(slot, binding, &target_node.kind) else {
                return fail(
                    ApplyErrorCode::SlotNotFound,
                    format!("Binding slot '{slot}' not found on node '{target}'."),
                );
            };
            let new_kind = match read_static(op, binding, target_node, slot) {
                Ok(read) => read.unwrap_or(new_kind),
                Err(detail) => {
                    return fail(
                        ApplyErrorCode::KindMismatch,
                        format!(
                            "Binding value for slot '{slot}' on node '{target}' does not match the slot's expected type: {detail}"
                        ),
                    );
                }
            };
            let Some(new_tree) = set_kind(root, target, new_kind) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            telem.push(OpApplyTelemetryRecord {
                op: "ReplaceBinding",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::UpdateStyle { target, style, .. } => {
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            node.style = *style;
            telem.push(OpApplyTelemetryRecord {
                op: "UpdateStyle",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::PatchStyle { target, style, .. } => {
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            // Phase 2291 — a patch over the CURRENT style. A result equal to the
            // default record is the absent slot, as `UpdateStyle` stores it: the
            // `style` slot is omitted on the wire at its default.
            node.style = style.apply_to(node.style);
            telem.push(OpApplyTelemetryRecord {
                op: "PatchStyle",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::UpdateAccessibility {
            target,
            accessibility,
            ..
        } => {
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            // A record setting no member is the absent slot, which is how the
            // trait is removed (Phase 2527).
            node.accessibility =
                (*accessibility != Accessibility::default()).then(|| accessibility.clone());
            telem.push(OpApplyTelemetryRecord {
                op: "UpdateAccessibility",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::UpdateTooltip {
            target, tooltip, ..
        } => {
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            node.tooltip = tooltip.clone();
            telem.push(OpApplyTelemetryRecord {
                op: "UpdateTooltip",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::AppendText { target, delta, .. } => {
            // Phase 2537 — append a string delta to the literal text of a Text
            // or Markdown node; every other kind or non-literal text source is
            // refused with KindMismatch.
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            match &mut node.kind {
                NodeKind::Text(spec) => match &mut spec.text {
                    crate::wire::TextSource::Literal(existing) => existing.push_str(delta),
                    _ => {
                        return fail(
                            ApplyErrorCode::KindMismatch,
                            format!(
                                "AppendText on node '{target}' (Text): target Text node does not carry a Literal text source."
                            ),
                        );
                    }
                },
                NodeKind::Markdown(spec) => match &mut spec.text {
                    crate::wire::TextSource::Literal(existing) => existing.push_str(delta),
                    _ => {
                        return fail(
                            ApplyErrorCode::KindMismatch,
                            format!(
                                "AppendText on node '{target}' (Markdown): target Markdown node does not carry a Literal text source."
                            ),
                        );
                    }
                },
                other => {
                    return fail(
                        ApplyErrorCode::KindMismatch,
                        format!(
                            "AppendText on node '{target}' ({}): AppendText targets only Text and Markdown nodes.",
                            other.type_name()
                        ),
                    );
                }
            }
            telem.push(OpApplyTelemetryRecord {
                op: "AppendText",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::UpdateState { target, state, .. } => {
            let mut new_tree = root.clone();
            let Some(node) = find_node_mut(&mut new_tree, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            node.state = state.clone();
            telem.push(OpApplyTelemetryRecord {
                op: "UpdateState",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::InsertChild {
            parent_id, child, ..
        } => {
            let Some(parent) = find_node(root, parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{parent_id}' not found in tree."),
                );
            };
            // Bound only to validate the parent is child-bearing; 0.4.0's
            // append needs no index into it.
            let Some(_children) = layout_children(parent) else {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{parent_id}' (kind={}) has no children field — only child-bearing layout kinds accept structural child ops.",
                        kind_label(parent)
                    ),
                );
            };
            let existing: std::collections::HashSet<String> =
                all_node_ids(root).into_iter().collect();
            if let Some(duplicate) = all_node_ids(child)
                .into_iter()
                .find(|id| existing.contains(id))
            {
                return fail(
                    ApplyErrorCode::DuplicateNodeId,
                    format!(
                        "NodeId '{duplicate}' is already present in the tree; ids must be unique."
                    ),
                );
            }
            let mut new_tree = root.clone();
            // The two lookups above located this parent and its children field
            // in `root`, and `new_tree` is a clone of `root`, so both must be
            // found again here. They are nonetheless REFUSED rather than
            // asserted: this module's contract is that apply is total and never
            // panics, an `expect` is a claim about two lookups agreeing across a
            // clone, and the refusal is already spelled — `fail` costs nothing
            // and cannot be wrong.
            let Some(parent) = find_node_mut(&mut new_tree, parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{parent_id}' not found in tree."),
                );
            };
            // 0.4.0: InsertChild APPENDS. Placing a node anywhere else is
            // Batch [InsertChild, ReorderChildren] — order is stated by ids.
            let Some(children) = layout_children_mut(parent) else {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{parent_id}' has no children field — only child-bearing layout kinds accept structural child ops."
                    ),
                );
            };
            children.push(child.clone());
            telem.push(OpApplyTelemetryRecord {
                op: "InsertChild",
                target_id: parent_id.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::RemoveNode { target, .. } => {
            if root.id == *target {
                return fail(ApplyErrorCode::KindMismatch, "Cannot RemoveNode the root.");
            }
            let Some(parent) = find_layout_parent(root, target) else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            let parent_id = parent.id.clone();
            let mut new_tree = root.clone();
            // Refused rather than asserted, for the reason InsertChild records
            // above: apply is total, and the refusals are already spelled.
            let Some(parent) = find_node_mut(&mut new_tree, &parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{parent_id}' not found in tree."),
                );
            };
            let Some(children) = layout_children_mut(parent) else {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{parent_id}' has no children field — only child-bearing layout kinds accept structural child ops."
                    ),
                );
            };
            children.retain(|c| c.id != *target);
            telem.push(OpApplyTelemetryRecord {
                op: "RemoveNode",
                target_id: target.clone(),
            });
            Ok(new_tree)
        }
        TreeOp::MoveNode {
            target,
            new_parent_id,
            ..
        } => {
            if target == new_parent_id {
                return fail(
                    ApplyErrorCode::KindMismatch,
                    "Cannot move a node into itself.",
                );
            }
            if is_ancestor(target, new_parent_id, root) {
                return fail(
                    ApplyErrorCode::KindMismatch,
                    "Cannot move a node into its own descendant (would create a cycle).",
                );
            }
            let Some(moving) = find_node(root, target).cloned() else {
                return fail(
                    ApplyErrorCode::NodeNotFound,
                    format!("Node '{target}' not found in tree."),
                );
            };
            let Some(new_parent) = find_node(root, new_parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{new_parent_id}' not found in tree."),
                );
            };
            if layout_children(new_parent).is_none() {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{new_parent_id}' (kind={}) has no children field.",
                        kind_label(new_parent)
                    ),
                );
            }
            let after_remove = apply_one(
                &TreeOp::RemoveNode {
                    kept: KeptMembers::empty(),
                    target: target.clone(),
                },
                root,
                &mut vec![],
            )?;
            let inserted = apply_one(
                &TreeOp::InsertChild {
                    kept: KeptMembers::empty(),
                    parent_id: new_parent_id.clone(),
                    child: moving,
                },
                &after_remove,
                &mut vec![],
            )?;
            telem.push(OpApplyTelemetryRecord {
                op: "MoveNode",
                target_id: target.clone(),
            });
            Ok(inserted)
        }
        TreeOp::ReorderChildren {
            parent_id,
            new_order,
            ..
        } => {
            let Some(parent) = find_node(root, parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{parent_id}' not found in tree."),
                );
            };
            let Some(children) = layout_children(parent) else {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{parent_id}' (kind={}) has no children field.",
                        kind_label(parent)
                    ),
                );
            };
            let mut sorted_current: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
            sorted_current.sort_by(|a, b| ordinal_cmp(a, b));
            let mut sorted_new: Vec<&str> = new_order.iter().map(String::as_str).collect();
            sorted_new.sort_by(|a, b| ordinal_cmp(a, b));
            if sorted_current != sorted_new {
                return fail(
                    ApplyErrorCode::OrderingMismatch,
                    format!(
                        "ReorderChildren for '{parent_id}' did not list exactly the current child ids."
                    ),
                );
            }
            let reordered: Vec<Node> = new_order
                .iter()
                .filter_map(|id| children.iter().find(|c| &c.id == id).cloned())
                .collect();
            let mut new_tree = root.clone();
            // Refused rather than asserted, for the reason InsertChild records
            // above: apply is total, and the refusals these two lookups need are
            // already spelled.
            let Some(parent) = find_node_mut(&mut new_tree, parent_id) else {
                return fail(
                    ApplyErrorCode::ParentNotFound,
                    format!("Parent node '{parent_id}' not found in tree."),
                );
            };
            let Some(slot) = layout_children_mut(parent) else {
                return fail(
                    ApplyErrorCode::ChildlessKind,
                    format!(
                        "Node '{parent_id}' has no children field — only child-bearing layout kinds accept structural child ops."
                    ),
                );
            };
            *slot = reordered;
            telem.push(OpApplyTelemetryRecord {
                op: "ReorderChildren",
                target_id: parent_id.clone(),
            });
            Ok(new_tree)
        }
        // The whole-tree swap: the only op that legally changes the root id.
        TreeOp::ReplaceRoot { node, .. } => Ok(node.clone()),
        TreeOp::Batch(ops, _) => {
            let mut state = root.clone();
            for (i, inner) in ops.iter().enumerate() {
                match apply_one_kept(inner, &state, telem) {
                    Ok(next) => state = next,
                    Err(e) => {
                        // All-or-nothing: the caller discards partial telemetry
                        // with the error.
                        return Err(ApplyError {
                            code: ApplyErrorCode::BatchAborted,
                            message: format!("Batch aborted at inner op #{i}: {}", e.message),
                            batch_index: Some(i),
                        });
                    }
                }
            }
            Ok(state)
        }
    }
}

// ─── Public entry ────────────────────────────────────────────────────────────

/// Apply a single tree-op against `tree`, returning either the updated tree
/// plus emitted telemetry, or a structured [`ApplyError`]. `tree` is never
/// mutated. Fold across an op list to apply many; wrap in [`TreeOp::Batch`]
/// for atomic all-or-nothing application.
///
/// The op's own kept slot is applied under the object-local rule (WIRE_FORMAT
/// §15.8): the members a decoded op's JSON carried undeclared on the value it
/// writes land on the target node at that value's place. An authored op's slot
/// is empty.
pub fn apply(tree: &Node, op: &TreeOp) -> Result<ApplyOutcome, ApplyError> {
    let mut telem = Vec::new();
    let new_tree = apply_one_kept(op, tree, &mut telem)?;
    // The §21 apply-time guard. Only the ops that can grow the tree pay for it,
    // and it runs on the RESULT because the op alone does not determine either
    // figure — the same insert is fine under a shallow parent and over the line
    // under a deep one.
    if op_can_grow(op) {
        check_tree_limits(&new_tree)?;
    }
    // The §8.1 id-uniqueness guard, AFTER the limits: an op breaching both
    // reports `LimitExceeded` (the limitsApply corpus pins that order).
    check_installed_ids(&inserted_nodes(op), &new_tree)?;
    Ok(ApplyOutcome {
        new_tree,
        emitted_telemetry: telem,
    })
}

/// [`apply`] for an op in its [`KeptOp`] carrier. Since Phase 2957 the op holds
/// its own kept slot, so this is `apply(tree, &op.op)`.
pub fn apply_kept(tree: &Node, op: &KeptOp) -> Result<ApplyOutcome, ApplyError> {
    apply(tree, &op.op)
}

/// Apply-time §21 limits.
///
/// The decoder bounds what ARRIVES; nothing bounded what an apply produces. A
/// tree assembled op by op — a progressive stream of small frames, a replay, a
/// driven session, a WASM client — can grow past `MAX_NODE_DEPTH` or
/// `MAX_NODES` without any single op looking unusual, and the result is a tree
/// this host holds happily and NO host can decode, itself included on the next
/// round trip.
///
/// The failure was previously found late and attributed to nothing: a renderer
/// walking the tree refused at whichever node it happened to reach, naming a
/// node that is not at fault and an operation long finished. This names the op
/// that crossed the line, at the moment it crossed it.
///
/// WHICH OPS ARE CHECKED IS DERIVED FROM WHAT THEY CARRY, not listed. An op
/// whose [`inserted_nodes`] is non-empty puts nodes into the tree and is
/// checked: `InsertChild`, `ReplaceRoot`, an `EditNode` whose new kind holds
/// children, an `UpdateState` that attaches `onLoading` / `onEmpty`. The
/// derivation reads NODES, never ids, because a payload whose ids repeat has
/// fewer ids than nodes. `MoveNode` is checked as well: it adds no node, but
/// moving one legal branch under the leaf of another stacks two depths that
/// each passed. A `Batch` is checked when any member is.
///
/// The rest cannot grow the tree and are not charged a walk: `UpdateProp`,
/// `ReplaceBinding`, `UpdateStyle`, `PatchStyle`, `UpdateAccessibility` and `UpdateTooltip`
/// carry no node, `RemoveNode` shrinks, and `ReorderChildren` permutes. They still apply to a tree that is already over
/// a limit, which they did not put there.
fn op_can_grow(op: &TreeOp) -> bool {
    match op {
        TreeOp::MoveNode { .. } => true,
        TreeOp::Batch(inner, _) => inner.iter().any(op_can_grow),
        _ => !inserted_nodes(op).is_empty(),
    }
}

/// The subtree roots `op` puts INTO the tree, in the order it names them: an
/// inserted child, a replacement root, the nodes a new kind holds, a new
/// `state` block's alternatives, and a `Batch`'s members' insertions.
pub(crate) fn inserted_nodes(op: &TreeOp) -> Vec<&Node> {
    match op {
        TreeOp::InsertChild { child, .. } => vec![child],
        TreeOp::ReplaceRoot { node, .. } => vec![node],
        TreeOp::EditNode { new_kind, .. } => kind_child_nodes(new_kind),
        TreeOp::UpdateState { state, .. } => children::state_slots(state)
            .into_iter()
            .map(|s| s.node)
            .collect(),
        TreeOp::Batch(inner, _) => inner.iter().flat_map(inserted_nodes).collect(),
        TreeOp::UpdateProp { .. }
        | TreeOp::ReplaceBinding { .. }
        | TreeOp::UpdateStyle { .. }
        | TreeOp::PatchStyle { .. }
        | TreeOp::UpdateAccessibility { .. }
        | TreeOp::UpdateTooltip { .. }
        | TreeOp::AppendText { .. }
        | TreeOp::RemoveNode { .. }
        | TreeOp::MoveNode { .. }
        | TreeOp::ReorderChildren { .. } => Vec::new(),
    }
}

/// One walk yielding both axes: `(depth, count)`. Two walks would pay twice for
/// the same traversal.
fn tree_metrics(n: &Node) -> (usize, usize) {
    let mut depth = 1;
    let mut count = 1;
    for child in child_nodes(n) {
        let (d, c) = tree_metrics(child);
        count += c;
        if d + 1 > depth {
            depth = d + 1;
        }
    }
    (depth, count)
}

fn check_tree_limits(tree: &Node) -> Result<(), ApplyError> {
    let (depth, count) = tree_metrics(tree);
    if depth > MAX_NODE_DEPTH {
        return Err(ApplyError {
            code: ApplyErrorCode::LimitExceeded,
            message: format!(
                "Applying this op would nest nodes {depth} levels deep, past the \
                 wire limit MAX_NODE_DEPTH = {MAX_NODE_DEPTH}. The resulting tree \
                 would not decode on any host."
            ),
            batch_index: None,
        });
    }
    if count > MAX_NODES {
        return Err(ApplyError {
            code: ApplyErrorCode::LimitExceeded,
            message: format!(
                "Applying this op would produce a tree of {count} nodes, past the \
                 wire limit MAX_NODES = {MAX_NODES}. The resulting tree would not \
                 decode on any host."
            ),
            batch_index: None,
        });
    }
    Ok(())
}

/// Refuse a result in which an id the op installed is held by more than one
/// node (WIRE_FORMAT §8.1).
///
/// Every op addresses its target by id alone, so a tree that repeats one makes
/// every later id-addressed op ambiguous. The decoder accepts a repeated id,
/// and an apply could BUILD one from parts that each decoded cleanly: a
/// `ReplaceRoot` whose payload repeats an id, an `EditNode` or `UpdateState`
/// whose new nodes collide with the rest of the tree, an `InsertChild` whose
/// subtree repeats one (Phase 2172).
///
/// It reads the RESULT and charges the op only for the ids it installed. That
/// is what lets an `EditNode` restate the children it replaces and an
/// `UpdateState` replace an alternative with one of the same id: the old node
/// leaves as the new one arrives. A duplicate already present before the op is
/// not the op's to refuse - the decoder admits such a tree, and refusing every
/// later edit to it would strand a document the op did not break, the posture
/// the limits guard takes toward a tree already over a limit. A `Batch` is
/// checked once, on the tree it produces.
///
/// Cost: one walk of the result to count ids and one of the installed
/// subtrees, paid only by an op that installs nodes. This host keeps no id
/// index, so the rest of the tree must be walked to know what an installed id
/// could collide with.
fn check_installed_ids(installed: &[&Node], result: &Node) -> Result<(), ApplyError> {
    if installed.is_empty() {
        return Ok(());
    }
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for id in all_node_ids(result) {
        *counts.entry(id).or_insert(0) += 1;
    }
    for n in installed {
        if let Some(duplicate) = all_node_ids(n)
            .into_iter()
            .find(|id| counts.get(id).copied().unwrap_or(0) > 1)
        {
            return Err(ApplyError {
                code: ApplyErrorCode::DuplicateNodeId,
                message: format!(
                    "NodeId '{duplicate}' is already present in the tree; ids must be unique."
                ),
                batch_index: None,
            });
        }
    }
    Ok(())
}

/// Dry-run: whether `op` would apply cleanly against `tree`. By construction
/// this obeys the apply-envelope law the sibling hosts certify:
/// `can_apply(tree, op) ≡ apply(tree, op).is_ok()`.
pub fn can_apply(tree: &Node, op: &TreeOp) -> bool {
    apply(tree, op).is_ok()
}
