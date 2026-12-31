//! Running an event through the bounded loop, over the C-ABI.
//!
//! A native surface over this core is a decode-only render projection, so without
//! these entry points a control's own action could only be posted to a server or
//! interpreted a second time in the binding. Here the loop that runs is
//! [`crate::bounded`], and what crosses back is data: which effects the step
//! reached, which of them this host's policy declines, and the ops that take the
//! resolved tree from where it was to where it is.
//!
//! The documents each entry point takes and returns are declared in
//! `include/fuaran.h`, which is the contract a binding reads.

use crate::bounded::{
    BoundedDiagnostic, CLIENT_EFFECT_ARMS, EgressFloor, LiveEvent, ProgramReject, RejectReason,
    parse_events,
};
use crate::canonical::{JVal, parse, render_canonical};
use crate::client::{
    ACTION_NAMES, Admitted, ClientSession, DispatchPolicy, DispatchStep, ReachedEffect,
};
use crate::wire::encode_op;

use super::{
    FuaranBuf, OK_RESULT, borrow_str, error_envelope, guard_buf, input_envelope, pack_string,
    request_error,
};

/// The one event a request names, in the shape the program wire specification's
/// event scripts use for an entry — read by the parser that reads those.
fn read_event(request: &str) -> Result<LiveEvent, String> {
    let mut events = parse_events(&format!("[{request}]"))?;
    match (events.pop(), events.is_empty()) {
        (Some(event), true) => Ok(event),
        _ => Err("the request is not one event object".to_string()),
    }
}

fn read_admitted(value: &JVal, key: &str, vocabulary: &[&str]) -> Result<Admitted, String> {
    match value {
        JVal::Str(s) if s == "all" => Ok(Admitted::All),
        JVal::Arr(items) => {
            let names = items
                .iter()
                .map(|item| match item {
                    JVal::Str(s) => Ok(s.clone()),
                    _ => Err(format!("'{key}' carries a member that is not a string")),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Admitted::only(names, vocabulary).map_err(|e| format!("'{key}': {e}"))
        }
        _ => Err(format!("'{key}' is neither \"all\" nor an array of names")),
    }
}

/// An absent member keeps its deny default. An undeclared one is refused: a
/// declaration a host believes it made and did not is a policy it is wrong about.
fn read_policy(request: &str) -> Result<DispatchPolicy, String> {
    let document =
        parse(request).map_err(|e| format!("the policy does not parse: {}", e.message))?;
    let JVal::Obj(members) = &document else {
        return Err("the policy is not an object".to_string());
    };
    let mut policy = DispatchPolicy::default();
    for (key, value) in members {
        match key.as_str() {
            "actions" => policy.actions = read_admitted(value, key, ACTION_NAMES)?,
            "effects" => policy.effects = read_admitted(value, key, CLIENT_EFFECT_ARMS)?,
            "egress" => {
                policy.egress = match value {
                    JVal::Str(s) if s == "local" => EgressFloor::LocalOnly,
                    JVal::Str(s) if s == "any" => EgressFloor::AnyOrigin,
                    _ => return Err("'egress' is neither \"local\" nor \"any\"".to_string()),
                }
            }
            other => return Err(format!("the policy carries an undeclared member '{other}'")),
        }
    }
    Ok(policy)
}

fn refusal(reject: &ProgramReject) -> String {
    let (code, message) = match reject {
        ProgramReject::Gate(reason) => (
            match reason {
                RejectReason::UnknownNode { .. } => "UnknownNode",
                RejectReason::IllegitimateEvent { .. } => "IllegitimateEvent",
                RejectReason::PayloadOutOfBounds { .. } => "PayloadOutOfBounds",
                RejectReason::DispatchDenied { .. } => "DispatchDenied",
            },
            reason.describe(),
        ),
        ProgramReject::BudgetExceeded { detail } => ("BudgetExceeded", detail.clone()),
    };
    error_envelope("dispatch", code, &message)
}

fn quoted(s: &str) -> String {
    render_canonical(&JVal::Str(s.to_string()))
}

fn array<T>(items: &[T], render: impl Fn(&T) -> String) -> String {
    format!(
        "[{}]",
        items.iter().map(render).collect::<Vec<_>>().join(",")
    )
}

fn effect_json(reached: &ReachedEffect) -> String {
    let denial = match &reached.denial {
        Some(denial) => format!("\"denial\":{},", denial.encode()),
        None => String::new(),
    };
    // A string of the effect's own bytes, not an embedded object: that envelope
    // is pinned as emitted, and a JSON writer on the way through would sort it.
    format!(
        "{{{denial}\"effect\":{}}}",
        quoted(&reached.effect.encode())
    )
}

fn diagnostic_json(diagnostic: &BoundedDiagnostic) -> String {
    match diagnostic {
        BoundedDiagnostic::UnsupportedOnBoundedPath { node_id, action } => format!(
            "{{\"action\":{},\"kind\":\"Unsupported\",\"nodeId\":{}}}",
            quoted(action),
            quoted(node_id)
        ),
        BoundedDiagnostic::Refused {
            node_id,
            action,
            reason,
        } => format!(
            "{{\"action\":{},\"kind\":\"Refused\",\"nodeId\":{},\"reason\":{}}}",
            quoted(action),
            quoted(node_id),
            quoted(reason)
        ),
    }
}

fn step_json(step: &DispatchStep) -> String {
    format!(
        "{{\"delta\":{},\"diagnostics\":{},\"effects\":{},\"ok\":true}}",
        array(&step.delta, encode_op),
        array(&step.diagnostics, diagnostic_json),
        array(&step.effects, effect_json)
    )
}

/// The body both request-taking entry points share.
///
/// # Safety
/// `session` must be null or live; `ptr`/`len` a live UTF-8 buffer.
unsafe fn with_request(
    entry: &str,
    session: *mut ClientSession,
    ptr: *const u8,
    len: usize,
    run: impl FnOnce(&mut ClientSession, &str) -> String,
) -> FuaranBuf {
    guard_buf(entry, || {
        if session.is_null() {
            return pack_string(String::new());
        }
        // SAFETY: caller contract — live handle, single-owner confinement.
        let session = unsafe { &mut *session };
        pack_string(match unsafe { borrow_str(ptr, len) } {
            Some(request) => run(session, request),
            None => input_envelope(ptr),
        })
    })
}

/// Declare what a dispatched event may do. `{"ok":true}`, or a `request` error
/// envelope that leaves the previous declaration standing.
///
/// # Safety
/// `session` must be a live handle; `ptr`/`len` a live UTF-8 buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_session_set_dispatch_policy(
    session: *mut ClientSession,
    ptr: *const u8,
    len: usize,
) -> FuaranBuf {
    // SAFETY: caller contract.
    unsafe {
        with_request(
            "fuaran_session_set_dispatch_policy",
            session,
            ptr,
            len,
            |session, request| match read_policy(request) {
                Ok(policy) => {
                    session.set_dispatch_policy(policy);
                    OK_RESULT.to_string()
                }
                Err(message) => request_error(&message),
            },
        )
    }
}

/// Run one event through the bounded loop and report what it reached.
///
/// # Safety
/// `session` must be a live handle; `ptr`/`len` a live UTF-8 buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_session_dispatch(
    session: *mut ClientSession,
    ptr: *const u8,
    len: usize,
) -> FuaranBuf {
    // SAFETY: caller contract.
    unsafe {
        with_request(
            "fuaran_session_dispatch",
            session,
            ptr,
            len,
            |session, request| match read_event(request) {
                Err(message) => request_error(&message),
                Ok(event) => match session.dispatch(&event) {
                    Ok(step) => step_json(&step),
                    Err(reject) => refusal(&reject),
                },
            },
        )
    }
}

/// The current tree with every binding the bounded loop resolves folded in — the
/// tree a dispatch's delta is measured against.
///
/// # Safety
/// `session` must be a live handle from `fuaran_session_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_session_resolved_tree_json(
    session: *mut ClientSession,
) -> FuaranBuf {
    guard_buf("fuaran_session_resolved_tree_json", || {
        if session.is_null() {
            return pack_string(String::new());
        }
        // SAFETY: caller contract.
        pack_string(unsafe { &*session }.resolved_tree_json())
    })
}
