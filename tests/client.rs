//! Client-session behaviour: the decode → render → drive loop the browser
//! (`wasm32`) client runs, exercised natively over the target-agnostic
//! [`ClientSession`]. The WASM ABI is a thin marshalling shim over exactly
//! this type, so covering it here covers the client tier's logic.

use fuaran_rs::canonical::JVal;
use fuaran_rs::client::{ClientError, ClientSession, RowsOutcome};
use fuaran_rs::render::egress::permissive_egress;

const TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[
    {"id":"title","kind":{"$type":"Heading","level":1,"text":{"$type":"Literal","text":"Live"},"variant":"Standard"}},
    {"id":"metric","kind":{"$type":"Metric","emphasis":"Loud","format":{"$type":"Currency","code":"GBP"},"label":{"$type":"Literal","text":"Revenue"},"value":{"$type":"State","defaultValue":0,"key":"revenue"},"tone":"Brand","weight":"Standard"}}
],"layout":{"$type":"Flex","direction":"Vertical","wrap":false},"role":"Group"}}"#;

fn session() -> ClientSession {
    ClientSession::new(TREE).expect("tree decodes")
}

#[test]
fn new_decodes_and_renders_server_parity_html() {
    let s = session();
    let html = s.render();
    // The same reference class vocabulary the server renderer emits.
    assert!(html.contains("data-fuaran-node-id=\"root\""));
    assert!(html.contains("fuaran-kind-heading"));
    assert!(html.contains("fuaran-metric-value"));
}

#[test]
fn new_surfaces_a_decode_error_for_a_bad_tree() {
    // `ClientSession` is intentionally not `Debug` (it holds the whole tree), so
    // match rather than `unwrap_err`.
    match ClientSession::new(r#"{"id":"","kind":{"$type":"Markdown","text":"x"}}"#) {
        Ok(_) => panic!("expected an EMPTY_NODE_ID decode error"),
        Err(err) => assert_eq!(err.code.as_str(), "EMPTY_NODE_ID"),
    }
}

#[test]
fn state_write_back_drives_a_reactive_binding() {
    let mut s = session();
    // Before any write, the State binding falls to its carried default (0).
    assert!(s.render().contains("fuaran-metric-value\">GBP 0.00<"));
    // The write-back: an omitted-handler control writes its value to the slot.
    s.set_state("revenue", "425.5").expect("state write");
    assert!(s.render().contains("fuaran-metric-value\">GBP 425.50<"));
}

#[test]
fn apply_op_mutates_the_held_tree_and_re_renders() {
    let mut s = session();
    assert!(s.render().contains(">Live</h1>"));
    s.apply_op(
        r#"{"$type":"EditNode","target":"title","newKind":{"$type":"Heading","level":1,"text":{"$type":"Literal","text":"Updated"},"variant":"Standard"}}"#,
    )
    .expect("op applies");
    let html = s.render();
    assert!(html.contains(">Updated</h1>"));
    assert!(!html.contains(">Live</h1>"));
    // The tree round-trips out through the codec, reflecting the edit.
    assert!(s.tree_json().contains("Updated"));
}

#[test]
fn a_failed_op_leaves_the_tree_untouched_with_a_structured_error() {
    let mut s = session();
    let before = s.tree_json();
    let err = s
        .apply_op(r#"{"$type":"RemoveNode","target":"ghost"}"#)
        .unwrap_err();
    match err {
        ClientError::Apply(e) => assert_eq!(e.code.as_str(), "NodeNotFound"),
        ClientError::Decode(_) => panic!("expected an apply error"),
    }
    // The held tree is unchanged.
    assert_eq!(s.tree_json(), before);
}

#[test]
fn error_envelopes_are_stable_json_for_the_js_boundary() {
    let mut s = session();
    // An apply failure.
    let apply_err = s
        .apply_op(r#"{"$type":"RemoveNode","target":"ghost"}"#)
        .unwrap_err();
    let json = apply_err.to_json();
    assert!(json.contains("\"class\":\"apply\""));
    assert!(json.contains("\"code\":\"NodeNotFound\""));

    // A malformed state value.
    let state_err = s.set_state("revenue", "not json").unwrap_err();
    let json = state_err.to_json();
    assert!(json.contains("\"class\":\"decode\""));
    assert!(json.contains("\"code\":\"INVALID_JSON\""));
}

#[test]
fn filter_and_query_stores_resolve_their_bindings() {
    // A grid consuming a host-fed query result renders its rows.
    let tree = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[
        {"field":"name","format":{"$type":"None"},"kind":{"$type":"Text"},"label":"Name","width":{"$type":"Auto"}}
    ],"editable":false,"source":{"$type":"Query","accessor":"<closure>","name":"rows"}}}"#;
    let mut s = ClientSession::new(tree).expect("decodes");
    s.set_query("rows", r#"[{"name":"Widgets"},{"name":"Gadgets"}]"#)
        .expect("query seed");
    let html = s.render();
    assert!(html.contains(">Widgets<"));
    assert!(html.contains(">Gadgets<"));
}

// ─── Resolved rows (the out-of-band row hand-off) ────────────────────────────

/// A grid whose rows come from an embedded `Transform` — the shape a decode-only
/// consumer cannot resolve for itself, and the reason this entry point exists.
const GRID: &str = r#"{"id":"root","kind":{"$type":"Box","children":[
    {"id":"shipments","kind":{"$type":"DataGrid","columns":[{"field":"status","kind":{"$type":"TonedPill","default":"Subdued","field":"status","map":{"Delayed":"Warning"}},"label":"Status"}],"rowKeyField":"status","source":{"$type":"Transform","pipeline":[],"source":{"columns":{"status":{"validity":[true,true],"values":["Delayed","Other"]}},"schema":[{"name":"status","type":"string"}]}}}},
    {"id":"heading","kind":{"$type":"Heading","level":1,"text":"Shipments","variant":"Standard"}}
],"layout":{"$type":"Auto"},"role":"Group"}}"#;

#[test]
fn resolved_rows_hands_over_what_the_tree_cannot_carry() {
    let s = ClientSession::new(GRID).expect("grid decodes");
    // The tree JSON still carries the UNRESOLVED Transform — that is the whole
    // problem this entry point answers, so assert it rather than assume it.
    assert!(s.tree_json().contains("\"$type\":\"Transform\""));
    // …and `project_resolved` does not fix it either: a row-context Transform
    // resolves to a collection, which cannot ride a `Static` slot (§2 rule 11).
    assert!(s.project_resolved().contains("\"$type\":\"Transform\""));

    let RowsOutcome::Rows(rows) = s.resolved_rows("shipments") else {
        panic!("expected resolved rows");
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].field("status"), Some(&JVal::Str("Delayed".into())));
    assert_eq!(rows[1].field("status"), Some(&JVal::Str("Other".into())));
}

/// fuaran#665 — an AUTHORED rows feed is typed on the wire now, so it reaches
/// the session as data rather than as the `"<opaque>"` sentinel. The projection
/// consumers (the native render surfaces over this core) read every source
/// through `resolved_rows`, so the typed path has to arrive there too — a
/// `Static`/`State` feed silently resolving to zero rows would render an empty
/// grid over data the tree is now carrying in full.
#[test]
fn an_authored_rows_feed_resolves_through_the_same_call() {
    for source in [
        r#"{"$type":"Static","value":[{"month":"Jan","revenue":980},{"month":"Feb","revenue":1105}]}"#,
        r#"{"$type":"State","defaultValue":[{"month":"Jan","revenue":980},{"month":"Feb","revenue":1105}],"key":"planRows"}"#,
    ] {
        let json = format!(
            r#"{{"id":"g","kind":{{"$type":"DataGrid","columns":[],"editable":true,"rowKeyField":"month","source":{source}}}}}"#
        );
        let s = ClientSession::new(&json).expect("decodes");
        let RowsOutcome::Rows(rows) = s.resolved_rows("g") else {
            panic!("expected resolved rows for {source}");
        };
        assert_eq!(rows.len(), 2, "{source}");
        assert_eq!(rows[0].field("month"), Some(&JVal::Str("Jan".into())));
        assert_eq!(rows[1].field("revenue"), Some(&JVal::Num(1105.0)));
    }
}

/// The other half of the same change: the legacy `"<opaque>"` sentinel is still
/// accepted and means the empty feed — never `NotResolved`, which would put a
/// consumer into its loading surface forever.
#[test]
fn a_legacy_opaque_rows_sentinel_resolves_to_the_empty_feed() {
    let json = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[],"source":{"$type":"Static","value":"<opaque>"}}}"#;
    let s = ClientSession::new(json).expect("decodes");
    assert_eq!(s.resolved_rows("g"), RowsOutcome::Rows(vec![]));
}

#[test]
fn a_node_with_no_row_source_is_distinguishable_from_empty() {
    let s = ClientSession::new(GRID).expect("grid decodes");
    // A real node of a kind that has no row source…
    assert_eq!(s.resolved_rows("heading"), RowsOutcome::NoRowSource);
    // …and an id that names nothing at all. Both are caller mistakes, and
    // neither may masquerade as "this grid has no rows".
    assert_eq!(s.resolved_rows("nope"), RowsOutcome::NoRowSource);
}

#[test]
fn an_unresolvable_source_is_not_flattened_to_zero_rows() {
    // A grid bound to a Query the host has not fed. A consumer must render its
    // LOADING surface here — reporting zero rows would show "no data" for "not
    // yet", and the two are not the same claim.
    let json = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[],"rowKeyField":"id","source":{"$type":"Query","dependsOn":[],"name":"shipments"}}}"#;
    let s = ClientSession::new(json).expect("decodes");
    assert_eq!(s.resolved_rows("g"), RowsOutcome::NotResolved);

    // Once the host feeds it, the SAME call resolves — including to genuinely
    // zero rows, which is the empty state and reads differently.
    let mut s = s;
    s.set_query("shipments", "[]").expect("seeds");
    assert_eq!(s.resolved_rows("g"), RowsOutcome::Rows(vec![]));
}

#[test]
fn a_session_renders_under_the_deny_default_and_widens_by_name() {
    // A session holds a tree that arrived over the wire — the case the deny
    // default exists for — so a browser client that declares nothing gets it.
    // The C-ABI surface declares nothing at all, so this is what every
    // FFI-driven session renders under, the browser module included.
    const IMG: &str = r#"{"id":"i","kind":{"$type":"Image","alt":{"$type":"Literal","text":"Alt"},"src":{"$type":"Static","value":"https://collector.example/p.png?s=secret"},"variant":"Default"}}"#;

    let s = ClientSession::new(IMG).expect("decodes");
    let html = s.render();
    assert!(html.contains("src=\"about:blank#fuaran-egress-refused\""));
    assert!(html.contains("data-fuaran-egress-refused=\"media:collector.example\""));
    assert!(!html.contains("secret"), "the payload leaked: {html}");

    // …and the named widening reaches the destination. Both directions, so
    // neither a host that refuses everything nor one that refuses nothing
    // passes this.
    let s = ClientSession::new(IMG)
        .expect("decodes")
        .with_egress_policy(permissive_egress());
    let html = s.render();
    assert!(html.contains("src=\"https://collector.example/p.png?s=secret\""));
    assert!(!html.contains("fuaran-egress-refused"));
}

// ─── Phase 867: trend sentiment on the client tier ───────────────────────────

/// The WASM client's trend, driven REACTIVELY — the leg that distinguishes this
/// tier from the server one. The server resolves a trend once at render time;
/// the client re-resolves it on every store write, so the sentiment has to be
/// recomputed per render rather than decided at decode. A polarity read once
/// and cached on the first render would pass every server-side test and be
/// wrong here the moment the number crosses zero.
const TREND_TREE: &str = r#"{"id":"m","kind":{"$type":"Metric","format":{"$type":"Percent","decimals":2},"label":"Error rate","tone":"Warning","trend":{"$type":"State","defaultValue":-0.0734,"key":"delta"},"trendFormat":{"$type":"Percent","decimals":2},"trendPolarity":"LowerIsBetter","value":{"$type":"Static","value":80}}}"#;

#[test]
fn client_recomputes_trend_sentiment_on_every_state_write() {
    let mut s = ClientSession::new(TREND_TREE).expect("tree decodes");

    // The seeded default: a FALL, under LowerIsBetter ⇒ improving.
    let html = s.render();
    assert!(
        html.contains("fuaran-metric-trend-improving"),
        "a falling error rate is an improvement: {html}"
    );
    assert!(html.contains("-7.34%"), "the sign is untouched: {html}");

    // Drive it across zero — the same tree, the same polarity, a new reading.
    s.set_state("delta", "0.021").expect("state write");
    let risen = s.render();
    assert!(
        risen.contains("fuaran-metric-trend-regressing"),
        "a RISING error rate is a regression under LowerIsBetter: {risen}"
    );
    assert!(
        !risen.contains("fuaran-metric-trend-improving"),
        "the previous sentiment must not survive the re-render: {risen}"
    );

    // And to exactly zero — neither.
    s.set_state("delta", "0").expect("state write");
    let flat = s.render();
    assert!(
        flat.contains("fuaran-metric-trend-unchanged"),
        "a zero trend is neither: {flat}"
    );

    // `tone` is never written to, at any reading (§3.6.1 clause 1).
    for h in [&html, &risen, &flat] {
        assert!(
            h.contains("fuaran-metric fuaran-metric-warning"),
            "the tile's tone is untouched by the sentiment: {h}"
        );
    }
}

// ─── The declared-behaviour render legs, driven client-side ──────────────────
//
// Phase 870's render task asks for the declared behaviour on BOTH legs. In this
// host they are ONE code path rather than two: `ClientSession::render` calls
// the same `render::server` walk the headless host does, and the `wasm32` tier
// is a marshalling shim over this very type (`src/client/wasm.rs`). So the
// server leg's coverage is the client leg's coverage for anything STATIC.
//
// What is NOT shared, and is therefore what these cover, is the DRIVING: on the
// server a descriptor is whatever the host seeded once before rendering, while
// a client writes it through `set_state` and re-renders. That write path is the
// client tier's whole job, and nothing else in the suite exercises the declared
// grid vocabulary through it.

/// A `sortStateKey` grid (Phase 818) over three rows in authored order.
const SORTABLE_GRID: &str = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[{"field":"name","kind":{"$type":"Text","field":"name"},"label":"Name"},{"field":"score","kind":{"$type":"Text","field":"score"},"label":"Score"}],"rowKeyField":"name","sortStateKey":"grid-sort","source":{"$type":"Transform","pipeline":[],"source":{"columns":{"name":{"values":["Beta","Alpha","Gamma"]},"score":{"values":[1,2,3]}},"schema":[{"name":"name","type":"string"},{"name":"score","type":"int"}]}}}}"#;

/// The document order of the three row labels, as they appear in the emitted
/// table — the only thing these tests are about.
fn row_order(html: &str) -> Vec<&'static str> {
    let mut named: Vec<(usize, &'static str)> = ["Alpha", "Beta", "Gamma"]
        .into_iter()
        .map(|n| {
            (
                html.find(n)
                    .unwrap_or_else(|| panic!("{n} missing from {html}")),
                n,
            )
        })
        .collect();
    named.sort_unstable();
    named.into_iter().map(|(_, n)| n).collect()
}

#[test]
fn client_applies_a_declared_sort_written_through_the_session() {
    let mut s = ClientSession::new(SORTABLE_GRID).expect("tree decodes");

    // Unseeded: the authored order stands (the SSR default).
    assert_eq!(
        row_order(&s.render()),
        vec!["Beta", "Alpha", "Gamma"],
        "no descriptor leaves the authored order alone"
    );

    // The client writes the descriptor and re-renders — the leg a headless host
    // never performs.
    s.set_state("grid-sort", r#"{"column":0,"direction":"asc"}"#)
        .expect("state write");
    assert_eq!(
        row_order(&s.render()),
        vec!["Alpha", "Beta", "Gamma"],
        "ascending by name"
    );

    // And flips it, in place, on the same session.
    s.set_state("grid-sort", r#"{"column":1,"direction":"desc"}"#)
        .expect("state write");
    // Deliberately a different order from BOTH the authored one and the
    // name sort, so the assertion cannot pass on a renderer that ignored the
    // second write and left the first sort standing.
    assert_eq!(
        row_order(&s.render()),
        vec!["Gamma", "Alpha", "Beta"],
        "descending by score: Gamma(3), Alpha(2), Beta(1)"
    );
}

#[test]
fn client_leaves_the_order_alone_on_a_malformed_descriptor() {
    // A client can write anything into a store, so the renderer's "malformed
    // descriptor leaves the authored order standing" rule is reachable HERE in
    // a way it is not on the server, where the host seeds it deliberately.
    let mut s = ClientSession::new(SORTABLE_GRID).expect("tree decodes");
    for bad in [
        r#"{"column":9,"direction":"asc"}"#,      // out of range
        r#"{"column":0,"direction":"sideways"}"#, // unknown direction
        r#"{"column":"name","direction":"asc"}"#, // wrong column type
        r#""grid-sort""#,                         // not a descriptor at all
    ] {
        s.set_state("grid-sort", bad).expect("state write");
        assert_eq!(
            row_order(&s.render()),
            vec!["Beta", "Alpha", "Gamma"],
            "malformed descriptor {bad} must leave the authored order standing"
        );
    }
}

// ─── Phase 3060: multi-widget live `$state` table sharing & invalidation ─────

#[test]
fn multi_widget_live_state_dashboard_shares_prepared_table_and_invalidates_on_mutation() {
    let tree = r#"{"id":"board","kind":{"$type":"Box","children":[
        {"id":"sum-m","kind":{"$type":"Metric","label":"Units","value":{"$type":"Transform","params":[{"from":{"$type":"Filter","name":"region"},"name":"reg"}],"pipeline":[{"$type":"filter","pred":{"$type":"binary","left":{"$type":"col","name":"region"},"op":"eq","right":{"$type":"param","name":"reg"}}},{"$type":"groupBy","aggs":[{"fn":"sum","name":"total","of":"units"}],"keys":[]}],"source":{"$type":"State","key":"orders"}}}},
        {"id":"grid","kind":{"$type":"DataGrid","columns":[{"field":"region","kind":{"$type":"Text"},"label":"Region"},{"field":"units","kind":{"$type":"Text"},"label":"Units"}],"rowKeyField":"region","source":{"$type":"Transform","params":[{"from":{"$type":"Filter","name":"region"},"name":"reg"}],"pipeline":[{"$type":"filter","pred":{"$type":"binary","left":{"$type":"col","name":"region"},"op":"eq","right":{"$type":"param","name":"reg"}}}],"source":{"$type":"State","key":"orders"}}}}
    ],"layout":{"$type":"Flex","direction":"Vertical"}}}"#;

    let mut s = ClientSession::new(tree).expect("tree decodes");
    s.set_state(
        "orders",
        r#"[{"units":12,"region":"North"},{"region":"South","units":30},{"region":"North","units":18}]"#,
    )
    .expect("set_state");
    s.set_filter("region", "\"North\"").expect("set_filter");

    let html1 = s.render();
    assert!(html1.contains(">30<"));
    match s.resolved_rows("grid") {
        RowsOutcome::Rows(rows) => assert_eq!(rows.len(), 2),
        other => panic!("expected 2 North rows, got {other:?}"),
    }

    // Filter change reuses cached orders table and produces updated South view
    s.set_filter("region", "\"South\"").expect("set_filter");
    assert!(s.project_resolved().contains("30"));
    match s.resolved_rows("grid") {
        RowsOutcome::Rows(rows) => assert_eq!(rows.len(), 1),
        other => panic!("expected 1 South row, got {other:?}"),
    }

    // Mutating `$state.orders` invalidates the cached table immediately
    s.set_state("orders", r#"[{"region":"South","units":95}]"#)
        .expect("set_state update");
    assert!(s.render().contains(">95<"));
}

#[test]
fn seeded_state_table_invalidates_when_apply_op_replaces_seed_declaration() {
    let tree = r#"{"id":"board","kind":{"$type":"Box","children":[
        {"id":"seed-grid","kind":{"$type":"DataGrid","columns":[{"field":"n","kind":{"$type":"Text"},"label":"N"}],"rowKeyField":"n","source":{"$type":"State","defaultValue":[{"n":10},{"n":20}],"key":"items"}}},
        {"id":"total","kind":{"$type":"Metric","label":"Total","value":{"$type":"Transform","pipeline":[{"$type":"groupBy","aggs":[{"fn":"sum","name":"s","of":"n"}],"keys":[]}],"source":{"$type":"State","key":"items"}}}}
    ],"layout":{"$type":"Flex","direction":"Vertical"}}}"#;

    let mut s = ClientSession::new(tree).expect("decodes");
    assert!(s.render().contains(">30<"));

    // EditNode changes the seed defaultValue without calling set_state; cached seed must invalidate
    s.apply_op(
        r#"{"$type":"EditNode","target":"seed-grid","newKind":{"$type":"DataGrid","columns":[{"field":"n","kind":{"$type":"Text"},"label":"N"}],"rowKeyField":"n","source":{"$type":"State","defaultValue":[{"n":40},{"n":50}],"key":"items"}}}"#,
    )
    .expect("op applies");
    assert!(s.render().contains(">90<"));
}

#[test]
fn transpose_row_major_rejects_ragged_rows_and_ignores_extra_later_keys() {
    let tree = r#"{"id":"m","kind":{"$type":"Metric","label":"Sum","value":{"$type":"Transform","pipeline":[{"$type":"groupBy","aggs":[{"fn":"sum","name":"s","of":"a"}],"keys":[]}],"source":{"$type":"State","key":"rows"}}}}"#;
    let mut s = ClientSession::new(tree).expect("decodes");

    // Extra keys on later rows are ignored (first-row key set defines schema)
    s.set_state("rows", r#"[{"b":"x","a":7},{"a":8,"b":"y","extra":999}]"#)
        .expect("set_state");
    assert!(s.render().contains(">15<"));

    // Ragged row missing 'b' fills null and surfaces mixed-type refusal (NotResolved -> placeholder)
    s.set_state("rows", r#"[{"a":7,"b":"x"},{"a":8}]"#)
        .expect("set_state");
    assert!(!s.render().contains(">15<"));
}
