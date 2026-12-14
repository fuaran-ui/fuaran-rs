//! Bounded native lookup over compiled §21.1 `ResolvedTheme` JSON documents.
//!
//! No runtime colour-space math (no OKLCH, no WCAG re-derivation) and no CSS
//! custom-property parsing: a `ResolvedTheme` carries pre-solved concrete
//! hex slots for `(ThemeMode, ConcreteSurface, ToneVariant, ConcreteAppearance)`
//! across light/dark modes, 5 structural surfaces, and the 5-layer runtime
//! state cascade (`Selection < Validation < Pointer < Focus < Availability`).
//!
//! Untrusted JSON inputs are guarded by `WIRE_FORMAT.md` §21.1 bounds:
//! `MAX_DOCUMENT_BYTES` before parse, then `MAX_JSON_DEPTH`,
//! `MAX_STRING_LENGTH`, `MAX_ARRAY_LENGTH`, and `MAX_NODES` inside
//! [`crate::canonical::parse`].

use std::collections::BTreeMap;

use crate::canonical::JVal;
use crate::wire::{
    Appearance, BoxRole, DecodeError, DecodeErrorCode, Node, NodeKind, SurfaceRole, ToneVariant,
    document_bytes_error, parse_failure,
};

use super::contrast::Rgba;

// ─── 1-byte structural enums & RGBA8 carrier ─────────────────────────────────

/// Light or dark mode selector into [`ResolvedTheme`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Light = 0,
    Dark = 1,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            _ => None,
        }
    }
}

/// Concrete structural surface resolved top-down (1-byte carrier).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConcreteSurface {
    Canvas = 0,
    Region = 1,
    Sunken = 2,
    Chrome = 3,
    Overlay = 4,
}

impl ConcreteSurface {
    pub const ALL: [ConcreteSurface; 5] = [
        ConcreteSurface::Canvas,
        ConcreteSurface::Region,
        ConcreteSurface::Sunken,
        ConcreteSurface::Chrome,
        ConcreteSurface::Overlay,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ConcreteSurface::Canvas => "Canvas",
            ConcreteSurface::Region => "Region",
            ConcreteSurface::Sunken => "Sunken",
            ConcreteSurface::Chrome => "Chrome",
            ConcreteSurface::Overlay => "Overlay",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            ConcreteSurface::Canvas => "canvas",
            ConcreteSurface::Region => "region",
            ConcreteSurface::Sunken => "sunken",
            ConcreteSurface::Chrome => "chrome",
            ConcreteSurface::Overlay => "overlay",
        }
    }

    pub fn from_wire(role: SurfaceRole) -> Option<Self> {
        match role {
            SurfaceRole::Auto => None,
            SurfaceRole::Canvas => Some(ConcreteSurface::Canvas),
            SurfaceRole::Region => Some(ConcreteSurface::Region),
            SurfaceRole::Sunken => Some(ConcreteSurface::Sunken),
            SurfaceRole::Chrome => Some(ConcreteSurface::Chrome),
            SurfaceRole::Overlay => Some(ConcreteSurface::Overlay),
        }
    }

    pub fn to_wire(self) -> SurfaceRole {
        match self {
            ConcreteSurface::Canvas => SurfaceRole::Canvas,
            ConcreteSurface::Region => SurfaceRole::Region,
            ConcreteSurface::Sunken => SurfaceRole::Sunken,
            ConcreteSurface::Chrome => SurfaceRole::Chrome,
            ConcreteSurface::Overlay => SurfaceRole::Overlay,
        }
    }

    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "canvas" => Some(ConcreteSurface::Canvas),
            "region" => Some(ConcreteSurface::Region),
            "sunken" => Some(ConcreteSurface::Sunken),
            "chrome" => Some(ConcreteSurface::Chrome),
            "overlay" => Some(ConcreteSurface::Overlay),
            _ => None,
        }
    }
}

/// Concrete surface chrome appearance resolved from [`Appearance`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConcreteAppearance {
    Plain = 0,
    Subtle = 1,
    Outline = 2,
    Solid = 3,
}

impl ConcreteAppearance {
    pub const ALL: [ConcreteAppearance; 4] = [
        ConcreteAppearance::Plain,
        ConcreteAppearance::Subtle,
        ConcreteAppearance::Outline,
        ConcreteAppearance::Solid,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ConcreteAppearance::Plain => "Plain",
            ConcreteAppearance::Subtle => "Subtle",
            ConcreteAppearance::Outline => "Outline",
            ConcreteAppearance::Solid => "Solid",
        }
    }

    pub fn from_wire(app: Appearance) -> Option<Self> {
        match app {
            Appearance::Auto => None,
            Appearance::Plain => Some(ConcreteAppearance::Plain),
            Appearance::Subtle => Some(ConcreteAppearance::Subtle),
            Appearance::Outline => Some(ConcreteAppearance::Outline),
            Appearance::Solid => Some(ConcreteAppearance::Solid),
        }
    }

    pub fn to_wire(self) -> Appearance {
        match self {
            ConcreteAppearance::Plain => Appearance::Plain,
            ConcreteAppearance::Subtle => Appearance::Subtle,
            ConcreteAppearance::Outline => Appearance::Outline,
            ConcreteAppearance::Solid => Appearance::Solid,
        }
    }

    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "plain" => Some(ConcreteAppearance::Plain),
            "subtle" => Some(ConcreteAppearance::Subtle),
            "outline" => Some(ConcreteAppearance::Outline),
            "solid" => Some(ConcreteAppearance::Solid),
            _ => None,
        }
    }
}

/// Light vs dark polarity of an individual surface palette (e.g. a dark
/// `Chrome` navigation band inside an otherwise light theme).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfacePolarity {
    LightSurface = 0,
    DarkSurface = 1,
}

impl SurfacePolarity {
    pub fn as_str(self) -> &'static str {
        match self {
            SurfacePolarity::LightSurface => "LightSurface",
            SurfacePolarity::DarkSurface => "DarkSurface",
        }
    }

    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lightsurface" | "light" => Some(SurfacePolarity::LightSurface),
            "darksurface" | "dark" => Some(SurfacePolarity::DarkSurface),
            _ => None,
        }
    }
}

/// Exact 8-bit sRGBA colour decoded from `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parse `#rrggbb` or `#rrggbbaa` (whitespace-trimmed).
    pub fn parse_hex(raw: &str) -> Option<Self> {
        let s = raw.trim();
        let hex = s.strip_prefix('#')?;
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex_string(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    pub fn to_contrast_rgba(self) -> Rgba {
        Rgba {
            r: f64::from(self.r),
            g: f64::from(self.g),
            b: f64::from(self.b),
            a: f64::from(self.a) / 255.0,
        }
    }
}

/// Fill or border paint emitted by [`ResolvedTheme`] lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedPaint {
    Transparent,
    Solid(Rgba8),
}

impl ResolvedPaint {
    pub fn is_transparent(self) -> bool {
        matches!(self, ResolvedPaint::Transparent)
    }

    pub fn rgba(self) -> Option<Rgba8> {
        match self {
            ResolvedPaint::Transparent => None,
            ResolvedPaint::Solid(c) => Some(c),
        }
    }

    pub fn to_wire_string(self) -> String {
        match self {
            ResolvedPaint::Transparent => "transparent".to_string(),
            ResolvedPaint::Solid(c) => c.to_hex_string(),
        }
    }
}

// ─── 5-layer orthogonal runtime state ────────────────────────────────────────

/// Layer 1 — selection / active marker.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SelectionState {
    #[default]
    Unselected = 0,
    Selected = 1,
    Active = 2,
}

impl SelectionState {
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unselected" | "none" => Some(SelectionState::Unselected),
            "selected" => Some(SelectionState::Selected),
            "active" => Some(SelectionState::Active),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SelectionState::Unselected => "Unselected",
            SelectionState::Selected => "Selected",
            SelectionState::Active => "Active",
        }
    }
}

/// Layer 2 — field/node validation state.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ValidationState {
    #[default]
    Valid = 0,
    Invalid = 1,
}

impl ValidationState {
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "valid" | "none" => Some(ValidationState::Valid),
            "invalid" => Some(ValidationState::Invalid),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ValidationState::Valid => "Valid",
            ValidationState::Invalid => "Invalid",
        }
    }
}

/// Layer 3 — ephemeral pointer state.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PointerState {
    #[default]
    Rest = 0,
    Hover = 1,
    Pressed = 2,
}

impl PointerState {
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rest" | "idle" | "none" => Some(PointerState::Rest),
            "hover" => Some(PointerState::Hover),
            "pressed" | "active" => Some(PointerState::Pressed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PointerState::Rest => "Rest",
            PointerState::Hover => "Hover",
            PointerState::Pressed => "Pressed",
        }
    }
}

/// Layer 4 — keyboard focus-visible state (orthogonal ring overlay).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FocusState {
    #[default]
    Unfocused = 0,
    FocusVisible = 1,
}

impl FocusState {
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unfocused" | "none" => Some(FocusState::Unfocused),
            "focusvisible" | "focused" | "focus" => Some(FocusState::FocusVisible),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FocusState::Unfocused => "Unfocused",
            FocusState::FocusVisible => "FocusVisible",
        }
    }
}

/// Layer 5 — availability state (highest layer; disables pointer & focus ring).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AvailabilityState {
    #[default]
    Enabled = 0,
    Disabled = 1,
}

impl AvailabilityState {
    pub fn try_parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "enabled" => Some(AvailabilityState::Enabled),
            "disabled" => Some(AvailabilityState::Disabled),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AvailabilityState::Enabled => "Enabled",
            AvailabilityState::Disabled => "Disabled",
        }
    }
}

/// Combined 5-layer runtime state input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RuntimeState {
    pub selection: SelectionState,
    pub validation: ValidationState,
    pub pointer: PointerState,
    pub focus: FocusState,
    pub availability: AvailabilityState,
}

impl RuntimeState {
    pub const IDLE: Self = Self {
        selection: SelectionState::Unselected,
        validation: ValidationState::Valid,
        pointer: PointerState::Rest,
        focus: FocusState::Unfocused,
        availability: AvailabilityState::Enabled,
    };
}

// ─── Resolved palette structures ─────────────────────────────────────────────

/// 10 baseline colours per `(mode, surface)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceBaselines {
    pub surface_bg: Rgba8,
    pub primary_ink: Rgba8,
    pub secondary_ink: Rgba8,
    pub muted_ink: Rgba8,
    pub decorative_rule: Rgba8,
    pub control_border: Rgba8,
    pub focus_ring_color: Rgba8,
    pub selection_bg: Rgba8,
    pub selection_ink: Rgba8,
    pub selection_indicator: Rgba8,
}

/// 6 idle colours per `(mode, surface, tone)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToneIdle {
    pub subtle_bg: Rgba8,
    pub subtle_border: Rgba8,
    pub fg: Rgba8,
    pub outline_border: Rgba8,
    pub solid_bg: Rgba8,
    pub on_solid: Rgba8,
}

/// 10 interaction/state colours per `(mode, surface, tone)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToneStates {
    pub hover_subtle_bg: Rgba8,
    pub active_subtle_bg: Rgba8,
    pub hover_fg: Rgba8,
    pub active_fg: Rgba8,
    pub focus_border: Rgba8,
    pub hover_solid_bg: Rgba8,
    pub active_solid_bg: Rgba8,
    pub disabled_bg: Rgba8,
    pub disabled_fg: Rgba8,
    pub disabled_border: Rgba8,
}

/// Accent palette slots per `(mode, surface)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAccent {
    pub fg: Rgba8,
    pub on_solid: Rgba8,
    pub subtle_bg: Rgba8,
    pub solid_bg: Rgba8,
    pub outline_border: Rgba8,
    pub graphical: Rgba8,
}

/// 8 code syntax tokens per mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCodeSyntax {
    pub bg: Rgba8,
    pub fg: Rgba8,
    pub comment: Rgba8,
    pub keyword: Rgba8,
    pub string: Rgba8,
    pub type_name: Rgba8,
    pub number: Rgba8,
    pub punctuation: Rgba8,
}

/// Total 7-tone keyed lookup table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToneTable<T> {
    pub default: T,
    pub subdued: T,
    pub brand: T,
    pub success: T,
    pub warning: T,
    pub critical: T,
    pub info: T,
}

impl<T> ToneTable<T> {
    pub fn get(&self, tone: ToneVariant) -> &T {
        match tone {
            ToneVariant::Default => &self.default,
            ToneVariant::Subdued => &self.subdued,
            ToneVariant::Brand => &self.brand,
            ToneVariant::Success => &self.success,
            ToneVariant::Warning => &self.warning,
            ToneVariant::Critical => &self.critical,
            ToneVariant::Info => &self.info,
        }
    }
}

/// Total 5-surface keyed lookup table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceTable<T> {
    pub canvas: T,
    pub region: T,
    pub sunken: T,
    pub chrome: T,
    pub overlay: T,
}

impl<T> SurfaceTable<T> {
    pub fn get(&self, surface: ConcreteSurface) -> &T {
        match surface {
            ConcreteSurface::Canvas => &self.canvas,
            ConcreteSurface::Region => &self.region,
            ConcreteSurface::Sunken => &self.sunken,
            ConcreteSurface::Chrome => &self.chrome,
            ConcreteSurface::Overlay => &self.overlay,
        }
    }
}

/// Full palette for one `(ThemeMode, ConcreteSurface)` slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfacePalette {
    pub polarity: SurfacePolarity,
    pub baselines: SurfaceBaselines,
    pub tones: ToneTable<ResolvedToneIdle>,
    pub states: ToneTable<ResolvedToneStates>,
    pub accent: ResolvedAccent,
}

/// Mode-invariant scale, geometry, and chart palette tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedScaleTokens {
    pub spacing: BTreeMap<String, String>,
    pub radius: BTreeMap<String, String>,
    pub font_scale: BTreeMap<String, String>,
    pub font_weight: BTreeMap<String, f64>,
    pub line_height: BTreeMap<String, f64>,
    pub border_width: String,
    pub focus_ring_width: String,
    pub focus_ring_offset: String,
    pub button_pad_x: String,
    pub button_pad_y: String,
    pub font_sans: String,
    pub font_mono: String,
    pub font_display: String,
    pub chart_series: Vec<Rgba8>,
    pub chart_positive: Rgba8,
    pub chart_negative: Rgba8,
    pub chart_neutral: Rgba8,
}

/// Semantic rule mapping a landmark `BoxRole` onto a concrete structural surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxSurfaceRule {
    pub box_role: BoxRole,
    pub surface: ConcreteSurface,
}

/// Rule lowering `Appearance::Auto` based on `(node_kind, box_role, tone, concrete_surface)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAppearanceRule {
    pub node_kind: Option<String>,
    pub box_role: Option<BoxRole>,
    pub tone: Option<ToneVariant>,
    pub surface: Option<ConcreteSurface>,
    pub appearance: ConcreteAppearance,
}

/// Explicit token override pinned for a matching node kind / slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentStyleOverride {
    pub node_kind: String,
    pub mode: Option<ThemeMode>,
    pub surface: Option<ConcreteSurface>,
    pub tone: Option<ToneVariant>,
    pub appearance: Option<ConcreteAppearance>,
    pub fill: Option<Rgba8>,
    pub ink: Option<Rgba8>,
    pub border: Option<Rgba8>,
    pub icon_ink: Option<Rgba8>,
}

/// Numeric typography metrics extracted from optional `typography` section.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTypographyRole {
    pub role: String,
    pub font_size_rem: f64,
    pub font_weight: f64,
    pub line_height: f64,
    pub tracking_em: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTypography {
    pub base_size_px: f64,
    pub scale_ratio: f64,
    pub roles: BTreeMap<String, ResolvedTypographyRole>,
}

/// Numeric spatial metrics extracted from optional `spatial` section.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSpatial {
    pub corner_radius_px: f64,
    pub border_weight_px: f64,
    pub density: String,
    pub separation: String,
}

/// Theme metadata block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeMeta {
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
}

/// Compiled §21.1 resolved theme artefact for zero-math O(1) lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTheme {
    pub meta: ThemeMeta,
    pub design_language_id: String,
    pub design_language_version: String,
    pub chromatic_distribution: String,
    pub tonal_depth: f64,
    pub light: SurfaceTable<SurfacePalette>,
    pub dark: SurfaceTable<SurfacePalette>,
    pub scale: ResolvedScaleTokens,
    pub light_code_syntax: Option<ResolvedCodeSyntax>,
    pub dark_code_syntax: Option<ResolvedCodeSyntax>,
    pub legacy_hover_borders: ToneTable<Rgba8>,
    pub legacy_active_borders: ToneTable<Rgba8>,
    pub sequential_ramp: Vec<Rgba8>,
    pub diverging_ramp: Vec<Rgba8>,
    pub ramp_label: Rgba8,
    pub button_font_size: String,
    pub focus_ring_style: String,
    pub tab_padding_y: String,
    pub tab_padding_x: String,
    pub tab_indicator_height: String,
    pub breakpoints: BTreeMap<String, String>,
    pub box_surface_rules: Vec<BoxSurfaceRule>,
    pub appearance_rules: Vec<AutoAppearanceRule>,
    pub default_appearance: ConcreteAppearance,
    pub component_overrides: Vec<ComponentStyleOverride>,
    pub typography: Option<ResolvedTypography>,
    pub spatial: Option<ResolvedSpatial>,
}

/// Resolved idle element colours (§4.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedElementStyle {
    pub concrete_surface: ConcreteSurface,
    pub concrete_appearance: ConcreteAppearance,
    pub polarity: SurfacePolarity,
    pub fill: ResolvedPaint,
    pub ink: Rgba8,
    pub border: ResolvedPaint,
    pub icon_ink: Rgba8,
}

/// Resolved 5-layer runtime element style (§4.3 + §4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStateStyle {
    pub concrete_surface: ConcreteSurface,
    pub concrete_appearance: ConcreteAppearance,
    pub polarity: SurfacePolarity,
    pub surface_bg: Rgba8,
    pub decorative_rule: Rgba8,
    pub fill: ResolvedPaint,
    pub ink: Rgba8,
    pub border: ResolvedPaint,
    pub icon_ink: Rgba8,
    pub focus_ring: Option<Rgba8>,
    pub selection_indicator: Option<Rgba8>,
}

// ─── Lookup & 5-layer resolution algorithms ──────────────────────────────────

impl ResolvedTheme {
    /// Bounded decode from JSON text under `WIRE_FORMAT.md` §21.1 limits.
    pub fn try_decode(json: &str) -> Result<Self, DecodeError> {
        if let Some(e) = document_bytes_error(json) {
            return Err(e);
        }
        let root = crate::canonical::parse(json).map_err(|e| parse_failure(&e))?;
        Self::from_json(&root)
    }

    /// Bounded decode returning `None` on refusal.
    pub fn decode(json: &str) -> Option<Self> {
        Self::try_decode(json).ok()
    }

    /// Direct O(1) lookup of a `(mode, concrete_surface)` palette.
    pub fn surface_palette(&self, mode: ThemeMode, surface: ConcreteSurface) -> &SurfacePalette {
        match mode {
            ThemeMode::Light => self.light.get(surface),
            ThemeMode::Dark => self.dark.get(surface),
        }
    }

    /// Direct lookup of the active mode's optional code syntax palette.
    pub fn code_syntax(&self, mode: ThemeMode) -> Option<&ResolvedCodeSyntax> {
        match mode {
            ThemeMode::Light => self.light_code_syntax.as_ref(),
            ThemeMode::Dark => self.dark_code_syntax.as_ref(),
        }
    }

    /// Resolve a node's concrete structural surface given `parent_surface`
    /// (§4.3 step 1). Explicit non-`Auto` surface wins; `"modal"` becomes
    /// `Overlay`; `"box"` consults `box_surface_rules` by `BoxRole`; everything
    /// else inherits `parent_surface`.
    pub fn resolve_concrete_surface(
        &self,
        parent_surface: ConcreteSurface,
        node_kind: &str,
        box_role: Option<BoxRole>,
        requested_surface: SurfaceRole,
    ) -> ConcreteSurface {
        if let Some(explicit) = ConcreteSurface::from_wire(requested_surface) {
            return explicit;
        }
        let kind_norm = node_kind.trim().to_ascii_lowercase();
        if kind_norm == "modal" {
            return ConcreteSurface::Overlay;
        }
        if kind_norm == "box"
            && let Some(role) = box_role
        {
            for rule in &self.box_surface_rules {
                if rule.box_role == role {
                    return rule.surface;
                }
            }
        }
        parent_surface
    }

    /// Resolve a node's concrete appearance given `(node_kind, box_role, tone,
    /// concrete_surface)` (§4.3 step 2).
    pub fn resolve_concrete_appearance(
        &self,
        node_kind: &str,
        box_role: Option<BoxRole>,
        tone: ToneVariant,
        concrete_surface: ConcreteSurface,
        requested_appearance: Appearance,
    ) -> ConcreteAppearance {
        if let Some(explicit) = ConcreteAppearance::from_wire(requested_appearance) {
            return explicit;
        }
        let kind_norm = node_kind.trim().to_ascii_lowercase();
        for rule in &self.appearance_rules {
            let kind_ok = match rule.node_kind.as_deref() {
                None | Some("*") => true,
                Some(k) => k.trim().to_ascii_lowercase() == kind_norm,
            };
            let role_ok = rule
                .box_role
                .is_none_or(|expected| box_role == Some(expected));
            let tone_ok = rule.tone.is_none_or(|expected| expected == tone);
            let surface_ok = rule
                .surface
                .is_none_or(|expected| expected == concrete_surface);
            if kind_ok && role_ok && tone_ok && surface_ok {
                return rule.appearance;
            }
        }
        self.default_appearance
    }

    /// Resolve idle `{Fill, Ink, Border, IconInk}` for a semantic node (§4.3).
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_element_style(
        &self,
        mode: ThemeMode,
        parent_surface: ConcreteSurface,
        node_kind: &str,
        box_role: Option<BoxRole>,
        tone: ToneVariant,
        requested_appearance: Appearance,
        requested_surface: SurfaceRole,
    ) -> ResolvedElementStyle {
        let concrete_surface =
            self.resolve_concrete_surface(parent_surface, node_kind, box_role, requested_surface);
        let concrete_appearance = self.resolve_concrete_appearance(
            node_kind,
            box_role,
            tone,
            concrete_surface,
            requested_appearance,
        );
        let palette = self.surface_palette(mode, concrete_surface);
        let tone_idle = palette.tones.get(tone);

        let (base_fill, base_border, base_ink, base_icon) = match concrete_appearance {
            ConcreteAppearance::Plain => (
                ResolvedPaint::Transparent,
                ResolvedPaint::Transparent,
                tone_idle.fg,
                tone_idle.fg,
            ),
            ConcreteAppearance::Subtle => (
                ResolvedPaint::Solid(tone_idle.subtle_bg),
                ResolvedPaint::Solid(tone_idle.subtle_border),
                tone_idle.fg,
                tone_idle.fg,
            ),
            ConcreteAppearance::Outline => (
                ResolvedPaint::Transparent,
                ResolvedPaint::Solid(tone_idle.outline_border),
                tone_idle.fg,
                tone_idle.fg,
            ),
            ConcreteAppearance::Solid => (
                ResolvedPaint::Solid(tone_idle.solid_bg),
                ResolvedPaint::Solid(tone_idle.solid_bg),
                tone_idle.on_solid,
                tone_idle.on_solid,
            ),
        };

        let kind_norm = node_kind.trim().to_ascii_lowercase();
        let matching_override = self.component_overrides.iter().find(|ov| {
            ov.node_kind.trim().to_ascii_lowercase() == kind_norm
                && ov.mode.is_none_or(|m| m == mode)
                && ov.surface.is_none_or(|s| s == concrete_surface)
                && ov.tone.is_none_or(|t| t == tone)
                && ov.appearance.is_none_or(|a| a == concrete_appearance)
        });

        match matching_override {
            None => ResolvedElementStyle {
                concrete_surface,
                concrete_appearance,
                polarity: palette.polarity,
                fill: base_fill,
                ink: base_ink,
                border: base_border,
                icon_ink: base_icon,
            },
            Some(ov) => ResolvedElementStyle {
                concrete_surface,
                concrete_appearance,
                polarity: palette.polarity,
                fill: ov.fill.map_or(base_fill, ResolvedPaint::Solid),
                ink: ov.ink.unwrap_or(base_ink),
                border: ov.border.map_or(base_border, ResolvedPaint::Solid),
                icon_ink: ov.icon_ink.or(ov.ink).unwrap_or(base_icon),
            },
        }
    }

    /// Resolve element style plus the 5-layer runtime state cascade (§4.4):
    /// `Selection < Validation < Pointer < Focus < Availability`.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_state_style(
        &self,
        mode: ThemeMode,
        parent_surface: ConcreteSurface,
        node_kind: &str,
        box_role: Option<BoxRole>,
        tone: ToneVariant,
        requested_appearance: Appearance,
        requested_surface: SurfaceRole,
        runtime: RuntimeState,
    ) -> ResolvedStateStyle {
        let base = self.resolve_element_style(
            mode,
            parent_surface,
            node_kind,
            box_role,
            tone,
            requested_appearance,
            requested_surface,
        );
        let palette = self.surface_palette(mode, base.concrete_surface);
        let baselines = &palette.baselines;
        let tone_idle = palette.tones.get(tone);
        let tone_states = palette.states.get(tone);
        let critical_idle = palette.tones.get(ToneVariant::Critical);

        let mut fill = base.fill;
        let mut ink = base.ink;
        let mut border = base.border;
        let mut icon_ink = base.icon_ink;
        let mut selection_indicator = None;
        let mut focus_ring = None;

        // Layer 1: Selection (always marks active/selected items cleanly)
        if runtime.selection != SelectionState::Unselected {
            fill = ResolvedPaint::Solid(baselines.selection_bg);
            ink = baselines.selection_ink;
            icon_ink = baselines.selection_ink;
            selection_indicator = Some(baselines.selection_indicator);
            if base.concrete_appearance != ConcreteAppearance::Plain {
                border = ResolvedPaint::Solid(baselines.selection_indicator);
            }
        }

        // Layer 2: Validation (invalid error ring & subtle critical fill for unselected)
        if runtime.validation == ValidationState::Invalid {
            border = ResolvedPaint::Solid(critical_idle.outline_border);
            if runtime.selection == SelectionState::Unselected {
                if base.concrete_appearance != ConcreteAppearance::Plain {
                    fill = ResolvedPaint::Solid(critical_idle.subtle_bg);
                }
                ink = critical_idle.fg;
                icon_ink = critical_idle.fg;
            }
        }

        // Layer 3: Pointer (only when enabled; preserves Selected & Invalid colours)
        if runtime.availability == AvailabilityState::Enabled
            && runtime.pointer != PointerState::Rest
            && runtime.selection == SelectionState::Unselected
            && runtime.validation == ValidationState::Valid
        {
            match (base.concrete_appearance, runtime.pointer) {
                (ConcreteAppearance::Plain, PointerState::Hover) => {
                    fill = ResolvedPaint::Solid(tone_states.hover_subtle_bg);
                    ink = tone_states.hover_fg;
                    icon_ink = tone_states.hover_fg;
                }
                (ConcreteAppearance::Plain, PointerState::Pressed) => {
                    fill = ResolvedPaint::Solid(tone_states.active_subtle_bg);
                    ink = tone_states.active_fg;
                    icon_ink = tone_states.active_fg;
                }
                (ConcreteAppearance::Subtle | ConcreteAppearance::Outline, PointerState::Hover) => {
                    fill = ResolvedPaint::Solid(tone_states.hover_subtle_bg);
                    border = ResolvedPaint::Solid(tone_states.hover_fg);
                    ink = tone_states.hover_fg;
                    icon_ink = tone_states.hover_fg;
                }
                (
                    ConcreteAppearance::Subtle | ConcreteAppearance::Outline,
                    PointerState::Pressed,
                ) => {
                    fill = ResolvedPaint::Solid(tone_states.active_subtle_bg);
                    border = ResolvedPaint::Solid(tone_states.active_fg);
                    ink = tone_states.active_fg;
                    icon_ink = tone_states.active_fg;
                }
                (ConcreteAppearance::Solid, PointerState::Hover) => {
                    fill = ResolvedPaint::Solid(tone_states.hover_solid_bg);
                    border = ResolvedPaint::Solid(tone_states.hover_solid_bg);
                    ink = tone_idle.on_solid;
                    icon_ink = tone_idle.on_solid;
                }
                (ConcreteAppearance::Solid, PointerState::Pressed) => {
                    fill = ResolvedPaint::Solid(tone_states.active_solid_bg);
                    border = ResolvedPaint::Solid(tone_states.active_solid_bg);
                    ink = tone_idle.on_solid;
                    icon_ink = tone_idle.on_solid;
                }
                (_, PointerState::Rest) => {}
            }
        }

        // Layer 4: Focus (orthogonal ring overlay; suppressed when disabled)
        if runtime.availability == AvailabilityState::Enabled
            && runtime.focus == FocusState::FocusVisible
        {
            focus_ring = Some(baselines.focus_ring_color);
        }

        // Layer 5: Availability (disabled suppresses focus ring; preserves Selected indicator)
        if runtime.availability == AvailabilityState::Disabled {
            focus_ring = None;
            if runtime.selection == SelectionState::Unselected {
                ink = tone_states.disabled_fg;
                icon_ink = tone_states.disabled_fg;
                if base.concrete_appearance != ConcreteAppearance::Plain {
                    fill = ResolvedPaint::Solid(tone_states.disabled_bg);
                    border = ResolvedPaint::Solid(tone_states.disabled_border);
                }
            }
        }

        ResolvedStateStyle {
            concrete_surface: base.concrete_surface,
            concrete_appearance: base.concrete_appearance,
            polarity: base.polarity,
            surface_bg: baselines.surface_bg,
            decorative_rule: baselines.decorative_rule,
            fill,
            ink,
            border,
            icon_ink,
            focus_ring,
            selection_indicator,
        }
    }

    /// Convenience helper resolving a wire [`Node`] against `parent_surface`
    /// and returning `(style, next_child_surface)`.
    pub fn resolve_node_style(
        &self,
        mode: ThemeMode,
        parent_surface: ConcreteSurface,
        node: &Node,
        runtime: RuntimeState,
    ) -> (ResolvedStateStyle, ConcreteSurface) {
        let box_role = match &node.kind {
            NodeKind::Box(b) => Some(b.role),
            _ => None,
        };
        let resolved = self.resolve_state_style(
            mode,
            parent_surface,
            node.kind.type_name(),
            box_role,
            node.style.tone,
            node.style.appearance,
            node.style.surface,
            runtime,
        );
        let next_surface = resolved.concrete_surface;
        (resolved, next_surface)
    }

    /// Convert a decoded JSON [`JVal`] into [`ResolvedTheme`].
    pub fn from_json(root: &JVal) -> Result<Self, DecodeError> {
        let obj = as_obj("$", root)?;
        if let Some(ty) = obj_get(obj, "$type") {
            let s = as_str("$.$type", ty)?;
            if s != "ResolvedTheme" {
                return Err(err(
                    DecodeErrorCode::WrongType,
                    "$.$type",
                    format!("expected '$type' = 'ResolvedTheme', got '{s}'"),
                    Some("\"ResolvedTheme\""),
                ));
            }
        }

        let meta = match obj_get(obj, "meta") {
            Some(v) => decode_meta("$.meta", v)?,
            None => ThemeMeta::default(),
        };

        let design_language_id = req_non_empty_str("$", "designLanguageId", obj)?;
        let design_language_version =
            opt_str("$", "designLanguageVersion", obj)?.unwrap_or_else(|| "1.0.0".to_string());
        let chromatic_distribution =
            opt_str("$", "chromaticDistribution", obj)?.unwrap_or_else(|| "Balanced".to_string());
        let tonal_depth = match obj_get(obj, "tonalDepth") {
            Some(v) => as_f64("$.tonalDepth", v)?,
            None => 0.5,
        };

        let light = decode_surface_table("$.light", req_field("$", "light", obj)?, decode_palette)?;
        let dark = decode_surface_table("$.dark", req_field("$", "dark", obj)?, decode_palette)?;
        let scale = decode_scale("$.scale", req_field("$", "scale", obj)?)?;

        let light_code_syntax = match obj_get(obj, "lightCodeSyntax") {
            Some(v) => Some(decode_code_syntax("$.lightCodeSyntax", v)?),
            None => None,
        };
        let dark_code_syntax = match obj_get(obj, "darkCodeSyntax") {
            Some(v) => Some(decode_code_syntax("$.darkCodeSyntax", v)?),
            None => None,
        };

        let legacy_hover_borders = decode_tone_table(
            "$.legacyHoverBorders",
            req_field("$", "legacyHoverBorders", obj)?,
            decode_hex,
        )?;
        let legacy_active_borders = decode_tone_table(
            "$.legacyActiveBorders",
            req_field("$", "legacyActiveBorders", obj)?,
            decode_hex,
        )?;

        let sequential_ramp = decode_hex_array(
            "$.sequentialRampHex",
            req_field("$", "sequentialRampHex", obj)?,
        )?;
        let diverging_ramp = decode_hex_array(
            "$.divergingRampHex",
            req_field("$", "divergingRampHex", obj)?,
        )?;
        let ramp_label = decode_hex("$.rampLabelHex", req_field("$", "rampLabelHex", obj)?)?;

        let button_font_size =
            opt_str("$", "buttonFontSize", obj)?.unwrap_or_else(|| "14px".to_string());
        let focus_ring_style =
            opt_str("$", "focusRingStyle", obj)?.unwrap_or_else(|| "solid".to_string());
        let tab_padding_y = opt_str("$", "tabPaddingY", obj)?.unwrap_or_else(|| "8px".to_string());
        let tab_padding_x = opt_str("$", "tabPaddingX", obj)?.unwrap_or_else(|| "16px".to_string());
        let tab_indicator_height =
            opt_str("$", "tabIndicatorHeight", obj)?.unwrap_or_else(|| "2px".to_string());

        let breakpoints = match obj_get(obj, "breakpoints") {
            Some(v) => decode_str_map("$.breakpoints", v)?,
            None => BTreeMap::from([
                ("sm".to_string(), "640px".to_string()),
                ("md".to_string(), "768px".to_string()),
                ("lg".to_string(), "1024px".to_string()),
            ]),
        };

        let box_surface_rules = match obj_get(obj, "boxSurfaceRules") {
            Some(v) => decode_array("$.boxSurfaceRules", v, decode_box_surface_rule)?,
            None => Vec::new(),
        };
        let appearance_rules = match obj_get(obj, "appearanceRules") {
            Some(v) => decode_array("$.appearanceRules", v, decode_auto_appearance_rule)?,
            None => Vec::new(),
        };
        let default_appearance = match obj_get(obj, "defaultAppearance") {
            Some(v) => decode_concrete_appearance("$.defaultAppearance", v)?,
            None => ConcreteAppearance::Plain,
        };
        let component_overrides = match obj_get(obj, "componentOverrides") {
            Some(v) => decode_array("$.componentOverrides", v, decode_component_override)?,
            None => Vec::new(),
        };

        let typography = match obj_get(obj, "typography") {
            Some(v) => Some(decode_typography("$.typography", v)?),
            None => None,
        };
        let spatial = match obj_get(obj, "spatial") {
            Some(v) => Some(decode_spatial("$.spatial", v)?),
            None => None,
        };

        Ok(Self {
            meta,
            design_language_id,
            design_language_version,
            chromatic_distribution,
            tonal_depth,
            light,
            dark,
            scale,
            light_code_syntax,
            dark_code_syntax,
            legacy_hover_borders,
            legacy_active_borders,
            sequential_ramp,
            diverging_ramp,
            ramp_label,
            button_font_size,
            focus_ring_style,
            tab_padding_y,
            tab_padding_x,
            tab_indicator_height,
            breakpoints,
            box_surface_rules,
            appearance_rules,
            default_appearance,
            component_overrides,
            typography,
            spatial,
        })
    }
}

// ─── Private JSON decoding helpers ───────────────────────────────────────────

type Fields<'a> = &'a [(String, JVal)];

fn err(
    code: DecodeErrorCode,
    path: impl Into<String>,
    message: impl Into<String>,
    expected_shape: Option<&str>,
) -> DecodeError {
    DecodeError {
        code,
        path: path.into(),
        message: message.into(),
        expected_shape: expected_shape.map(ToOwned::to_owned),
    }
}

fn child_path(parent: &str, key: &str) -> String {
    format!("{parent}.{key}")
}

fn index_path(parent: &str, idx: usize) -> String {
    format!("{parent}[{idx}]")
}

fn obj_get<'a>(fields: Fields<'a>, key: &str) -> Option<&'a JVal> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn req_field<'a>(path: &str, key: &str, fields: Fields<'a>) -> Result<&'a JVal, DecodeError> {
    obj_get(fields, key).ok_or_else(|| {
        err(
            DecodeErrorCode::MissingField,
            child_path(path, key),
            format!("missing required field '{key}'"),
            None,
        )
    })
}

fn as_obj<'a>(path: &str, v: &'a JVal) -> Result<Fields<'a>, DecodeError> {
    match v {
        JVal::Obj(f) => Ok(f.as_slice()),
        _ => Err(err(
            DecodeErrorCode::WrongType,
            path,
            "expected JSON object",
            Some("object"),
        )),
    }
}

fn as_arr<'a>(path: &str, v: &'a JVal) -> Result<&'a [JVal], DecodeError> {
    match v {
        JVal::Arr(items) => Ok(items.as_slice()),
        _ => Err(err(
            DecodeErrorCode::WrongType,
            path,
            "expected JSON array",
            Some("array"),
        )),
    }
}

fn as_str<'a>(path: &str, v: &'a JVal) -> Result<&'a str, DecodeError> {
    match v {
        JVal::Str(s) => Ok(s.as_str()),
        _ => Err(err(
            DecodeErrorCode::WrongType,
            path,
            "expected JSON string",
            Some("string"),
        )),
    }
}

fn as_f64(path: &str, v: &JVal) -> Result<f64, DecodeError> {
    match v {
        JVal::Num(n) if n.is_finite() => Ok(*n),
        JVal::Num(_) => Err(err(
            DecodeErrorCode::WrongType,
            path,
            "expected finite JSON number",
            Some("number"),
        )),
        _ => Err(err(
            DecodeErrorCode::WrongType,
            path,
            "expected JSON number",
            Some("number"),
        )),
    }
}

fn req_str(path: &str, key: &str, fields: Fields<'_>) -> Result<String, DecodeError> {
    let f = req_field(path, key, fields)?;
    Ok(as_str(&child_path(path, key), f)?.to_string())
}

fn req_non_empty_str(path: &str, key: &str, fields: Fields<'_>) -> Result<String, DecodeError> {
    let cp = child_path(path, key);
    let s = as_str(&cp, req_field(path, key, fields)?)?;
    if s.trim().is_empty() {
        return Err(err(
            DecodeErrorCode::WrongType,
            cp,
            format!("'{key}' must be non-empty"),
            Some("non-empty string"),
        ));
    }
    Ok(s.to_string())
}

fn opt_str(path: &str, key: &str, fields: Fields<'_>) -> Result<Option<String>, DecodeError> {
    match obj_get(fields, key) {
        None | Some(JVal::Null) => Ok(None),
        Some(v) => Ok(Some(as_str(&child_path(path, key), v)?.to_string())),
    }
}

fn opt_non_empty_str(
    path: &str,
    key: &str,
    fields: Fields<'_>,
) -> Result<Option<String>, DecodeError> {
    match obj_get(fields, key) {
        None | Some(JVal::Null) => Ok(None),
        Some(v) => {
            let cp = child_path(path, key);
            let s = as_str(&cp, v)?;
            if s.trim().is_empty() {
                return Err(err(
                    DecodeErrorCode::WrongType,
                    cp,
                    format!("'{key}' must be non-empty when present"),
                    Some("non-empty string"),
                ));
            }
            Ok(Some(s.to_string()))
        }
    }
}

fn decode_hex(path: &str, v: &JVal) -> Result<Rgba8, DecodeError> {
    let s = as_str(path, v)?;
    Rgba8::parse_hex(s).ok_or_else(|| {
        err(
            DecodeErrorCode::WrongType,
            path,
            format!("expected #rrggbb or #rrggbbaa hex colour, got '{s}'"),
            Some("#rrggbb"),
        )
    })
}

fn req_hex(path: &str, key: &str, fields: Fields<'_>) -> Result<Rgba8, DecodeError> {
    let cp = child_path(path, key);
    decode_hex(&cp, req_field(path, key, fields)?)
}

fn opt_hex(path: &str, key: &str, fields: Fields<'_>) -> Result<Option<Rgba8>, DecodeError> {
    match obj_get(fields, key) {
        None | Some(JVal::Null) => Ok(None),
        Some(v) => Ok(Some(decode_hex(&child_path(path, key), v)?)),
    }
}

fn decode_hex_array(path: &str, v: &JVal) -> Result<Vec<Rgba8>, DecodeError> {
    let items = as_arr(path, v)?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        out.push(decode_hex(&index_path(path, idx), item)?);
    }
    Ok(out)
}

fn decode_array<T>(
    path: &str,
    v: &JVal,
    elem: impl Fn(&str, &JVal) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let items = as_arr(path, v)?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        out.push(elem(&index_path(path, idx), item)?);
    }
    Ok(out)
}

fn decode_str_map(path: &str, v: &JVal) -> Result<BTreeMap<String, String>, DecodeError> {
    let fields = as_obj(path, v)?;
    let mut map = BTreeMap::new();
    for (k, val) in fields {
        let s = as_str(&child_path(path, k), val)?;
        map.insert(k.clone(), s.to_string());
    }
    Ok(map)
}

fn decode_f64_map(path: &str, v: &JVal) -> Result<BTreeMap<String, f64>, DecodeError> {
    let fields = as_obj(path, v)?;
    let mut map = BTreeMap::new();
    for (k, val) in fields {
        let n = as_f64(&child_path(path, k), val)?;
        map.insert(k.clone(), n);
    }
    Ok(map)
}

fn decode_meta(path: &str, v: &JVal) -> Result<ThemeMeta, DecodeError> {
    let fields = as_obj(path, v)?;
    Ok(ThemeMeta {
        name: opt_str(path, "name", fields)?,
        version: opt_str(path, "version", fields)?,
        description: opt_str(path, "description", fields)?,
    })
}

fn decode_surface_table<T>(
    path: &str,
    v: &JVal,
    decode_val: impl Fn(&str, &JVal) -> Result<T, DecodeError>,
) -> Result<SurfaceTable<T>, DecodeError> {
    let fields = as_obj(path, v)?;
    Ok(SurfaceTable {
        canvas: decode_val(
            &child_path(path, "canvas"),
            req_field(path, "canvas", fields)?,
        )?,
        region: decode_val(
            &child_path(path, "region"),
            req_field(path, "region", fields)?,
        )?,
        sunken: decode_val(
            &child_path(path, "sunken"),
            req_field(path, "sunken", fields)?,
        )?,
        chrome: decode_val(
            &child_path(path, "chrome"),
            req_field(path, "chrome", fields)?,
        )?,
        overlay: decode_val(
            &child_path(path, "overlay"),
            req_field(path, "overlay", fields)?,
        )?,
    })
}

fn decode_tone_table<T>(
    path: &str,
    v: &JVal,
    decode_val: impl Fn(&str, &JVal) -> Result<T, DecodeError>,
) -> Result<ToneTable<T>, DecodeError> {
    let fields = as_obj(path, v)?;
    Ok(ToneTable {
        default: decode_val(
            &child_path(path, "default"),
            req_field(path, "default", fields)?,
        )?,
        subdued: decode_val(
            &child_path(path, "subdued"),
            req_field(path, "subdued", fields)?,
        )?,
        brand: decode_val(
            &child_path(path, "brand"),
            req_field(path, "brand", fields)?,
        )?,
        success: decode_val(
            &child_path(path, "success"),
            req_field(path, "success", fields)?,
        )?,
        warning: decode_val(
            &child_path(path, "warning"),
            req_field(path, "warning", fields)?,
        )?,
        critical: decode_val(
            &child_path(path, "critical"),
            req_field(path, "critical", fields)?,
        )?,
        info: decode_val(&child_path(path, "info"), req_field(path, "info", fields)?)?,
    })
}

fn decode_palette(path: &str, v: &JVal) -> Result<SurfacePalette, DecodeError> {
    let fields = as_obj(path, v)?;
    let polarity = match obj_get(fields, "polarity") {
        None => SurfacePolarity::LightSurface,
        Some(pv) => {
            let s = as_str(&child_path(path, "polarity"), pv)?;
            SurfacePolarity::try_parse(s).ok_or_else(|| {
                err(
                    DecodeErrorCode::UnknownDuCase,
                    child_path(path, "polarity"),
                    format!("unknown SurfacePolarity '{s}'"),
                    Some("LightSurface | DarkSurface"),
                )
            })?
        }
    };
    let baselines = decode_baselines(
        &child_path(path, "baselines"),
        req_field(path, "baselines", fields)?,
    )?;
    let tones = decode_tone_table(
        &child_path(path, "tones"),
        req_field(path, "tones", fields)?,
        decode_tone_idle,
    )?;
    let states = decode_tone_table(
        &child_path(path, "states"),
        req_field(path, "states", fields)?,
        decode_tone_states,
    )?;
    let accent = match obj_get(fields, "accent") {
        Some(av) => decode_accent(&child_path(path, "accent"), av)?,
        None => ResolvedAccent {
            fg: tones.brand.fg,
            on_solid: tones.brand.on_solid,
            subtle_bg: tones.brand.subtle_bg,
            solid_bg: tones.brand.solid_bg,
            outline_border: tones.brand.outline_border,
            graphical: tones.brand.solid_bg,
        },
    };
    Ok(SurfacePalette {
        polarity,
        baselines,
        tones,
        states,
        accent,
    })
}

fn decode_baselines(path: &str, v: &JVal) -> Result<SurfaceBaselines, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(SurfaceBaselines {
        surface_bg: req_hex(path, "surfaceBg", f)?,
        primary_ink: req_hex(path, "primaryInk", f)?,
        secondary_ink: req_hex(path, "secondaryInk", f)?,
        muted_ink: req_hex(path, "mutedInk", f)?,
        decorative_rule: req_hex(path, "decorativeRule", f)?,
        control_border: req_hex(path, "controlBorder", f)?,
        focus_ring_color: req_hex(path, "focusRingColor", f)?,
        selection_bg: req_hex(path, "selectionBg", f)?,
        selection_ink: req_hex(path, "selectionInk", f)?,
        selection_indicator: req_hex(path, "selectionIndicator", f)?,
    })
}

fn decode_tone_idle(path: &str, v: &JVal) -> Result<ResolvedToneIdle, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(ResolvedToneIdle {
        subtle_bg: req_hex(path, "subtleBg", f)?,
        subtle_border: req_hex(path, "subtleBorder", f)?,
        fg: req_hex(path, "fg", f)?,
        outline_border: req_hex(path, "outlineBorder", f)?,
        solid_bg: req_hex(path, "solidBg", f)?,
        on_solid: req_hex(path, "onSolid", f)?,
    })
}

fn decode_tone_states(path: &str, v: &JVal) -> Result<ResolvedToneStates, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(ResolvedToneStates {
        hover_subtle_bg: req_hex(path, "hoverSubtleBg", f)?,
        active_subtle_bg: req_hex(path, "activeSubtleBg", f)?,
        hover_fg: req_hex(path, "hoverFg", f)?,
        active_fg: req_hex(path, "activeFg", f)?,
        focus_border: req_hex(path, "focusBorder", f)?,
        hover_solid_bg: req_hex(path, "hoverSolidBg", f)?,
        active_solid_bg: req_hex(path, "activeSolidBg", f)?,
        disabled_bg: req_hex(path, "disabledBg", f)?,
        disabled_fg: req_hex(path, "disabledFg", f)?,
        disabled_border: req_hex(path, "disabledBorder", f)?,
    })
}

fn decode_accent(path: &str, v: &JVal) -> Result<ResolvedAccent, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(ResolvedAccent {
        fg: req_hex(path, "fg", f)?,
        on_solid: req_hex(path, "onSolid", f)?,
        subtle_bg: req_hex(path, "subtleBg", f)?,
        solid_bg: req_hex(path, "solidBg", f)?,
        outline_border: req_hex(path, "outlineBorder", f)?,
        graphical: req_hex(path, "graphical", f)?,
    })
}

fn decode_code_syntax(path: &str, v: &JVal) -> Result<ResolvedCodeSyntax, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(ResolvedCodeSyntax {
        bg: req_hex(path, "bg", f)?,
        fg: req_hex(path, "fg", f)?,
        comment: req_hex(path, "comment", f)?,
        keyword: req_hex(path, "keyword", f)?,
        string: req_hex(path, "string", f)?,
        type_name: req_hex(path, "type", f)?,
        number: req_hex(path, "number", f)?,
        punctuation: req_hex(path, "punctuation", f)?,
    })
}

fn decode_scale(path: &str, v: &JVal) -> Result<ResolvedScaleTokens, DecodeError> {
    let f = as_obj(path, v)?;
    Ok(ResolvedScaleTokens {
        spacing: decode_str_map(&child_path(path, "spacing"), req_field(path, "spacing", f)?)?,
        radius: decode_str_map(&child_path(path, "radius"), req_field(path, "radius", f)?)?,
        font_scale: decode_str_map(
            &child_path(path, "fontScale"),
            req_field(path, "fontScale", f)?,
        )?,
        font_weight: decode_f64_map(
            &child_path(path, "fontWeight"),
            req_field(path, "fontWeight", f)?,
        )?,
        line_height: decode_f64_map(
            &child_path(path, "lineHeight"),
            req_field(path, "lineHeight", f)?,
        )?,
        border_width: req_str(path, "borderWidth", f)?,
        focus_ring_width: req_str(path, "focusRingWidth", f)?,
        focus_ring_offset: req_str(path, "focusRingOffset", f)?,
        button_pad_x: req_str(path, "buttonPadX", f)?,
        button_pad_y: req_str(path, "buttonPadY", f)?,
        font_sans: req_str(path, "fontSans", f)?,
        font_mono: req_str(path, "fontMono", f)?,
        font_display: req_str(path, "fontDisplay", f)?,
        chart_series: decode_hex_array(
            &child_path(path, "chartSeriesHex"),
            req_field(path, "chartSeriesHex", f)?,
        )?,
        chart_positive: req_hex(path, "chartPositiveHex", f)?,
        chart_negative: req_hex(path, "chartNegativeHex", f)?,
        chart_neutral: req_hex(path, "chartNeutralHex", f)?,
    })
}

fn decode_theme_mode(path: &str, v: &JVal) -> Result<ThemeMode, DecodeError> {
    let s = as_str(path, v)?;
    ThemeMode::try_parse(s).ok_or_else(|| {
        err(
            DecodeErrorCode::UnknownDuCase,
            path,
            format!("unknown ThemeMode '{s}'"),
            Some("Light | Dark"),
        )
    })
}

fn decode_concrete_surface(path: &str, v: &JVal) -> Result<ConcreteSurface, DecodeError> {
    let s = as_str(path, v)?;
    ConcreteSurface::try_parse(s).ok_or_else(|| {
        err(
            DecodeErrorCode::UnknownDuCase,
            path,
            format!("unknown ConcreteSurface '{s}'"),
            Some("Canvas | Region | Sunken | Chrome | Overlay"),
        )
    })
}

fn decode_concrete_appearance(path: &str, v: &JVal) -> Result<ConcreteAppearance, DecodeError> {
    let s = as_str(path, v)?;
    ConcreteAppearance::try_parse(s).ok_or_else(|| {
        err(
            DecodeErrorCode::UnknownDuCase,
            path,
            format!("unknown ConcreteAppearance '{s}'"),
            Some("Plain | Subtle | Outline | Solid"),
        )
    })
}

fn decode_box_role(path: &str, v: &JVal) -> Result<BoxRole, DecodeError> {
    let s = as_str(path, v)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "group" => Ok(BoxRole::Group),
        "section" => Ok(BoxRole::Section),
        "main" => Ok(BoxRole::Main),
        "navigation" => Ok(BoxRole::Navigation),
        "aside" => Ok(BoxRole::Aside),
        "header" => Ok(BoxRole::Header),
        "footer" => Ok(BoxRole::Footer),
        _ => Err(err(
            DecodeErrorCode::UnknownDuCase,
            path,
            format!("unknown BoxRole '{s}'"),
            Some("Group | Section | Main | Navigation | Aside | Header | Footer"),
        )),
    }
}

fn decode_tone_variant(path: &str, v: &JVal) -> Result<ToneVariant, DecodeError> {
    let s = as_str(path, v)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "default" => Ok(ToneVariant::Default),
        "subdued" => Ok(ToneVariant::Subdued),
        "brand" => Ok(ToneVariant::Brand),
        "success" => Ok(ToneVariant::Success),
        "warning" => Ok(ToneVariant::Warning),
        "critical" => Ok(ToneVariant::Critical),
        "info" => Ok(ToneVariant::Info),
        _ => Err(err(
            DecodeErrorCode::UnknownDuCase,
            path,
            format!("unknown ToneVariant '{s}'"),
            Some("Default | Subdued | Brand | Success | Warning | Critical | Info"),
        )),
    }
}

fn decode_box_surface_rule(path: &str, v: &JVal) -> Result<BoxSurfaceRule, DecodeError> {
    let f = as_obj(path, v)?;
    let box_role = decode_box_role(&child_path(path, "boxRole"), req_field(path, "boxRole", f)?)?;
    let surface =
        decode_concrete_surface(&child_path(path, "surface"), req_field(path, "surface", f)?)?;
    Ok(BoxSurfaceRule { box_role, surface })
}

fn decode_auto_appearance_rule(path: &str, v: &JVal) -> Result<AutoAppearanceRule, DecodeError> {
    let f = as_obj(path, v)?;
    let node_kind = opt_non_empty_str(path, "nodeKind", f)?;
    let box_role = match obj_get(f, "boxRole") {
        None | Some(JVal::Null) => None,
        Some(rv) => Some(decode_box_role(&child_path(path, "boxRole"), rv)?),
    };
    let tone = match obj_get(f, "tone") {
        None | Some(JVal::Null) => None,
        Some(tv) => Some(decode_tone_variant(&child_path(path, "tone"), tv)?),
    };
    let surface = match obj_get(f, "surface") {
        None | Some(JVal::Null) => None,
        Some(sv) => Some(decode_concrete_surface(&child_path(path, "surface"), sv)?),
    };
    let appearance = decode_concrete_appearance(
        &child_path(path, "appearance"),
        req_field(path, "appearance", f)?,
    )?;
    Ok(AutoAppearanceRule {
        node_kind,
        box_role,
        tone,
        surface,
        appearance,
    })
}

fn decode_component_override(path: &str, v: &JVal) -> Result<ComponentStyleOverride, DecodeError> {
    let f = as_obj(path, v)?;
    let node_kind = req_non_empty_str(path, "nodeKind", f)?;
    let mode = match obj_get(f, "mode") {
        None | Some(JVal::Null) => None,
        Some(mv) => Some(decode_theme_mode(&child_path(path, "mode"), mv)?),
    };
    let surface = match obj_get(f, "surface") {
        None | Some(JVal::Null) => None,
        Some(sv) => Some(decode_concrete_surface(&child_path(path, "surface"), sv)?),
    };
    let tone = match obj_get(f, "tone") {
        None | Some(JVal::Null) => None,
        Some(tv) => Some(decode_tone_variant(&child_path(path, "tone"), tv)?),
    };
    let appearance = match obj_get(f, "appearance") {
        None | Some(JVal::Null) => None,
        Some(av) => Some(decode_concrete_appearance(
            &child_path(path, "appearance"),
            av,
        )?),
    };
    let fill = opt_hex(path, "fillHex", f)?;
    let ink = opt_hex(path, "inkHex", f)?;
    let border = opt_hex(path, "borderHex", f)?;
    let icon_ink = opt_hex(path, "iconInkHex", f)?;
    Ok(ComponentStyleOverride {
        node_kind,
        mode,
        surface,
        tone,
        appearance,
        fill,
        ink,
        border,
        icon_ink,
    })
}

fn decode_typography(path: &str, v: &JVal) -> Result<ResolvedTypography, DecodeError> {
    let f = as_obj(path, v)?;
    let base_size_px = match obj_get(f, "baseSizePx") {
        Some(n) => as_f64(&child_path(path, "baseSizePx"), n)?,
        None => 14.0,
    };
    let scale_ratio = match obj_get(f, "scaleRatio") {
        Some(n) => as_f64(&child_path(path, "scaleRatio"), n)?,
        None => 1.2,
    };
    let mut roles = BTreeMap::new();
    if let Some(rv) = obj_get(f, "roles") {
        let rpath = child_path(path, "roles");
        for (idx, item) in as_arr(&rpath, rv)?.iter().enumerate() {
            let ipath = index_path(&rpath, idx);
            let rf = as_obj(&ipath, item)?;
            let role = req_non_empty_str(&ipath, "role", rf)?;
            let font_size_rem = match obj_get(rf, "fontSizeRem") {
                Some(n) => as_f64(&child_path(&ipath, "fontSizeRem"), n)?,
                None => 1.0,
            };
            let font_weight = match obj_get(rf, "fontWeight") {
                Some(n) => as_f64(&child_path(&ipath, "fontWeight"), n)?,
                None => 400.0,
            };
            let line_height = match obj_get(rf, "lineHeight") {
                Some(n) => as_f64(&child_path(&ipath, "lineHeight"), n)?,
                None => 1.5,
            };
            let tracking_em = match obj_get(rf, "trackingEm") {
                Some(n) => as_f64(&child_path(&ipath, "trackingEm"), n)?,
                None => 0.0,
            };
            roles.insert(
                role.clone(),
                ResolvedTypographyRole {
                    role,
                    font_size_rem,
                    font_weight,
                    line_height,
                    tracking_em,
                },
            );
        }
    }
    Ok(ResolvedTypography {
        base_size_px,
        scale_ratio,
        roles,
    })
}

fn decode_spatial(path: &str, v: &JVal) -> Result<ResolvedSpatial, DecodeError> {
    let f = as_obj(path, v)?;
    let corner_radius_px = match obj_get(f, "cornerRadiusPx") {
        Some(n) => as_f64(&child_path(path, "cornerRadiusPx"), n)?,
        None => 6.0,
    };
    let border_weight_px = match obj_get(f, "borderWeightPx") {
        Some(n) => as_f64(&child_path(path, "borderWeightPx"), n)?,
        None => 1.0,
    };
    let density = opt_str(path, "density", f)?.unwrap_or_else(|| "Standard".to_string());
    let separation = opt_str(path, "separation", f)?.unwrap_or_else(|| "Borders".to_string());
    Ok(ResolvedSpatial {
        corner_radius_px,
        border_weight_px,
        density,
        separation,
    })
}
