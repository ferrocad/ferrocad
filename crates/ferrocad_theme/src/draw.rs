//! The tokens at the draw contract: **linear** RGBA for the renderer.
//!
//! Colours are authored as sRGB hex and consumed by the renderer as linear RGBA.
//! [`linear_from_srgb_hex`] is the one place that conversion happens for these
//! tokens; the gpui chrome uses the packed sRGB table in [`crate::ui`].

/// Convert an `0xRRGGBB` sRGB colour to linear RGBA with alpha `1.0`.
///
/// Uses the IEC 61966-2-1 transfer function, the conversion WebGPU's
/// `Rgba8UnormSrgb` target applies on write.
pub fn linear_from_srgb_hex(hex: u32) -> [f32; 4] {
    fn channel(value: u32) -> f32 {
        let c = (value & 0xff) as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    [
        channel(hex >> 16),
        channel(hex >> 8),
        channel(hex),
        1.0,
    ]
}

/// Convert linear RGBA back to an sRGB `0xRRGGBB`, ignoring alpha.
///
/// This is the inverse of [`linear_from_srgb_hex`]; the round-trip test uses it to
/// prove each draw token still names the hex it was authored from.
pub fn srgb_hex_from_linear(linear: [f32; 4]) -> u32 {
    fn channel(value: f32) -> u32 {
        let c = if value <= 0.003_130_8 {
            value * 12.92
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        };
        (c * 255.0).round().clamp(0.0, 255.0) as u32
    }
    (channel(linear[0]) << 16) | (channel(linear[1]) << 8) | channel(linear[2])
}

/// Canvas void (`#0F1218`), the top of the scene gradient and the clear colour.
pub const CANVAS_VOID: [f32; 4] = [0.004777, 0.006049, 0.009134, 1.0];

/// Canvas void far (`#161B22`), the bottom of the scene gradient.
pub const CANVAS_FAR: [f32; 4] = [0.008023, 0.010960, 0.015996, 1.0];

/// Glass-shade composite (`#151A24`): side and downward-facing entity facets.
pub const GLASS_SHADE: [f32; 4] = [0.007499, 0.010330, 0.017642, 1.0];

/// Glass-top composite (`#555C67`): upward-facing entity facets (V2b threshold).
pub const GLASS_TOP: [f32; 4] = [0.090842, 0.107023, 0.135633, 1.0];

/// Front entity edge: `#2B313A` at `0.74`.
pub const EDGE_FRONT: [f32; 4] = [0.024158, 0.030713, 0.042311, 0.74];

/// Occluded entity edge (ghost): `#2B313A` at `0.13`.
pub const EDGE_OCCLUDED: [f32; 4] = [0.024158, 0.030713, 0.042311, 0.13];

/// The alpha multiplier for a ghost pass (the occluded-edge token's alpha).
pub const GHOST_ALPHA: f32 = 0.13;

// -- Operation and preview accents -----------------------------------------

/// The grid and axis **default ink** (`#94A3B8`, linear here): what the native grid and
/// the axis cross draw when the settings have no override, and what a provider overlay
/// receives as its starting colour.
///
/// This is a default, not a law: `FerroCAD.Grid.color` / `FerroCAD.Axis.color_*` are
/// the user's settings (FerroCAD extensions, not upstream names) and win when set. The
/// token exists so the two backends, both editions and the Python defaults cannot drift
/// apart.
pub const GRID_INK: [f32; 4] = [0.296138, 0.366253, 0.479320, 1.0];

/// The X axis default ink (`#F87171`, linear here).
pub const AXIS_X: [f32; 4] = [0.938686, 0.165132, 0.165132, 1.0];

/// The Y axis default ink (`#4ADE80`, linear here).
pub const AXIS_Y: [f32; 4] = [0.068478, 0.730461, 0.215861, 1.0];

/// The Z axis default ink (`#38BDF8`, linear here).
pub const AXIS_Z: [f32; 4] = [0.039546, 0.508881, 0.938686, 1.0];

/// A tool's **preview ink** (`#A78BFA`, linear here): the ghost's perimeter, the
/// in-progress band and the anchor marker.
///
/// One token covers the creation and the modify ghosts, and it owns an accent no other
/// state uses — selection is cyan, additive amber, subtractive red — so "not geometry
/// yet" reads as its own state rather than borrowing the operation's colour. The ghost's
/// fill is the surface glass; this is only its perimeter.
pub const PREVIEW_INK: [f32; 4] = [0.386429, 0.258183, 0.955973, 1.0];

/// Additive operations (`#F59E0B`, linear here): the push/pull stem, an extrude or pad.
///
/// The renderer-side twin of [`crate::ui::PUSH_PULL_COLOR`]; the stem and the wheel's
/// additive rows share the one accent.
pub const ADDITIVE_INK: [f32; 4] = [0.913099, 0.341914, 0.003347, 1.0];

/// Subtractive operations (`#EF4444`, linear here): the cut badge, a pocket or delete.
///
/// The renderer-side twin of [`crate::ui::SUBTRACT_COLOR`].
pub const SUBTRACTIVE_INK: [f32; 4] = [0.863157, 0.057805, 0.057805, 1.0];

// -- Scene presets ---------------------------------------------------------

/// Which compile-time **scene preset** the viewport draws with.
///
/// A preset is a locked tuple of the canvas, surface and edge tokens (plus the grid's
/// major-level weight), because changing the canvas alone breaks the dielectric
/// composite over it (`visual-language.md` §1.3). The default reproduces the tokens
/// above verbatim, so a preset switch is the only way the look moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScenePresetId {
    /// Today's gradient canvas: the default.
    #[default]
    VoidGradient,
    /// The same palette with no vertical falloff: one flat void.
    FlatVoid,
    /// A slate floor with brighter surface composites and high-contrast cyan edges,
    /// for a high-glare screen (`scene-lighting-presets.md` §1).
    Inspection,
}

impl ScenePresetId {
    /// The presets in menu order.
    pub const ALL: [ScenePresetId; 3] = [Self::VoidGradient, Self::FlatVoid, Self::Inspection];

    /// The chrome label for the preset.
    pub fn label(self) -> &'static str {
        match self {
            Self::VoidGradient => "Void Gradient",
            Self::FlatVoid => "Flat Void",
            Self::Inspection => "Inspection",
        }
    }

    /// The preset's token table.
    pub const fn tokens(self) -> ScenePresetTokens {
        match self {
            Self::VoidGradient => ScenePresetTokens {
                canvas_void: CANVAS_VOID,
                canvas_far: CANVAS_FAR,
                glass_top: GLASS_TOP,
                glass_shade: GLASS_SHADE,
                edge_front: EDGE_FRONT,
                edge_occluded: EDGE_OCCLUDED,
                grid_major_alpha_scale: 1.0,
            },
            Self::FlatVoid => ScenePresetTokens {
                canvas_void: CANVAS_VOID,
                canvas_far: CANVAS_VOID,
                glass_top: GLASS_TOP,
                glass_shade: GLASS_SHADE,
                edge_front: EDGE_FRONT,
                edge_occluded: EDGE_OCCLUDED,
                grid_major_alpha_scale: 1.0,
            },
            Self::Inspection => ScenePresetTokens {
                canvas_void: INSPECTION_CANVAS_VOID,
                canvas_far: INSPECTION_CANVAS_FAR,
                glass_top: INSPECTION_GLASS_TOP,
                glass_shade: INSPECTION_GLASS_SHADE,
                edge_front: INSPECTION_EDGE_FRONT,
                edge_occluded: INSPECTION_EDGE_OCCLUDED,
                grid_major_alpha_scale: 1.35,
            },
        }
    }
}

/// The linear tokens one [`ScenePresetId`] locks together.
///
/// The background shader reads [`canvas_void`](Self::canvas_void) /
/// [`canvas_far`](Self::canvas_far); the surface ink is the entity's packet colour
/// (already resolved from the preset by the host); the viewport inks its wire and ghost
/// passes from the two edge tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScenePresetTokens {
    /// The canvas gradient's top end and the clear colour.
    pub canvas_void: [f32; 4],
    /// The canvas gradient's bottom end.
    pub canvas_far: [f32; 4],
    /// The up-facing surface composite.
    pub glass_top: [f32; 4],
    /// The side/down-facing surface composite.
    pub glass_shade: [f32; 4],
    /// The visible (front) wire ink.
    pub edge_front: [f32; 4],
    /// The occluded (ghost) wire ink.
    pub edge_occluded: [f32; 4],
    /// A multiplier on the grid's **major** level only.
    pub grid_major_alpha_scale: f32,
}

impl Default for ScenePresetTokens {
    fn default() -> Self {
        ScenePresetId::default().tokens()
    }
}

/// `Inspection`'s canvas void (`#1A202C`, linear): a slate floor, not the void.
pub const INSPECTION_CANVAS_VOID: [f32; 4] = [0.010330, 0.014444, 0.025187, 1.0];

/// `Inspection`'s canvas far (`#2D3748`, linear).
pub const INSPECTION_CANVAS_FAR: [f32; 4] = [0.026241, 0.038204, 0.064803, 1.0];

/// `Inspection`'s glass-top composite (`#647082`, linear), re-composited over the slate.
pub const INSPECTION_GLASS_TOP: [f32; 4] = [0.127438, 0.162029, 0.223228, 1.0];

/// `Inspection`'s glass-shade composite (`#232B3A`, linear).
pub const INSPECTION_GLASS_SHADE: [f32; 4] = [0.016807, 0.024158, 0.042311, 1.0];

/// `Inspection`'s front edge: `#38BDF8` at `0.90`.
pub const INSPECTION_EDGE_FRONT: [f32; 4] = [0.039546, 0.508881, 0.938686, 0.90];

/// `Inspection`'s occluded edge: `#38BDF8` at `0.22`.
pub const INSPECTION_EDGE_OCCLUDED: [f32; 4] = [0.039546, 0.508881, 0.938686, 0.22];
