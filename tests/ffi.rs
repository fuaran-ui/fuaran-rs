//! Native C-ABI smoke test (Phase 537): drive a `ClientSession` through the raw
//! `fuaran_*` export surface exactly as a native binding (Swift / Kotlin) will —
//! `fuaran_alloc` an input buffer, `fuaran_session_new`, `render` / `tree_json` /
//! `apply_op` / `set_state`, then free. This certifies the **native** `(ptr, len)`
//! return ABI (`FuaranBuf` two-word struct) actually round-trips on a 64-bit host
//! — the packing that a packed-`u64` return would silently corrupt. Tests never
//! run on `wasm32`, so `FuaranBuf` here is always the native struct form.

use fuaran_rs::ffi::{
    FuaranBuf, fuaran_alloc, fuaran_dealloc, fuaran_last_error, fuaran_session_apply_op,
    fuaran_session_free, fuaran_session_new, fuaran_session_project_resolved,
    fuaran_session_render, fuaran_session_resolved_rows, fuaran_session_set_state,
    fuaran_session_tree_json, fuaran_theme_free, fuaran_theme_new, fuaran_theme_resolve_style,
};

const TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[
    {"id":"metric","kind":{"$type":"Metric","emphasis":"Loud","format":{"$type":"Currency","code":"GBP"},"label":{"$type":"Literal","text":"Revenue"},"value":{"$type":"State","defaultValue":0,"key":"revenue"},"tone":"Brand","weight":"Standard"}}
],"layout":{"$type":"Flex","direction":"Vertical","wrap":false},"role":"Group"}}"#;

/// Read a Rust-owned [`FuaranBuf`] into an owned `String`, then free it through
/// the C-ABI `fuaran_dealloc` — the exact caller-side dance a native binding does.
fn take_buf(buf: FuaranBuf) -> String {
    if buf.ptr.is_null() || buf.len == 0 {
        // An empty output still owns an allocation; free it if the length is
        // zero but the pointer is a live (dangling-but-valid) empty box.
        if !buf.ptr.is_null() {
            unsafe { fuaran_dealloc(buf.ptr, buf.len) };
        }
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) };
    let s = std::str::from_utf8(bytes)
        .expect("output is UTF-8")
        .to_owned();
    unsafe { fuaran_dealloc(buf.ptr, buf.len) };
    s
}

/// Marshal a `&str` into a fresh `fuaran_alloc` input buffer; returns the raw
/// `(ptr, len)` the caller passes in and frees after the consuming call.
fn input(s: &str) -> (*mut u8, usize) {
    let len = s.len();
    let ptr = fuaran_alloc(len);
    unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), ptr, len) };
    (ptr, len)
}

#[test]
fn native_c_abi_session_round_trips() {
    // new(tree)
    let (tp, tl) = input(TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(!session.is_null(), "a valid tree decodes to a live handle");

    // render() — the native FuaranBuf must carry a recoverable ptr + len.
    let html = take_buf(unsafe { fuaran_session_render(session) });
    assert!(html.contains("data-fuaran-node-id=\"root\""));
    assert!(html.contains("fuaran-metric-value"));

    // tree_json() re-encodes canonically and round-trips the node id.
    let json = take_buf(unsafe { fuaran_session_tree_json(session) });
    assert!(json.contains("\"id\":\"root\""));

    // Before any write the State binding falls to its carried default (0).
    assert!(html.contains("fuaran-metric-value\">GBP 0.00<"));
    // set_state(revenue = 1000) then re-render observes the write-back.
    let (kp, kl) = input("revenue");
    let (vp, vl) = input("1000");
    let ok = take_buf(unsafe { fuaran_session_set_state(session, kp, kl, vp, vl) });
    unsafe { fuaran_dealloc(kp, kl) };
    unsafe { fuaran_dealloc(vp, vl) };
    assert_eq!(ok, "{\"ok\":true}");
    let rendered = take_buf(unsafe { fuaran_session_render(session) });
    assert!(
        rendered.contains("fuaran-metric-value\">GBP 1000.00<"),
        "the state write drives the metric"
    );

    unsafe { fuaran_session_free(session) };
}

/// A Badge whose label is a scalar Transform (count of a 2-row embedded frame)
/// — the projection folds it to the literal "2"; tree_json keeps the Transform.
const TRANSFORM_TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[
    {"id":"count-badge","kind":{"$type":"Badge","label":{"$type":"Bound","binding":{"$type":"Transform","pipeline":[{"$type":"groupBy","aggs":[{"fn":"count","name":"n","of":"id"}],"keys":[]}],"source":{"columns":{"id":{"values":["A","B"]}},"schema":[{"name":"id","type":"string"}]}}},"variant":"Neutral"}}
],"layout":{"$type":"Auto"},"role":"Group"}}"#;

#[test]
fn native_c_abi_project_resolved_folds_scalar_transform() {
    let (tp, tl) = input(TRANSFORM_TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(!session.is_null(), "a valid tree decodes to a live handle");

    // The raw tree_json still carries the unresolved Transform (additive — the
    // existing entry point is byte-unchanged).
    let raw = take_buf(unsafe { fuaran_session_tree_json(session) });
    assert!(
        raw.contains("\"$type\":\"Transform\""),
        "tree_json keeps the raw Transform: {raw}"
    );

    // The resolved projection folds the scalar Transform to its literal count.
    let projected = take_buf(unsafe { fuaran_session_project_resolved(session) });
    assert!(
        !projected.contains("\"$type\":\"Transform\""),
        "the scalar Transform is folded out of the projection: {projected}"
    );
    // A `TextSource::Literal` encodes as the bare-string shorthand (§3.3), so the
    // folded Badge label rides as `"label":"2"`.
    assert!(
        projected.contains("\"label\":\"2\""),
        "the Badge label becomes the literal count 2: {projected}"
    );

    unsafe { fuaran_session_free(session) };
}

#[test]
fn native_c_abi_apply_op_reports_structured_error() {
    let (tp, tl) = input(TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(!session.is_null());

    // A malformed op JSON surfaces the structured error envelope (packed), and
    // the held tree is untouched.
    let (op, ol) = input(r#"{"$type":"Nonsense"}"#);
    let err = take_buf(unsafe { fuaran_session_apply_op(session, op, ol) });
    unsafe { fuaran_dealloc(op, ol) };
    assert!(
        err.contains("\"error\""),
        "a bad op returns an error envelope"
    );

    unsafe { fuaran_session_free(session) };
}

#[test]
fn native_c_abi_bad_tree_yields_null_and_last_error() {
    // An EMPTY_NODE_ID tree fails to decode: null handle + a last-error envelope
    // readable on this thread.
    let (bp, bl) = input(r#"{"id":"","kind":{"$type":"Markdown","text":"x"}}"#);
    let session = unsafe { fuaran_session_new(bp, bl) };
    unsafe { fuaran_dealloc(bp, bl) };
    assert!(session.is_null(), "a bad tree returns a null handle");

    let envelope = take_buf(fuaran_last_error());
    assert!(
        envelope.contains("EMPTY_NODE_ID"),
        "last_error carries the code"
    );
}

/// The Phase 750 declarative pill, driven through the raw ABI exactly as the Swift
/// and Kotlin projections will. Named here rather than left to the codec tests
/// because the projections' whole contract is "the Rust core owns truth, the native
/// surface holds a render projection" — so the case reaching them at all depends on
/// this boundary carrying it, and nothing else in the repo would notice if it did
/// not. Two directions, both load-bearing for a decode-only projection:
/// `tree_json` must re-emit the canonical case for the projections to decode, and
/// `render` must paint the per-row tone the Rust core resolved.
const TONED_PILL_TREE: &str = r#"{"id":"g","kind":{"$type":"DataGrid","columns":[{"field":"status","kind":{"$type":"TonedPill","default":"Subdued","field":"status","map":{"Delayed":"Warning"}},"label":"Status"}],"rowKeyField":"status","source":{"$type":"Transform","pipeline":[],"source":{"columns":{"status":{"validity":[true,true],"values":["Delayed","Other"]}},"schema":[{"name":"status","type":"string"}]}}}}"#;

#[test]
fn native_c_abi_carries_the_toned_pill_case() {
    let (tp, tl) = input(TONED_PILL_TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(
        !session.is_null(),
        "a TonedPill tree decodes to a live handle"
    );

    // tree_json — the canonical case crosses the boundary intact, `default` and all,
    // so a decode-only native projection sees exactly what the corpus specifies.
    let json = take_buf(unsafe { fuaran_session_tree_json(session) });
    assert!(
        json.contains(r#""$type":"TonedPill","default":"Subdued","field":"status","map":{"Delayed":"Warning"}"#),
        "tree_json did not carry the canonical TonedPill:\n{json}"
    );

    // render — the mapped row and the unmapped fallback, resolved core-side.
    let html = take_buf(unsafe { fuaran_session_render(session) });
    assert!(
        html.contains(r#"<span class="fuaran-grid-cell-pill fuaran-pill-warning">Delayed</span>"#),
        "mapped row lost its tone:\n{html}"
    );
    assert!(
        html.contains(r#"<span class="fuaran-grid-cell-pill fuaran-pill-subdued">Other</span>"#),
        "unmapped row lost the default tone:\n{html}"
    );

    unsafe { fuaran_session_free(session) };
}

/// Phase 867's `Metric.trendPolarity` across the raw ABI — the Phase 745 check,
/// performed rather than assumed, and RECORDED EITHER WAY.
///
/// The boundary is JSON-bytes-in / JSON-bytes-out, so pure VOCABULARY passes
/// through opaquely and only new *verbs* need exposure. `trendPolarity` is
/// vocabulary: a static declaration on a spec record, with no gesture attached.
/// So the finding this test pins is a NEGATIVE one — **nothing is owed at the
/// C-ABI** for it, no entry point was added, and `include/fuaran.h` is
/// unchanged. What the native surfaces need is that the field actually crosses,
/// and nothing else in this repo would notice if it stopped: the Swift and
/// Kotlin tiers are decode-only render projections whose whole contract is "the
/// Rust core owns truth", so the declaration reaching them at all depends on
/// this boundary carrying it.
///
/// BOTH tree-JSON entry points are asserted, because a native projection may
/// read either and they fold differently: `tree_json` re-encodes the held tree,
/// and `project_resolved` folds bindings to literals — where a polarity must
/// survive UNFOLDED, since it is a declaration about what a number means rather
/// than a value to resolve. A projection handed a resolved trend with its
/// polarity projected away could only ever read the number one way.
const TREND_POLARITY_TREE: &str = r#"{"id":"m","kind":{"$type":"Metric","format":{"$type":"Percent","decimals":2},"label":"Avg wait","tone":"Warning","trend":{"$type":"Static","value":-0.0734},"trendPolarity":"LowerIsBetter","value":{"$type":"Static","value":80}}}"#;

#[test]
fn native_c_abi_carries_the_trend_polarity_declaration() {
    let (tp, tl) = input(TREND_POLARITY_TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(
        !session.is_null(),
        "a trendPolarity tree decodes to a live handle"
    );

    let json = take_buf(unsafe { fuaran_session_tree_json(session) });
    assert!(
        json.contains(r#""trendPolarity":"LowerIsBetter""#),
        "tree_json did not carry the polarity declaration:\n{json}"
    );

    let projected = take_buf(unsafe { fuaran_session_project_resolved(session) });
    assert!(
        projected.contains(r#""trendPolarity":"LowerIsBetter""#),
        "the resolved projection dropped the polarity — a native surface would \
         then read the trend the wrong way round:\n{projected}"
    );
    // `tone` is untouched by both, which is the composition rule crossing the
    // boundary as well as the field (§3.6.1 clause 1).
    assert!(projected.contains(r#""tone":"Warning""#), "{projected}");

    // And the core's own rendering of it, for the surfaces that mount the HTML.
    let html = take_buf(unsafe { fuaran_session_render(session) });
    assert!(
        html.contains("fuaran-metric-trend-improving"),
        "the core resolved the sentiment before the boundary:\n{html}"
    );

    unsafe { fuaran_session_free(session) };
}

/// The resolved-rows hand-off across the raw ABI — the call the Swift and Kotlin
/// grid renderers will make once they have a row loop. Driven here exactly as a
/// native binding drives it: `fuaran_alloc` the node id, read the packed buffer,
/// free both.
#[test]
fn native_c_abi_hands_over_resolved_rows() {
    let (tp, tl) = input(TONED_PILL_TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(!session.is_null());

    // The premise, asserted rather than assumed: the tree the consumer decodes
    // carries an UNRESOLVED Transform, so the rows are not in it to be found.
    let json = take_buf(unsafe { fuaran_session_tree_json(session) });
    assert!(json.contains(r#""$type":"Transform""#), "{json}");

    let (np, nl) = input("g");
    let rows = take_buf(unsafe { fuaran_session_resolved_rows(session, np, nl) });
    unsafe { fuaran_dealloc(np, nl) };
    assert_eq!(
        rows, r#"{"resolved":true,"rows":[{"status":"Delayed"},{"status":"Other"}]}"#,
        "the rows the tree could not carry"
    );

    // A caller mistake reports as one, in the same error shape the other entry
    // points use — never as an empty grid.
    let (bp, bl) = input("no-such-node");
    let missing = take_buf(unsafe { fuaran_session_resolved_rows(session, bp, bl) });
    unsafe { fuaran_dealloc(bp, bl) };
    assert!(missing.contains(r#""code":"NO_ROW_SOURCE""#), "{missing}");
    assert!(missing.contains(r#""class":"lookup""#), "{missing}");

    unsafe { fuaran_session_free(session) };
}

/// Phase 1076/1077–1080's media vocabulary across the raw ABI — the Phase 745
/// check, performed rather than assumed, and RECORDED EITHER WAY.
///
/// The boundary is JSON-bytes-in / JSON-bytes-out, so pure VOCABULARY passes
/// through opaquely and only new *verbs* need exposure. The whole media
/// change-set is vocabulary — a new kind, a nested variant, and five slots on
/// an existing spec record, none of them carrying a gesture — so the finding
/// pinned here is a NEGATIVE one: **nothing is owed at the C-ABI**, no entry
/// point was added, and `include/fuaran.h` is unchanged.
///
/// What the native surfaces need is that the vocabulary actually CROSSES, and
/// nothing else in this repo would notice if it stopped: the Swift and Kotlin
/// tiers are decode-only render projections whose whole contract is "the Rust
/// core owns truth", so a media node reaching them at all depends on this
/// boundary carrying it.
///
/// BOTH tree-JSON entry points are asserted, because a native projection may
/// read either and they fold differently: `tree_json` re-encodes the held tree,
/// and `project_resolved` folds bindings to literals — where the presentation
/// tokens, the expansion declaration and the media variant must all survive
/// UNFOLDED, since each is a declaration about how something is presented
/// rather than a value to resolve. A projection handed a resolved image with
/// its `expandable` projected away could only ever render a dead thumbnail.
const MEDIA_TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[
    {"id":"clip","kind":{"$type":"Media","controls":false,"kind":{"$type":"Video","autoplay":true,"poster":{"$type":"Static","value":"/poster.jpg"}},"label":"Studio walkthrough","loop":true,"src":{"$type":"Static","value":"/walkthrough.mp4"}}},
    {"id":"shot","kind":{"$type":"Image","alt":"Boats","aspectRatio":"FourThree","caption":"The harbour at dawn, 1908.","expandable":true,"fit":"Cover","loading":"Lazy","src":{"$type":"Static","value":"/harbour.jpg"},"srcSet":[{"src":{"$type":"Static","value":"/harbour-400.jpg"},"width":400}],"variant":"Default"}}
],"layout":{"$type":"Flex","direction":"Vertical","wrap":false},"role":"Group"}}"#;

#[test]
fn native_c_abi_carries_the_media_vocabulary() {
    let (tp, tl) = input(MEDIA_TREE);
    let session = unsafe { fuaran_session_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(!session.is_null(), "a media tree decodes to a live handle");

    // Every declaration in the change-set, on both readings. The `$type`-nested
    // variant is asserted whole rather than by its members, because the nesting
    // at `kind.kind` IS the thing a binding tier has to find.
    let declarations = [
        r#""$type":"Media""#,
        r#""kind":{"$type":"Video","autoplay":true,"poster":"#,
        r#""controls":false"#,
        r#""loop":true"#,
        r#""aspectRatio":"FourThree""#,
        r#""fit":"Cover""#,
        r#""loading":"Lazy""#,
        r#""caption":"The harbour at dawn, 1908.""#,
        r#""expandable":true"#,
        r#""srcSet":["#,
        r#""width":400"#,
    ];

    let json = take_buf(unsafe { fuaran_session_tree_json(session) });
    for want in declarations {
        assert!(
            json.contains(want),
            "tree_json did not carry {want}:\n{json}"
        );
    }

    let projected = take_buf(unsafe { fuaran_session_project_resolved(session) });
    for want in declarations {
        assert!(
            projected.contains(want),
            "the resolved projection dropped {want} — a native surface would \
             then render the wrong thing:\n{projected}"
        );
    }

    // The rendered leg crosses too, which is what a projection tier that
    // renders through the core (rather than reading the tree) receives.
    let html = take_buf(unsafe { fuaran_session_render(session) });
    assert!(html.contains("<video "), "{html}");
    assert!(html.contains("fuaran-media-video"), "{html}");
    assert!(html.contains("data-fuaran-expandable"), "{html}");

    unsafe { fuaran_session_free(session) };
}

fn build_ffi_test_theme_json() -> String {
    fn tone_idle(bg: &str, sb: &str, fg: &str, ob: &str, sol: &str, on_sol: &str) -> String {
        format!(
            r#"{{"subtleBg":"{bg}","subtleBorder":"{sb}","fg":"{fg}","outlineBorder":"{ob}","solidBg":"{sol}","onSolid":"{on_sol}"}}"#
        )
    }
    fn tone_states(
        dis_fg: &str,
        dis_bg: &str,
        dis_bd: &str,
        hov_fg: &str,
        hov_bg: &str,
        hov_sol: &str,
    ) -> String {
        format!(
            r##"{{"hoverSubtleBg":"{hov_bg}","activeSubtleBg":"#d1d9ea","hoverFg":"{hov_fg}","activeFg":"#062fc9","focusBorder":"#3b6bdf","hoverSolidBg":"{hov_sol}","activeSolidBg":"#0731c7","disabledBg":"{dis_bg}","disabledFg":"{dis_fg}","disabledBorder":"{dis_bd}"}}"##
        )
    }
    fn palette(polarity: &str, surf_bg: &str, ink: &str, brand_sol: &str, rule: &str) -> String {
        let idle = tone_idle("#e9f0ff", "#a9c5ff", ink, "#628ae3", brand_sol, "#ffffff");
        let brand = tone_idle(
            "#e9f0ff", "#a9c5ff", "#1d4ed8", "#628ae3", brand_sol, "#ffffff",
        );
        let crit = tone_idle(
            "#fee2e2", "#fca5a5", "#b91c1c", "#dc2626", "#b91c1c", "#ffffff",
        );
        let st = tone_states(
            "#646a70", "#edeeef", "#dde0e3", "#103fd2", "#dde4f4", "#1140d0",
        );
        format!(
            r##"{{"polarity":"{polarity}","baselines":{{"surfaceBg":"{surf_bg}","primaryInk":"{ink}","secondaryInk":"#474e55","mutedInk":"#646a70","decorativeRule":"{rule}","controlBorder":"#83888d","focusRingColor":"#3b6bdf","selectionBg":"#e9f0ff","selectionInk":"#1d4ed8","selectionIndicator":"#1d4ed8"}},"tones":{{"default":{idle},"subdued":{idle},"brand":{brand},"success":{idle},"warning":{idle},"critical":{crit},"info":{idle}}},"states":{{"default":{st},"subdued":{st},"brand":{st},"success":{st},"warning":{st},"critical":{st},"info":{st}}}}}"##
        )
    }
    let light_canvas = palette("LightSurface", "#ffffff", "#13161c", "#1d4ed8", "#dde0e3");
    let light_chrome = palette("DarkSurface", "#161a23", "#eaeff7", "#366cf8", "#2d3544");
    let dark_sunken = palette("DarkSurface", "#0f1218", "#eaeff7", "#366cf8", "#2d3544");
    let tone_hex = r##"{"default":"#83888d","subdued":"#83888d","brand":"#628ae3","success":"#628ae3","warning":"#628ae3","critical":"#dc2626","info":"#628ae3"}"##;
    format!(
        r##"{{"$type":"ResolvedTheme","designLanguageId":"ffi-test","light":{{"canvas":{light_canvas},"region":{light_canvas},"sunken":{light_canvas},"chrome":{light_chrome},"overlay":{light_canvas}}},"dark":{{"canvas":{dark_sunken},"region":{dark_sunken},"sunken":{dark_sunken},"chrome":{light_chrome},"overlay":{dark_sunken}}},"scale":{{"spacing":{{"xs":"4px","sm":"8px","md":"12px","lg":"16px"}},"radius":{{"sm":"4px","md":"6px","lg":"8px"}},"fontScale":{{"base":"14px"}},"fontWeight":{{"regular":400,"semibold":600}},"lineHeight":{{"normal":1.5}},"borderWidth":"1px","focusRingWidth":"2px","focusRingOffset":"2px","buttonPadX":"12px","buttonPadY":"8px","fontSans":"sans","fontMono":"mono","fontDisplay":"display","chartSeriesHex":["#1a86ac"],"chartPositiveHex":"#21a766","chartNegativeHex":"#d3241b","chartNeutralHex":"#999999"}},"legacyHoverBorders":{tone_hex},"legacyActiveBorders":{tone_hex},"sequentialRampHex":["#e9f0ff","#1d4ed8"],"divergingRampHex":["#b91c1c","#1d4ed8"],"rampLabelHex":"#13161c","boxSurfaceRules":[{{"boxRole":"Navigation","surface":"Chrome"}}],"appearanceRules":[{{"appearance":"Solid","nodeKind":"button","tone":"Brand"}},{{"appearance":"Outline","nodeKind":"button"}}],"defaultAppearance":"Plain"}}"##
    )
}

#[test]
fn native_c_abi_theme_new_resolve_and_free_roundtrip() {
    // Bad JSON refuses cleanly via fuaran_last_error
    let (bp, bl) = input("{not json");
    let bad = unsafe { fuaran_theme_new(bp, bl) };
    unsafe { fuaran_dealloc(bp, bl) };
    assert!(bad.is_null());
    let err = take_buf(fuaran_last_error());
    assert!(err.contains("\"code\":\"INVALID_JSON\""), "got: {err}");

    let theme_json = build_ffi_test_theme_json();
    let (tp, tl) = input(&theme_json);
    let theme = unsafe { fuaran_theme_new(tp, tl) };
    unsafe { fuaran_dealloc(tp, tl) };
    assert!(
        !theme.is_null(),
        "theme failed decode: {}",
        take_buf(fuaran_last_error())
    );
    assert!(take_buf(fuaran_last_error()).is_empty());

    // Navigation box resolves to DarkSurface Chrome even in Light mode
    let nav_req = r#"{"mode":"Light","parentSurface":"Canvas","nodeKind":"Box","boxRole":"Navigation","tone":"Default","appearance":"Auto","surface":"Auto"}"#;
    let (np, nl) = input(nav_req);
    let nav_res = take_buf(unsafe { fuaran_theme_resolve_style(theme, np, nl) });
    unsafe { fuaran_dealloc(np, nl) };
    assert!(nav_res.contains(r#""ok":true"#), "{nav_res}");
    assert!(
        nav_res.contains(r#""concreteSurface":"Chrome""#),
        "{nav_res}"
    );
    assert!(nav_res.contains(r#""polarity":"DarkSurface""#), "{nav_res}");
    assert!(nav_res.contains(r##""surfaceBg":"#161a23""##), "{nav_res}");

    // Button with Selected + Hover + FocusVisible preserves Selection fill & carries focusRing
    let btn_req = r#"{"mode":"Light","parentSurface":"Chrome","nodeKind":"Button","tone":"Brand","appearance":"Auto","surface":"Auto","selection":"Selected","pointer":"Hover","focus":"FocusVisible","availability":"Enabled"}"#;
    let (qp, ql) = input(btn_req);
    let btn_res = take_buf(unsafe { fuaran_theme_resolve_style(theme, qp, ql) });
    unsafe { fuaran_dealloc(qp, ql) };
    assert!(
        btn_res.contains(r#""concreteAppearance":"Solid""#),
        "{btn_res}"
    );
    assert!(btn_res.contains(r##""fill":"#e9f0ff""##), "{btn_res}");
    assert!(btn_res.contains(r##""focusRing":"#3b6bdf""##), "{btn_res}");
    assert!(
        btn_res.contains(r##""selectionIndicator":"#1d4ed8""##),
        "{btn_res}"
    );

    // Unknown mode returns INVALID_REQUEST envelope rather than crashing
    let (ip, il) = input(r#"{"mode":"Sepia","nodeKind":"Button"}"#);
    let bad_req = take_buf(unsafe { fuaran_theme_resolve_style(theme, ip, il) });
    unsafe { fuaran_dealloc(ip, il) };
    assert!(bad_req.contains(r#""code":"INVALID_REQUEST""#), "{bad_req}");

    // Null theme handle yields empty buffer; freeing null is a safe no-op
    let (ep, el) = input(nav_req);
    let null_res = take_buf(unsafe { fuaran_theme_resolve_style(std::ptr::null_mut(), ep, el) });
    unsafe { fuaran_dealloc(ep, el) };
    assert!(null_res.is_empty());

    unsafe { fuaran_theme_free(theme) };
    unsafe { fuaran_theme_free(std::ptr::null_mut()) };
}
