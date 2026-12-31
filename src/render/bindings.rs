//! Binding resolution + text / number formatting for the server renderer.
//!
//! The server resolves bindings exactly as a hydrating client's first render
//! would: `Static` to its typed value, `Query` / `Filter` / `Selection` from
//! host-supplied [`BindingSources`] (the decoded accessors are identity
//! projections, so the raw source value flows through), `State` to the source
//! value or its carried default. A decoded `Computed` resolves
//! [`Resolution::Errored`] (Phase 1667): the case's whole payload is a host
//! closure that erases on the wire, so §5 says it resolves to an error naming
//! its replacements — never to a value, and never to the slot's empty state,
//! which a reader cannot tell from an answer.
//!
//! `Transform` is render-time evaluated (Phase 649) through the host's own
//! certified evaluator (`crate::transform`), but NOT inside [`resolve`]: an
//! evaluated pipeline yields *owned* rows/cells, which cannot ride the
//! borrow-based [`Resolution`]. Instead a single shared seam —
//! [`eval_transform_frame`] — is consumed two ways: [`resolve_rows`] projects
//! the result table to rows for the data-bearing kinds (row contexts), and the
//! scalar-slot path ([`resolve_scalar_number`] / [`try_scalar_string`], the
//! Phase 632 1×1 law) interprets it as one cell for `TextSource.Bound`,
//! Metric value/trend, and LabelValueRow value. The server renderer and the
//! `wasm32` client both render through this one module, so the two consumption
//! legs resolve identically. Phase 629 `Selection.defaultValue` seeding is
//! automatic: a `Transform` param whose `from` is a `Selection` resolves its
//! declared default through [`resolve`] below.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use crate::canonical::{JVal, format_number as canonical_number};
use crate::transform::{self, Table};
use crate::wire::{
    Accessibility, AggFn, Binding, Cell, CellFormat, ColExpr, DataSource, DateStyle, DurationStyle,
    DurationUnit, Format, I18nArg, LocaleSource, RelativeTimeUnit, SelectOption, StaticValue,
    TextSource, TimeGrain, TimeStyle, TransformParam, TransformSource, TransformStep, coerce,
};

/// The em-dash placeholder an unresolved value renders as.
pub const EM_DASH: &str = "—";

/// Phase 3060 — per-slot cache of prepared live tabular sources owned by a
/// [`ClientSession`](crate::client::ClientSession) and scoped onto the active
/// render / projection / row-resolution pass without altering [`BindingSources`]'s
/// public struct-literal surface.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum LiveSourceSlot {
    State(String),
    Query(String),
    Filter(String),
    Selection(String),
}

#[derive(Default)]
struct PreparedCacheState {
    entries: HashMap<LiveSourceSlot, Result<Arc<DataSource>, String>>,
    hits: usize,
    misses: usize,
}

#[derive(Default)]
pub(crate) struct PreparedSourcesCache {
    inner: Mutex<PreparedCacheState>,
}

impl PreparedSourcesCache {
    pub(crate) fn invalidate_state(&self, key: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .entries
                .remove(&LiveSourceSlot::State(key.to_string()));
        }
    }

    pub(crate) fn invalidate_query(&self, name: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .entries
                .remove(&LiveSourceSlot::Query(name.to_string()));
        }
    }

    pub(crate) fn invalidate_filter(&self, name: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard
                .entries
                .remove(&LiveSourceSlot::Filter(name.to_string()));
        }
    }

    /// Drop cached `State` entries that came from tree seeds rather than
    /// explicit `ClientSession::set_state` writes whenever the held tree moves.
    pub(crate) fn retain_host_state(&self, host_state: &HashMap<String, JVal>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.entries.retain(|slot, _| match slot {
                LiveSourceSlot::State(k) => host_state.contains_key(k),
                _ => true,
            });
        }
    }

    fn get_or_prepare(&self, slot: LiveSourceSlot, raw: &JVal) -> Result<Arc<DataSource>, String> {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(existing) = guard.entries.get(&slot).cloned()
        {
            guard.hits += 1;
            return existing;
        }
        let prepared = crate::wire::live_data_source(raw).map(Arc::new);
        if let Ok(mut guard) = self.inner.lock() {
            guard.misses += 1;
            guard.entries.insert(slot, prepared.clone());
        }
        prepared
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (usize, usize) {
        let guard = self.inner.lock().expect("cache lock");
        (guard.hits, guard.misses)
    }
}

thread_local! {
    static ACTIVE_PREPARED_SOURCES: RefCell<Option<Arc<PreparedSourcesCache>>> =
        const { RefCell::new(None) };
}

struct PreparedCacheGuard {
    prev: Option<Arc<PreparedSourcesCache>>,
}

impl Drop for PreparedCacheGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ACTIVE_PREPARED_SOURCES.with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

pub(crate) fn with_prepared_sources_cache<R>(
    cache: &Arc<PreparedSourcesCache>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = ACTIVE_PREPARED_SOURCES.with(|cell| cell.borrow_mut().replace(Arc::clone(cache)));
    let _guard = PreparedCacheGuard { prev };
    f()
}

fn live_source_slot(mut binding: &Binding, mut remaining_depth: usize) -> Option<LiveSourceSlot> {
    loop {
        if remaining_depth == 0 {
            return None;
        }
        match binding {
            Binding::State { key, .. } => return Some(LiveSourceSlot::State(key.clone())),
            Binding::Query { name, .. } => return Some(LiveSourceSlot::Query(name.clone())),
            Binding::Filter { name, .. } => return Some(LiveSourceSlot::Filter(name.clone())),
            Binding::Selection {
                node_id,
                field: None,
                ..
            } => return Some(LiveSourceSlot::Selection(node_id.clone())),
            Binding::Local { initial_from, .. } => {
                binding = initial_from;
                remaining_depth -= 1;
            }
            _ => return None,
        }
    }
}

/// Data sources the renderer consults when it encounters a binding. Values are
/// wire-shaped [`JVal`]s — the same JSON the host would feed a hydrating
/// client.
#[derive(Debug, Clone, Default)]
pub struct BindingSources {
    pub query_results: HashMap<String, JVal>,
    pub state: HashMap<String, JVal>,
    pub filters: HashMap<String, JVal>,
    pub selections: HashMap<String, JVal>,
    /// i18n key → template (`{arg}` placeholders).
    pub i18n: HashMap<String, String>,
    /// Phase 765 — the host-furnished current instant (an ISO-8601 string),
    /// pinned once per render pass. Absent (or empty) ⇒ `Binding::Now`
    /// resolves not-resolved, so SSR output stays reproducible.
    pub now: Option<String>,
}

/// A resolved binding value: either a typed `Static` payload or a raw
/// source-supplied [`JVal`].
#[derive(Debug, Clone)]
pub enum Value<'a> {
    Static(&'a StaticValue),
    Json(&'a JVal),
    /// A `Binding.Format` production (already a display string).
    Text(String),
}

/// Binding resolution outcome (mirrors the sibling renderers' surface).
#[derive(Debug, Clone)]
pub enum Resolution<'a> {
    Resolved(Value<'a>),
    NotResolved,
    I18nUnresolved(String),
    /// The document asked for something no decoded tree can answer, and there is
    /// no value that could stand in without being read as an answer (Phase
    /// 1667). Distinct from `NotResolved`, which is a slot with no value YET.
    ///
    /// A VARIANT rather than a `Result<Resolution, _>` wrapper, for two reasons.
    /// The reference resolver's own outcome type carries the error the same way
    /// (`Errored of message: string`), so a `Result` would be a second shape for
    /// one fact; and this crate already spells the channel this way twice, on
    /// [`NumberResolution::Errored`] and `ScalarOutcome::Errored`, so a `resolve`
    /// that answered differently from the two outcomes derived FROM it would be
    /// the odd one out. Adding it is what makes every exhaustive `match` on
    /// `Resolution` fail to compile until it decides.
    Errored(String),
}

/// The one message a decoded `Binding::Computed` carries — byte-identical to the
/// reference host's, so every host renders the same sentence and a test can pin
/// it. A constant rather than a literal at the construction site for exactly
/// that reason.
pub const DECODED_COMPUTED_MESSAGE: &str = "Binding.Computed has no wire projection (decoded from a '<closure>' sentinel) — use Binding.Expr / Transform / State";

fn binding_depth_message() -> String {
    format!(
        "binding nesting deeper than the wire limit MAX_NODE_DEPTH = {}",
        crate::limits::MAX_NODE_DEPTH
    )
}

/// Resolve a binding against the supplied sources.
pub fn resolve<'a>(sources: &'a BindingSources, binding: &'a Binding) -> Resolution<'a> {
    resolve_depth(sources, binding, 1)
}

fn resolve_depth<'a>(
    sources: &'a BindingSources,
    binding: &'a Binding,
    depth: usize,
) -> Resolution<'a> {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return Resolution::Errored(binding_depth_message());
    }
    match binding {
        Binding::Static { value } => Resolution::Resolved(Value::Static(value)),
        Binding::Query { name, .. } => match sources.query_results.get(name) {
            // The decoded accessor is an identity projection (Phase 421).
            Some(raw) => Resolution::Resolved(Value::Json(raw)),
            None => Resolution::NotResolved,
        },
        Binding::Filter {
            name,
            default_value,
        } => match sources.filters.get(name) {
            Some(raw) => Resolution::Resolved(Value::Json(raw)),
            // 0.2.0 — the defaultValue is yielded until the filter is first
            // written.
            None => match default_value {
                Some(d) => Resolution::Resolved(Value::Static(d)),
                None => Resolution::NotResolved,
            },
        },
        Binding::Selection {
            node_id,
            default_value,
            field,
        } => match sources.selections.get(node_id) {
            // Identity projection (Phase 427); 0.2.10 — a present `field`
            // projects that field off the stored row.
            Some(raw) => match field {
                Some(f) => match raw.field(f) {
                    Some(projected) => Resolution::Resolved(Value::Json(projected)),
                    None => Resolution::NotResolved,
                },
                None => Resolution::Resolved(Value::Json(raw)),
            },
            // 0.2.9 — yielded until the user first selects a row.
            None => match default_value {
                Some(d) => Resolution::Resolved(Value::Static(d)),
                None => Resolution::NotResolved,
            },
        },
        // Phase 1690 (§24.8) — a bare `State`, one the DOCUMENT declared no
        // default for, is UNRESOLVED at a slot nothing has written. `State`
        // joins the two arms §24.1 calls its mirrors: `Filter` and `Selection`
        // above already answer this way, and the ruling that made `State`
        // resolve a DECLARED default is the same ruling's other half.
        //
        // This arm used to resolve `default_value` unconditionally. That field
        // is the RESOLUTION default — the slot's typed placeholder, which the
        // decoder fills in whether or not the document said anything — so an
        // undeclared default resolved to a fabricated `0` at a numeric slot,
        // and a reader could not tell it from a figure the host furnished.
        // `default_declared` is the wire fact beside it (Phase 1656), and it is
        // exactly what this arm needs; the pair exists because one field cannot
        // carry both.
        Binding::State {
            key,
            default_value,
            default_declared,
        } => match sources.state.get(key) {
            Some(raw) => Resolution::Resolved(Value::Json(raw)),
            None if *default_declared => Resolution::Resolved(Value::Static(default_value)),
            None => Resolution::NotResolved,
        },
        // Host-only on the wire (§5.1): the case's whole payload is a host
        // closure and it crosses the wire as the `"<closure>"` sentinel, so a
        // decoded `Computed` has nothing to compute WITH. §5 therefore says it
        // resolves to an ERROR naming its replacements, never to a value — and
        // Phase 1667 gave this seam the arm to say so. `NotResolved` was the
        // slot's empty state, which held the negative half of the rule (no
        // `0` / `""` / `false`, ever) and not the positive one: a reader cannot
        // tell an em-dash here from a query that has not answered yet.
        Binding::Computed => Resolution::Errored(DECODED_COMPUTED_MESSAGE.to_string()),
        // Phase 765 — host-furnished, resolved once per render pass; never a
        // clock read here, so SSR output is reproducible for a pinned instant.
        //
        // Phase 1533 — the declared GRAIN truncates the instant BEFORE it is
        // read. Before, not after: a `Transform` param would otherwise carry a
        // full datetime into `dateDiffDays`, which reads only the leading
        // `YYYY-MM-DD`, so the truncation has to be upstream of every use or it
        // is not the document's declaration at all. Absent grain is `Second`,
        // which is the identity.
        Binding::Now { grain } => match &sources.now {
            Some(iso) if !iso.is_empty() => {
                let instant = match grain {
                    Some(g) => truncate_to_grain(*g, iso),
                    None => iso.clone(),
                };
                Resolution::Resolved(Value::Text(instant))
            }
            _ => Resolution::NotResolved,
        },
        Binding::I18n { key, .. } => match sources.i18n.get(key) {
            Some(template) => Resolution::Resolved(Value::Text(template.clone())),
            None => Resolution::I18nUnresolved(key.clone()),
        },
        Binding::Local { initial_from, .. } => resolve_depth(sources, initial_from, depth + 1),
        Binding::Format {
            format,
            locale,
            source,
        } => match resolve_number_depth(sources, source, depth + 1) {
            NumberResolution::Resolved(v) => {
                // Phase 1533 — `Since` is the one `Format` case whose rendering
                // is a function of the HOST instant as well as of its source, so
                // the delta is taken HERE, where the instant lives, and
                // `format_locale_value` stays a pure projection of its
                // arguments. An unset or unreadable instant is `NotResolved`,
                // for the reason `Now` gives above: a relative time taken
                // against an invented "now" is a plausible wrong answer, which
                // is worse than a visible placeholder.
                let projected = match format {
                    Format::Since { .. } => sources
                        .now
                        .as_deref()
                        .and_then(epoch_seconds_of_instant)
                        .map(|now_epoch| v - now_epoch),
                    _ => Some(v),
                };
                match projected {
                    Some(n) => {
                        let text = format_locale_value(locale, format, n);
                        Resolution::Resolved(Value::Text(text))
                    }
                    None => Resolution::NotResolved,
                }
            }
            NumberResolution::NotResolved | NumberResolution::Errored(_) => Resolution::NotResolved,
            NumberResolution::I18nUnresolved(key) => Resolution::I18nUnresolved(key),
        },
        // A `Transform` yields *owned* rows/cells, which cannot ride the
        // borrow-based `Resolution` — it is evaluated at the consumption seams
        // instead: `resolve_rows` (row contexts) and the scalar-slot path
        // (`resolve_scalar_number` / `try_scalar_string`). See the module doc.
        //
        // Phase 1534 — `Binding::Expr` takes the identical posture for the
        // identical reason: it yields one OWNED `Cell`, so it is evaluated at
        // the same scalar seams rather than here.
        Binding::Transform { .. } | Binding::Expr { .. } => Resolution::NotResolved,
        // A capability invoker seam is not wired on this host yet — behaves as
        // pending, exactly as an absent invoker does on the sibling hosts.
        Binding::Invoke { .. } => Resolution::NotResolved,
    }
}

// ─── Typed coercions over resolved values ────────────────────────────────────

pub enum NumberResolution {
    Resolved(f64),
    NotResolved,
    I18nUnresolved(String),
    /// A scalar-slot `Transform` that could not yield a single numeric cell
    /// (Phase 632 — loud ambiguity / a non-numeric or null result cell). Kept
    /// distinct from `NotResolved` so the slot renders the didactic message
    /// rather than silently falling to its loading surface.
    Errored(String),
}

fn jval_number(v: &JVal) -> Option<f64> {
    match v {
        JVal::Num(n) => Some(*n),
        _ => None,
    }
}

fn static_number(v: &StaticValue) -> Option<f64> {
    match v {
        StaticValue::Ast(j) => jval_number(j),
        _ => None,
    }
}

/// Resolve a binding expected to carry a number.
pub fn resolve_number(sources: &BindingSources, binding: &Binding) -> NumberResolution {
    resolve_number_depth(sources, binding, 1)
}

fn resolve_number_depth(
    sources: &BindingSources,
    binding: &Binding,
    depth: usize,
) -> NumberResolution {
    match resolve_depth(sources, binding, depth) {
        Resolution::Resolved(Value::Static(s)) => match static_number(s) {
            Some(n) => NumberResolution::Resolved(n),
            None => NumberResolution::NotResolved,
        },
        Resolution::Resolved(Value::Json(j)) => match jval_number(j) {
            Some(n) => NumberResolution::Resolved(n),
            None => NumberResolution::NotResolved,
        },
        Resolution::Resolved(Value::Text(_)) | Resolution::NotResolved => {
            NumberResolution::NotResolved
        }
        Resolution::I18nUnresolved(key) => NumberResolution::I18nUnresolved(key),
        // Phase 1667 — the error crosses onto the numeric channel unchanged, so
        // a Metric / LabelValueRow value slot renders `(error: <message>)`
        // through the didactic rendition `resolved_value_text` already carries
        // for the Phase 632 scalar-ambiguity case. No second rendition invented:
        // the two errors are the same KIND of thing at the slot — the renderer
        // has no number to show and says why.
        Resolution::Errored(msg) => NumberResolution::Errored(msg),
    }
}

/// Best-effort number — `None` unless cleanly resolved.
pub fn try_number(sources: &BindingSources, binding: &Binding) -> Option<f64> {
    match resolve_number(sources, binding) {
        NumberResolution::Resolved(n) => Some(n),
        _ => None,
    }
}

// ─── Render-time Transform resolution (Phase 649) ────────────────────────────
//
// The single shared seam that wires the host's own certified dataframe
// evaluator (`crate::transform`) into render-time binding resolution, mirroring
// the F#/TS reference (Phases 629/632; fuaran-ts ea16811, fuaran 660182a). Two
// consumers, one evaluation:
//   • `resolve_rows` (row contexts — DataGrid / Chart) projects the result
//     table to rows;
//   • the scalar-slot path (`resolve_scalar_number` / `try_scalar_string`)
//     interprets an exactly-1×1 result as one cell (the Phase 632 1×1 law).
// The `wasm32` client renders through the very same module, so both legs
// resolve identically.

/// Coerce a resolved param value to an evaluator [`Cell`] (mirrors the TS
/// `objToCell`): numbers → `Float` (int/float indistinguishable at the wire),
/// strings → `Str`, bools → `Bool`, null → `Null`; a structured/opaque value
/// has no scalar form (`None` ⇒ a param error).
fn value_to_cell(value: &Value<'_>) -> Option<Cell> {
    match value {
        Value::Text(s) => Some(Cell::Str(s.clone())),
        Value::Json(j) => jval_to_cell(j),
        Value::Static(StaticValue::Ast(j)) => jval_to_cell(j),
        Value::Static(StaticValue::StringOpt(Some(s))) => Some(Cell::Str(s.clone())),
        Value::Static(StaticValue::StringOpt(None)) => Some(Cell::Null),
        Value::Static(_) => None,
    }
}

fn jval_to_cell(j: &JVal) -> Option<Cell> {
    match j {
        JVal::Null => Some(Cell::Null),
        JVal::Str(s) => Some(Cell::Str(s.clone())),
        JVal::Num(n) => Some(Cell::Float(*n)),
        JVal::Bool(b) => Some(Cell::Bool(*b)),
        JVal::Arr(_) | JVal::Obj(_) => None,
    }
}

/// A parameter as an error names it.
fn param_words(owner: &str, p: &TransformParam) -> String {
    match &p.field {
        Some(field) => format!("{owner} param '{}' field '{field}'", p.name),
        None => format!("{owner} param '{}'", p.name),
    }
}

/// Phase 3255 (D93) — what a parameter takes of its source's value: the value, or the
/// one member its `field` names. No value, no such member, and a null in either place
/// are all unset; a value that is no object is an error.
fn param_value<'a>(
    p: &TransformParam,
    resolved: Resolution<'a>,
    whose: &str,
) -> Result<Resolution<'a>, String> {
    let (Some(field), Resolution::Resolved(value)) = (&p.field, &resolved) else {
        return Ok(resolved);
    };
    let held = match value {
        Value::Json(j) => *j,
        Value::Static(StaticValue::Ast(j)) => j,
        Value::Static(StaticValue::StringOpt(None)) => &JVal::Null,
        _ => return Err(format!("{whose} reads a value that is not an object")),
    };
    match held {
        JVal::Null => Ok(Resolution::NotResolved),
        JVal::Obj(_) => Ok(match held.field(field) {
            None | Some(JVal::Null) => Resolution::NotResolved,
            Some(member) => Resolution::Resolved(Value::Json(member)),
        }),
        _ => Err(format!("{whose} reads a value that is not an object")),
    }
}

/// Coerce a resolved LIST value to the `Vec<Cell>` a `Transform` LIST param
/// substitutes (Phase 610) — a multi-select chip's selection. Element coercion
/// is [`jval_to_cell`]'s, so a list element and a scalar param cannot disagree
/// about what a value means. A non-array, or an array holding a non-scalar
/// item, is `None` and keeps the pre-existing loud "non-scalar value" error.
///
/// The typed `StringList` static is admitted beside the raw JSON array because
/// it is the *same* value in the typed encoding — the shape a multi-select's
/// `defaultValue` takes on the wire. Every other typed static is `None`: a
/// `Rows` feed and a `FloatSeq` series are collections, but they are not a
/// selection, and guessing that they are would scope a grid off a sparkline.
fn value_to_cells(value: &Value<'_>) -> Option<Vec<Cell>> {
    match value {
        Value::Text(_) => None,
        Value::Json(j) => jval_to_cells(j),
        Value::Static(sv) => match sv {
            StaticValue::Ast(j) => jval_to_cells(j),
            StaticValue::StringList(items) => {
                Some(items.iter().map(|s| Cell::Str(s.clone())).collect())
            }
            // Phase 2755 — a knot list binds a knot parameter as its pairs
            // flattened, `x0, y0, x1, y1, …`, the shape the compute layer reads.
            StaticValue::Knots(items) => Some(
                items
                    .iter()
                    .flat_map(|&(x, y)| [Cell::Float(x), Cell::Float(y)])
                    .collect(),
            ),
            StaticValue::Options(_)
            | StaticValue::StringOpt(_)
            | StaticValue::FloatSeq(_)
            | StaticValue::Markers(_)
            | StaticValue::Rows(_)
            | StaticValue::FloatPair(_, _)
            | StaticValue::StringPair(_, _) => None,
        },
    }
}

fn jval_to_cells(j: &JVal) -> Option<Vec<Cell>> {
    let JVal::Arr(items) = j else {
        return None;
    };
    // Phase 2755 — a KNOT LIST (an array of `[x, y]` pairs, a `Curve` field's
    // value) is the one array of arrays admitted: its pairs flatten, in order,
    // to the `x0, y0, x1, y1, …` cells the compute layer reads a knot parameter
    // from. Any other nested array keeps the refusal.
    if !items.is_empty()
        && items
            .iter()
            .all(|item| matches!(item, JVal::Arr(pair) if pair.len() == 2))
    {
        let mut cells = Vec::with_capacity(items.len() * 2);
        for item in items {
            if let JVal::Arr(pair) = item {
                for c in pair {
                    cells.push(jval_to_cell(c)?);
                }
            }
        }
        return Some(cells);
    }
    let mut cells = Vec::with_capacity(items.len());
    for item in items {
        cells.push(jval_to_cell(item)?);
    }
    Some(cells)
}

/// Evaluate a `Binding::Transform` to a concrete [`Table`] — the shared frame
/// seam (mirrors the TS `evalTransformFrame`). Each param's scalar `from`
/// binding resolves through [`resolve`] (so a `Selection.defaultValue` seeds
/// the env — Phase 629); a param whose source is `NotResolved` (an unset
/// choice filter) is *unbound*, and every `filter` step referencing an unbound
/// param is PRUNED — the one lenient "unset filter ⇒ no constraint" rule (the
/// evaluator itself stays strict, so a *non-filter* step over an unbound param
/// still surfaces `UnboundParam` loudly). A non-scalar / i18n-unresolved param
/// source, a missing `Ref`, and an evaluator error are all `Err`.
///
/// Phase 610 — a param source that resolves to a LIST (a multi-select chip's
/// selection) is a LIST param. It never enters the scalar env: it resolves by
/// SUBSTITUTION through [`transform::substitute_list_params`] (`InParam` → the
/// literal `InList` form) BEFORE the prune, which is how `fuaran-core#91`
/// specifies a list param rather than as a second evaluation env. An EMPTY
/// selection is UNBOUND rather than `items: []`, so deselecting everything
/// shows the unfiltered table rather than an empty one. A list bound to a name
/// the pipeline reads as a scalar `Param` (or a scalar bound to one it reads as
/// `InParam`) substitutes nothing and reaches the evaluator's strict
/// `UnboundParam` — loud, never a silent wrong scoping.
pub fn eval_transform_frame(
    sources: &BindingSources,
    params: &Option<Vec<TransformParam>>,
    pipeline: &[TransformStep],
    source: &TransformSource,
) -> Result<Table, String> {
    eval_transform_frame_depth(sources, params, pipeline, source, 1)
}

fn eval_transform_frame_depth(
    sources: &BindingSources,
    params: &Option<Vec<TransformParam>>,
    pipeline: &[TransformStep],
    source: &TransformSource,
    depth: usize,
) -> Result<Table, String> {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return Err(binding_depth_message());
    }
    // Phase 818 — a LIVE source resolves its preserved binding against the
    // stores and evaluates over the CURRENT data (row-major rows transpose
    // through the same 815 normalisation the decode-time snapshot used); an
    // unwritten store falls back to the decode-time `initial`, which is what
    // keeps SSR byte-identical to the snapshot era. Non-tabular live values
    // error loudly, never silently.
    enum ResolvedLiveSource<'a> {
        Borrowed(&'a DataSource),
        Shared(Arc<DataSource>),
        Owned(DataSource),
    }

    let live_input: Option<ResolvedLiveSource<'_>> = match source {
        TransformSource::Data(_) => None,
        TransformSource::Live { binding, initial } => {
            match resolve_depth(sources, binding, depth + 1) {
                Resolution::Resolved(v) => match v {
                    Value::Json(j) => {
                        let remaining = crate::limits::MAX_NODE_DEPTH.saturating_sub(depth);
                        let active_cache =
                            ACTIVE_PREPARED_SOURCES.with(|cell| cell.borrow().clone());
                        if let (Some(cache), Some(slot)) =
                            (active_cache, live_source_slot(binding, remaining))
                        {
                            match cache.get_or_prepare(slot, j) {
                                Ok(ds) => Some(ResolvedLiveSource::Shared(ds)),
                                Err(e) => return Err(format!("Transform live source: {e}")),
                            }
                        } else {
                            match crate::wire::live_data_source(j) {
                                Ok(ds) => Some(ResolvedLiveSource::Owned(ds)),
                                Err(e) => return Err(format!("Transform live source: {e}")),
                            }
                        }
                    }
                    Value::Static(StaticValue::Ast(j)) => match crate::wire::live_data_source(j) {
                        Ok(ds) => Some(ResolvedLiveSource::Owned(ds)),
                        Err(e) => return Err(format!("Transform live source: {e}")),
                    },
                    Value::Static(StaticValue::Rows(rows)) => {
                        let j = JVal::Arr(rows.iter().map(|r| JVal::Obj(r.clone())).collect());
                        match crate::wire::live_data_source(&j) {
                            Ok(ds) => Some(ResolvedLiveSource::Owned(ds)),
                            Err(e) => return Err(format!("Transform live source: {e}")),
                        }
                    }
                    _ => {
                        return Err(
                            "Transform live source resolved to a value that cannot be read as data — expected rows (an array of row objects) or canonical columnar data"
                                .to_string(),
                        );
                    }
                },
                Resolution::NotResolved => Some(ResolvedLiveSource::Borrowed(initial)),
                Resolution::I18nUnresolved(key) => {
                    return Err(format!(
                        "Transform live source is an unresolved i18n key '{key}'"
                    ));
                }
                // Phase 1667 — an ERROR is not the unwritten store the arm above
                // falls back for: falling back to `initial` there is right because
                // the decode-time snapshot IS the answer until the store is written,
                // whereas here there is no answer at all and evaluating over the
                // snapshot would render a table the document did not ask for.
                Resolution::Errored(msg) => {
                    return Err(format!("Transform live source: {msg}"));
                }
            }
        }
    };
    let data_source: &DataSource = match (&live_input, source) {
        (Some(ResolvedLiveSource::Borrowed(ds)), _) => ds,
        (Some(ResolvedLiveSource::Shared(ds)), _) => ds.as_ref(),
        (Some(ResolvedLiveSource::Owned(ds)), _) => ds,
        (None, TransformSource::Data(ds)) => ds,
        (None, TransformSource::Live { initial, .. }) => initial,
    };
    let params = params.as_deref().unwrap_or(&[]);
    let mut env = transform::EvalEnv::new();
    let mut list_env = transform::ListEnv::new();
    let mut unbound: BTreeSet<String> = BTreeSet::new();
    for p in params {
        let whose = param_words("Transform", p);
        match param_value(p, resolve_depth(sources, &p.from, depth + 1), &whose)? {
            Resolution::Resolved(value) => match value_to_cell(&value) {
                Some(cell) => {
                    env.insert(p.name.clone(), cell);
                }
                None => match value_to_cells(&value) {
                    // Phase 610 — an EMPTY selection is UNBOUND, not an empty
                    // membership set: "nothing selected" is the absence of a
                    // constraint, not a constraint no row satisfies, so it takes
                    // the same lenient prune an unset scalar chip gets and the
                    // unfiltered table shows.
                    Some(cells) if cells.is_empty() => {
                        unbound.insert(p.name.clone());
                    }
                    Some(cells) => {
                        list_env.insert(p.name.clone(), cells);
                    }
                    None => {
                        return Err(format!("{whose} resolved to a non-scalar value"));
                    }
                },
            },
            Resolution::NotResolved => {
                unbound.insert(p.name.clone());
            }
            Resolution::I18nUnresolved(key) => {
                return Err(format!(
                    "Transform param '{}' source is an unresolved i18n key '{key}'",
                    p.name
                ));
            }
            // Phase 1667 — an ERROR is not the UNBOUND the arm above records.
            // Unbound is lenient on purpose (a filter step naming it is pruned,
            // so the unfiltered table shows); pruning here would silently drop a
            // constraint the document declared and could never satisfy.
            Resolution::Errored(msg) => {
                return Err(format!("Transform param '{}' source: {msg}", p.name));
            }
        }
    }
    // Phase 610 — bound LIST params substitute BEFORE the prune. A substituted
    // `InParam` becomes an `InList` and so names no param at all, while an
    // unbound one survives as `InParam` and is caught by the prune below under
    // its own name — which is why one `step_params`-driven prune covers both
    // param kinds with no second rule.
    let substituted: Cow<'_, [TransformStep]> = if list_env.is_empty() {
        Cow::Borrowed(pipeline)
    } else {
        Cow::Owned(transform::substitute_list_params(&list_env, pipeline))
    };
    // Prune filter steps that reference an unbound param (only `Filter` /
    // `Derive` carry params; only `Filter` is prunable).
    let mut pruned: Vec<TransformStep> = Vec::with_capacity(substituted.len());
    for step in substituted.iter() {
        let keep = match step {
            TransformStep::Filter { .. } => transform::step_params(step)
                .iter()
                .all(|pn| !unbound.contains(pn)),
            _ => true,
        };
        if keep {
            pruned.push(step.clone());
        }
    }
    transform::eval_transform(&transform::no_resolve, &env, data_source, &pruned).map_err(|e| {
        format!(
            "Transform evaluation failed: {}",
            transform::eval_error_string(&e)
        )
    })
}

/// Project an evaluated [`Table`] into wire-shaped row objects (one
/// `JVal::Obj` per row, `{ columnName: jval }`) — the shape a data-bearing
/// node's source slot consumes. Mirrors the TS `tableToRows`; a `Null` cell
/// becomes `JVal::Null`.
fn table_to_rows(table: &Table) -> Vec<JVal> {
    let n = table.columns.first().map(|c| c.cells.len()).unwrap_or(0);
    (0..n)
        .map(|i| {
            JVal::Obj(
                table
                    .columns
                    .iter()
                    .map(|col| {
                        (
                            col.name.clone(),
                            cell_to_jval(col.cells.get(i).unwrap_or(&Cell::Null)),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

fn cell_to_jval(c: &Cell) -> JVal {
    match c {
        Cell::Null => JVal::Null,
        Cell::Int(v) => JVal::Num(*v as f64),
        Cell::Float(v) => JVal::Num(*v),
        Cell::Bool(b) => JVal::Bool(*b),
        // A decimal rides as its canonical TEXT, as the column wire carries it —
        // a number here would have been through a float.
        Cell::Str(s) | Cell::Date(s) | Cell::Timestamp(s) | Cell::Decimal(s) => {
            JVal::Str(s.clone())
        }
    }
}

/// The outcome of interpreting a scalar-slot `Transform`'s 1×1 result.
enum ScalarOutcome<T> {
    Resolved(T),
    NotResolved,
    Errored(String),
}

/// Coerce a result cell to a text-slot string (via the certified
/// `transform::cell_string` canonical layout); a `Null` cell is the slot's
/// empty state.
fn cell_to_text(c: &Cell) -> Result<String, String> {
    if matches!(c, Cell::Null) {
        return Err("Transform yielded a null cell in a text slot".to_string());
    }
    Ok(transform::cell_string(c))
}

/// Coerce a result cell to a BOOLEAN-slot bool. Every non-bool cell is an
/// error, null included: there is NO truthiness rule here, so a number, a
/// string or a null is not a boolean and a host must refuse rather than guess.
fn cell_to_bool(c: &Cell) -> Result<bool, String> {
    match c {
        Cell::Bool(b) => Ok(*b),
        other => Err(format!(
            "a boolean slot took a {} cell — there is no truthiness rule; use isNull for presence, = for a value, or not for negation",
            transform::cell_string(other)
        )),
    }
}

/// Coerce a result cell to a numeric-slot number (a non-numeric / null cell is
/// a loud didactic).
fn cell_to_float(c: &Cell) -> Result<f64, String> {
    match c {
        Cell::Int(v) => Ok(*v as f64),
        Cell::Float(v) => Ok(*v),
        // A numeric slot displays a number: a decimal at its nearest double, and
        // one past the float range refused rather than shown as an infinity.
        Cell::Decimal(s) => transform::decimal::try_to_float(s).ok_or_else(|| {
            format!("Transform yielded a decimal ('{s}') past the float range in a numeric slot")
        }),
        Cell::Str(s) => Err(format!(
            "Transform yielded a text cell ('{s}') in a numeric slot — project a numeric column, or aggregate with count / sum / mean"
        )),
        Cell::Bool(_) => Err("Transform yielded a bool cell in a numeric slot".to_string()),
        Cell::Date(s) | Cell::Timestamp(s) => Err(format!(
            "Transform yielded a date cell ('{s}') in a numeric slot — project a numeric column, or aggregate with count / sum / mean"
        )),
        Cell::Null => Err("Transform yielded a null cell in a numeric slot".to_string()),
    }
}

/// Resolve a scalar-slot `Transform` to one cell under the Phase 632 1×1 law:
/// exactly one row × one column resolves (a non-null cell coerced), ambiguity
/// (>1 row/col) is a loud didactic (never a silent first cell), and an empty
/// result renders absence — except a trailing global single-`count` groupBy
/// over an empty frame, which resolves 0 (the count of nothing is 0, the SQL
/// global-aggregate semantic the strict fold leaves empty).
fn resolve_scalar_transform<T>(
    coerce: impl Fn(&Cell) -> Result<T, String>,
    sources: &BindingSources,
    params: &Option<Vec<TransformParam>>,
    pipeline: &[TransformStep],
    source: &TransformSource,
) -> ScalarOutcome<T> {
    resolve_scalar_transform_depth(coerce, sources, params, pipeline, source, 1)
}

fn resolve_scalar_transform_depth<T>(
    coerce: impl Fn(&Cell) -> Result<T, String>,
    sources: &BindingSources,
    params: &Option<Vec<TransformParam>>,
    pipeline: &[TransformStep],
    source: &TransformSource,
    depth: usize,
) -> ScalarOutcome<T> {
    let table = match eval_transform_frame_depth(sources, params, pipeline, source, depth) {
        Ok(t) => t,
        Err(e) => return ScalarOutcome::Errored(e),
    };
    let col_count = table.columns.len();
    let row_count = table.columns.first().map(|c| c.cells.len()).unwrap_or(0);
    let coerce_into = |c: &Cell| match coerce(c) {
        Ok(v) => ScalarOutcome::Resolved(v),
        Err(e) => ScalarOutcome::Errored(e),
    };
    if row_count == 1 && col_count == 1 {
        let cell = &table.columns[0].cells[0];
        if matches!(cell, Cell::Null) {
            return ScalarOutcome::NotResolved;
        }
        return coerce_into(cell);
    }
    if row_count == 0 {
        // A trailing global single-`count` aggregate completes to 0 over an
        // empty frame (checked against the ORIGINAL pipeline, matching the
        // reference — pruning never removes a groupBy).
        if let Some(TransformStep::GroupBy { keys, aggs }) = pipeline.last()
            && keys.is_empty()
            && aggs.len() == 1
            && matches!(aggs[0].func, AggFn::Count)
        {
            return coerce_into(&Cell::Int(0));
        }
        return ScalarOutcome::NotResolved;
    }
    ScalarOutcome::Errored(format!(
        "Transform in a scalar slot must yield exactly one row × one column (got {row_count}×{col_count}) — end the pipeline with `project` to one column + `limit` 1 (a row-field lookup), or aggregate with `groupBy` keys [] + one agg (count / sum / mean / first)"
    ))
}

/// Resolve a binding in a numeric scalar slot (Metric / LabelValueRow value,
/// Metric trend): a `Binding::Transform` evaluates through the shared frame and
/// interprets its 1×1 result; every other binding resolves exactly as
/// [`resolve_number`], so non-Transform slots are unaffected.
pub fn resolve_scalar_number(sources: &BindingSources, binding: &Binding) -> NumberResolution {
    resolve_scalar_number_depth(sources, binding, 1)
}

fn resolve_scalar_number_depth(
    sources: &BindingSources,
    binding: &Binding,
    depth: usize,
) -> NumberResolution {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return NumberResolution::Errored(binding_depth_message());
    }
    match binding {
        Binding::Transform {
            params,
            pipeline,
            source,
        } => match resolve_scalar_transform_depth(
            cell_to_float,
            sources,
            params,
            pipeline,
            source,
            depth,
        ) {
            ScalarOutcome::Resolved(n) => NumberResolution::Resolved(n),
            ScalarOutcome::NotResolved => NumberResolution::NotResolved,
            ScalarOutcome::Errored(msg) => NumberResolution::Errored(msg),
        },
        Binding::Expr { expr, params } => {
            match eval_binding_expr_depth(sources, expr, params, depth) {
                Ok(None) => NumberResolution::NotResolved,
                Ok(Some(cell)) => match cell_to_float(&cell) {
                    Ok(n) => NumberResolution::Resolved(n),
                    Err(e) => NumberResolution::Errored(e),
                },
                Err(e) => NumberResolution::Errored(e),
            }
        }
        _ => resolve_number_depth(sources, binding, depth),
    }
}

/// Evaluate a `Binding::Expr` (§3.3.2): resolve each param to a `Cell`,
/// substitute the list params, evaluate the expression in that environment.
///
/// `Ok(None)` is the NULL result, which is ABSENCE rather than an error — the
/// slot renders its empty state, exactly as a null cell out of a scalar
/// `Transform` does. `Err` is the genuine failure.
///
/// The two RESOLUTION-time outcomes §3.3.2 insists on keeping apart both live
/// here, and the distinction is not this function's to make — each source
/// case's already-specified resolution decides it. A param whose source
/// produces NO VALUE (an unwritten `Filter` with no declared default, an
/// unresolved `Query`) leaves the name UNBOUND and evaluation is an ERROR: a
/// wrong number rendered confidently is worse than a slot saying it could not
/// be computed. A param whose source resolves to a value that is ABSENT (the
/// `State` rule, where an unwritten key yields the slot's default) binds a NULL
/// cell, and null propagates by the algebra's own rules. Collapsing them would
/// put an error surface on an untouched form.
fn eval_binding_expr_depth(
    sources: &BindingSources,
    expr: &ColExpr,
    params: &Option<Vec<TransformParam>>,
    depth: usize,
) -> Result<Option<Cell>, String> {
    if depth > crate::limits::MAX_NODE_DEPTH {
        return Err(binding_depth_message());
    }
    let mut env = transform::EvalEnv::new();
    let mut list_env = transform::ListEnv::new();
    for p in params.as_deref().unwrap_or(&[]) {
        let whose = param_words("Expr", p);
        match param_value(p, resolve_depth(sources, &p.from, depth + 1), &whose)? {
            Resolution::Resolved(value) => match value_to_cell(&value) {
                Some(cell) => {
                    env.insert(p.name.clone(), cell);
                }
                None => match value_to_cells(&value) {
                    Some(cells) => {
                        list_env.insert(p.name.clone(), cells);
                    }
                    None => {
                        return Err(format!("{whose} resolved to a non-scalar value"));
                    }
                },
            },
            // UNBOUND. Unlike a `Transform`, there is no step to prune and no
            // rows to fall back on, so this is an error rather than a leniency.
            Resolution::NotResolved => {
                return Err(format!(
                    "Expr param '{}' did not resolve, so the expression cannot be evaluated",
                    p.name
                ));
            }
            Resolution::I18nUnresolved(key) => {
                return Err(format!(
                    "Expr param '{}' source is an unresolved i18n key '{key}'",
                    p.name
                ));
            }
            // Phase 1667 — same posture as the unbound arm above, and for the
            // stronger reason: an expression has no step to prune.
            Resolution::Errored(msg) => {
                return Err(format!("Expr param '{}' source: {msg}", p.name));
            }
        }
    }
    let substituted = if list_env.is_empty() {
        std::borrow::Cow::Borrowed(expr)
    } else {
        std::borrow::Cow::Owned(transform::substitute_list_params_in_expr(&list_env, expr))
    };
    match transform::eval_scalar_expr(&substituted, &env) {
        Err(e) => Err(transform::eval_error_string(&e)),
        Ok(Cell::Null) => Ok(None),
        Ok(cell) => Ok(Some(cell)),
    }
}

/// Best-effort numeric scalar resolution — the `try_number` twin (used by the
/// Metric trend slot).
pub fn try_scalar_number(sources: &BindingSources, binding: &Binding) -> Option<f64> {
    match resolve_scalar_number(sources, binding) {
        NumberResolution::Resolved(n) => Some(n),
        _ => None,
    }
}

/// Best-effort text scalar resolution: a `Binding::Transform` yields its 1×1
/// result cell as text (never the rows list), matching the client's
/// `renderText`; every other binding resolves exactly as [`try_string`]. An
/// ambiguous / errored / not-resolved Transform yields `None` (an empty text
/// slot), the reference `?? ''` behaviour.
pub fn try_scalar_string(sources: &BindingSources, binding: &Binding) -> Option<String> {
    match binding {
        Binding::Transform {
            params,
            pipeline,
            source,
        } => match resolve_scalar_transform(cell_to_text, sources, params, pipeline, source) {
            ScalarOutcome::Resolved(s) => Some(s),
            ScalarOutcome::NotResolved | ScalarOutcome::Errored(_) => None,
        },
        // Phase 1534 — the same seam, the same `?? ''` behaviour: a null or
        // errored expression yields an empty text slot.
        Binding::Expr { expr, params } => match eval_binding_expr_depth(sources, expr, params, 1) {
            Ok(Some(cell)) => cell_to_text(&cell).ok(),
            Ok(None) | Err(_) => None,
        },
        _ => try_string(sources, binding),
    }
}

/// Best-effort bool.
pub fn try_bool(sources: &BindingSources, binding: &Binding) -> Option<bool> {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(StaticValue::Ast(JVal::Bool(b)))) => Some(*b),
        Resolution::Resolved(Value::Json(JVal::Bool(b))) => Some(*b),
        _ => None,
    }
}

/// Best-effort BOOL through the SCALAR path — the `try_scalar_string` twin at
/// the boolean type, for the two slots §3.6 and §3.3.2 require it at: a node's
/// `visible` predicate and a `Switch` case's `when`. A `Transform` yielding
/// one cell and a `Binding::Expr` both have to work there, and `try_bool`
/// alone reaches neither.
///
/// There is NO TRUTHINESS RULE, and that is the point of routing through the
/// cell coercion rather than reading the value loosely: `0`, `""` and
/// `"false"` yield `None` rather than `Some(false)`, because every language
/// that has guessed at this has guessed differently and the vocabulary already
/// carries the total spellings (`isNull`, `=`, `not`).
pub fn try_scalar_bool(sources: &BindingSources, binding: &Binding) -> Option<bool> {
    match binding {
        Binding::Transform {
            params,
            pipeline,
            source,
        } => match resolve_scalar_transform(cell_to_bool, sources, params, pipeline, source) {
            ScalarOutcome::Resolved(b) => Some(b),
            ScalarOutcome::NotResolved | ScalarOutcome::Errored(_) => None,
        },
        Binding::Expr { expr, params } => match eval_binding_expr_depth(sources, expr, params, 1) {
            Ok(Some(cell)) => cell_to_bool(&cell).ok(),
            Ok(None) | Err(_) => None,
        },
        _ => try_bool(sources, binding),
    }
}

/// Best-effort display string (the `renderText` Bound coercion).
pub fn try_string(sources: &BindingSources, binding: &Binding) -> Option<String> {
    match resolve(sources, binding) {
        Resolution::Resolved(value) => value_display_string(&value),
        _ => None,
    }
}

/// A resolved value's display-string form: strings as-is, numbers in the
/// deterministic canonical layout, bools as `true`/`false`; structured values
/// have no display form.
/// The display-string form of a bare `Static` payload — the Phase 768 Switch
/// selector's `State.defaultValue` seeding reads it without a store round-trip.
pub fn static_display_string(value: &StaticValue) -> Option<String> {
    value_display_string(&Value::Static(value))
}

fn value_display_string(value: &Value<'_>) -> Option<String> {
    match value {
        Value::Text(s) => Some(s.clone()),
        Value::Json(JVal::Str(s)) => Some(s.clone()),
        Value::Json(JVal::Num(n)) => Some(display_number(*n)),
        Value::Json(JVal::Bool(b)) => Some(if *b { "true" } else { "false" }.to_string()),
        Value::Json(_) => None,
        Value::Static(StaticValue::Ast(j)) => value_display_string(&Value::Json(j)),
        Value::Static(StaticValue::StringOpt(opt)) => opt.clone(),
        Value::Static(_) => None,
    }
}

/// Options for a select-shaped slot: the typed `Static` payload, or a
/// source-supplied array of `{label, value}` objects, a label being any
/// `TextSource`. A list holding an item that is no option offers none, as the
/// slot's own decoder reads it; anything else is empty.
pub fn resolve_options(sources: &BindingSources, binding: &Binding) -> Vec<SelectOption> {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(StaticValue::Options(options))) => options.clone(),
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => items
            .iter()
            .map(|item| {
                Some(SelectOption {
                    label: coerce::text_source(item.field("label")?).ok()?,
                    value: coerce::string(item.field("value")?).ok()?,
                })
            })
            .collect::<Option<_>>()
            .unwrap_or_default(),
        _ => vec![],
    }
}

/// Rows for a data-bound grid / chart / map: a `Binding::Transform` evaluates
/// its pipeline (Phase 649 — the row-context leg of the shared seam) and
/// projects the result table to rows; otherwise a source-supplied JSON array;
/// anything else is empty. A Transform that errors renders the loading surface
/// (`NotResolved`) rather than a wrong table.
pub fn resolve_rows<'a>(sources: &'a BindingSources, binding: &'a Binding) -> ResolvedRows<'a> {
    if let Binding::Transform {
        params,
        pipeline,
        source,
    } = binding
    {
        return match eval_transform_frame(sources, params, pipeline, source) {
            Ok(table) => ResolvedRows::Rows(Cow::Owned(table_to_rows(&table))),
            Err(_) => ResolvedRows::NotResolved,
        };
    }
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => {
            ResolvedRows::Rows(Cow::Borrowed(items))
        }
        // fuaran#665 — an authored rows feed now survives the wire as a typed
        // `Static`/`State` payload rather than the `"<opaque>"` sentinel, so it
        // reaches the renderer as data. Same shape a host-supplied array takes.
        Resolution::Resolved(Value::Static(StaticValue::Rows(rows))) => ResolvedRows::Rows(
            Cow::Owned(rows.iter().map(|r| JVal::Obj(r.clone())).collect()),
        ),
        Resolution::Resolved(_) => ResolvedRows::Rows(Cow::Borrowed(&[])),
        Resolution::NotResolved => ResolvedRows::NotResolved,
        Resolution::I18nUnresolved(_) => ResolvedRows::Rows(Cow::Borrowed(&[])),
        // Phase 1667 — collapsed onto `NotResolved`, which is what the arm
        // above this match already does for an errored `Transform` and what the
        // reference resolver's own row call sites do (it carries a named
        // convenience for treating not-resolved and errored alike). A ROW
        // context has one thing to say either way: no table, so the loading /
        // empty surface, never a fabricated one.
        Resolution::Errored(_) => ResolvedRows::NotResolved,
    }
}

pub enum ResolvedRows<'a> {
    Rows(Cow<'a, [JVal]>),
    NotResolved,
}

/// The ends a range control's slot holds, by the wire's names for them: the typed
/// `Static` pair, a source-supplied object, or a two-element array. A reader gives them
/// one at a time (Phase 3255), so either may be missing. They are deliberately NOT
/// checked for ordering: the spec's ordered-pair rule binds a LITERAL on the wire, and a
/// resolved value's ordering is a runtime concern.
fn resolve_ends<T>(
    sources: &BindingSources,
    binding: &Binding,
    [first, last]: [&str; 2],
    read: impl Fn(&JVal) -> Option<T>,
    declared: impl Fn(&StaticValue) -> Option<(T, T)>,
) -> (Option<T>, Option<T>) {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(v)) => {
            declared(v).map_or((None, None), |(a, b)| (Some(a), Some(b)))
        }
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => match items.as_slice() {
            [a, b] => (read(a), read(b)),
            _ => (None, None),
        },
        Resolution::Resolved(Value::Json(j)) => (
            j.field(first).and_then(&read),
            j.field(last).and_then(&read),
        ),
        _ => (None, None),
    }
}

/// The ends of a `Range` control's value binding.
pub fn resolve_float_ends(
    sources: &BindingSources,
    binding: &Binding,
) -> (Option<f64>, Option<f64>) {
    resolve_ends(sources, binding, ["min", "max"], jval_number, |v| match v {
        StaticValue::FloatPair(a, b) => Some((*a, *b)),
        _ => None,
    })
}

/// The ends of a `DateTimeRange` control's value binding.
pub fn resolve_string_ends(
    sources: &BindingSources,
    binding: &Binding,
) -> (Option<String>, Option<String>) {
    let text = |v: &JVal| match v {
        JVal::Str(s) => Some(s.clone()),
        _ => None,
    };
    resolve_ends(sources, binding, ["from", "to"], text, |v| match v {
        StaticValue::StringPair(a, b) => Some((a.clone(), b.clone())),
        _ => None,
    })
}

/// ONE element of a host-fed float sequence, read by the SAME rule the
/// `Static`/`FloatSeq` DECODE path applies — see `wire::decode::as_float`: a
/// JSON number, or one of the three quoted non-finite sentinels §5 requires
/// every host to emit and §7 requires every decoder to accept.
///
/// # The rule, stated because this seam owed one (Phase 1673)
///
/// **A float sequence resolves to one element per input element, always.** An
/// element that is not a number and not a sentinel resolves to `f64::NAN` — it
/// SAYS "there is no number here" rather than vanishing.
///
/// This arm used to be `filter_map(jval_number)`, which DROPPED such an element
/// and so silently SHORTENED the series: `[1,"NaN",3]` from a host store became
/// a two-point sparkline, while the identical array arriving as a typed
/// `Static`/`FloatSeq` payload became three points with a NaN in the middle.
/// Two paths, one document, different series lengths — and the shorter one is
/// the more dangerous, because a series index is a POSITION: dropping element 1
/// does not leave a gap at 1, it slides every later reading one place left, so
/// the chart is not missing a point, it is showing the wrong points at the wrong
/// places and looks entirely plausible doing it.
///
/// Two candidate rules were closed in favour of this one. DROPPING is what the
/// defect did, and the paragraph above is why it is wrong. REFUSING is what the
/// decode path does for a genuinely unreadable element — but decode refuses a
/// DOCUMENT before anything renders, where this runs at render time over data a
/// host fed in, with no error channel and a whole sparkline to lose; and the
/// format already has a spelling for "not a number", which is the sentinel this
/// returns. Nothing downstream is surprised by it: the decode path can produce
/// NaN from a well-formed document, so every consumer of a float sequence in
/// this host already meets one.
///
/// The element vocabulary is not invented here. `tests/sparkline_lowering.rs`'s
/// reader of the corpus's own `sparkline-lowering/*` inputs already spells it
/// exactly — number, `"NaN"`, `"Infinity"`, `"-Infinity"` — and panics on
/// anything else, because a corpus input is authored and junk in one is a
/// defect. This is that same vocabulary with the panic replaced by the sentinel,
/// because a HOST STORE is not authored and junk in one is Tuesday.
///
/// What this is NOT: a claim that a NaN element RENDERS well. A non-finite
/// reading reaches the sparkline lowering and comes out of `draw_num` as `0`,
/// which is this host's standing treatment of a non-finite coordinate and
/// applies identically to a NaN that arrived through the corpus-exercised decode
/// path. That is a separate, host-wide question about drawing non-finite
/// geometry; this function's job is to make the two paths agree about what the
/// SERIES is.
fn float_seq_element(v: &JVal) -> f64 {
    match v {
        JVal::Num(n) => *n,
        JVal::Str(s) if s == "NaN" => f64::NAN,
        JVal::Str(s) if s == "Infinity" => f64::INFINITY,
        JVal::Str(s) if s == "-Infinity" => f64::NEG_INFINITY,
        _ => f64::NAN,
    }
}

/// The float series of a sparkline: typed `Static` payload or source array.
///
/// Both arms yield one element per input element — see [`float_seq_element`] for
/// the rule the `Json(Arr)` arm applies and why it is not a filter.
pub fn resolve_float_seq(sources: &BindingSources, binding: &Binding) -> Vec<f64> {
    match resolve(sources, binding) {
        Resolution::Resolved(Value::Static(StaticValue::FloatSeq(values))) => values.clone(),
        Resolution::Resolved(Value::Json(JVal::Arr(items))) => {
            items.iter().map(float_seq_element).collect()
        }
        _ => vec![],
    }
}

// ─── Text-source rendering ───────────────────────────────────────────────────

fn jval_arg_string(v: &JVal) -> String {
    match v {
        JVal::Null => String::new(),
        JVal::Str(s) => s.clone(),
        JVal::Num(n) => display_number(*n),
        JVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        other => crate::canonical::render_canonical(other),
    }
}

/// The display string ONE `TextSource.I18n` argument substitutes into its
/// template (Phase 1661).
///
/// A LITERAL argument projects through exactly the rule this slot used before it
/// was widened, so no existing caption changes a character. A bound argument
/// resolves through the store, and an unresolvable one substitutes the empty
/// string rather than leaving `{name}` visible in the sentence — the `Bound`
/// arm's degradation one level down.
fn i18n_arg_string(sources: &BindingSources, arg: &I18nArg) -> String {
    match arg {
        I18nArg::Literal(v) => jval_arg_string(v),
        I18nArg::Bound(b) => try_scalar_string(sources, b).unwrap_or_default(),
    }
}

/// Render a `TextSource` to a plain string against the supplied sources.
pub fn render_text(sources: &BindingSources, text: &TextSource) -> String {
    match text {
        TextSource::Literal(value) => value.clone(),
        // Phase 632/649 — text slots resolve through the scalar path, so a
        // `Binding.Transform` yields its 1×1 result cell (never the rows list);
        // every non-Transform binding routes to `try_string` unchanged.
        TextSource::Bound(binding) => try_scalar_string(sources, binding).unwrap_or_default(),
        TextSource::I18n { key, args } => match sources.i18n.get(key) {
            None => format!("[i18n:{key}]"),
            Some(template) => {
                let mut acc = template.clone();
                for (k, v) in args {
                    acc = acc.replace(&format!("{{{k}}}"), &i18n_arg_string(sources, v));
                }
                acc
            }
        },
    }
}

// ─── Number / cell formatting ────────────────────────────────────────────────

/// The deterministic display layout for a number (shared shortest-round-trip
/// digits; the canonical layout).
pub fn display_number(value: f64) -> String {
    canonical_number(value)
}

fn is_integer(value: f64) -> bool {
    value.is_finite() && value.trunc() == value
}

/// Round to `digits` significant digits and re-render shortest.
fn to_precision(value: f64, digits: i64) -> String {
    let digits = digits.clamp(1, 17) as usize;
    let rounded: f64 = format!("{value:.*e}", digits - 1).parse().unwrap_or(value);
    display_number(rounded)
}

// ─── Duration / relative-time rendering (Phase 819) ─────────────────────────
//
// Mirrors the reference hosts' shared `formatDuration` / `formatRelativeEnglish`
// exactly (ONE hand-rolled implementation per host — a duration is deliberately
// LOCALE-INDEPENDENT: "1h 20m" / "1:20:00" / "1 hour 20 minutes" are unit
// glyphs and English words, not CLDR-driven forms — and the cell vocabulary has
// no locale dimension, so the English relative form IS the canonical cell
// rendering). The numeric source counts `unit`s (Seconds = 1, Minutes = 60,
// Hours = 3600); negatives render with a leading "-" once the rounded magnitude
// is nonzero. Rounding is HALF-TO-EVEN, matching .NET `round` (Rust's
// `f64::round` is half-away-from-zero, so the tie is handled explicitly).

fn round_half_even(v: f64) -> f64 {
    let f = v.floor();
    let diff = v - f;
    // On the exact .5 tie, round to the even neighbour; otherwise nearest.
    let up = diff > 0.5 || (diff == 0.5 && (f as i64) % 2 != 0);
    if up { f + 1.0 } else { f }
}

fn duration_unit_seconds(u: DurationUnit) -> f64 {
    match u {
        DurationUnit::Seconds => 1.0,
        DurationUnit::Minutes => 60.0,
        DurationUnit::Hours => 3600.0,
    }
}

/// Render `value` (a signed count of `unit`s) per the bounded `DurationStyle`.
pub fn format_duration(unit: DurationUnit, style: DurationStyle, value: f64) -> String {
    let total_seconds = value * duration_unit_seconds(unit);
    let total = round_half_even(total_seconds.abs()) as i64;
    let sign = if total_seconds < 0.0 && total > 0 {
        "-"
    } else {
        ""
    };
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    let body = match style {
        DurationStyle::Compact => {
            // Largest two grains, zero tails omitted: "1h 20m" / "2h" /
            // "5m 30s" / "42s"; zero → "0s".
            if hours >= 1 {
                if minutes > 0 {
                    format!("{hours}h {minutes}m")
                } else {
                    format!("{hours}h")
                }
            } else if minutes >= 1 {
                if seconds > 0 {
                    format!("{minutes}m {seconds}s")
                } else {
                    format!("{minutes}m")
                }
            } else {
                format!("{seconds}s")
            }
        }
        DurationStyle::Clock => {
            // "h:mm:ss" from one hour up, "m:ss" below it.
            if hours >= 1 {
                format!("{hours}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes}:{seconds:02}")
            }
        }
        DurationStyle::Long => {
            // English words, singular/plural, zero components omitted;
            // zero → "0 minutes".
            let part = |n: i64, word: &str| -> Option<String> {
                if n == 0 {
                    None
                } else if n == 1 {
                    Some(format!("1 {word}"))
                } else {
                    Some(format!("{n} {word}s"))
                }
            };
            let parts: Vec<String> = [
                part(hours, "hour"),
                part(minutes, "minute"),
                part(seconds, "second"),
            ]
            .into_iter()
            .flatten()
            .collect();
            if parts.is_empty() {
                "0 minutes".to_string()
            } else {
                parts.join(" ")
            }
        }
    };
    format!("{sign}{body}")
}

// ─── The host instant: grain truncation + epoch conversion (Phase 1533) ──────
//
// Both halves are arithmetic over the canonical form's own digits, matching the
// reference host's shared implementation exactly. NO CLOCK IS READ in this
// section: every function here is a pure projection of a string the HOST
// furnished, which is what keeps a tree a pure value.

/// Truncate the canonical host instant (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) to `grain`
/// by PREFIX, zero-filling the finer components so the result stays a
/// well-formed instant — except `Day`, which yields the bare `YYYY-MM-DD` that
/// `dateDiffDays` reads.
///
/// `Second` is the identity, deliberately: it is the default grain, so a
/// document that declares none resolves through exactly the bytes Phase 765
/// shipped, including any sub-second precision a host chooses to furnish.
///
/// An instant too short to slice is returned VERBATIM rather than padded or
/// refused: this is a host-furnished value, not wire data, and a renderer is the
/// wrong place to adjudicate a host's clock format.
pub fn truncate_to_grain(grain: TimeGrain, instant: &str) -> String {
    // Byte indices are character indices here: the canonical form is ASCII, and
    // a non-ASCII prefix cannot be a well-formed instant, so `is_char_boundary`
    // guards the slice rather than an assumption doing it.
    let slice_or = |n: usize, suffix: &str| -> String {
        if instant.len() >= n && instant.is_char_boundary(n) {
            format!("{}{suffix}", &instant[..n])
        } else {
            instant.to_string()
        }
    };
    match grain {
        TimeGrain::Second => instant.to_string(),
        TimeGrain::Minute => slice_or(16, ":00Z"),
        TimeGrain::Hour => slice_or(13, ":00:00Z"),
        TimeGrain::Day => slice_or(10, ""),
    }
}

/// Days since 1970-01-01 for a proleptic-Gregorian civil date — Howard
/// Hinnant's `days_from_civil`, the inverse of `civil_from_unix_seconds` below.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse a canonical instant (`YYYY-MM-DD`, optionally `THH:MM:SS…`) to whole
/// Unix-epoch seconds — the representation `Format::Date` and `Format::Since`
/// read their numeric source in. `None` when the leading date is not readable,
/// which the caller surfaces as unresolved rather than as an invented instant.
pub fn epoch_seconds_of_instant(instant: &str) -> Option<f64> {
    let b = instant.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        if b.len() < from + len {
            return None;
        }
        let mut acc: i64 = 0;
        for &c in &b[from..from + len] {
            if !c.is_ascii_digit() {
                return None;
            }
            acc = acc * 10 + i64::from(c - b'0');
        }
        Some(acc)
    };
    let y = digits(0, 4)?;
    let mo = digits(5, 2)?;
    let d = digits(8, 2)?;
    if y < 1 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let hh = digits(11, 2).unwrap_or(0);
    let mi = digits(14, 2).unwrap_or(0);
    let ss = digits(17, 2).unwrap_or(0);
    Some((days_from_civil(y, mo, d) * 86_400 + hh * 3600 + mi * 60 + ss) as f64)
}

/// Seconds in one `RelativeTimeUnit`. `Month` and `Year` are the mean Gregorian
/// lengths (365.2425 days / 12 and 365.2425 days) — FIXED constants rather than
/// calendar arithmetic, because "2 months ago" is a rounded human phrase and a
/// calendar-exact answer would make one delta read differently depending on
/// which months it spanned, on hosts that must agree.
fn relative_unit_seconds(u: RelativeTimeUnit) -> f64 {
    match u {
        RelativeTimeUnit::Second => 1.0,
        RelativeTimeUnit::Minute => 60.0,
        RelativeTimeUnit::Hour => 3600.0,
        RelativeTimeUnit::Day => 86_400.0,
        RelativeTimeUnit::Week => 604_800.0,
        RelativeTimeUnit::Month => 2_629_746.0,
        RelativeTimeUnit::Year => 31_556_952.0,
    }
}

/// The `Format::Since` reduction: a signed delta in seconds becomes a
/// `(unit, count)` pair the relative-time renderers already know how to say.
///
/// `declared == None` is the AUTO-SELECTION request (not a default): the unit is
/// the largest whose length does not exceed the magnitude, from the fixed
/// threshold ladder in WIRE_FORMAT.md §4b. The count TRUNCATES toward zero
/// rather than rounding, so 3599 seconds is "59 minutes" and never "1 hour".
pub fn since_unit_and_count(
    declared: Option<RelativeTimeUnit>,
    delta_seconds: f64,
) -> (RelativeTimeUnit, f64) {
    let unit = match declared {
        Some(u) => u,
        None => {
            let m = delta_seconds.abs();
            if m < 60.0 {
                RelativeTimeUnit::Second
            } else if m < 3600.0 {
                RelativeTimeUnit::Minute
            } else if m < 86_400.0 {
                RelativeTimeUnit::Hour
            } else if m < 604_800.0 {
                RelativeTimeUnit::Day
            } else if m < 2_629_746.0 {
                RelativeTimeUnit::Week
            } else if m < 31_556_952.0 {
                RelativeTimeUnit::Month
            } else {
                RelativeTimeUnit::Year
            }
        }
    };
    // The zero normalisation is NOT redundant: IEEE truncation of a small
    // negative quotient yields NEGATIVE zero, which compares equal to `0.0` but
    // is a distinct value a formatter or a serialiser can tell apart — so a host
    // that returned it would disagree with the reference host on a pair the
    // specification says is one value, while rendering identically, which is
    // precisely why it would go unnoticed.
    let count = (delta_seconds / relative_unit_seconds(unit)).trunc();
    (unit, if count == 0.0 { 0.0 } else { count })
}

/// English relative-time rendering over a signed count of `unit` — "in 2
/// hours" / "3 minutes ago" / "this minute" (Phase 819). The cell vocabulary
/// has no locale dimension, so the English form IS the canonical cell
/// rendering.
pub fn format_relative_english(unit: RelativeTimeUnit, value: f64) -> String {
    let n = round_half_even(value) as i64;
    let unit_word = unit.as_str().to_lowercase();
    if n == 0 {
        format!("this {unit_word}")
    } else {
        let magnitude = n.abs();
        let plural = if magnitude == 1 {
            unit_word
        } else {
            format!("{unit_word}s")
        };
        if n < 0 {
            format!("{magnitude} {plural} ago")
        } else {
            format!("in {magnitude} {plural}")
        }
    }
}

/// Format a numeric value per a `CellFormat`. A decoded `Custom` formatter is a
/// closure placeholder — it renders the `"<closure>"` sentinel, as on every
/// decoded-tree path.
///
/// Phase 2490 — a `Number` / `Currency` / `Percent` figure carrying a `locale`
/// renders through [`format_locale_value`], this host's `Binding.Format`
/// formatter for the matching `Format` case (its invariant fallback, see below);
/// a figure without one is the locale-free projection.
pub fn format_number(format: &CellFormat, value: f64) -> String {
    match format {
        CellFormat::Number {
            decimals,
            locale: Some(locale),
        } => format_locale_value(
            locale,
            &Format::Number {
                decimals: *decimals,
            },
            value,
        ),
        CellFormat::Currency {
            code,
            decimals,
            locale: Some(locale),
        } => format_locale_value(
            locale,
            &Format::Currency {
                iso_code: code.clone(),
                decimals: *decimals,
            },
            value,
        ),
        CellFormat::Percent {
            decimals,
            locale: Some(locale),
        } => format_locale_value(
            locale,
            &Format::Percent {
                decimals: *decimals,
            },
            value,
        ),
        CellFormat::None => display_number(value),
        CellFormat::Number { decimals, .. } => match decimals {
            Some(d) => format!("{value:.*}", (*d).clamp(0, 17) as usize),
            None => {
                if is_integer(value) {
                    format!("{value:.0}")
                } else {
                    display_number(value)
                }
            }
        },
        // Phase 2499 — a present `decimals` is the fixed digit count; absent, two.
        CellFormat::Currency { code, decimals, .. } => {
            let d = decimals.unwrap_or(2).clamp(0, 17) as usize;
            format!("{code} {value:.d$}")
        }
        CellFormat::Percent { decimals, .. } => {
            let d = decimals.unwrap_or(1).clamp(0, 17) as usize;
            format!("{:.*}%", d, value * 100.0)
        }
        CellFormat::SignificantDigits { digits } => to_precision(value, *digits),
        CellFormat::DateTime { .. } => display_number(value),
        CellFormat::Duration { style, unit } => format_duration(*unit, *style, value),
        CellFormat::RelativeTime { unit } => format_relative_english(*unit, value),
        CellFormat::Custom => "<closure>".to_string(),
    }
}

// ─── Locale formatting (invariant fallback) ──────────────────────────────────
//
// The sibling hosts lean on their platform locale engines here; a stdlib-only
// host has none, so `Binding.Format` renders a deterministic invariant layout.
// A host-locale seam can replace this per deployment; the shapes below are the
// documented fallback, not a cross-host byte contract.

fn civil_from_unix_seconds(seconds: f64) -> (i64, u32, u32) {
    // Howard Hinnant's civil_from_days over the Unix epoch.
    let days = (seconds / 86_400.0).floor() as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Format a numeric value per a bounded `Format` intent. Invariant fallback —
/// see the module note above.
pub fn format_locale_value(_locale: &LocaleSource, format: &Format, value: f64) -> String {
    match format {
        Format::Number { decimals } => match decimals {
            Some(d) => format!("{value:.*}", (*d).clamp(0, 17) as usize),
            None => display_number(value),
        },
        Format::Currency { iso_code, decimals } => {
            let d = decimals.unwrap_or(2).clamp(0, 17) as usize;
            format!("{iso_code} {value:.d$}")
        }
        Format::Percent { decimals } => {
            let d = decimals.unwrap_or(0).clamp(0, 17) as usize;
            format!("{:.*}%", d, value * 100.0)
        }
        Format::DateTime {
            date_style,
            time_style,
        } => {
            // Phase 1810 — the date half and the time-of-day half render
            // independently and join with a space; either alone is the whole
            // string. This host's invariant fallback (no locale database): the
            // conformance vectors list this case as `excluded` for text parity.
            let mut parts: Vec<String> = vec![];
            if let Some(ds) = date_style {
                let (y, m, d) = civil_from_unix_seconds(value);
                let month_name = MONTHS[(m as usize).saturating_sub(1).min(11)];
                parts.push(match ds {
                    DateStyle::Short => format!("{y:04}-{m:02}-{d:02}"),
                    DateStyle::Medium | DateStyle::Long | DateStyle::Full => {
                        format!("{d} {month_name} {y}")
                    }
                });
            }
            if let Some(ts) = time_style {
                let secs = value.rem_euclid(86_400.0).floor() as i64;
                let (h, mi, se) = (secs / 3_600, (secs % 3_600) / 60, secs % 60);
                parts.push(match ts {
                    TimeStyle::Short => format!("{h:02}:{mi:02}"),
                    TimeStyle::Medium | TimeStyle::Long | TimeStyle::Full => {
                        format!("{h:02}:{mi:02}:{se:02}")
                    }
                });
            }
            parts.join(" ")
        }
        Format::RelativeTime { unit } => {
            let unit_name = unit.as_str().to_lowercase();
            let magnitude = value.abs();
            let plural = if magnitude == 1.0 { "" } else { "s" };
            if value < 0.0 {
                format!("{} {unit_name}{plural} ago", display_number(magnitude))
            } else {
                format!("in {} {unit_name}{plural}", display_number(magnitude))
            }
        }
        Format::Duration { style, unit } => {
            // Phase 819 — locale-independent by design (see `format_duration`
            // above): the one Format case with exact cross-host parity, so it
            // does not go through the invariant-fallback caveat.
            format_duration(*unit, *style, value)
        }
        Format::Since { unit } => {
            // Phase 1533 — `value` is the signed delta in SECONDS the resolver
            // already took against the host instant. The (unit, count)
            // REDUCTION is normative and identical on every host; the phrasing
            // below is this host's own invariant fallback, exactly as
            // `RelativeTime`'s is.
            let (u, count) = since_unit_and_count(*unit, value);
            format_relative_english(u, count)
        }
    }
}

// ─── Accessibility projection ────────────────────────────────────────────────

/// Project an optional `Accessibility` (resolved against sources) into ordered
/// `(attr-name, attr-value)` pairs for the outer wrapper. Order matches the
/// reference renderers: label, labelledby, describedby, role, live, hidden.
pub fn accessibility_attributes(
    sources: &BindingSources,
    a11y: Option<&Accessibility>,
) -> Vec<(&'static str, String)> {
    let Some(a11y) = a11y else {
        return vec![];
    };
    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    // Phase 1665 — the SCALAR path on `label`, matching `hidden`'s
    // `try_scalar_bool` below. This read `try_string`, whose `Transform` arm is
    // row-shaped, so a pipeline yielding the one cell an author obviously meant
    // ("name this region after what is in it") had no display form and this host
    // emitted no `aria-label` at all. The reference host and the erased host each
    // got it wrong differently (a caught cast error; the rows array in the
    // attribute), and on the one trait with no visible output none of the three
    // was reported. `try_scalar_string` falls through to `try_string` for every
    // other binding case, so no shipped document changes what it renders.
    // WIRE_FORMAT's accessibility-trait render obligations state the rule;
    // `nodes/a11y-wrapper-transform-label` and `a11y-contract.json`'s behaviour
    // vectors pin it. The empty-name filter is unchanged: an empty accessible
    // name is worse than none, because it silences the content that would
    // otherwise have named the node.
    if let Some(label) = &a11y.label
        && let Some(resolved) = try_scalar_string(sources, label)
        && !resolved.is_empty()
    {
        pairs.push(("aria-label", resolved));
    }
    if let Some(labelled_by) = &a11y.labelled_by {
        pairs.push(("aria-labelledby", labelled_by.clone()));
    }
    if let Some(described_by) = &a11y.described_by {
        pairs.push(("aria-describedby", described_by.clone()));
    }
    if let Some(role) = &a11y.role {
        pairs.push(("role", role.clone()));
    }
    if let Some(live) = &a11y.live_region {
        pairs.push(("aria-live", live.as_str().to_string()));
    }
    if let Some(hidden) = &a11y.hidden
        && try_bool(sources, hidden) == Some(true)
    {
        pairs.push(("aria-hidden", "true".to_string()));
    }
    pairs
}
