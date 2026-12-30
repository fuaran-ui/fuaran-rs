//! The typed wire tree — every closed wire DU modelled as a native Rust `enum`,
//! one variant per `$type` case. The types themselves are GENERATED
//! (`generated.rs`, from the corpus's `idl.json` through this host's dialect,
//! `dialect.rs`); this file holds what the IDL does not define — the
//! host-modelled types the dialect names, and the behaviour impls. This is the Rust host's distinctive reach: a
//! per-kind `match` in the codec is **compile-time exhaustive**, so a
//! newly-added kind that misses a codec arm is a build error, not a corpus-only
//! catch. No codec `match` over these enums takes a `_ =>` catch-all arm.
//!
//! The model is **storage-shape erased** (`WIRE_FORMAT.md` §1): the wire carries
//! no typed-message information — every function-typed payload encodes as the
//! `"<closure>"` sentinel (§4). A closure-bearing slot is therefore modelled as
//! presence only: [`Closure`] marks "a closure rode the wire here", and decodes
//! /re-encodes to the same sentinel, keeping the round-trip byte-stable.

use std::cmp::Ordering;

use crate::canonical::{JVal, ordinal_cmp};

// The structural layer generated from the corpus's `idl.json` — the bare-string
// enums, the kind and discriminator sets and every wire type. Re-exported from
// here so every path that named a model item still does.
pub use super::generated::*;

/// A node identity string (non-empty by decode invariant, §8).
pub type NodeId = String;

/// Marks a closure-bearing slot whose function value was present on the wire.
/// The value itself is unobservable (§4) — only presence round-trips, as the
/// `"<closure>"` sentinel. Slots whose closure is *always* emitted carry no
/// field at all; `Option<Closure>` models the optional-handler slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closure;

// ─── Bare-string enums (§3.5) ────────────────────────────────────────────────
//
// The enums themselves are GENERATED (`generated.rs`, from the corpus's
// `idl.json`): the case set, the host case names and the wire spellings are the
// IDL's, never this file's. What the IDL does not carry is WHY a vocabulary has
// the shape it has, and that stays here, beside the model it explains.
//
// `ChartLegendPosition` —
// Phase 880 — which edge the chart's legend occupies, or `None`, which suppresses
// it entirely. A WIRE vocabulary on the same side of the D8 line as `title`: WHERE
// an author wants the legend is their meaning, where the geometry that puts it
// there (column widths, pitches, how the plot shrinks) stays the host's, in the
// lowering's `ChartLowerStyle`. Absent means "the host default" (`Right`), NOT "no
// legend" — suppression is the explicit `None`.
//
// `ChartDataLabels` —
// Phase 881 — whether a chart writes its values onto the picture, and where. A
// WIRE vocabulary on the semantic side of the D8 line: whether the reader is
// meant to READ THE NUMBERS or read the shape is the author's meaning; the type
// size, the offsets and the fit rule that realise it stay the host's, in the
// lowering. THE CASE SET IS TWO, AND THAT IS THE POINT — there is deliberately
// no all-points case, so no shape of this enum can request a number on every
// interior point. Absent means `Off`, which is also the default.
//
// `ChartXScale` —
// Phase 882 — what a chart's x column MEANS: discrete `Category` bands or
// `Temporal` dates read on a continuous day-scale. A WIRE vocabulary on the
// semantic side of the D8 line: whether a column is a set of categories or a run
// of dates is a fact about the data the author is DECLARING; where the ticks
// land, how they are formatted and how much margin they need are the host's, in
// the lowering. DECLARED, NEVER INFERRED — the chart's schema is statically known
// only for an embedded table with an empty pipeline, so an inferred axis would
// make one wire tree draw a band axis or a temporal one depending on where its
// rows came from, and sniffing the cell strings for an ISO-8601 shape is a guess
// dressed as a rule. The declaration is GROUNDED instead (FUARAN097 refuses a
// temporal axis over a non-date column). Absent means `Category`, which is also
// the default, so every pre-882 chart is byte-identical on the wire and in the
// picture.
//
// `ImageFit` —
// Phase 1077 — the three `Image` presentation slots (WIRE_FORMAT.md §3.6.2).
// TOKENS, never CSS values: `aspectRatio` names one of four ratios and cannot
// carry `"16 / 9"`, a pair, or a number, which is the free-form escape this
// format does not have. Each is omitted at its identity default on BOTH
// boundaries, so a pre-1077 document decodes to today's behaviour and
// re-encodes to the bytes it already had.
//
// `fit` says how the decoded pixels fill the box; `aspectRatio` says what box
// is RESERVED before the bytes land. Neither is derived from the other — a host
// stylesheet may size the element some other way — which is why they are two
// independently-declarable slots rather than one.
//
// `ImageLoading` —
// `Eager` is the default DELIBERATELY, and it is not the "unoptimised" value:
// deferring an above-the-fold image delays the largest contentful paint rather
// than helping it, and only the author knows where the image sits. So `Eager`
// emits no attribute at all and leaves the browser's own default in place,
// while `Lazy` is a positive declaration. A host MUST NOT infer laziness from
// position, viewport, or anything else the tree does not say.
//
// `TrackKind` —
// Phase 1110 - the closed timed-text track vocabulary (WIRE_FORMAT.md 3.6.6).
// `metadata` is deliberately NOT a case: its cues are rendered by no user agent
// and read only by script, so a declarative document naming it would state an
// intent no conformant host could honour. The set is closed at four; a fifth is
// an addition, not a spelling a decoder may guess at.
//
// `EmbedPermission` —
// Phase 1111 - the closed sandbox-relaxation vocabulary (WIRE_FORMAT.md 3.6.8).
// A BARE enum, so an unrecognised token reports at the ELEMENT's own path with
// no `$type` suffix. A decoder MUST NOT silently drop an unrecognised
// permission: that would turn a document asking for something this vocabulary
// has no name for into a document asking for LESS, which reads as success.
//
// `ModalityKind` —
// WIRE_FORMAT.md 3.6.11 - the modality a `Modal` declares. Omitted at `Modal`,
// which is the blocking modality every pre-modality document meant.
//
// `TextDirection` —
// Phase 1472 - the node-level declared text direction (WIRE_FORMAT.md 3.1).
// Lower-case on the wire, like `LiveRegionKind` and `SortDirection`, because
// these are the HTML `dir` tokens themselves. Omitted at `Auto`, which leaves
// the inherited direction in place - the pre-1472 rendering.
//
// `LinkProtection` —
// Anti-scraper render strategy for a `Link` — `email` marks a `mailto:` link
// whose address must not appear in plaintext in emitted markup (the renderers
// own the emission strategy). Lower-case on the wire, like `SortDirection`.
//
// `DateTimeVariant` —
// Phase 1811 — `DateTimeVariant` (was `DateVariant`): the temporal breadth of a
// `DateTime` / `DateTimeRange` field. The three cases did not move.
//
// `NavigateTarget` —
// Phase 1536 — `Action::Navigate`'s destination window. A CLOSED enum of two,
// deliberately not HTML's `target` attribute: that vocabulary also carries
// `_parent` and `_top`, which are frame-busting gestures a hosted tree must not
// be able to ask for, so `_blank` is refused rather than aliased — accepting
// any of it would teach an emitter the wrong vocabulary. Omitted at `Self_`,
// which is the pre-1536 behaviour.
//
// `CaptureSource` —
// Phase 1116 — the recording device a `FileUpload` asks the platform for
// (WIRE_FORMAT.md §3.6.18). A BARE enum, so an unrecognised spelling reports at
// `$.kind.capture` with no `.$type` suffix. There is deliberately no
// display-capture case and there will not be one by widening this member: a
// screen capture reaches every window the reader has open rather than one
// device behind the picker, so it is a different class of thing.
//
// `TextFormat` —
// `FormFieldKind` names the CONTROL; `FormField.rule` names the ACCEPTED SET.
//
// `SortDirection` —
// Phase 801 — the closed sort direction on `staticRows.defaultSort`. Lower-case on
// the wire, like `LiveRegionKind` and unlike most enums here.
//
// `TimeStyle` —
// Phase 1810 — the time-of-day half of `Format::DateTime`'s `dateStyle` /
// `timeStyle` pair. The same four cases as `DateStyle`, deliberately a SEPARATE
// enum: the two name breadths of different things.
//
// `TimeGrain` —
// Phase 1533 — the resolution a `Binding::Now` declares for the host-furnished
// instant. FOUR members and not `RelativeTimeUnit`'s seven, deliberately: this
// is a TRUNCATION of a calendar instant, and a week, a month or a year has no
// truncation every host agrees on (which weekday starts a week; which
// calendar). The four here truncate the canonical ISO-8601 form by prefix.
//
// `DurationUnit` —
// Phase 819 — the Duration format enums (`Format.Duration` / `CellFormat.Duration`):
// the numeric source counts `unit`s, rendered per the bounded `style`.
//
// `IconSize` —
// Phase 821 — the standalone `Icon` display kind's size modifier.
//
// `TrendPolarity` —
// Phase 867 — which way a `Metric`'s quantity IMPROVES (WIRE_FORMAT.md §3.6.1).
// Distinct from `tone`, which says how the reading STANDS: a host derives neither
// from the other, and nothing here ever writes back to `tone`. A renderer
// composes `sentiment = sign(trend) × polarity` and paints the TREND ELEMENT
// alone; the numeric text, sign included, is untouched. Absent means
// `HigherIsBetter`, so every pre-867 `Metric` is byte-identical on the wire.
//
// `Neutral` IS RESERVED AND IS DELIBERATELY NOT A CASE, and its absence is the
// whole reason this slot is an enum rather than `inverted: bool` — a later
// admission is then a bare-string ADDITION, not a type replacement. Modelling
// the reservation as absence (rather than as a case the decoder refuses) is what
// keeps that promise honest in this host specifically: the case set IS the
// accepted wire set, so `"Neutral"` fails `UNKNOWN_DU_CASE` against the two
// canonical spellings, `WIRE_NAMES` cannot advertise a spelling the format does
// not accept, and no `match` anywhere in the crate carries a dead arm waiting for
// a case the wire will not produce. Admitting it later is one line here and a
// compiler error at every site that must then decide what it means — which is
// exactly the exhaustiveness property this host exists to demonstrate.
// NO alias arm is registered for it: an alias would ACCEPT the reserved spelling
// under a canonical case, silently deciding the question the reservation holds open.

// ─── Host-modelled types (named by the dialect) ──────────────────────────────

/// One `TextSource.I18n` argument (§5, Phase 1661).
///
/// The slot is discriminated BY INSPECTION on the wire — an object carrying a
/// `$type` member is the binding arm, ANY other JSON value the literal arm — so
/// it is discriminated by variant here, and a literal encodes BARE, which is
/// why every literal-args document ever emitted is byte-identical across the
/// widening.
#[derive(Debug, Clone, PartialEq)]
pub enum I18nArg {
    /// The LITERAL argument: a bare JSON value, faithful at any depth within
    /// the §21 limits (rule 12), and rejecting a `null` at the null's own path.
    ///
    /// A variant of its own rather than `Binding::Static`, for a reason worth
    /// stating where the choice is made: that variant carries a [`StaticValue`]
    /// whose untyped `Ast` arm collapses an array or object to `"<opaque>"`
    /// under rule 11 — correct at an obj-erased seam, and wrong here, where it
    /// would silently narrow what this host can round-trip at a position rule 12
    /// promises is faithful.
    Literal(JVal),
    /// A store-reading argument, carrying its own `$type` envelope on the wire —
    /// including a valueless `Static`, whose absence is structural (Phase 677)
    /// and has no bare spelling.
    Bound(Binding),
}

/// One grid / chart row: an *open* name→cell map (unlike a fixed-field record),
/// so a row is name-addressable — the shape the declarative column floor
/// (`field`, `rowKeyField`) has always assumed. Cells stay faithful `JVal`s; the
/// residual-`"<opaque>"` boundary is narrowed to the CELL, where a nested array
/// or object re-encodes as the sentinel (`obj_value`).
pub type Row = Vec<(String, JVal)>;

/// A `Binding.Static` / `Binding.State` payload. The language-enumerated slot
/// shapes (Phase 429) are typed variants; everything else rides the faithful
/// parsed value (`Ast`), whose non-primitive forms re-encode as `"<opaque>"`
/// (§5 — the residual-opaque boundary, by design).
#[derive(Debug, Clone, PartialEq)]
pub enum StaticValue {
    /// The untyped slot payload: the faithful parsed value. Primitives (string
    /// / bool / number / null) re-encode natively; arrays / objects collapse to
    /// the `"<opaque>"` sentinel per §2 rule 11.
    Ast(JVal),
    /// `SelectOption list` slots (options sources).
    Options(Vec<SelectOption>),
    /// `string option` slots (choice values); `None` re-encodes as `null`.
    StringOpt(Option<String>),
    /// `string list` slots (multi-select values).
    StringList(Vec<String>),
    /// `float seq` slots (sparkline series).
    FloatSeq(Vec<f64>),
    /// `MapMarker seq` slots (map sources).
    Markers(Vec<MapMarker>),
    /// `Row seq` slots (grid / chart row sources) — fuaran#665 moved these off
    /// the residual-`"<opaque>"` boundary. An empty feed encodes `[]`, never
    /// `null`; the legacy sentinel decodes to the empty feed indefinitely.
    Rows(Vec<Row>),
    /// `float * float` slots (the 0.2.0 `FormFieldKind.Range` dual-thumb pair).
    /// The canonical `Static` pair rides as the BARE `{"max":…,"min":…}` object
    /// — no `Static` envelope (the Phase 423 range shape, kept at 0.2.0).
    FloatPair(f64, f64),
    /// `string * string` slots (the 0.7.0 `FormFieldKind.DateRange` ISO pair).
    /// The canonical `Static` pair rides as the BARE `{"from":…,"to":…}` object
    /// — no `Static` envelope (exactly the `FloatPair` posture above). The pair
    /// is ORDERED: a literal `from` sorting after its `to` is a decode error.
    StringPair(String, String),
    /// Phase 2755 — `[x, y]` knot lists (the `FormFieldKind.Curve` value): the
    /// `Interpolate` literal's own `knots` spelling, in the document's order. A
    /// `Static` literal is held to the knot rule (`wire::knots`) at decode.
    Knots(Vec<(f64, f64)>),
}

/// Phase 818 — a `Binding::Transform`'s source slot (mirror of the reference
/// host's `TransformSource` DU). `Data` is the canonical columnar / `ref`
/// source (the pre-818 shape, byte-identical on the wire). `Live` preserves a
/// binding-shaped source (State / Selection / Query) verbatim so a runtime
/// re-evaluates the Transform with subscription semantics when the binding's
/// channel changes; `initial` is the decode-time snapshot table derived from
/// the binding's carried default data (never encoded — the binding IS the
/// wire form), which SSR / diagnostic evaluation reads, byte-identical to the
/// Phase-815 snapshot for the same input.
#[derive(Debug, Clone, PartialEq)]
pub enum TransformSource {
    Data(DataSource),
    Live {
        binding: Box<Binding>,
        initial: DataSource,
    },
}

// ─── Compute layer (Phases 282/284/424) ──────────────────────────────────────

// The dataframe model is a Core twin, so it lives behind the Core boundary
// (`crate::core::dataframe`) and is re-exported here: every `wire::` path to it
// is unchanged, and the codec in this module reads it like any other wire type.
pub use crate::core::dataframe::*;

/// Phase 1535 — the two spellings of a case's condition. They interleave
/// freely in one ordered `cases` array, and first-match-wins runs over the
/// array in AUTHORED order: a host evaluates case *n* fully before considering
/// case *n+1*, and must not batch all the matches ahead of all the predicates.
#[derive(Debug, Clone, PartialEq)]
pub enum SwitchCondition {
    /// Compares the switch's resolved selector against a literal string.
    Match(String),
    /// Evaluates a `Binding<bool>` and takes the case on a RESOLVED `true`
    /// only — a resolved `false`, an unresolved binding and an errored one all
    /// fall through. There is no truthiness rule: `0`, `""` and `"false"` are
    /// refused by the coercion rather than read as `false`.
    ///
    /// It consults no selector at all, so a switch whose cases are ALL
    /// predicates needs no `on` and has no state key for anything to write.
    When(Binding),
}

#[derive(Debug, Clone, PartialEq)]
pub enum FragmentArg {
    Value(FragmentScalar),
    Slot { tree: Box<Node> },
}

/// The behavioural category a primitive belongs to — recovered on decode, never
/// a wire level. The IDL spells `Structural` as `Meta`; the public name is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeCategory {
    Layout,
    Display,
    Input,
    Visualisation,
    Structural,
}

// ─── Behaviour ───────────────────────────────────────────────────────────────

impl EffectClass {
    pub const PURE_DETERMINISTIC: EffectClass = EffectClass {
        host_effect: HostEffect::Pure,
        determinism: DeterminismSource::Deterministic,
    };

    pub fn is_pure_deterministic(&self) -> bool {
        *self == Self::PURE_DETERMINISTIC
    }
}

impl StateBehaviour {
    pub fn is_empty(&self) -> bool {
        self.on_loading.is_none() && self.on_empty.is_none() && self.on_error.is_none()
    }
}

impl Default for SemanticStyle {
    fn default() -> Self {
        SemanticStyle {
            emphasis: Emphasis::Normal,
            tone: ToneVariant::Default,
            weight: StyleWeight::Standard,
            role: StyleRole::None,
            voice: FontVoice::Default,
            direction: TextDirection::Auto,
            appearance: Appearance::Auto,
            surface: SurfaceRole::Auto,
        }
    }
}

impl SemanticStyle {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl StyleDelta {
    /// A delta naming no field — not an edit, and refused on decode.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The delta patched over `style`: every field the delta sets replaces the
    /// style's value, every other field is carried through unchanged.
    pub fn apply_to(&self, style: SemanticStyle) -> SemanticStyle {
        SemanticStyle {
            appearance: self.appearance.unwrap_or(style.appearance),
            direction: self.direction.unwrap_or(style.direction),
            emphasis: self.emphasis.unwrap_or(style.emphasis),
            role: self.role.unwrap_or(style.role),
            surface: self.surface.unwrap_or(style.surface),
            tone: self.tone.unwrap_or(style.tone),
            voice: self.voice.unwrap_or(style.voice),
            weight: self.weight.unwrap_or(style.weight),
        }
    }
}

// ─── Kept members (WIRE_FORMAT §15.8, Phase 2883) ────────────────────────────
//
// The ruling of 2026-11-28: a member an object's shape does not declare is KEPT
// on re-encode. This host holds the members a node's JSON carried and its shape
// did not declare in one host-only slot per node (`Node::kept_members`), keyed
// by the member's place inside the node and stopping at child nodes, and an op's
// own in one slot beside the op ([`KeptOp`]). The slot is filled by the decoder
// alone: no public constructor adds an entry, so the typed authoring surface
// stays closed and an authored node carries the empty slot.

/// One step from a node (or an op) to the object a kept member sits on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeptStep {
    /// A member of an object, by its canonical name.
    Key(String),
    /// An element of an array.
    Index(usize),
}

/// One kept member: the object it was read from (as steps from its node or op),
/// its name, and its value, held as the structured payload rule 12 re-encodes.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptMember {
    at: Vec<KeptStep>,
    key: String,
    value: JVal,
}

impl KeptMember {
    pub(crate) fn new(at: Vec<KeptStep>, key: String, value: JVal) -> Self {
        KeptMember { at, key, value }
    }

    /// The steps from the node (or op) to the object the member sits on; empty
    /// for a member of the node envelope (or of the op object) itself.
    pub fn at(&self) -> &[KeptStep] {
        &self.at
    }

    /// The member's name.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The member's value, never one that holds a null.
    pub fn value(&self) -> &JVal {
        &self.value
    }

    /// The order of two members' whole paths, step by step: a name by its UTF-16
    /// units, an index as a number, a name before an index, and a path before
    /// the longer ones that start with it.
    fn path_cmp(&self, other: &Self) -> Ordering {
        fn steps(m: &KeptMember) -> impl Iterator<Item = (Option<usize>, &str)> {
            let at = m.at.iter().map(|s| match s {
                KeptStep::Key(k) => (None, k.as_str()),
                KeptStep::Index(i) => (Some(*i), ""),
            });
            at.chain([(None, m.key.as_str())])
        }
        steps(self)
            .zip(steps(other))
            .map(|((i, a), (j, b))| i.cmp(&j).then_with(|| ordinal_cmp(a, b)))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| self.at.len().cmp(&other.at.len()))
    }

    /// The member's `$`-rooted path inside its node (or op): `$.kind.zzz`.
    pub fn path(&self) -> String {
        let mut p = String::from("$");
        for s in &self.at {
            match s {
                KeptStep::Key(k) => {
                    p.push('.');
                    p.push_str(k);
                }
                KeptStep::Index(i) => p.push_str(&format!("[{i}]")),
            }
        }
        p.push('.');
        p.push_str(&self.key);
        p
    }
}

/// The host-only slot of one node or one op: the members its JSON carried that
/// its shape does not declare (§15.8). Never read, written back at their places
/// on re-encode, and part of the node's equality as of its encoding. The empty
/// slot is the only one a caller can make.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeptMembers(Vec<KeptMember>);

impl KeptMembers {
    /// The empty slot: what every authored node and op carries.
    pub const fn empty() -> Self {
        KeptMembers(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The kept members, in the order of their whole paths.
    pub fn iter(&self) -> std::slice::Iter<'_, KeptMember> {
        self.0.iter()
    }

    /// A slot of these members, in its one order (so equal slots compare equal
    /// whatever order the JSON listed them in).
    pub(crate) fn from_members(mut members: Vec<KeptMember>) -> Self {
        members.sort_by(KeptMember::path_cmp);
        members.dedup_by(|a, b| a.at == b.at && a.key == b.key);
        KeptMembers(members)
    }

    fn starts_with(m: &KeptMember, prefix: &[KeptStep]) -> bool {
        m.at.len() >= prefix.len() && m.at[..prefix.len()] == *prefix
    }

    /// The kept members `value` carries, measured by running `decode` (which
    /// decodes `value` into the member it is written to) with the decoder's read
    /// log kept: what the decode did not read of a shaped object is undeclared.
    pub(crate) fn of_value<T>(value: &JVal, decode: impl FnOnce() -> T) -> (T, KeptMembers) {
        super::decode::kept_of_value(value, decode)
    }

    /// The members at or under `prefix`, re-rooted at it.
    pub(crate) fn under(&self, prefix: &[KeptStep]) -> KeptMembers {
        KeptMembers(
            self.0
                .iter()
                .filter(|m| Self::starts_with(m, prefix))
                .map(|m| {
                    KeptMember::new(
                        m.at[prefix.len()..].to_vec(),
                        m.key.clone(),
                        m.value.clone(),
                    )
                })
                .collect(),
        )
    }

    /// The members NOT at or under `prefix`.
    pub(crate) fn outside(&self, prefix: &[KeptStep]) -> KeptMembers {
        KeptMembers(
            self.0
                .iter()
                .filter(|m| !Self::starts_with(m, prefix))
                .cloned()
                .collect(),
        )
    }

    /// These members with `prefix` put in front of each place.
    pub(crate) fn rooted_at(&self, prefix: &[KeptStep]) -> KeptMembers {
        KeptMembers(
            self.0
                .iter()
                .map(|m| {
                    let mut at = prefix.to_vec();
                    at.extend(m.at.iter().cloned());
                    KeptMember::new(at, m.key.clone(), m.value.clone())
                })
                .collect(),
        )
    }

    /// This slot with the members under `prefix` replaced by `incoming` (each
    /// place relative to `prefix`): the object-local rule for an op that writes
    /// the member at `prefix` whole.
    pub(crate) fn replaced_under(
        &self,
        prefix: &[KeptStep],
        incoming: &KeptMembers,
    ) -> KeptMembers {
        let mut members = self.outside(prefix).0;
        members.extend(incoming.rooted_at(prefix).0);
        KeptMembers::from_members(members)
    }
}

impl TreeOp {
    /// This op's host-only kept slot (Phase 2957, WIRE_FORMAT §15.8): the members
    /// its JSON carried that its objects do not declare, at their places inside
    /// the op, stopping at the nodes it carries and the ops a `Batch` carries,
    /// which hold their own. `decode_op` fills it, `encode_op` writes it back and
    /// `ops::apply` lands what the op writes; an authored op's is empty.
    pub fn kept_members(&self) -> &KeptMembers {
        match self {
            TreeOp::Batch(_, kept)
            | TreeOp::EditNode { kept, .. }
            | TreeOp::InsertChild { kept, .. }
            | TreeOp::MoveNode { kept, .. }
            | TreeOp::PatchStyle { kept, .. }
            | TreeOp::RemoveNode { kept, .. }
            | TreeOp::ReorderChildren { kept, .. }
            | TreeOp::ReplaceBinding { kept, .. }
            | TreeOp::ReplaceRoot { kept, .. }
            | TreeOp::UpdateAccessibility { kept, .. }
            | TreeOp::UpdateProp { kept, .. }
            | TreeOp::UpdateState { kept, .. }
            | TreeOp::UpdateStyle { kept, .. }
            | TreeOp::UpdateTooltip { kept, .. }
            | TreeOp::AppendText { kept, .. } => kept,
        }
    }

    /// Every kept member of this op and of the ops a `Batch` carries, each at its
    /// place inside this op (a member of `Batch` op `i` under `ops[i]`).
    fn kept_members_within(&self) -> KeptMembers {
        let mut members = self.kept_members().0.clone();
        if let TreeOp::Batch(ops, _) = self {
            for (i, op) in ops.iter().enumerate() {
                let at = [KeptStep::Key("ops".to_string()), KeptStep::Index(i)];
                members.extend(op.kept_members_within().rooted_at(&at).0);
            }
        }
        KeptMembers::from_members(members)
    }
}

/// A [`TreeOp`] beside the kept members it holds, gathered at their places
/// inside the op (§15.8). Since Phase 2957 the op holds its own kept slot (and a
/// `Batch`'s ops theirs), so [`wire::decode_op`](super::decode_op) and
/// [`ops::apply`](crate::ops::apply) carry what this carrier carries; it stays as
/// the view of an op's kept members as one list.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptOp {
    pub op: TreeOp,
    kept: KeptMembers,
}

impl KeptOp {
    /// The op's kept members, its `Batch` ops' included, at their places inside
    /// the op, as gathered when this carrier was made from it.
    pub fn kept_members(&self) -> &KeptMembers {
        &self.kept
    }

    /// The op, its kept slot included.
    pub fn into_op(self) -> TreeOp {
        self.op
    }

    /// Decode a canonical-JSON `TreeOp`, keeping the members its objects do not
    /// declare: [`decode_op`](super::decode_op), the op's own kept in its slot and
    /// a carried node's in that node.
    pub fn decode(json: &str) -> Result<KeptOp, super::DecodeError> {
        super::decode::decode_op(json).map(KeptOp::from)
    }

    /// The canonical wire JSON of the op with its kept members at their places:
    /// [`encode_op`](super::encode_op).
    pub fn encode(&self) -> String {
        super::encode::encode_op(&self.op)
    }
}

impl From<TreeOp> for KeptOp {
    /// The carrier of an op: the kept members its slots hold (an authored op's
    /// are empty).
    fn from(op: TreeOp) -> Self {
        let kept = op.kept_members_within();
        KeptOp { op, kept }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The answers of the reference host's path-keyed map. A document cannot put a
    /// name and an index at one place, or a member inside another, so only here
    /// are those two pairs seen.
    #[test]
    fn the_whole_path_orders_kept_members_step_by_step() {
        let key = |k: &str| KeptStep::Key(k.to_string());
        let member = |at: &[KeptStep], k: &str| KeptMember::new(at.to_vec(), k.into(), JVal::Null);
        let in_order = [
            member(&[], "a"),
            member(&[key("a")], "b"),
            member(&[key("a")], "c"),
            member(&[key("a"), KeptStep::Index(2)], "z"),
            member(&[key("a"), KeptStep::Index(10)], "z"),
            member(&[], "b"),
            member(&[], "\u{1F600}"),
            member(&[], "\u{FF21}"),
        ];
        let mut given = in_order.to_vec();
        given.reverse();
        assert_eq!(KeptMembers::from_members(given).0, in_order);
    }
}
