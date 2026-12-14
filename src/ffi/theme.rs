//! C-ABI entry points for §21.1 `ResolvedTheme` lookup and 5-layer runtime
//! state resolution (`Selection < Validation < Pointer < Focus < Availability`).
//!
//! No OKLCH runtime derivation and no CSS parsing cross this boundary:
//! [`fuaran_theme_new`] decodes a pre-compiled `ResolvedTheme` JSON document
//! under `WIRE_FORMAT.md` §21.1 limits into an opaque heap handle, and
//! [`fuaran_theme_resolve_style`] performs O(1) slot lookup + `Auto` rule
//! lowering + top-down `parentSurface` inheritance + 5-layer cascade per call.

use crate::canonical::{JVal, parse, render_canonical};
use crate::client::ClientError;
use crate::theme::{
    AvailabilityState, ConcreteSurface, FocusState, PointerState, ResolvedTheme, RuntimeState,
    SelectionState, ThemeMode, ValidationState,
};
use crate::wire::{Appearance, BoxRole, SurfaceRole, ToneVariant, document_bytes_error};

use super::{
    FuaranBuf, abi_guard, borrow_failure_detail, borrow_str, clear_last_error, decode_envelope,
    guard_buf, input_envelope, pack_string, set_last_error,
};

fn request_error(message: impl Into<String>) -> String {
    let msg = render_canonical(&JVal::Str(message.into()));
    format!(
        "{{\"error\":{{\"class\":\"request\",\"code\":\"INVALID_REQUEST\",\"message\":{msg}}}}}"
    )
}

fn obj_get<'a>(fields: &'a [(String, JVal)], key: &str) -> Option<&'a JVal> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn opt_str_field<'a>(fields: &'a [(String, JVal)], key: &str) -> Result<Option<&'a str>, String> {
    match obj_get(fields, key) {
        None | Some(JVal::Null) => Ok(None),
        Some(JVal::Str(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("field '{key}' must be a string or null")),
    }
}

fn parse_wire_surface(raw: &str) -> Option<SurfaceRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(SurfaceRole::Auto),
        "canvas" => Some(SurfaceRole::Canvas),
        "region" => Some(SurfaceRole::Region),
        "sunken" => Some(SurfaceRole::Sunken),
        "chrome" => Some(SurfaceRole::Chrome),
        "overlay" => Some(SurfaceRole::Overlay),
        _ => None,
    }
}

fn parse_wire_appearance(raw: &str) -> Option<Appearance> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(Appearance::Auto),
        "plain" => Some(Appearance::Plain),
        "subtle" => Some(Appearance::Subtle),
        "outline" => Some(Appearance::Outline),
        "solid" => Some(Appearance::Solid),
        _ => None,
    }
}

fn parse_wire_box_role(raw: &str) -> Option<BoxRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "group" => Some(BoxRole::Group),
        "section" => Some(BoxRole::Section),
        "main" => Some(BoxRole::Main),
        "navigation" => Some(BoxRole::Navigation),
        "aside" => Some(BoxRole::Aside),
        "header" => Some(BoxRole::Header),
        "footer" => Some(BoxRole::Footer),
        _ => None,
    }
}

fn parse_wire_tone(raw: &str) -> Option<ToneVariant> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Some(ToneVariant::Default),
        "subdued" => Some(ToneVariant::Subdued),
        "brand" => Some(ToneVariant::Brand),
        "success" => Some(ToneVariant::Success),
        "warning" => Some(ToneVariant::Warning),
        "critical" => Some(ToneVariant::Critical),
        "info" => Some(ToneVariant::Info),
        _ => None,
    }
}

struct StyleRequest<'a> {
    mode: ThemeMode,
    parent_surface: ConcreteSurface,
    node_kind: &'a str,
    box_role: Option<BoxRole>,
    tone: ToneVariant,
    appearance: Appearance,
    surface: SurfaceRole,
    runtime: RuntimeState,
}

fn parse_style_request<'a>(fields: &'a [(String, JVal)]) -> Result<StyleRequest<'a>, String> {
    let mode = match opt_str_field(fields, "mode")? {
        None => ThemeMode::Light,
        Some(s) => ThemeMode::try_parse(s)
            .ok_or_else(|| format!("unknown mode '{s}', expected Light | Dark"))?,
    };
    let parent_surface = match opt_str_field(fields, "parentSurface")? {
        None => ConcreteSurface::Canvas,
        Some(s) => ConcreteSurface::try_parse(s).ok_or_else(|| {
            format!(
                "unknown parentSurface '{s}', expected Canvas | Region | Sunken | Chrome | Overlay"
            )
        })?,
    };
    let node_kind = opt_str_field(fields, "nodeKind")?.unwrap_or("");
    let box_role = match opt_str_field(fields, "boxRole")? {
        None => None,
        Some(s) => Some(parse_wire_box_role(s).ok_or_else(|| {
            format!(
                "unknown boxRole '{s}', expected Group | Section | Main | Navigation | Aside | Header | Footer"
            )
        })?),
    };
    let tone = match opt_str_field(fields, "tone")? {
        None => ToneVariant::Default,
        Some(s) => parse_wire_tone(s).ok_or_else(|| {
            format!("unknown tone '{s}', expected Default | Subdued | Brand | Success | Warning | Critical | Info")
        })?,
    };
    let appearance = match opt_str_field(fields, "appearance")? {
        None => Appearance::Auto,
        Some(s) => parse_wire_appearance(s).ok_or_else(|| {
            format!("unknown appearance '{s}', expected Auto | Plain | Subtle | Outline | Solid")
        })?,
    };
    let surface = match opt_str_field(fields, "surface")? {
        None => SurfaceRole::Auto,
        Some(s) => parse_wire_surface(s).ok_or_else(|| {
            format!(
                "unknown surface '{s}', expected Auto | Canvas | Region | Sunken | Chrome | Overlay"
            )
        })?,
    };
    let selection = match opt_str_field(fields, "selection")? {
        None => SelectionState::Unselected,
        Some(s) => SelectionState::try_parse(s).ok_or_else(|| {
            format!("unknown selection '{s}', expected Unselected | Selected | Active")
        })?,
    };
    let validation = match opt_str_field(fields, "validation")? {
        None => ValidationState::Valid,
        Some(s) => ValidationState::try_parse(s)
            .ok_or_else(|| format!("unknown validation '{s}', expected Valid | Invalid"))?,
    };
    let pointer = match opt_str_field(fields, "pointer")? {
        None => PointerState::Rest,
        Some(s) => PointerState::try_parse(s)
            .ok_or_else(|| format!("unknown pointer '{s}', expected Rest | Hover | Pressed"))?,
    };
    let focus = match opt_str_field(fields, "focus")? {
        None => FocusState::Unfocused,
        Some(s) => FocusState::try_parse(s)
            .ok_or_else(|| format!("unknown focus '{s}', expected Unfocused | FocusVisible"))?,
    };
    let availability = match opt_str_field(fields, "availability")? {
        None => AvailabilityState::Enabled,
        Some(s) => AvailabilityState::try_parse(s)
            .ok_or_else(|| format!("unknown availability '{s}', expected Enabled | Disabled"))?,
    };
    Ok(StyleRequest {
        mode,
        parent_surface,
        node_kind,
        box_role,
        tone,
        appearance,
        surface,
        runtime: RuntimeState {
            selection,
            validation,
            pointer,
            focus,
            availability,
        },
    })
}

/// Decode a bounded §21.1 `ResolvedTheme` JSON document into an opaque handle,
/// or return null on refusal and record the error envelope in `fuaran_last_error`.
///
/// # Safety
/// `ptr`/`len` must describe a live UTF-8 input buffer per the module memory
/// contract (`(NULL, 0)` represents empty input).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_theme_new(ptr: *const u8, len: usize) -> *mut ResolvedTheme {
    abi_guard(
        "fuaran_theme_new",
        |envelope| {
            set_last_error(envelope);
            std::ptr::null_mut()
        },
        || {
            // SAFETY: caller contract.
            let Some(json) = (unsafe { borrow_str(ptr, len) }) else {
                set_last_error(input_envelope(ptr));
                return std::ptr::null_mut();
            };
            match ResolvedTheme::try_decode(json) {
                Ok(theme) => {
                    clear_last_error();
                    Box::into_raw(Box::new(theme))
                }
                Err(err) => {
                    set_last_error(ClientError::Decode(err).to_json());
                    std::ptr::null_mut()
                }
            }
        },
    )
}

/// Free a [`ResolvedTheme`] handle created by [`fuaran_theme_new`].
///
/// # Safety
/// `theme` must be null or a handle returned by `fuaran_theme_new`, freed at most once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_theme_free(theme: *mut ResolvedTheme) {
    abi_guard(
        "fuaran_theme_free",
        |_| (),
        || {
            if !theme.is_null() {
                // SAFETY: reconstruct box allocated by fuaran_theme_new.
                drop(unsafe { Box::from_raw(theme) });
            }
        },
    )
}

/// Resolve concrete surface, concrete appearance, polarity, surface palette
/// colours, and 5-layer runtime state colours for one request JSON object.
///
/// Null `theme` returns an empty [`FuaranBuf`]. Invalid JSON returns a decode
/// error envelope; invalid request shapes/tokens return `INVALID_REQUEST`.
///
/// # Safety
/// `theme` must be null or a live handle from [`fuaran_theme_new`]; `ptr`/`len`
/// must follow the module input-pair contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuaran_theme_resolve_style(
    theme: *mut ResolvedTheme,
    ptr: *const u8,
    len: usize,
) -> FuaranBuf {
    guard_buf("fuaran_theme_resolve_style", || {
        if theme.is_null() {
            return pack_string(String::new());
        }
        // SAFETY: caller contract — live single-owner theme handle.
        let theme_ref = unsafe { &*theme };
        // SAFETY: caller contract — live UTF-8 input pair.
        let Some(json) = (unsafe { borrow_str(ptr, len) }) else {
            return pack_string(decode_envelope(borrow_failure_detail(ptr)));
        };
        if let Some(err) = document_bytes_error(json) {
            return pack_string(ClientError::Decode(err).to_json());
        }
        let val = match parse(json) {
            Ok(v) => v,
            Err(e) => return pack_string(decode_envelope(&e.message)),
        };
        let JVal::Obj(fields) = &val else {
            return pack_string(request_error("style lookup request must be a JSON object"));
        };
        let req = match parse_style_request(fields) {
            Ok(r) => r,
            Err(msg) => return pack_string(request_error(msg)),
        };

        let style = theme_ref.resolve_state_style(
            req.mode,
            req.parent_surface,
            req.node_kind,
            req.box_role,
            req.tone,
            req.appearance,
            req.surface,
            req.runtime,
        );

        let mut out = vec![
            ("ok".to_string(), JVal::Bool(true)),
            (
                "concreteSurface".to_string(),
                JVal::Str(style.concrete_surface.as_str().to_string()),
            ),
            (
                "concreteAppearance".to_string(),
                JVal::Str(style.concrete_appearance.as_str().to_string()),
            ),
            (
                "polarity".to_string(),
                JVal::Str(style.polarity.as_str().to_string()),
            ),
            (
                "surfaceBg".to_string(),
                JVal::Str(style.surface_bg.to_hex_string()),
            ),
            (
                "decorativeRule".to_string(),
                JVal::Str(style.decorative_rule.to_hex_string()),
            ),
            ("fill".to_string(), JVal::Str(style.fill.to_wire_string())),
            ("ink".to_string(), JVal::Str(style.ink.to_hex_string())),
            (
                "border".to_string(),
                JVal::Str(style.border.to_wire_string()),
            ),
            (
                "iconInk".to_string(),
                JVal::Str(style.icon_ink.to_hex_string()),
            ),
        ];
        if let Some(ring) = style.focus_ring {
            out.push(("focusRing".to_string(), JVal::Str(ring.to_hex_string())));
        }
        if let Some(ind) = style.selection_indicator {
            out.push((
                "selectionIndicator".to_string(),
                JVal::Str(ind.to_hex_string()),
            ));
        }

        pack_string(render_canonical(&JVal::Obj(out)))
    })
}
