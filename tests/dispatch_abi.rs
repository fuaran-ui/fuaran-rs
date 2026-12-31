//! Local dispatch over the C-ABI: the policy a host declares, what a step hands
//! back, and what it leaves alone. That the loop folds as the specification says
//! is `tests/driver_semantics.rs`'s claim, made there through these same entry
//! points; this file covers what the corpus cannot ask — the declaration's
//! default, the documents' refusals, and the session around the step.

use fuaran_rs::client::ClientSession;
use fuaran_rs::ffi::{
    FuaranBuf, fuaran_dealloc, fuaran_session_apply_op, fuaran_session_dispatch,
    fuaran_session_free, fuaran_session_new, fuaran_session_project_resolved,
    fuaran_session_resolved_tree_json, fuaran_session_set_dispatch_policy,
    fuaran_session_set_state, fuaran_session_tree_json,
};

/// `readout` declares `msg`'s default; `echo` reads the same slot declaring none,
/// so only a resolution that seeds the slot shows it a value.
const TREE: &str = r#"{"id":"root","kind":{"$type":"Box","children":[{"id":"set","kind":{"$type":"Button","label":"set","onClick":{"$type":"SetState","key":"msg","value":"updated"},"variant":"Secondary"}},{"id":"go","kind":{"$type":"Button","label":"go","onClick":{"$type":"Chain","ops":[{"$type":"SetState","key":"msg","value":"left"},{"$type":"Navigate","route":"https://elsewhere.example/x?secret=1"},{"$type":"Focus","nodeId":"readout"}]},"variant":"Secondary"}},{"id":"inert","kind":{"$type":"Button","label":"inert","onClick":{"$type":"Notify","channel":"c","payload":1},"variant":"Secondary"}},{"id":"ask","kind":{"$type":"Button","label":"ask","onClick":{"$type":"Confirm","onConfirm":{"$type":"SetState","key":"msg","value":"yes"},"prompt":"Sure?"},"variant":"Secondary"}},{"id":"readout","kind":{"$type":"Markdown","text":{"$type":"Bound","binding":{"$type":"State","defaultValue":"init","key":"msg"}}}},{"id":"echo","kind":{"$type":"Markdown","text":{"$type":"Bound","binding":{"$type":"State","key":"msg"}}}}],"layout":{"$type":"Auto"},"role":"Dashboard"}}"#;

const ALL: &str = r#"{"actions":"all","effects":"all","egress":"any"}"#;
const OK: &str = r#"{"ok":true}"#;

type Request = unsafe extern "C" fn(*mut ClientSession, *const u8, usize) -> FuaranBuf;

struct Session(*mut ClientSession);

impl Session {
    fn open(policy: Option<&str>) -> Session {
        // SAFETY: a live buffer; the handle is freed by `Drop`.
        let session = Session(unsafe { fuaran_session_new(TREE.as_ptr(), TREE.len()) });
        assert!(!session.0.is_null(), "the fixture tree decodes");
        if let Some(policy) = policy {
            assert_eq!(
                session.call(fuaran_session_set_dispatch_policy, policy),
                OK,
                "{policy}"
            );
        }
        session
    }

    fn call(&self, entry: Request, request: &str) -> String {
        // SAFETY: a live handle and a live buffer.
        take_buf(unsafe { entry(self.0, request.as_ptr(), request.len()) })
    }

    fn click(&self, node_id: &str) -> String {
        self.call(
            fuaran_session_dispatch,
            &format!(r#"{{"nodeId":"{node_id}","event":"click"}}"#),
        )
    }

    fn resolved(&self) -> String {
        // SAFETY: a live handle.
        take_buf(unsafe { fuaran_session_resolved_tree_json(self.0) })
    }

    fn answer(&self, node_id: &str, token: &str, accepted: bool) -> String {
        self.call(
            fuaran_session_dispatch,
            &format!(
                r#"{{"nodeId":"{node_id}","event":"click","payload":{{"confirmToken":"{token}","confirmAccepted":{accepted}}}}}"#
            ),
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: freed exactly once.
        unsafe { fuaran_session_free(self.0) };
    }
}

fn take_buf(buf: FuaranBuf) -> String {
    // SAFETY: `len` bytes at `ptr`, Rust-owned, freed exactly once.
    let bytes = unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec();
    unsafe { fuaran_dealloc(buf.ptr, buf.len) };
    String::from_utf8(bytes).expect("output is UTF-8")
}

#[track_caller]
fn refused(response: &str, class: &str, code: &str) {
    assert!(
        response.starts_with(&format!(
            r#"{{"error":{{"class":"{class}","code":"{code}","message":"#
        )),
        "expected {class}/{code}, got {response}"
    );
}

#[test]
fn a_local_toggle_runs_and_every_read_of_the_session_sees_it() {
    let session = Session::open(Some(r#"{"actions":["SetState"]}"#));
    let step = session.click("set");
    assert!(step.starts_with(r#"{"delta":[{"#), "{step}");
    assert!(
        step.ends_with(r#""diagnostics":[],"effects":[],"ok":true}"#),
        "{step}"
    );
    assert_eq!(session.resolved().matches(r#""text":"updated""#).count(), 2);
    // The tree itself is unchanged: the write went to the store.
    assert!(
        take_buf(unsafe { fuaran_session_tree_json(session.0) }).contains(r#""key":"msg""#),
        "the held tree keeps its bindings"
    );

    // Nothing visible moved the second time.
    assert_eq!(
        session.click("set"),
        r#"{"delta":[],"diagnostics":[],"effects":[],"ok":true}"#
    );
}

#[test]
fn a_seeded_slot_survives_a_step_that_did_not_write_it() {
    let session = Session::open(Some(ALL));
    let before = session.resolved();
    assert_eq!(before.matches(r#""text":"init""#).count(), 2, "{before}");
    let step = session.click("inert");
    assert!(step.starts_with(r#"{"delta":[],"#), "{step}");
    assert_eq!(session.resolved(), before);
}

#[test]
fn a_host_write_between_steps_is_what_the_next_step_starts_from() {
    let session = Session::open(Some(ALL));
    session.click("set");
    let (key, value) = ("msg", "\"host\"");
    // SAFETY: live handle and buffers.
    let written = take_buf(unsafe {
        fuaran_session_set_state(
            session.0,
            key.as_ptr(),
            key.len(),
            value.as_ptr(),
            value.len(),
        )
    });
    assert_eq!(written, OK);
    assert!(session.resolved().contains(r#""text":"host""#));
    assert!(session.click("set").contains(r#""text":"updated""#));
}

#[test]
fn a_dispatched_write_reaches_a_computed_value_already_read_once() {
    // The session caches a tabular source it has prepared. A step that writes the
    // slot has to drop that entry, exactly as a host write does.
    let tree = r#"{"id":"root","kind":{"$type":"Box","children":[{"id":"load","kind":{"$type":"Button","label":"load","onClick":{"$type":"SetState","key":"orders","value":[{"units":40},{"units":2}]},"variant":"Secondary"}},{"id":"total","kind":{"$type":"Metric","label":"Total","value":{"$type":"Transform","pipeline":[{"$type":"groupBy","aggs":[{"fn":"sum","name":"val","of":"units"}],"keys":[]}],"source":{"$type":"State","key":"orders"}}}}],"layout":{"$type":"Auto"}}}"#;
    let mut session = ClientSession::new(tree).expect("the tree decodes");
    session.set_dispatch_policy(fuaran_rs::client::DispatchPolicy::permissive());
    session
        .set_state("orders", r#"[{"units":7}]"#)
        .expect("the write parses");
    assert!(session.render().contains(">7<"));
    let event = fuaran_rs::bounded::parse_events(r#"[{"nodeId":"load","event":"click"}]"#)
        .expect("the event parses");
    session.dispatch(&event[0]).expect("the event is admitted");
    assert!(session.render().contains(">42<"), "{}", session.render());
}

#[test]
fn a_session_that_declared_nothing_runs_nothing() {
    let session = Session::open(None);
    let before = session.resolved();
    refused(&session.click("set"), "dispatch", "DispatchDenied");
    assert_eq!(session.resolved(), before);
}

#[test]
fn naming_a_composite_does_not_admit_what_it_carries() {
    let session = Session::open(Some(r#"{"actions":["Chain","SetState","Focus"]}"#));
    refused(&session.click("go"), "dispatch", "DispatchDenied");
    let session = Session::open(Some(
        r#"{"actions":["Chain","SetState","Focus","Navigate"]}"#,
    ));
    assert!(session.click("go").ends_with(r#""ok":true}"#));
}

#[test]
fn an_effect_travels_with_this_hosts_own_refusal_of_it() {
    let session = Session::open(Some(
        r#"{"actions":"all","effects":["Navigate"],"egress":"local"}"#,
    ));
    let step = session.click("go");
    // One declined on its destination, naming the origin and nothing after it; one
    // this host never said it performs.
    assert!(
        step.contains(
            r#""effects":[{"denial":{"$type":"GateRefused","capability":"Navigate","origin":"elsewhere.example"},"effect":"{\"kind\":\"Navigate\",\"route\":\"https://elsewhere.example/x?secret=1\"}"},{"denial":{"$type":"Unregistered","capability":"Focus"},"effect":"{\"kind\":\"Focus\",\"nodeId\":\"readout\"}"}]"#
        ),
        "{step}"
    );
    let step = Session::open(Some(ALL)).click("go");
    assert!(!step.contains("denial"), "{step}");
}

#[test]
fn an_action_with_no_local_form_is_admitted_and_says_so() {
    let step = Session::open(Some(ALL)).click("inert");
    assert!(
        step.contains(
            r#""diagnostics":[{"action":"Notify","kind":"Unsupported","nodeId":"inert"}]"#
        ),
        "{step}"
    );
}

#[test]
fn an_event_the_loop_refuses_names_which_check_refused_it() {
    let session = Session::open(Some(ALL));
    refused(&session.click("ghost"), "dispatch", "UnknownNode");
    refused(&session.click("readout"), "dispatch", "IllegitimateEvent");
    refused(
        &session.answer("ask", "ask#", true),
        "dispatch",
        "PayloadOutOfBounds",
    );
}

#[test]
fn a_question_is_answered_once_and_withdrawn_when_the_tree_moves() {
    let session = Session::open(Some(ALL));
    let asked = session.click("ask");
    assert!(
        asked.contains(
            r#"{"effect":"{\"kind\":\"Confirm\",\"prompt\":\"Sure?\",\"token\":\"ask#\"}"}"#
        ),
        "{asked}"
    );
    assert!(
        session
            .answer("ask", "ask#", true)
            .contains(r#""text":"yes""#)
    );
    refused(
        &session.answer("ask", "ask#", true),
        "dispatch",
        "PayloadOutOfBounds",
    );

    session.click("ask");
    let op = r#"{"$type":"RemoveNode","target":"inert"}"#;
    assert_eq!(session.call(fuaran_session_apply_op, op), OK);
    refused(
        &session.answer("ask", "ask#", true),
        "dispatch",
        "PayloadOutOfBounds",
    );
}

#[test]
fn a_document_that_is_not_one_is_refused_and_changes_nothing() {
    let session = Session::open(Some(r#"{"actions":["SetState"]}"#));
    for request in [
        "",
        "{",
        "[]",
        "7",
        r#"{"event":"click"}"#,
        r#"{"nodeId":"set"}"#,
        r#"{"nodeId":"set","event":"click","payload":7}"#,
        r#"{"nodeId":"set","event":"click"},{"nodeId":"set","event":"click"}"#,
    ] {
        refused(
            &session.call(fuaran_session_dispatch, request),
            "request",
            "INVALID_REQUEST",
        );
    }
    for policy in [
        "",
        "[]",
        r#"{"action":"all"}"#,
        r#"{"actions":"some"}"#,
        r#"{"actions":["Setstate"]}"#,
        r#"{"actions":[7]}"#,
        r#"{"effects":["SetState"]}"#,
        r#"{"egress":"remote"}"#,
    ] {
        refused(
            &session.call(fuaran_session_set_dispatch_policy, policy),
            "request",
            "INVALID_REQUEST",
        );
    }
    // The declaration that stood before them still stands.
    assert!(session.click("set").ends_with(r#""ok":true}"#));
}

#[test]
fn a_lost_handle_gets_an_empty_buffer() {
    let lost = Session(std::ptr::null_mut());
    assert_eq!(lost.click("set"), "");
    assert_eq!(lost.call(fuaran_session_set_dispatch_policy, ALL), "");
    assert_eq!(lost.resolved(), "");
}

#[test]
fn the_older_projection_still_leaves_a_state_binding_alone() {
    // What makes the second read necessary rather than a duplicate of the first.
    let session = Session::open(Some(ALL));
    session.click("set");
    let projected = take_buf(unsafe { fuaran_session_project_resolved(session.0) });
    assert!(projected.contains(r#""key":"msg""#), "{projected}");
}
