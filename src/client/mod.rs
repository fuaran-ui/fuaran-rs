//! The client session: the target-agnostic heart of the browser-native
//! (`wasm32`) client host. A [`ClientSession`] holds a decoded wire tree plus
//! its live binding sources, renders the tree to HTML through the shared
//! server renderer, applies tree-ops that mutate the held tree, and writes
//! reactive state slots — the decode → render → drive loop a client runs in
//! the browser.
//!
//! This module is **pure Rust with no `wasm32`-specific code** — it is exercised
//! natively by `tests/client.rs`, and the WASM tier ([`wasm`], compiled only
//! for `target_arch = "wasm32"`) is a thin marshalling shim over the same
//! session type. The delivery mode this enables (per the README): the codec +
//! renderer ship as a `wasm32` module; a thin generic JS loader mounts the
//! rendered HTML and drives the session client-side.
//!
//! **Interaction model.** The server renderer emits inert HTML (no event
//! handlers ride the wire — closures are `"<closure>"` sentinels, §4). A client
//! drives interactivity by writing the reactive stores — [`set_state`] /
//! [`set_filter`] — and re-rendering, which is exactly what the wire's
//! *write-back default* prescribes (an omitted handler over a writable
//! `Binding.State` / `Binding.Filter` slot writes the change back to that slot,
//! WIRE_FORMAT.md §"Control write-back default"). Structural edits arrive as
//! [`TreeOp`]s through [`apply_op`], gated by the same total apply engine the
//! headless host uses. The loop never trusts the client with capabilities the
//! wire didn't grant.
//!
//! [`set_state`]: ClientSession::set_state
//! [`set_filter`]: ClientSession::set_filter
//! [`apply_op`]: ClientSession::apply_op

mod dispatch;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

pub use dispatch::{ACTION_NAMES, Admitted, DispatchPolicy, DispatchStep, ReachedEffect};

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::canonical::{JVal, parse, render_canonical};
use crate::ops::{ApplyError, apply};
use crate::render::BindingSources;
use crate::render::bindings::{
    PreparedSourcesCache, ResolvedRows, resolve_rows, with_prepared_sources_cache,
};
use crate::render::egress::{EgressPolicy, deny_non_local_egress};
use crate::render::seeds::{apply_cached_state_seeds, collect_state_seeds};
use crate::render::server::render_to_html_preseeded;
use crate::wire::{DecodeError, Node, NodeKind, decode_node, decode_op};

/// A live client session over one wire tree. Holds the current tree + binding
/// sources + the ambient destination policy; renders, applies ops, and writes
/// reactive state.
pub struct ClientSession {
    tree: Node,
    sources: BindingSources,
    /// Phase 3064 — cached `Binding.State` seed declarations collected directly
    /// off `&self.tree`, invalidated whenever `self.tree` changes (`apply_decoded`
    /// / `adopt_tree`) so repeated `render` / `project_resolved` / `resolved_rows`
    /// calls skip re-walking the tree.
    state_seeds: OnceLock<HashMap<String, JVal>>,
    /// Phase 3060 — per-entry cache of transposed and decoded live tabular
    /// sources (`State` / `Query` / `Filter`), invalidated whenever the
    /// corresponding slot (or a seeded tree declaration) changes.
    prepared_sources: Arc<PreparedSourcesCache>,
    /// The AMBIENT destination policy every render performed by this session is
    /// checked against (`WIRE_FORMAT.md` §14.1).
    ///
    /// A session holds a tree that arrived over the wire — the case the
    /// deny default exists for — so [`ClientSession::new`] takes
    /// [`deny_non_local_egress`] and a host widens it BY NAME through
    /// [`with_egress_policy`](ClientSession::with_egress_policy). The C-ABI
    /// surface declares nothing, so every FFI-driven session (the browser
    /// module included) renders under the deny default.
    egress: EgressPolicy,
    /// What a dispatched event may do. Declares nothing until the host does.
    dispatch_policy: DispatchPolicy,
    /// The confirm questions a dispatched event asked and nobody has answered.
    /// Withdrawn whenever the held tree moves: a token addresses a position in
    /// the tree it was asked from, and an answer must never run what a later
    /// tree put there.
    pending_confirms: Vec<String>,
}

impl ClientSession {
    /// Decode a canonical wire `Node` JSON into a new session. The tree is
    /// held as the session's current root; binding sources start empty (the
    /// host seeds them with [`set_state`](Self::set_state) /
    /// [`set_filter`](Self::set_filter) / [`set_query`](Self::set_query)).
    pub fn new(wire_json: &str) -> Result<Self, DecodeError> {
        let tree = decode_node(wire_json)?;
        Ok(ClientSession {
            tree,
            sources: BindingSources::default(),
            state_seeds: OnceLock::new(),
            prepared_sources: Arc::new(PreparedSourcesCache::default()),
            egress: deny_non_local_egress(),
            dispatch_policy: DispatchPolicy::default(),
            pending_confirms: Vec::new(),
        })
    }

    /// Declare this session's destination policy (builder-style). Named rather
    /// than defaulted, so a host that widened its egress says so in its own
    /// source — a grep for `permissive` finds every one that did.
    #[must_use]
    pub fn with_egress_policy(mut self, policy: EgressPolicy) -> Self {
        self.egress = policy;
        self
    }

    /// The destination policy this session renders under.
    pub fn egress_policy(&self) -> &EgressPolicy {
        &self.egress
    }

    /// The current tree, re-encoded to canonical wire JSON — the round-trip
    /// exit point (persist, diff, or hand back to a headless peer).
    pub fn tree_json(&self) -> String {
        crate::wire::encode_node(&self.tree)
    }

    /// The current tree as a **resolved projection**, re-encoded to canonical
    /// wire JSON (Phase 650). Identical to [`tree_json`](Self::tree_json) except
    /// that every scalar-slot `Binding.Transform` is folded to the concrete value
    /// it evaluates to against the live sources — `TextSource::Bound(Transform)`
    /// becomes a literal, and the numeric scalar slots (`Metric.value`/`trend`,
    /// `LabelValueRow.value`) become a `Static` number. A **decode-only** consumer
    /// (a native render surface over this core) can then render already-resolved
    /// compute values without carrying an evaluator. Row-context Transforms and
    /// every non-Transform binding are left byte-identical to `tree_json` — the
    /// projection resolves only what a decode-only consumer cannot. See
    /// [`render::project`](crate::render::project).
    pub fn project_resolved(&self) -> String {
        with_prepared_sources_cache(&self.prepared_sources, || {
            crate::wire::encode_node(&crate::render::project_resolved(
                &self.seeded_sources(),
                &self.tree,
            ))
        })
    }

    /// The live sources with the CURRENT tree's `Binding.State` declarations
    /// laid under them (`WIRE_FORMAT.md` §24.4).
    ///
    /// Derived on each read rather than folded into `self.sources` at
    /// construction, and the difference is not cosmetic: `apply_op` replaces
    /// the tree, so a stored seed would outlive the declaration that produced
    /// it and keep filling a slot no reader declares any more. Deriving it
    /// keeps the seed a property of the tree in hand, and keeps the precedence
    /// §24.4 states — a `set_state` write and a host value both sit in
    /// `self.sources` and both win.
    ///
    /// `render` needs no wrapper: the shared server renderer runs the same pass
    /// itself, so client and server stay byte-identical for one tree.
    fn seeded_sources(&self) -> std::borrow::Cow<'_, BindingSources> {
        let seeds = self
            .state_seeds
            .get_or_init(|| collect_state_seeds(&self.tree));
        apply_cached_state_seeds(seeds, &self.sources)
    }

    /// Render the current tree to a body-fragment HTML string against the live
    /// binding sources (the shared server renderer, so client and server
    /// produce byte-identical markup for the same tree + sources — the
    /// hydration-parity contract).
    pub fn render(&self) -> String {
        with_prepared_sources_cache(&self.prepared_sources, || {
            let seeded = self.seeded_sources();
            render_to_html_preseeded(&self.egress, &self.tree, &seeded)
        })
    }

    /// The **resolved rows** of one row-bearing node (`DataGrid` / `Chart` /
    /// `Map` / `Sparkline`), evaluated against the live sources.
    ///
    /// The out-of-band companion to [`project_resolved`](Self::project_resolved),
    /// and it exists because that projection cannot carry this: a row-context
    /// `Transform` resolves to a *collection*, and the wire's `Static` slot
    /// erases a COMPUTED collection to `"<opaque>"` (§2 rule 11), so resolved
    /// rows cannot ride the tree. A decode-only consumer — a native render
    /// surface over this core — therefore has no way to obtain them from the
    /// tree JSON at all, and renders a data-bound grid empty no matter how much
    /// of the tree it understands. This hands them over directly instead,
    /// keeping the division the two tiers are built on: this core evaluates, the
    /// consumer renders.
    ///
    /// fuaran#665 narrowed *which* sources that argument covers, and did not
    /// retire it: an AUTHORED rows feed (`Static` / `State`) is now typed on the
    /// wire and does ride the tree, but a `Transform`- or `Query`-sourced feed
    /// still resolves only here. Both arrive through this one call, so a
    /// consumer needs no per-source knowledge — which is why the call is
    /// addressed by node id rather than by binding case.
    ///
    /// Addressed by **node id** rather than by kind, so the same call serves a
    /// chart or a map later without a second entry point.
    ///
    /// The three outcomes are deliberately distinct — see [`RowsOutcome`]. In
    /// particular an unresolved source is NOT flattened to zero rows: the two
    /// mean different things to a renderer (a loading surface versus an empty
    /// state), and this host's own renderer already distinguishes them.
    pub fn resolved_rows(&self, node_id: &str) -> RowsOutcome {
        let Some(node) = crate::introspect::get_node(&self.tree, node_id) else {
            return RowsOutcome::NoRowSource;
        };
        // The four row-bearing kinds. An exhaustive `match` would force every
        // future kind through this list, but most kinds legitimately have no row
        // source, so the catch-all is the honest shape here — the cost of missing
        // a new row-bearing kind is a `NoRowSource` a consumer can see, not a
        // silent wrong answer.
        let source = match &node.kind {
            NodeKind::DataGrid(spec) => &spec.source,
            NodeKind::Chart(spec) => &spec.source,
            NodeKind::Map(spec) => &spec.source,
            NodeKind::Sparkline(spec) => &spec.source,
            _ => return RowsOutcome::NoRowSource,
        };
        with_prepared_sources_cache(&self.prepared_sources, || {
            match resolve_rows(&self.seeded_sources(), source) {
                ResolvedRows::Rows(rows) => RowsOutcome::Rows(rows.into_owned()),
                ResolvedRows::NotResolved => RowsOutcome::NotResolved,
            }
        })
    }

    /// Apply a canonical wire `TreeOp` JSON against the held tree. On success
    /// the session adopts the new tree; on any failure the held tree is
    /// untouched (the apply engine never partially mutates). The returned
    /// `Result` mirrors the headless host's apply surface.
    pub fn apply_op(&mut self, op_json: &str) -> Result<(), ClientError> {
        let op = decode_op(op_json).map_err(ClientError::Decode)?;
        self.apply_decoded(&op).map_err(ClientError::Apply)
    }

    /// Apply an already-decoded op. The crate-internal half of
    /// [`apply_op`](Self::apply_op), for a caller that decoded the op for its own
    /// reasons — the [`edge`](crate::edge) tier journals the typed op before
    /// applying it — and needs the tree to move without paying for a second
    /// decode. Same total apply engine, same all-or-nothing guarantee.
    pub(crate) fn apply_decoded(&mut self, op: &crate::wire::TreeOp) -> Result<(), ApplyError> {
        let outcome = apply(&self.tree, op)?;
        self.adopt_tree(outcome.new_tree);
        Ok(())
    }

    /// The held tree. The in-memory companion to
    /// [`tree_json`](Self::tree_json), which already exposes the same value —
    /// crate-internal because a *consumer* holding a `&Node` would be reading
    /// this session's interior rather than its wire form, and the wire form is
    /// the contract.
    pub(crate) fn tree(&self) -> &Node {
        &self.tree
    }

    /// Adopt a tree a caller computed through **this crate's own apply engine**.
    /// Crate-internal by construction: it is the write half of
    /// [`tree`](Self::tree), it bypasses no validation that `apply_op` performs
    /// (there is none — `apply` is where the refusals live), and exposing it
    /// would let a host substitute a tree that never came from an op.
    pub(crate) fn adopt_tree(&mut self, tree: Node) {
        self.tree = tree;
        self.pending_confirms.clear();
        self.state_seeds = OnceLock::new();
        self.prepared_sources.retain_host_state(&self.sources.state);
    }

    /// Write a reactive `$state.<key>` slot from a JSON value (the write-back
    /// a decoded control performs when its handler is omitted). Re-render to
    /// observe the change. A non-JSON value is a [`ClientError::Decode`].
    pub fn set_state(&mut self, key: &str, value_json: &str) -> Result<(), ClientError> {
        let value = parse_value(value_json)?;
        self.sources.state.insert(key.to_string(), value);
        self.prepared_sources.invalidate_state(key);
        Ok(())
    }

    /// Write a `$filters.<name>` slot (the FilterStore write-back).
    pub fn set_filter(&mut self, name: &str, value_json: &str) -> Result<(), ClientError> {
        let value = parse_value(value_json)?;
        self.sources.filters.insert(name.to_string(), value);
        self.prepared_sources.invalidate_filter(name);
        Ok(())
    }

    /// Seed a `$queries.<name>` result slot (host-fed data for a `Binding.Query`
    /// consumer — the fetch is a host concern; the tree owns only the name).
    pub fn set_query(&mut self, name: &str, value_json: &str) -> Result<(), ClientError> {
        let value = parse_value(value_json)?;
        self.sources.query_results.insert(name.to_string(), value);
        self.prepared_sources.invalidate_query(name);
        Ok(())
    }
}

/// The outcome of a [`resolved_rows`](ClientSession::resolved_rows) request.
///
/// Three cases, not two, and the distinction is load-bearing: a consumer must
/// render an unresolved source (still loading, or a `Transform` that errored)
/// differently from a source that genuinely resolved to nothing. Collapsing them
/// would show "no data" for "not yet", which is the quiet-wrong-looking-right
/// failure this whole tier is built to avoid.
#[derive(Debug, Clone, PartialEq)]
pub enum RowsOutcome {
    /// The source resolved. Possibly to zero rows — that is an empty state, and
    /// the consumer should render it as one.
    Rows(Vec<JVal>),
    /// The source did not resolve: a `Transform` that errored, or a store the
    /// host has not fed yet. The consumer renders its LOADING surface, never an
    /// empty table. (This host's renderer makes the same choice.)
    NotResolved,
    /// No node carries that id, or the node's kind has no row source at all.
    /// A caller mistake rather than a data condition — a consumer asks this of a
    /// node it has just decoded and is currently rendering.
    NoRowSource,
}

/// A recoverable client-session failure: a malformed wire input, or a
/// structured apply-engine refusal.
#[derive(Debug, Clone)]
pub enum ClientError {
    Decode(DecodeError),
    Apply(ApplyError),
}

impl ClientError {
    /// A stable JSON envelope for the failure, shaped for the JS boundary:
    /// `{"error":{"class":"decode"|"apply","code":"…","path"?:"…","message":"…"}}`.
    pub fn to_json(&self) -> String {
        match self {
            ClientError::Decode(e) => {
                let path = render_canonical(&JVal::Str(e.path.clone()));
                let message = render_canonical(&JVal::Str(e.message.clone()));
                format!(
                    "{{\"error\":{{\"class\":\"decode\",\"code\":\"{}\",\"message\":{message},\"path\":{path}}}}}",
                    e.code.as_str()
                )
            }
            ClientError::Apply(e) => {
                let message = render_canonical(&JVal::Str(e.message.clone()));
                let batch = e
                    .batch_index
                    .map(|i| format!(",\"batchIndex\":{i}"))
                    .unwrap_or_default();
                format!(
                    "{{\"error\":{{\"class\":\"apply\",\"code\":\"{}\",\"message\":{message}{batch}}}}}",
                    e.code.as_str()
                )
            }
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Decode(e) => write!(f, "{e}"),
            ClientError::Apply(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Parse a JSON value string into a [`JVal`] for a store-write, mapping a parse
/// failure into the client `INVALID_JSON` decode error.
fn parse_value(value_json: &str) -> Result<JVal, ClientError> {
    parse(value_json).map_err(|e| {
        ClientError::Decode(DecodeError {
            code: crate::wire::DecodeErrorCode::InvalidJson,
            path: "$".to_string(),
            message: format!("state value is not valid JSON: {}", e.message),
            expected_shape: None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multi_widget_board(widget_count: usize) -> String {
        let fns = ["sum", "mean", "max", "min"];
        let cols = ["units", "revenue", "score"];
        let widgets: Vec<String> = (0..widget_count)
            .map(|idx| {
                let fn_name = fns[idx % fns.len()];
                let col = cols[idx % cols.len()];
                format!(
                    r#"{{"id":"m-{idx}","kind":{{"$type":"Metric","label":"M {idx}","value":{{"$type":"Transform","params":[{{"from":{{"$type":"Filter","name":"region"}},"name":"reg"}}],"pipeline":[{{"$type":"filter","pred":{{"$type":"binary","left":{{"$type":"col","name":"region"}},"op":"eq","right":{{"$type":"param","name":"reg"}}}}}},{{"$type":"groupBy","aggs":[{{"fn":"{fn_name}","name":"val","of":"{col}"}}],"keys":[]}}],"source":{{"$type":"State","key":"orders"}}}}}}}}"#
                )
            })
            .collect();
        format!(
            r#"{{"id":"board","kind":{{"$type":"Box","children":[{}],"layout":{{"$type":"Auto"}}}}}}"#,
            widgets.join(",")
        )
    }

    #[test]
    fn client_session_prepares_shared_state_table_once_and_invalidates_on_write() {
        let doc = multi_widget_board(12);
        let mut s = ClientSession::new(&doc).expect("board decodes");
        s.set_state(
            "orders",
            r#"[{"region":"North","units":10,"revenue":100.0,"score":5},{"region":"North","units":20,"revenue":200.0,"score":9},{"region":"South","units":40,"revenue":500.0,"score":7}]"#,
        )
        .expect("set_state");
        s.set_filter("region", "\"North\"").expect("set_filter");

        let html1 = s.render();
        assert!(html1.contains(">30<"));
        // 12 Transform sites reading `$state.orders`: 1 preparation + 11 cache hits.
        assert_eq!(s.prepared_sources.stats(), (11, 1));

        // Changing an unrelated filter re-renders all 12 widgets with 0 new preparations.
        s.set_filter("region", "\"South\"").expect("set_filter");
        let html2 = s.render();
        assert!(html2.contains(">40<"));
        assert_eq!(s.prepared_sources.stats(), (23, 1));

        // `project_resolved` shares the exact same session cache.
        let projected = s.project_resolved();
        assert!(projected.contains("40"));
        assert_eq!(s.prepared_sources.stats(), (35, 1));

        // Overwriting `$state.orders` invalidates that key and prepares the new rows once.
        s.set_state(
            "orders",
            r#"[{"region":"South","units":99,"revenue":990.0,"score":11}]"#,
        )
        .expect("set_state update");
        let html3 = s.render();
        assert!(html3.contains(">99<"));
        assert_eq!(s.prepared_sources.stats(), (46, 2));

        // An invalid tabular value caches its refusal across the 12 sites, then recovers on next valid write.
        s.set_state("orders", r#"[{"a":1},{"a":"mixed"}]"#)
            .expect("json parses");
        let _ = s.render();
        assert_eq!(s.prepared_sources.stats(), (57, 3));

        s.set_state(
            "orders",
            r#"[{"region":"South","units":77,"revenue":770.0,"score":3}]"#,
        )
        .expect("valid state");
        let html4 = s.render();
        assert!(html4.contains(">77<"));
        assert_eq!(s.prepared_sources.stats(), (68, 4));
    }
}
