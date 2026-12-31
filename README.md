# fuaran-rs

A **Rust host of the Fuaran UI wire format** — a dependency-light, idiomatic-Rust
reference implementation of the canonical-JSON contract a Rust service, a WASM
client, or an embedded host needs to read, write, and drive Fuaran UI trees.

`fuaran-rs` is a **sibling reference implementation**, not a transpile of any other
host: it is built to the language-neutral wire-format specification
(`WIRE_FORMAT.md`) and certified against the shared conformance corpus. Conformance
to the spec is the contract; idiomatic Rust is the deliverable.

## Get started

```sh
cargo add fuaran-ui
```

The crate publishes to crates.io as **`fuaran-ui`**; this repository is `fuaran-rs`
(the repo-name / crate-name split is common in Rust) and the import path is
`fuaran_rs`. Author a tree with native `enum` kinds, then encode it byte-identically
to every host:

```rust
use fuaran_rs::wire::{encode_node, BoxLayout, BoxRole, BoxSpec, HeadingSpec,
    Node, NodeKind, TextSource};

let tree = Node {
    id: "root".into(),
    kind: NodeKind::Box(BoxSpec {
        children: vec![Node {
            id: "title".into(),
            kind: NodeKind::Heading(HeadingSpec {
                level: 2,
                text: TextSource::Literal("Channel performance".into()),
            }),
            state: Default::default(),
            style: Default::default(),
            accessibility: None,
            tooltip: None,
            visible: None,
            fallback: None,
            kept_members: Default::default(),
        }],
        heading: None,
        layout: BoxLayout::Auto,
        role: BoxRole::Section,
        keep_together: false,
        break_before: false,
        theme_scope: None,
        key_bindings: vec![],
    }),
    state: Default::default(),
    style: Default::default(),
    accessibility: None,
    tooltip: None,
    visible: None,
    fallback: None,
    kept_members: Default::default(),
};

let wire: String = encode_node(&tree);   // canonical wire JSON, byte-identical to every host
```

This block is **compiled**, not transcribed: `tests/readme_quickstart.rs` holds the
same source, builds it, and fails if the two copies stop matching byte for byte —
so a widened `Node` or `BoxSpec` breaks the quick-start in the commit that widens
it rather than in a reader's terminal weeks later.

Full walkthrough — author → encode → render (headless or browser-native WASM) →
playground: <https://fuaran-ui.io/get-started/rust>.

## Why a Rust host

Rust reaches two places the other hosts do not:

- **Browser-native via WASM.** Compiled to `wasm32`, a Rust host can decode, apply
  tree-ops, and *drive* a Fuaran UI tree **client-side in the browser without a
  JavaScript frontend** — a conformant host that renders, not merely a headless
  backend. `fuaran-rs` is therefore both a server / edge / embedded host and a
  client-side one.
- **Systems / edge / embedded.** A single dependency-light crate drops into native
  services, CLI tools, and resource-constrained edge / embedded targets where a
  managed runtime is unwelcome.

Rust is also the **best structural fit** of any host for the typed tree: the closed
wire DUs (`NodeKind`, `Spec`, `TreeOp`, `Binding`, `Action`) map onto native Rust
`enum`s with **compile-time-exhaustive `match`** — so a newly-added kind that misses
a codec arm is a *build error*, recovering the exhaustiveness guarantee a language
without sum types has to trade away.

Delivery modes a Rust host fits especially well:

- **WASM client** — ship the codec + apply engine as a `wasm32` module; a thin
  generic loader renders the tree in-browser and interactions run locally.
- **Static + partial hydration** — emit a mostly-static page server-side and
  hydrate only the interactive regions with a small WASM bundle.
- **Server-driven** — hold the tree + state in native Rust, stream tree-op diffs to
  a thin generic client, and round-trip interactions.

## Status — codec floor + apply + validator + server renderer + WASM client shipped

Shipped:

- **`canonical`** — the full canonical-JSON layer: the make-or-break number
  formatter (the `.NET "R"` float layout the wire form requires), a hand-rolled
  stdlib-only JSON parser, and the byte-exact canonical renderer (Ordinal key
  sort, the pinned escapes).
- **`wire`** — the typed wire model (every closed wire DU as a native `enum`)
  plus the working codec: `decode_node` / `encode_node` / `decode_op` /
  `encode_op`, with the six-code `DecodeError` envelope and `$`-rooted paths.
  Corpus-certified: every node + op round-trip fixture re-encodes
  **byte-identically**, every reject fixture surfaces the canonical code + path.
- **`ops`** — the tree-op apply engine: `apply(tree, op)` over the full `TreeOp`
  algebra (structural ops, `UpdateProp` with the nested-path grammar,
  `ReplaceBinding`), total (structured `ApplyError`s, never a panic), atomic
  `Batch`, and the `can_apply` dry-run obeying the apply-envelope law. Plus
  `ops::placement`, the **placement algebra**: `place_op` / `move_op` /
  `nudge_op` / `can_place` and the clone verbs `duplicate_op` / `paste_op`, which
  turn "put this node there" into ops from the existing vocabulary and pre-state
  the engine's own refusals.
- **`validator`** — the pre-emit structural validator surfacing the canonical
  `FUARAN###` defect codes over a decoded tree (node identity, bounded
  primitives, shape coherence, write-back / wire-survivability lints).
- **`render`** — the emission tier: the pure-string server-HTML renderer
  (parity-locked `fuaran-*` class vocabulary, inert interactivity, crawlable
  links, sanitiser posture), the deterministic cross-host markdown renderer
  (corpus-certified byte-for-byte), hydration-ready whole-tree emission, and
  **islands partial hydration** (`render_with_islands`: per-island
  `data-fuaran-island` boundary + scoped wire-JSON payload; zero islands ⇒
  byte-identical to a plain render). The reference stylesheet ships as a
  byte-copy at `css/fuaran.css` (parity-tested against the reference artefact).
- **`client`** — the browser-native (`wasm32`) client host: a `ClientSession`
  decodes a wire tree, renders it (the server-parity renderer, so client and
  server produce byte-identical HTML for the same tree), applies `TreeOp`s that
  mutate the held tree, and writes the reactive stores (state / filter / query)
  — the decode → render → drive loop, in the browser. The session core is pure
  target-agnostic Rust (native-tested); a minimal C-ABI shim
  (`src/client/wasm.rs`) exposes it over WASM linear memory, driven by a thin
  hand-written loader (`js/`) — **no `wasm-bindgen`, no framework**.

- **`bounded`** — the bounded program loop at the client placement: behaviour
  carried as data, run under a per-interaction resource budget. The closed
  action walk (whose only store mutation is the state write and whose only
  outward reach is the closed client-effect vocabulary), the default-deny effect
  policy, the binding re-resolution pass that makes a state write visible, and
  the loop that orders them — validate → interpret → effects → re-resolve. See
  the conformance declaration below.

Beyond this tier: the lenient-profile / envelope / elicitation conformance
families, dataframe (`Binding.Transform`) evaluation, and a host-locale seam
for `Binding.Format`.

## Destination policy — ambient, not available

`WIRE_FORMAT.md` §14.1. The scheme floor (`render::sanitize`) answers *is this
URL safe to have*; the destination policy answers *is this destination one the
composition declared*, which is the question that closes exfiltration — an image
`src` is contacted by rendering alone, with no user act at all.

The policy is **ambient on the render context**: every `href`, `src`, markdown
destination and grid link the renderer emits is checked, with no caller opt-in
anywhere on the path. A guarantee that holds where it is remembered is not a
guarantee, so the policy is a field on the context every render already threads
rather than a parameter on the emission helpers.

```rust
// Nothing declared ⇒ deny_non_local_egress(). This IS the ambient default.
let html = render_to_html(&tree, &sources);

// A host widens it BY NAME — so `grep permissive` finds every host that did.
let policy = deny_non_local_egress()
    .allow_origin(EgressOrigin::HostSuffix("cdn.example".into()), &[EgressClass::Media]);
let html = render_to_html_with_egress(&policy, &tree, &sources);
```

Every convenience entry point — `render_to_html`, `render_hydratable`,
`render_with_islands`, and `ClientSession::new` (hence every FFI-driven session,
the browser module included) — defaults to `deny_non_local_egress()`, and each
has a `_with_egress` twin (`ClientSession::with_egress_policy`) a host reaches by
name. The default denies **leaving**, not linking: same-origin destinations
render unchanged, while a hostless scheme (`mailto:`, `tel:`) is refused, having
no host for a rule to name and so being permittable only wholesale.

A refused destination RENDERS as a refusal — `about:blank#fuaran-egress-refused`
plus a `data-fuaran-egress-refused` attribute naming the class and the host —
never as a silent neuter: "nothing happened" and "this was refused" are different
facts, and only one of them is debuggable. The marker carries the class and the
host or scheme and **never the path or query**, which is exactly where the
payload of a refused exfiltration attempt would be sitting.

**Three things about it are load-bearing and easy to undo by accident.**

- **A `download` anchor is `Hyperlink`, not `Download`.** The class names the
  sink the browser reaches, and a download anchor is still a hyperlink the reader
  must act on. Scoping it separately would let a policy that denied hyperlinks
  admit the same destination by flipping one boolean on the tree.
- **The pure `markdown::to_html` is still the permissive case**, byte-for-byte,
  and the corpus gate asserts the equivalence rather than assuming it. A
  *renderer* entry point defaults the other way because it walks a DECODED tree,
  where the author is not the trust boundary. The renderer never reaches the pure
  form — a decoded markdown body's destinations are as ambient as an `href`.
- **The policy is threaded as a borrowed parameter**, never a `static mut` or a
  thread-local: two renders under two different policies may run concurrently.

**Two deliberate divergences from the reference host, stated rather than
discovered.**

- **A floor rejection now renders as a refusal too.** Before the call sites
  consulted the policy, a `javascript:` URL emitted the bare `about:blank` the
  floor returns. Once a site consults the policy, "this destination was refused"
  is one fact with one rendering, and splitting it by *which* gate refused would
  make the more dangerous case the one that renders as an ordinary blank. The
  marker value for it is `unsafe-url`. `render::sanitize`'s own answer is
  unchanged — the floor still returns `about:blank`, and the `sanitization/`
  corpus still pins that; what changed is what an emission site does with it.
- **This host has no email HTML projection**, so the reference host's deliberate
  omission of the refusal marker in that projection (`data-*` attributes do not
  survive the sanitisers most mail clients run) has nothing to attach to here.
  `render::email` is a plain-TEXT digest that emits no `href` or `src` at all: a
  link contributes its label, and the destination never reaches the output.

**How this relates to the bounded loop's destination floor.** They are the same
decision at two seams, not two policies. `render::egress::refuse_classified` is
the single function that answers "does this policy permit this class to reach
this destination", and both the renderer and `bounded::EffectPolicy`'s
`EgressFloor` call it. A host that has one `EgressPolicy` hands the same value to
both — `EgressFloor::Declared(policy)` — and gets one answer, with each
client-effect arm judged under the class §14.1 already scopes rules to
(`Navigate` / `PushState` as `Route`, `Download` as `Download`, `ReadFileBody` as
`FileRead`). What stays seam-local is the RECORD: a renderer refusal is a refusal
URL plus a marker attribute, and a loop refusal is a `Denial::GateRefused` naming
the origin, because a loop emits no markup for a marker to ride on.

That is also why `Action::Navigate` in the interpreter still applies the scheme
floor and only the scheme floor. The interpreter's predicate is fixed by the
program wire specification (§10.5 governs the *response* to a rejection, not the
predicate), and a step must still REPORT an effect it reached even when the host
declines it — a declined effect dropped in the fold is indistinguishable from one
that was never reached. So the route's destination policy is consulted one step
later, at the performer seam, and deliberately not twice.

## Bounded program loop — the conformance declaration

The **program wire specification** governs behaviour carried as data: the
handler declared form, both placements' closed effect vocabularies, the
invocation record and the outcome report. Alongside the document families it
certifies with round-trip and reject vectors, it carries a **driver-semantics**
scenario family that certifies what a bounded program *loop* does — a tree, an
ordered event script, and the per-step trace a conformant loop produces from
them.

That family is opt-in **by declaration**, because asserting what a loop does is
a stronger claim than round-tripping a document and a host that only decodes,
encodes, records, relays or validates those documents is out of scope for it
rather than failing it. The specification fixes no encoding for the declaration:
a conformance claim is a sentence somebody writes down. Here is this host's, and
it names both halves.

> **`fuaran-rs` implements the bounded path, and it reproduces the
> driver-semantics family of the program wire specification's conformance
> corpus.** Every scenario the corpus enumerates is driven through this loop and
> compared step by step — the resolved tree semantically, through this host's own
> decoder and encoder; the client effects byte-for-byte in their as-emitted
> envelope; the refusal exactly; and, where a scenario names the host policy it
> presumes, the denials its performer seam produced, decoded into this host's own
> denial vocabulary — and the first divergence is reported with its step index
> and the member that differed. The claim is certified on **both** targets this
> host ships: natively, and on `wasm32` by executing the same comparison inside
> the module.

The claim covers the **client** placement. Running host-registered handlers is a
separate obligation this host does not declare, so a call action resolves to the
documented no-op it has always been where nothing is registered.

What the claim asserts is that the loop folds the same way: same resolved tree,
same effects reached with the same values in the same order, same refusals, at
every step. It asserts **nothing** about what a host does with an effect it
reached — performance is host-defined, and a host that declines every effect is
conformant, because both vocabularies default to deny. What is not conformant is
silence: a declined effect is reported as a denial carrying the derived
capability, never dropped.

That last sentence is checked rather than merely stated, because a scenario can
record what the seam declined. Where it does, it names the policy it presumes and
this host **constructs** what the name denotes — refusing a name it does not
recognise, since falling back to its own default would report a scenario it could
not evaluate as one it passed. A denial names the capability and, where the
refusal's ground was the destination, that destination's **origin**: the host, or
the class of destination where there is none. Never the path and never the query,
which is exactly where the payload of a refused exfiltration attempt would be.

### Running it

The scenario corpus is a separate artefact and is not vendored here, so this is
a **local, operator-invoked** gate:

```powershell
$env:FUARAN_PROGRAM_SPEC = "<the program wire specification's directory>"
.\run.ps1 -DriverSemantics        # both targets: the native leg, then wasm32 under node
cargo test --test driver_semantics # the native leg alone
```

The corpus is also found automatically when it is checked out beside this
repository. Where a corpus is **claimed** and cannot be read, the leg **fails**
rather than skipping — a conformance check that passes without its oracle
reports the same green as one that ran. Where none is claimed at all, it reports
that it did not run and asserts nothing.

## Constrained emitter — the device side of a panel (Phase 2452)

`serverdriven::emitter` is a **constrained emitter** in the sense of WIRE_FORMAT
§11.4: a producer that writes a declared subset of the vocabulary in canonical
bytes and decodes nothing of this wire but the one client event its placement
reads. It is the device end of a panel served by this host's server-driven driver
(or the `fuaran-go` one): a microcontroller that never builds a node.

> **The claim.** `fuaran-rs`'s emitter writes the corpus's `panel` lineage at
> revision **`panel@1.1`** (wire `core@1.0`, axes `canonical-bytes` and
> `integer-only`; subset kinds `Badge`, `Box`, `Button`, `Callout`, `Form`,
> `Heading`, `Metric`, controls `DateTime`, `Number`, ops `InsertChild`,
> `RemoveNode`, `ReplaceBinding`, `ReplaceRoot`, `UpdateProp`). The constants
> carrying it (`emitter::PROFILE_REVISION` and the subset) are pinned against the
> corpus manifest's declaration by `tests/conformance.rs`, which goes red when the
> lineage gains a revision this emitter has not adopted. The event limits it reads
> under (`EVENT_LIMITS`) are tighter than §21's and are deployment policy, never
> part of the profile.

**Decision record (Phase 2452, taken by the implementer and pending the
maintainers' ratification).**

1. **Placement: a feature of this crate, not a sibling crate.** The default `std`
   feature is the whole host; with it off (`--no-default-features`) the crate is
   `no_std` + `alloc` and compiles exactly the emitter and the stored-block
   teleport encoder (`teleport::stored`, with `teleport::base64url`), over the
   Core spine and nothing else. The emitter needed nothing from this crate's `std`
   modules, so gating them was smaller than a second crate, and the desktop half
   (the tree compiler) stays beside the codec, validator and apply engine it uses
   as oracles. **Consequence, measured:** this crate declares `cdylib` and
   `staticlib` crate types (the browser module and the native surfaces), and Cargo
   builds every declared type of a dependency, so a bare-metal *binary* that
   depends on this crate fails to build: a `staticlib` for `thumbv7em-none-eabihf`
   needs a panic handler and an allocator, which a library leaves to its binary.
   The crate itself builds `no_std` (`cargo rustc --lib --no-default-features
   --target thumbv7em-none-eabihf --crate-type lib`, run by
   `tests/serverdriven.rs` whenever the target is installed and by the CI `no-std`
   job), and the size line below was measured against an rlib-only copy. Linking
   the emitter into a device image therefore needs either an rlib-only crate over
   these sources or the crate types moved to a wrapper; that is a decision for the
   phase that links the device image, and it is recorded here so it is taken
   knowingly.
2. **The subset is `panel@1.1`'s**, because that is the claim the corpus can
   already falsify: the emitter's scenario must reproduce the revision's vectors
   byte for byte.
3. **A reading is `ReplaceBinding`, never `UpdateState`.** On this wire
   `UpdateState` replaces a node's loading, empty and error presentations (§3); a
   value lives in a binding, so a reading is a `ReplaceBinding` of a `Static`
   value on the reading's slot (§11.4).

**How it works.**

- **The tree is compiled on the desktop.** `emitter::compile` (`std` only) takes
  the panel, the fragments that come and go, and the declared writes (each reading
  and property names its node, its slot or path, and its value kind), and
  certifies with this host's own codec, validator and apply engine: canonical
  bytes, no validator error, every kind / control / op inside the subset, no
  number token with a fraction or exponent, every handler one the server-driven
  driver admits for its kind, and every write the device can make — written by the
  device's own op writers — applies to the panel. The output is an `Image`: the
  panel document as a constant string plus the node-id, fragment, write, handler
  and state-key tables, available as Rust source (`to_rust_source`) to compile in.
- **The device writes ops canonical by construction.** Each writer spells its
  members in ordinal order, escapes every string through the Core spine's one
  escape and writes integers only within ±(2⁵³ − 1). A write names a table entry,
  never a node id, and the table fixes its value kind, so a device cannot target
  an uncertified node or put a non-integer token on the wire.
- **Inbound, one document, under declared limits.** The server-driven client
  event is read by the Core spine's reader under `EVENT_LIMITS` (one object of
  scalar members, at most eight, strings of at most 256 code points, 512 bytes)
  and admitted only when its node and event name a registered handler.
- **Frames are chained.** Each frame's op document is a record of the Core
  spine's op-stream chain (canonical profile), attributed to the device's actor;
  the head commits to every frame before it and is what a device signs on demand.
  A frame travels as the server-driven frame body `{"ops":[<op>],"seq":N}`.
- **The byte pipe.** `PipeChannel` specialises the channel to a byte pipe (UART
  first): one frame body per newline-terminated line, with a reconnect-replay
  buffer bounded in bytes so it is sized to RAM. A client behind the retained
  window gets `Resync::Gap`, and the device answers with a fresh `ReplaceRoot`.
- **Teleport without a compressor.** `teleport::stored` writes a §17 bundle over
  stored deflate blocks: valid deflate that every inflater accepts, no Huffman
  coder and no window. It decodes to the same bundle as this host's compressing
  encoder.

**Certification.** `tests/conformance.rs` compiles the corpus's panel, drives the
emitter through the panel scenario (first frame, a reading, a property, the alarm
row in and out) and asserts every document and frame equals the revision's
vectors byte for byte, applies on this host, chains under the Core verifier, and
that the session's stored-block bundle decodes. Setting `FUARAN_EMITTER_OUT=<dir>`
writes those artefacts out, for decoding by the other hosts; the reference and the
TypeScript hosts decode every one of them and re-encode each document and frame
byte-identical. The `fuaran-go` driver's committed frame and event vectors are
checked in `tests/serverdriven.rs`.

**Size line** (an order, measured, not a gate). A probe image linking the emitter
the way a panel device would — the first frame, a reading, a property, the alarm
in and out through the byte pipe, one event decode and one stored-block bundle per
loop, with a 12 KB bump arena as its heap — measured with the Program core's
embedded-gate method for `thumbv7em-none-eabihf`: **flash 73 832 bytes, static RAM
12 828 bytes (12 288 of them the arena), worst-case stack 6 016 bytes.** The
Program core's recogniser image measures flash 55 100, static RAM 11 548 and stack
6 640 under the same method.

**Not claimed.** The manifest records which hosts ACCEPT a revision
(`oldestAccepted`), not which emitters CLAIM one, so this claim is written here
rather than in the corpus; and this host's own emitter-acceptance leg as a codec
host (§11.4's table) is a separate adoption.

### The single-tap figure, priced at build time (Phase 2454)

Because the program algebra has only sequence, choice, bounded repeat, bounded
iteration, guards and leaves, one walk prices any handler; and because a panel's
handler table is fixed when the panel is compiled, the whole set of handlers a tap can
reach is known on the desktop. `emitter::price` (`std` only) takes a
`CompiledPanel`, the device's dispatch witness (any `fuaran_program::witness::DispatchFold`)
and one `Registration` per entry of the handler table — a Program handler document
read at that witness — and emits the panel's **figure**: per named quantity and unit,
the worst case of any SINGLE tap, and the handler whose tap it is. Each handler's
compute stages are priced together by the Program core's quantity walk (a sequence
sums, a choice takes its dearer arm, a repeat multiplies by its bound, saturating at
the core's 32-bit ceiling; nothing runs), and the figure is the maximum over the
handlers. It is emitted beside the image as canonical JSON (`Figure::to_json`, the
form a signed device declaration carries) and as Rust source
(`Figure::to_rust_source`, a `&[Spend]` constant compiled in beside the `Image`), so
"no single tap exceeds the device's limits" is a checked artefact of the firmware
rather than a figure the device works out.

**Its boundary.** The figure bounds one tap. A sequence of taps, each within every
limit, is the run-time time windows' to bound and never this walk's. The walk prices
compute stages; an effect stage spends nothing here, which is the whole of a panel's
effects, since a panel handler's only effect stage is the `EmitPatch` carrying its
ops. And this crate holds no device vocabulary: what an act spends is the witness's to
declare.

**Certification.** `tests/serverdriven.rs` supplies a test witness over a device
domain's corpus panels — their handler documents copied byte for byte — and holds the
walk to the figures that domain's validator recomputes from the same documents, pinned
under the same strings on both sides: the two hosts agree by vector, across the
language boundary, not by trust. The same file pins the compiled-in figure constant
to the walk's own Rust source, as it does the image.

**Decision record (Phase 2454, taken by the implementer and pending the maintainers'
ratification).**

1. **The figure is beside the image, not a field of it.** `Image`, `CompiledPanel`
   and `PanelSpec` keep their field sets, so the change is additive; a device that
   compiles in a figure holds a second constant. Nothing the device does at run time
   reads it.
2. **The set priced is exactly the set a tap reaches.** A registration naming no
   entry of the handler table is refused (`UNREACHABLE_HANDLER`), an entry with no
   handler is refused (`UNPRICED_HANDLER`), and an entry registered twice is refused
   (`DUPLICATE_REGISTRATION`). Registrations use the image's event spelling
   (`click`, `submit`, `change`).
3. **The figure is deterministic in the face of order.** Entries are sorted by
   quantity, then unit, and a tie between handlers names the first name in byte
   order, so two hosts listing the same handlers differently emit the same bytes. A
   panel whose taps reach no quantity has an EMPTY figure, which is a priced answer;
   a panel nobody priced has none at all.

## WASM client

The client module compiles to a dependency-free `.wasm`:

```powershell
cargo build --target wasm32-unknown-unknown --release
# → target/wasm32-unknown-unknown/release/fuaran_rs.wasm  (~0.7 MB)
```

The `run.ps1` gate builds it automatically when the `wasm32-unknown-unknown`
target is installed (`rustup target add wasm32-unknown-unknown`). To try the
demo, copy the built `.wasm` beside `js/index.html` and serve `js/` over HTTP
(ES modules + WASM need a real origin, not `file://`):

```powershell
cp target/wasm32-unknown-unknown/release/fuaran_rs.wasm js/fuaran_rs.wasm
# then serve the js/ directory with any static file server
```

`js/fuaran-loader.js` is a generic, hand-written loader: `loadFuaran(url)`
instantiates the module, `createSession(exports, tree)` opens a session over a
wire tree, and the `FuaranSession` methods (`render` / `applyOp` / `setState` /
`setFilter` / `setQuery` / `mount`) drive it. The module renders **inert** HTML
(closures never ride the wire, §4); interactivity is driven by writing the
reactive stores and re-rendering — exactly the wire's *write-back default*. The
three delivery modes (WASM client, static + partial hydration, server-driven)
all build on this session; `js/index.html` demonstrates the client loop.

## Edge hosting — a session that can be evicted

A worker runtime evicts a session between requests by design, so a session hosted
there is a thing that must be able to disappear and come back. `src/edge/` is that
half of the client tier: an `EdgeSession` that **owns** its store (so one activation
per handle is the compiler's guarantee, not a review comment), journals each
applied `TreeOp` to a durable store **before** the held tree moves, and rehydrates
from that journal — newest checkpoint plus suffix — on the next activation, having
verified the chain first.

**It names obligations, not a platform.** `DurableSessionStore` is a four-method
trait with no vendor in it: acquire an activation, read the journal, append a
record durably, record a snapshot. `InMemoryDurableStore` is the reference
implementation and implements the fence fully, so the protocol is exercised by
`tests/edge.rs` rather than merely described; a real host writes its own against
the same four sentences and links nothing here. The trait is synchronous for the
same reason `OpStreamSink` is — the contract is about *ordering*, and a platform
whose storage is asynchronous meets it by awaiting inside its own implementation.

**What the tier honestly claims.** A record is durable before the tree moves, so a
crash between the two replays to the same tree — apply is a total function of the
tree and the op and reads nothing else, and nothing in the module reads a clock,
allocates an id, or touches a filesystem. A **superseded activation is refused**
(`StoreError::NotOwner`) rather than interleaved: ownership cannot reach a second
*process* opening the same session id, so the store carries a monotonic
`ActivationToken` and every write presents it. A **refused op journals nothing** —
the journal is the applied history, and a record whose op does not apply would make
replay fail on its own evidence. And **reactive slots are not journaled**: `$state`
/ `$filters` / `$queries` are a view's live inputs rather than authored history, so
they do not survive an eviction and a host re-seeds them on activation.

The whole module compiles for `wasm32` with no target-specific code, which is what
makes the browser module and an edge worker the same session type.

## Chart-lowering posture — lower-in-host

A resolved `Drawing` node renders as first-party inline SVG on every host. A raw
`Chart` node is a *semantic* wire kind that must be *lowered* to a `Drawing`
before it can paint. `fuaran-rs` takes the **lower-in-host** posture: a `Chart`
reaching the renderer is lowered deterministically to a canonical `Drawing`
(`render::chart_lowering::lower_chart`) and rendered as inline SVG through the
shared Drawing renderer.

This is the posture the dual-role host's *client* leg earns: the browser-native
`wasm32` client renders through the **same** server renderer, so lowering here
brings the WASM client to parity with the "Chart-as-data" demo — a raw `Chart`
becomes a real rendered chart in the browser, not a placeholder. (The headless
`fuaran-go` host, which paints nothing itself, takes the cheaper
require-pre-lowered posture instead.)

The lowering is a byte-identical port of the F# reference (`Fuaran.UI.Charts.lower`):
a fixed pixel `viewBox`, a `{1,2,5}·10ⁿ` nice-tick rule, and round-half-up-to-2dp
coordinate rounding make it deterministic (`R2`). It is **certified byte-for-byte**
against the shared `wire-format-fixtures/chart-lowering/*` goldens by
`tests/chart_lowering.rs` (every committed input/golden pair, discovered from
the corpus), and the render-path lowering is pinned by `tests/render.rs`.
Lowered arms: `Bar` (grouped + stacked), `Line`, `Area` (overlaid + stacked),
`Scatter` (linear numeric x-scale, point marks), `Pie` (polar,
cubic-approximated wedges), `Donut` (the same with a hole, and its total in it),
`Histogram` (rows already binned: a start, an end and a count) and `Heatmap`; every data-bearing shape carries a derivation-based
`markId` (emitted as `data-fuaran-mark` in the SVG) for object constancy.

**A heatmap** (`chart-lowering/heatmap/`, every case of it) is a grid over two categorical
axes, `yFields` naming the row field and then the value field. `scale` says what the values
mean, `Sequential` or `Diverging`, and the colours are the host's: `ChartLowerStyle.ramps`.
`ChartRamps::install` measures a ramp before a chart can be drawn on it, and refuses one whose
neighbouring stops merge under full colour vision, protanopia or deuteranopia, or whose stops
do not carry a label, naming the stops. A `scale` on a kind that fills by no value is
`FUARAN169`, and any other count of `yFields` is `FUARAN170`.

**Missing and withheld values** (`chart-lowering/withheld/`, every case of it) are never a
zero, on any kind. A missing value is a gap. A row whose `withheldField` column holds `true`
is withheld: a small outline stands on the zero line in place of each of its marks, a heatmap's
cell is outlined and its legend gains a key, a pie's category stays in the legend as
`(withheld)`, the data table says `withheld`, and the summary counts them. Nothing drawn
depends on the value that was withheld. Before Phase 2808 this host drew no placeholder, and a
scatter's row with no x as a point at zero; charts with neither kind of value are unchanged.

**Boxes, spans, tiles and flows** (`chart-lowering/marks/`, every case of it) are drawn
whole: `BoxPlot` from five numbers a group and its outliers, `RangeBar` from a start and an
end that are numbers, days or instants, `Treemap` with one level of grouping, and `Sankey`
from rows of a source, a target and a value. Both kinds with an axis lie on their side too.
Rows that cannot be drawn (a box whose numbers are out of order, a span that ends before it
starts, a negative tile, flows in a circle) are refused in the same words by the validator
(`FUARAN218`), where the rows are in the tree, and in the drawing, which keeps its table.

**A map of regions** is drawn too (`chart-lowering/marks/map*`, every case of it):
`Choropleth` colours the outlines in `regions` by its rows' values, on the ramp a heatmap has.
A region with no value is dashed, a withheld one is hatched, and rows that name no region are
counted under the map and in the diagnostics. Outlines are drawn as they are given, so they
are projected before they are stated.

**Series stated one by one** (`ChartSpec.series`) are lowered for a `Bar`, `Line` or
`Area`: each series has its own mark, axis, stack group, role and label, a right
axis has its own ticks and title on the left axis's gridlines, and `normalized`
draws the left axis's stacks as shares, refusing one that holds a negative value
(`negative-shares`). A bar, a point, a slice and a cell carry the id their `factField`
column holds, emitted as `data-fuaran-fact`. Not lowered here, and answered
by `try_lower_with_diagnostics` as `NotLowered`: a series' `interval`, and with any
series the facet grid, the horizontal bar and a declared order. `tests/chart_lowering.rs` lists the `chart-lowering/series/` cases these
account for and fails when one of them starts to match.

**Scales, times, curves and names at the ends** (`chart-lowering/forms/`, the same list of
absences) are lowered on the same terms. `yScale` / `y2Scale` fit a line's or a scatter's
axis to its data, or draw it on a logarithm or one linear near zero; a bar's or an area's
axis always starts at zero, so the member is ignored there. `xScale: Instant` is a
time axis in whole milliseconds of UTC, by integer arithmetic alone. `curve` joins a line
or an area in steps or by a cubic that passes none of its points, `markers` puts a point on
each value, and a value with no neighbour has one always. `legendPosition: EndsWithSeries`
writes each name beside its line, and falls back to the legend, with a finding, where they
do not all fit. A chart that cannot be drawn says why in its drawing as well as in its
description: a value at or below zero on a logarithmic axis, a cell that is no timestamp,
or a histogram's bins out of order, overlapping or of unequal width.

**A chart here is drawn whole.** `viewportStateKey`, `brushStateKey` and `showNavigator`
name the state a live page keeps a reader's zoom and selection in. They round-trip, and
nothing here reads them: a page this host serves shows the whole axis, whatever window is
in state.

**Values a reader may drag** (`ChartSpec.handles`) are drawn at rest: a threshold line, an
x marker, a bar's cap or a point of a curve, each at the value it starts from, on an axis
that reaches both ends of its range so that a drag moves no other mark. The drawing's own
`handles` carry where each stands and the scale that turns a place back into a value, which
is what a live page needs. The page this host serves has no control on it and names no state
key. `tests/phase3129.rs` holds the drawings to `chart-lowering/handles/`, but for the cases
that declare what is not lowered here.

**Data-addressed annotations** are lowered on the same terms. `ChartSpec.annotations`
is an optional list over the closed `ChartAnnotation` enum — a horizontal
`ReferenceLine` at a value, a vertical `EventMarker` at an x address (a category
key or an ISO-8601 date), and a shaded `RangeBand` over a pair on either axis,
where the pair's own enum case carries the axis; a `ReferenceLineX` stands at a value of a
`Scatter`'s or a `Histogram`'s numeric x. Modelling them as native
`enum`s is what this host's language buys here: each lowering arm is an
exhaustive `match`, so a further member is a build error at every site rather than
a silent omission at one.

An annotation names a place in the *data's* coordinates and, optionally, a label;
it carries no geometry and no style at all, so it survives a data change, a theme
flip and a resize. Three rules, each pinned by the shared goldens: an address
**participates in the domain it addresses** before the axis is nice-d; the **draw
order is part of the lowering** — bands behind everything including the grid,
lines and markers in front of the series, every label last, because in inline SVG
z-order *is* emission order; and a label is **fit-gated and suppressed, never
clipped**, with the gate asked only of the `Literal` arm since the text behind a
`Bound` or `I18n` arm is not known at lowering time. A suppressed label never
suppresses its annotation. `Pie` and `Donut` have no axis, so none is drawn on them.

**Every annotation is named in the accessible summary**, after the four data
clauses and one clause per member — `1 reference line: 0`, `3 events: …`,
`1 band: Q2 to Q3 (Freeze)` — each address stated in its own axis's vocabulary
and each `Literal` label bracketed after it. What is announced is what was
DRAWN, so a member the lowering dropped is announced by nobody; and a marker
whose label the fit gate suppressed is still announced, because suppression is a
decision about ink rather than about meaning. Only the `Literal` label arm
contributes, on exactly the boundary the fit gate draws, and the address is
always stated, so the annotation is never unannounced.

The decoder carries three refusals with the slot: a non-finite reference-line
value or value-band end, an unparseable event date, and an unordered value or
date pair — each refused at the wire boundary rather than normalised, because an
address that participates in a domain takes the whole picture with it when it is
nonsense. A CATEGORY pair's order is deliberately not decided there: two band
keys order only through the rows, which is a cross-reference rather than a local
property of the address.

## Retired wire vocabulary — the positional slot on `InsertChild` / `MoveNode`

`InsertChild` and `MoveNode` both **append**; `ReorderChildren` states order by naming
child ids. The integer `position` / `newPosition` these two ops once carried was removed
from the wire format, and this host **REFUSES** it: `WrongType` at `$.position` /
`$.newPosition`, with a message naming `ReorderChildren`. Placing a node anywhere but
last is `Batch [InsertChild …, ReorderChildren …]`.

There was a migration window during which every host accepted and ignored the field so
the hosts could adopt independently. It is **closed**. How it closed is worth knowing,
because it is not the obvious thing: this decoder reads named fields and ignores the
rest, so *not reading* the ordinal **was** the tolerance — there was never a read to
delete. Closing the window therefore meant ADDING a refusal, not removing an acceptance;
a host that merely stopped mentioning the field would have gone on accepting it forever,
indistinguishable from one that had never adopted.

The refusal is **by name** and is the enumerated-near-miss narrowing of §2 rule 2: a
genuinely unknown key is still tolerated, because a slot a future profile may add must
stay addable. It is checked **before** the required-field reads, so an op carrying both a
retired ordinal and another defect names the ordinal — identically ordered in every host,
so which defect surfaces first is deterministic.

**The apply engine has no ordinal handling left, and the reason it needs none is that the
wire cannot express one** — the field never reaches it. Certified by the corpus fixtures
`reject-op-insertchild-retired-position` / `reject-op-movenode-retired-newposition` and
pinned by `tests/retired_position.rs`.

This host declares no stability policy yet (pre-1.0), so the change is
recorded here rather than in a `STABILITY.md` it does not have.

## Typed actor on the DAG record — a re-addressing change

`dag::DagRecord` carried a bare-string `user_id` until Phase 1144 replaced it with the
typed `actor` the linear op-stream chain has carried since Phase 320 — the same
`Human | Agent` value, in the same **pinned** canonical encoding
(`opstream::encode_actor`), nested verbatim exactly as the `op` is. Top-level keys are
Ordinal-sorted, so `actor` sorts to the **front** where `userId` sat at the back. This
host adopts it in Phase 1168, byte-identical to the regenerated
`wire-format-fixtures/dag/` family.

**It re-addresses every DAG node.** The reference host folds the attribution member into
the DAG content address, so substituting a typed actor for a bare id changes the
pre-image — a pre-1144 `hash` is no longer reproducible and is not a valid parent link
for a post-1144 node. **Pre-1144 DAG addresses do not carry forward, and there is no
in-place upgrade for a persisted DAG.**

Decoding is deliberately **not** dual-read: a pre-1144 `userId` envelope is refused **by
name** rather than lifted to a `Human`. A lift would mint a record carrying a stored
`hash` no host can reproduce, turning a clear refusal here into a silent verification
failure somewhere else. Every malformed actor is likewise named and never defaulted — a
non-object is `WRONG_TYPE`, a missing `kind` or case field is `MISSING_FIELD`, and a
`kind` outside the closed pair is `UNKNOWN_DU_CASE`.

One thing this host does **not** do: it mints no DAG content address and verifies none.
The only pre-images `fuaran-rs` computes are the linear chain's (`opstream::chain`), so
`hash` is an opaque string it round-trips. The reference pre-image and the exact member
substitution are recorded beside the type in `src/dag/record.rs`; a Rust DAG addresser
would be a new capability, not part of this adoption.

Certified by the four `dag/` corpus fixtures (both actor cases — the family carries a
human and an agent deliberately) and pinned by `tests/dag.rs`.

This host declares no stability policy yet (pre-1.0), so the change is recorded here
rather than in a `STABILITY.md` it does not have; the version advances
`0.0.1-alpha.1` -> `0.0.2-alpha.1`.

## Two number tokens refused at decode — Phase 2286

The corpus amended two decode answers when the reference host moved its parse onto the
substrate's token reader, and this host moved with it in the same change-set. Both tokens are
now `INVALID_JSON`:

- an **overflowing exponent** (`1e999`, `-1e999`), which read as an infinity (WIRE_FORMAT.md
  §20.2 row 7, amended). The wire has no non-finite float and §7's quoted sentinels are the one
  spelling of an infinity. An underflowing exponent (`1e-999`) still reads, as zero;
- an **integer token past 2^53** that is not the canonical float layout of the double it reads
  as (`9007199254740993`, a 19-digit identifier), which read as the nearest double (§2 rule 5,
  amended). The test is on the token, never the double, because 2^53 + 1 reads as 2^53; a token
  that IS a canonical layout (`10000000000000000`, the fixed-point layout of `1E+16`) still reads.

Neither token can be written by a conformant encoder, so the narrowing costs no conformant
document. Certified by the corpus fixtures `reject-json-number-overflow-exponent` and
`reject-json-integer-beyond-int53` (the lenient fixture that pinned the rounding is gone) and
pinned by `tests/decode_determinism.rs` and the parser's own unit tests in `src/canonical/json.rs`.

This host declares no stability policy yet (pre-1.0), so the change is recorded here rather than
in a `STABILITY.md` it does not have; it rides the current unreleased version.

## The apply engine reaches a node held in a slot argument — Phase 2706

A `FragmentRef`'s `args` and a `Mount`'s `inputs` hold nodes (a `SlotArg`'s `tree`), and the
specification's node walk includes them (WIRE_FORMAT.md §34.2). This host's apply engine looked
nodes and parents up through the kind's arms and the `state` alternatives alone, so an op addressed
to a node held only in a slot argument stopped as `NodeNotFound` / `ParentNotFound`, and the merge
fold reported it as `DeltaDoesNotApply` before judging anything. The lookup now walks every
position the reference's keyed walk does: what the kind holds (the ordered child list, the single-node
arms, and the subtree of every `SlotArg` in key order — a value argument holds no node), the `state`
alternatives, and the envelope's author-declared `fallback`. One walk serves the node and parent
lookups, the id census, the size limits and the merge footprint, so the footprint and the apply
cannot disagree about which positions hold a node. An `EditNode` that rewrites a `Mount` or a
`FragmentRef` now counts the nodes its slot arguments hold, on both the old and the new kind.

`Mount.onBubble` is now carried as `Option<Closure>` on `MountSpec` (`on_bubble`), like every other
optional handler slot: the encoder writes the sentinel only when one rode the wire. It used to be
implied and always written, a dialect entry that said it waited for a fixture omitting the slot;
the four fixtures below are such fixtures, and the node round-trip fixture `mount-no-onbubble`,
which this host listed as uncertified for exactly that reason, now round-trips byte-identically.

Certified by the merge-conformance fixtures `fold-mount-input-insert` (derives),
`fold-refusal-mount-input-tone`, `fold-refusal-mount-input-disjoint` and
`fold-refusal-mount-input-delete-modify` (refusal envelopes), added at specification commit
`0b2ec20` and certified here at `d33b87d`. Two in-place edits to different nodes inside one Mount's
inputs are refused, as the reference refuses them (`fold-refusal-mount-input-disjoint`); this host
certifies that answer and sets no policy of its own. `tests/dag.rs` also pins a node held only in a
`fallback`, which the corpus does not draw. The fold leg now runs every fixture and names every
failure in one report rather than stopping at the first.

This host declares no stability policy yet (pre-1.0), so the change is recorded here rather than
in a `STABILITY.md` it does not have. It is additive on the wire (an op that did not apply now
applies; a document that omits `onBubble` now re-encodes without it). In Rust, `MountSpec` gains a
public field, so a struct literal built outside this crate must name `on_bubble`. It rides the
current unreleased version.

## An unchanged reorder writes nothing — Phase 2720

A resolved `ReorderChildren` reads and writes its parent at the `kind` and child-list slots. One
whose list is the parent's child order in the tree it applies to — the same ids, in the same order,
of the same length — changes nothing there, so its footprint now reads both slots and writes
neither, as the reference's does (WIRE_FORMAT.md §34.3, §34.6). Every op that changes the child
list writes one of the two slots it still reads, so it stays ordered against each of them: a
removal or move of a listed child, an insert into the parent, an edit of the parent's kind, and a
real reorder of the same parent (applied after the real one, the restated order would put the old
order back). What it frees is two reorders that each restate the order their own branch holds.

Certified by the merge-conformance fixtures `fold-two-restated-orders` (derives),
`fold-refusal-two-reorders` (a real reorder beside a restated one, still refused) and
`fold-refusal-two-real-reorders` (refused), at specification commit `5a9b4bb`. Before the change
this host refused `fold-two-restated-orders` and passed every other fold fixture. `tests/dag.rs`
pins the footprint itself and that a removal of a listed child still meets the restated reorder.
Additive: a merge that was refused now derives, and nothing that derived changes. It rides the
current unreleased version.

## An unchanged reorder yields to a real one — Phase 2733

`dag::reconcile_fold` now applies the yield rule before Core's conflict report (WIRE_FORMAT.md
§34.3, §34.6): a top-level `ReorderChildren` whose list is its parent's child order in the tree its
own branch applies it to (the same ids, in the same order) is dropped from its delta when the other
delta holds a top-level `ReorderChildren` of the same parent that changes the order on its branch.
The real order survives, and the merge script records it for that parent, because a merge node's
replay still applies the dropped op. The rule yields only to a real reorder: two restatements
already merge (Phase 2720), and a restatement beside an insert into the parent, a removal of a
listed child, or a reorder inside a `Batch` is judged as before.
`dag::reconcile::yield_unchanged_reorders` exposes the step on its own.

Certified by the merge-conformance fixtures `fold-reorder-beside-restated-order`,
`fold-restated-order-beside-reorder` and `fold-append-restated-beside-reorder` (all derive, in both
branch orders), at specification commit `ff3b637`. They replace `fold-refusal-two-reorders`, which
the manifest lists under `retiredFoldFixtures`; the Phase 2720 paragraph above describes the
corpus before that retirement. Before the change this host refused the three new fixtures and passed
every other fold fixture. This host offers no precedence merge, so its fold leg reads
`foldFixtures` only and the manifest's `precedenceFixtures` stay unread (§34.6). Additive: a merge
that was refused now derives, and nothing that derived changes. It rides the current unreleased
version.

## A theme manifest is read under §21.1's syntactic limits — Phase 2721

`theme::manifest::try_decode` (new) reads a manifest under WIRE_FORMAT.md §21.1's syntactic
limits — JSON depth 256, string length 1,048,576 code points, array length and object members
100,000, and document bytes 33,554,432 — the sentence the specification carries under the Phase
2133 byte law (the node bounds do not apply: a manifest has no nodes). A manifest at each bound
decodes; one past it is refused with a `wire::DecodeError` of code `LIMIT_EXCEEDED` at `$` naming
the limit, built by the same functions that refuse a node document. Malformed text is
`INVALID_JSON`.

Measured before the change: the depth, string, array and object bounds already held, enforced by
the reader on the way down, but a refusal reached the caller only as `None`; and a
33,554,433-byte manifest decoded. The byte bound is now checked before the parse, as §21.7
requires. Measuring the member bound found a cost as well: the token walk looked each key up again
by a linear scan, so a manifest object at the 100,000-member bound took over seven minutes to
decode in a debug build. It walks the sorted members directly now, in the same key order, and the
same document decodes in seconds.

**Conformance statement — additive.** `decode` keeps its signature, `Option<ThemeManifest>`,
and is now `try_decode(json).ok()`: it returns `None` for exactly what `try_decode` refuses,
which adds the one refusal past the byte bound. `try_decode` is the new, named-error entry
point. The C ABI carries no manifest entry, so nothing a native binding calls moves. Pinned by
`tests/manifest_limits.rs` (each bound, at it and one past it, through both entry points).
Host-local vectors, as §21.7 prescribes. It rides the current unreleased version.

## The spine's head, and a limit refusal that names its own limit — Phase 2739

The crate requires the Core spine `fuaran-core` at `0.0.3-alpha.1`, its head, where it required
`0.0.1-alpha.1`. The two versions between moved the spine's capability registry and policy gate
(a host-chosen decision context, grants bound to the invocation's identity, a declared result,
and a decision path that allocates nothing). This host calls none of that surface — what it uses
of the spine is the JSON reader and writer, the number form, the exact decimal, units, fields,
SHA-256 and the op-stream chain's pre-image — so the raise is the requirement alone: no call site
moved, and the full suite passes against the head unchanged. CI checks the spine out unpinned,
so a spine that moves past the requirement again fails at resolution, as it should.

A §21.1 limit refusal now names the limit that was breached in its `expected_shape`. It used to
carry the depth hint whatever the bound, so a string, array, object or document-bytes breach was
answered with "a document nesting no more than 256 levels deep". The reader reports which bound
fired, `canonical::ParseError` carries it (a crate-internal field), and the hint is derived from
it, never from the message: `strings of no more than 1048576 code points`, `arrays of no more than
100000 elements`, `objects of no more than 100000 members` and `a document of at most 33554432
UTF-8 bytes`, the spellings the Go host uses. Pinned for every kind on the node path and the
theme-manifest path, the two paths that report a breach this way.

**Conformance statement — additive.** No function signature moves; a refusal's hint text changes
for four limit kinds, and hints are not part of the corpus. One narrowing, stated rather than
left to be found: `canonical::ParseError`'s new field is crate-internal, so code outside the crate
can no longer build a `ParseError` with a struct literal. Its fields still read as before, and the
crate's own reader is the only thing that has a reason to build one. It rides the current
unreleased version.

## The spine's head again, at 0.0.7-alpha.1 — Phase 2812

The crate requires the Core spine `fuaran-core` at `0.0.7-alpha.1`, its head (`eb763c9`), where it
required `0.0.3-alpha.1`; the Program core `fuaran-program`, which this crate builds by path, moved
to the same requirement in the same change. For a `0.0.x` version Cargo admits only the stated
patch, so from the spine's `0.0.4-alpha.1` on, CI's unpinned checkout of the spine stopped at
version selection, and so did the native-binding jobs that build this crate beside it. The four
versions between added the document value space (`ValueSpace::Document`), gave the policy gate a
declaration and an argument type, and added the query declaration with its admission gate and its
registry. This host calls none of that surface, so again the raise is the requirement alone: no
call site moved, and the full suite, the wasm32 legs, the `no_std` build and the lints pass
against the head unchanged, at stable and at the CI's Rust 1.100.0. It rides the current
unreleased version.

## One child enumeration, at a stated reach — Phase 2662

"What are a node's children?" is answered in one place, `ops::children`. Every position a node
holds another node in has a class (`Position`: `Ordered`, `Arm`, `StateArm`, `Fallback`,
`Argument`) and a walk names the classes it means (`Reach`: `STRUCTURAL`, `KIND_HELD`,
`FRAGMENT_SCOPE`, `KEYED` — the reference host's names for the same sets). `children`,
`children_mut`, `map_children`, `replace_children` and `slots` read one match over the kinds, and
that match's rows are held equal to the generated `NODE_SLOT_MEMBERS` table (the IDL's node slots,
each named by the member that declares it), so a node slot the vocabulary gains fails the suite
until it is classed. Sixteen hand-written walks went — the apply engine's five, the renderer's
three, the diff's two, the introspection pair, the bounded loop's two, the validator's and the
merge footprint's — and each caller now folds over the enumeration at its reach.

Four exported walks changed reach, each to the reference's:

- `render_to_html` (and every renderer entry point) registers a `FragmentDecl` held in a
  `state.onLoading` / `state.onEmpty` alternative, and an expanded fragment namespaces the ids in
  its body's state alternatives. A reference to such a declaration used to render the unresolved
  placeholder, and two expansions of such a body emitted one id twice.
- `render_with_islands` finds an island in any `ErrorBoundary` arm or `Switch` case, where it used
  to read the boundary's `child` only and no case at all.
- `validator::validate` walks slot arguments and the envelope `fallback`, so a defect the apply
  engine reaches there is reported.
- `introspect`'s lookups (`get_node`, `all_nodes`, `find`, `any_match`, `all_facts`) find a node
  held in a slot argument or the envelope `fallback`, as the apply engine does since Phase 2706.

**Conformance statement — additive.** No signature moves; `ops::children` and
`NODE_SLOT_MEMBERS` are new. It rides the current unreleased version.

## What the corpus family legs do not compare

`host-capability-manifest.json` declares each corpus family `covered`, `notApplicable` or `pending`
(WIRE_FORMAT §27.7). That grammar gives `covered` no qualifier, so a covered family whose leg compares
less than its vectors state says so here.

| Family | The leg compares | The leg does not compare |
|---|---|---|
| `validate` | the multiset of (code, severity, node) of each finding, restricted to the codes `validator-coverage.json` declares `implemented` | the `path` of a finding: a `validator::Finding` carries a code, a severity and the node it anchors to, and no path. A vector that pins a path or an order (a repeated id at index 10, in a list of twelve, in the node envelope) is observed here only through its count of (code, severity, node) triples. |

## The Core boundary — `src/core/`

The subsystems this host reimplements from the `Fuaran.Core` reference live in one
private module, `src/core/`: the dataframe model, the Transform evaluator with its
list-param substitution, the signature-searchable function registry
(`findBySignature`) and the canonical number form. The boundary mirrors
`Fuaran.Core` — the same subsystems, certified against the same shared corpus
families.

Code inside it imports only the standard library and other `core` modules, never
a domain module of this crate (`wire`, `render`, `ops`, …), and
`tests/core_boundary.rs` fails the suite the moment it does. The published paths
did not move: `transform`, `function`, `wire` and `canonical` re-export the
boundary, so `fuaran_rs::transform::eval_pipeline` and every other public name read
as before. The point is the future: if these twins are ever wanted as a crate of
their own, lifting them out is a copy, not an untangling.

## Layout

```
fuaran-rs/
├── Cargo.toml
├── src/
│   ├── lib.rs           # crate doc + VERSION
│   ├── core/            # the Core boundary — dataframe model, Transform evaluator,
│   │                    #   function registry, number form (imports nothing else here)
│   ├── canonical/       # canonical-JSON layer — parser, canonical renderer (+ number form re-export)
│   ├── wire/            # typed wire model + Node / TreeOp codec + DecodeError envelope
│   ├── ops/             # tree-op apply engine + ApplyError envelope + dry-run
│   │                    #   + placement.rs (placed insert / move / nudge + clone verbs)
│   │                    #   + children.rs (the one child enumeration, at a stated reach)
│   ├── validator/       # pre-emit structural validator (FUARAN### codes)
│   ├── theme/           # theme manifest codec + contrast audit + §21.1 ResolvedTheme lookup
│   ├── render/          # server-HTML renderer + islands + markdown + sanitise floor
│   ├── ffi/             # target-neutral C-ABI surface (session, placement, theme lookup)
│   ├── bounded/         # the bounded program loop — interpreter, budget, effects, re-resolve
│   ├── client/          # wasm32 client — ClientSession (mod.rs) + C-ABI shim (wasm.rs)
│   ├── serverdriven/    # server-driven driver + emitter/ (the no_std constrained emitter
│   │                    #   and, under std, its desktop tree compiler)
│   ├── teleport/        # §17 bundle codec + stored.rs (the no_std stored-block encoder)
│   └── edge/            # edge hosting — EdgeSession + the DurableSessionStore obligations
├── css/
│   └── fuaran.css       # byte-copy of the reference stylesheet (parity-tested)
├── js/
│   ├── fuaran-loader.js # thin hand-written WASM loader (no wasm-bindgen)
│   ├── driver-semantics.mjs # the wasm32 leg of the bounded-loop conformance check
│   ├── placement-abi.mjs # the wasm32 leg of the placement C-ABI
│   └── index.html       # client-loop demo
├── tests/
│   ├── conformance.rs   # shared-corpus certification (round-trip + reject legs)
│   ├── apply.rs         # apply-engine behaviour + the apply-envelope law
│   ├── validator.rs     # per-rule fire / stay-silent pairs
│   ├── resolved_theme.rs # §21.1 ResolvedTheme lookup + 5-layer runtime state parity
│   ├── markdown.rs      # markdown corpus certification (byte-for-byte)
│   ├── render.rs        # renderer behaviour + islands laws + CSS byte-parity
│   ├── client.rs        # client-session decode → render → drive loop
│   ├── edge.rs          # the durability protocol — fencing, kill points, rehydration
│   ├── placement.rs     # the placement algebra against the real apply engine
│   ├── placement_abi.rs # the native leg of the placement C-ABI (shared fixture)
│   └── driver_semantics.rs # bounded-loop conformance against the scenario corpus
├── run.ps1              # cargo fmt --check -> clippy -> build -> test -> wasm build
├── LICENSE              # Apache-2.0
├── README.md
└── CLAUDE.md
```

## Native `ResolvedTheme` lookup

`fuaran_rs::theme::resolved` (`fuaran_theme_new`, `fuaran_theme_free`, `fuaran_theme_resolve_style` on the C-ABI) decodes compiled §21.1 `ResolvedTheme` JSON documents under `WIRE_FORMAT.md` §21.1 limits (`MAX_DOCUMENT_BYTES`, `MAX_JSON_DEPTH`, `MAX_STRING_LENGTH`, `MAX_ARRAY_LENGTH`, `MAX_NODES`) and performs O(1) `(ThemeMode, ConcreteSurface, ToneVariant, ConcreteAppearance)` slot lookup, `BoxSurfaceRules` / `AppearanceRules` `Auto` lowering, 1-byte `ConcreteSurface` top-down inheritance, `ComponentStyleOverride` matching, and 5-layer runtime state resolution (`Selection < Validation < Pointer < Focus < Availability`) with zero runtime OKLCH derivation and zero CSS parsing.

## Build / verify

```powershell
.\run.ps1              # cargo fmt --check -> cargo clippy -> cargo build -> cargo test
.\run.ps1 -SkipTests   # fast-iteration switches: -SkipFormat / -SkipBuild / -SkipTests
.\run.ps1 -DriverSemantics  # add the bounded-loop conformance legs (see the declaration above)
```

Requires the Rust toolchain (see `Cargo.toml` for the pinned edition / `rust-version`).
The runtime host uses the **standard library only** — no third-party crates (Rust's
stdlib has no JSON, so the canonical JSON layer is hand-written for byte-exact output
regardless).

## Licence

Apache-2.0. See [`LICENSE`](LICENSE).
