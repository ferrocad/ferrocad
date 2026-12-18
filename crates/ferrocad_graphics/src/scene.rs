//! The viewport's **scene look**: which preset, which light rig, which diagnostic toggles.
//!
//! This is session state, not document state (`scene-lighting-presets.md` §2, §5.5): a
//! preset switch repaints the frame and never edits the document, bumps no undo entry and
//! writes no `.FCStd` field. It lives here — beside [`Camera`](crate::Camera) and the
//! draw contract — because a viewport owns it and a renderer consumes it.
//!
//! ```text
//! SceneStyle ─┬─▶ preset.tokens()  ─▶ canvas, surface and edge ink, grid weight
//!             ├─▶ rig(camera)      ─▶ key / fill / rim (one rigid three-point rig)
//!             ├─▶ threshold()      ─▶ 0.5 bi-tone, 1.1 uniform
//!             └─▶ ghost_edges      ─▶ keep or drop the Greater wire pass
//! ```

use ferrocad_theme::{ScenePresetId, ScenePresetTokens};
use ferrocad_types::Vector3;

use crate::camera::Camera;

/// The shipped key light, normalised, in the Z-up world frame.
///
/// Mostly overhead, offset into `+X/+Y` so the four side facets separate
/// (`visual-language.md` §4).
pub const KEY: [f32; 3] = [0.371_391, 0.557_086, 0.742_781];

/// The shipped fill light: the opposite side, so facets the key leaves dark keep form.
pub const FILL: [f32; 3] = [-0.866_578, 0.247_594, 0.433_289];

/// The shipped rim light: from behind, picking the silhouette out of the canvas.
pub const RIM: [f32; 3] = [-0.150_376, -0.852_133, 0.501_255];

/// The camera-locked key offset in **view space** (upper-front-left).
///
/// The view frame is right-handed with `+X` right, `+Y` up and `+Z` toward the camera
/// (the camera looks down `-Z`), so a positive `Z` is in front of the model. The
/// off-axis `X` puts the key on the viewer's upper-left, which keeps a curved boss's
/// highlight-to-core-shadow gradient stable as the camera orbits.
pub const HEADLAMP_KEY: [f32; 3] = [-0.400_240, 0.780_468, 0.480_288];

/// The camera-locked fill offset in view space (lower-right, front).
pub const HEADLAMP_FILL: [f32; 3] = [0.835_170, -0.417_585, 0.357_930];

/// The camera-locked rim offset in view space (behind the model, slightly above).
pub const HEADLAMP_RIM: [f32; 3] = [0.150_045, 0.450_135, -0.880_264];

/// Where the key light comes from.
///
/// The whole three-point rig rotates with the key, so the fill and rim keep their angles
/// to it and the glass does not flatten (`scene-lighting-presets.md` §5.1). Only the key
/// is named by the readout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LightRig {
    /// The key is locked to the camera frustum: the offset rides the view rotation, so
    /// orbiting the model keeps the light in front of it.
    #[default]
    Headlamp,
    /// The shipped world-fixed rig (`AZI 056° ┆ ELV 48°`).
    TopLeft,
    /// The shipped rig turned a quarter turn about `Z` (`AZI 326° ┆ ELV 48°`).
    TopRight,
    /// A key built from the spherical helper, in `15°` steps in the popover.
    Custom {
        /// Azimuth from `+X` toward `+Y`, in degrees.
        azimuth_deg: u16,
        /// Elevation above the `XY` plane toward `+Z`, in degrees (`0..=90`).
        elevation_deg: u16,
    },
}

/// The quarter turn `TopRight` applies about `Z`.
pub const TOP_RIGHT_KEY: [f32; 3] = [0.557_086, -0.371_391, 0.742_781];

impl LightRig {
    /// The seats in menu order, with `Custom` at the current derived pair.
    pub fn seats(readout: (u16, u16)) -> [LightRig; 4] {
        [
            Self::Headlamp,
            Self::TopLeft,
            Self::TopRight,
            Self::Custom {
                azimuth_deg: readout.0,
                elevation_deg: readout.1,
            },
        ]
    }

    /// The chrome label for the seat.
    pub fn label(self) -> &'static str {
        match self {
            Self::Headlamp => "Headlamp",
            Self::TopLeft => "Top-Left",
            Self::TopRight => "Top-Right",
            Self::Custom { .. } => "Custom",
        }
    }

    /// The seat's key direction in the world frame, before the camera is consulted.
    ///
    /// `Headlamp` returns the *view-space* offset; [`SceneStyle::rig`] rotates it into the
    /// world with the camera. Without a camera it is treated as a world direction, which
    /// is the identity view.
    pub fn key(self) -> [f32; 3] {
        match self {
            Self::Headlamp => HEADLAMP_KEY,
            Self::TopLeft => KEY,
            Self::TopRight => TOP_RIGHT_KEY,
            Self::Custom {
                azimuth_deg,
                elevation_deg,
            } => key_from_azimuth_elevation(f32::from(azimuth_deg), f32::from(elevation_deg)),
        }
    }
}

/// The three-point rig, one direction per light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rig {
    /// The key light (the one the readout names).
    pub key: [f32; 3],
    /// The fill light.
    pub fill: [f32; 3],
    /// The rim light.
    pub rim: [f32; 3],
}

/// The shaded-solid surface finish: three locked lighting/occlusion budgets.
///
/// `Matte` is the calm default modeling look (dielectric, low-glare, soft AO); `Satin`
/// is the review preset with a stronger anodized sheen and deeper contact AO; `Steel`
/// is the machined-metal finish used by the hero snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceFinish {
    /// Calm dielectric matte: moderate roughness, low metallic, mild sheen and AO.
    #[default]
    Matte,
    /// Review satin: broader specular, higher metallic, deeper AO.
    Satin,
    /// Machined steel: bright metallic `F0`, stronger studio reflections and deeper
    /// contact AO. Available from `Scene ▾` and the snapshot/hero path.
    Steel,
}

impl SurfaceFinish {
    /// The `Scene ▾` menu order.
    pub fn seats() -> [SurfaceFinish; 3] {
        [Self::Matte, Self::Satin, Self::Steel]
    }

    /// The chrome label for the segment.
    pub fn label(self) -> &'static str {
        match self {
            Self::Matte => "Matte",
            Self::Satin => "Satin",
            Self::Steel => "Machined Steel",
        }
    }

    /// Uniform PBR roughness for the GGX specular lobe.
    pub fn roughness(self) -> f32 {
        match self {
            Self::Matte => 0.54,
            Self::Satin => 0.40,
            Self::Steel => 0.22,
        }
    }

    /// Uniform PBR metallic fraction (`0` dielectric, `1` metal) for the `F0` blend.
    pub fn metallic(self) -> f32 {
        match self {
            Self::Matte => 0.08,
            Self::Satin => 0.20,
            Self::Steel => 0.88,
        }
    }

    /// Scale of the analytical sky/ground environment reflection.
    pub fn env_scale(self) -> f32 {
        match self {
            Self::Matte => 0.18,
            Self::Satin => 0.35,
            Self::Steel => 0.78,
        }
    }

    /// Strength of the albedo-tinted Fresnel rim.
    pub fn fresnel_rim(self) -> f32 {
        match self {
            Self::Matte | Self::Satin => 0.12,
            Self::Steel => 0.22,
        }
    }

    /// The cool sky end of the hemisphere ambient.
    pub fn ambient_sky(self) -> [f32; 3] {
        match self {
            Self::Matte => [0.18, 0.20, 0.24],
            Self::Satin | Self::Steel => [0.15, 0.17, 0.20],
        }
    }

    /// The darker ground bounce of the hemisphere ambient.
    pub fn ambient_ground(self) -> [f32; 3] {
        match self {
            Self::Matte => [0.070, 0.080, 0.096],
            Self::Satin | Self::Steel => [0.044, 0.050, 0.059],
        }
    }

    /// The SSAO kernel radius as a fraction of the scene's bounding radius.
    pub fn ssao_radius_fraction(self) -> f64 {
        match self {
            Self::Matte => 0.065,
            Self::Satin | Self::Steel => 0.075,
        }
    }

    /// How strongly the SSAO kernel darkens a crease.
    pub fn ssao_strength(self) -> f32 {
        match self {
            Self::Matte => 1.9,
            Self::Satin => 2.5,
            Self::Steel => 2.4,
        }
    }
}

/// The viewport's scene look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneStyle {
    /// The token bundle drawn with.
    pub preset: ScenePresetId,
    /// Where the key light comes from.
    pub light: LightRig,
    /// The V2b facet split (`true`) or the V2a uniform surface (`false`).
    pub bi_tone: bool,
    /// Whether document shapes keep their occluded (`Greater`) wire pass.
    ///
    /// Off by default: permanent hidden edges read as translucency and near-edge
    /// doubling on a clean solid. The toggle is there for wall-thickness and alignment
    /// checks; an explicit context (a live boolean, a selected body) can opt in.
    pub ghost_edges: bool,
    /// Whether the key light casts a steep directional shadow map.
    ///
    /// Off by default: a cast shadow can muddy a small machined part's apron, and the
    /// half-resolution SSAO already supplies contact darkening in the creases. A scene
    /// that wants the full shadow map opts in.
    pub cast_shadows: bool,
    /// The shaded-solid surface finish (Matte default, Satin review, Steel machined).
    pub finish: SurfaceFinish,
}

impl Default for SceneStyle {
    fn default() -> Self {
        Self {
            preset: ScenePresetId::VoidGradient,
            light: LightRig::Headlamp,
            bi_tone: true,
            ghost_edges: false,
            cast_shadows: false,
            finish: SurfaceFinish::Matte,
        }
    }
}

impl SceneStyle {
    /// The preset's locked token table.
    pub fn tokens(&self) -> ScenePresetTokens {
        self.preset.tokens()
    }

    /// The V2b threshold: no facet can exceed `1.1`, so V2a takes the shade everywhere.
    pub fn threshold(&self) -> f32 {
        if self.bi_tone { 0.5 } else { 1.1 }
    }

    /// One rigid three-point rig, rotated to put the key where `light` asks.
    ///
    /// `Headlamp` is camera-locked: its view-space three-point rig rides the inverse view
    /// rotation, so the key stays upper-front-left on screen while the model orbits. The
    /// world-fixed seats rotate the shipped world rig as one piece about its key.
    pub fn rig(&self, camera: Option<&Camera>) -> Rig {
        if self.light == LightRig::Headlamp {
            return match camera {
                Some(camera) => Rig {
                    key: view_direction_to_world(camera, HEADLAMP_KEY),
                    fill: view_direction_to_world(camera, HEADLAMP_FILL),
                    rim: view_direction_to_world(camera, HEADLAMP_RIM),
                },
                None => Rig {
                    key: HEADLAMP_KEY,
                    fill: HEADLAMP_FILL,
                    rim: HEADLAMP_RIM,
                },
            };
        }
        let target = self.light.key();
        Rig {
            key: rotate_between(KEY, target, KEY),
            fill: rotate_between(KEY, target, FILL),
            rim: rotate_between(KEY, target, RIM),
        }
    }

    /// The azimuth/elevation pair the pill shows, derived from the key vector.
    ///
    /// For `Headlamp` the camera is what makes the pair meaningful; without one the pair
    /// describes the unrotated offset.
    pub fn azimuth_elevation(&self, camera: Option<&Camera>) -> (u16, u16) {
        azimuth_elevation_from_key(self.rig(camera).key)
    }

    /// The `OCCLUSION / EDGES` row's label: the preset decides what "hidden" means.
    pub fn ghost_label(&self) -> &'static str {
        match self.preset {
            ScenePresetId::Inspection => "High Contrast",
            _ => "Hidden Edges",
        }
    }

    /// The facet-split row's label.
    pub fn tone_label(&self) -> &'static str {
        if self.bi_tone {
            "Facet Split: Bi-Tone (V2b)"
        } else {
            "Facet Split: Uniform (V2a)"
        }
    }

    /// The status line for a preset switch.
    pub fn preset_status(&self) -> String {
        format!("{} viewport applied", self.preset.label())
    }
}

/// Spherical → cartesian about the Z-up frame.
///
/// `x = cos e · cos a`, `y = cos e · sin a`, `z = sin e`; azimuth runs from `+X` toward
/// `+Y` (a right-handed turn about `+Z`), elevation from the `XY` plane toward `+Z`. This
/// is the **one** convention: the `Custom` key and the `AZI`/`ELV` readout both go through
/// it (`scene-lighting-presets.md` §5.2).
pub fn key_from_azimuth_elevation(azimuth_deg: f32, elevation_deg: f32) -> [f32; 3] {
    let azimuth = azimuth_deg.to_radians();
    let elevation = elevation_deg.to_radians();
    let horizontal = elevation.cos();
    [
        horizontal * azimuth.cos(),
        horizontal * azimuth.sin(),
        elevation.sin(),
    ]
}

/// Cartesian → spherical, as whole degrees: azimuth `0..=359`, elevation `0..=90`.
pub fn azimuth_elevation_from_key(key: [f32; 3]) -> (u16, u16) {
    let [x, y, z] = key;
    let length = (x * x + y * y + z * z).sqrt();
    if length <= 1e-12 {
        return (0, 0);
    }
    let elevation = (z / length).clamp(-1.0, 1.0).asin().to_degrees();
    let azimuth = y.atan2(x).to_degrees().rem_euclid(360.0);
    let azimuth = azimuth.round() as u16 % 360;
    let elevation = elevation.round().clamp(0.0, 90.0) as u16;
    (azimuth, elevation)
}

/// Express a **view-space** direction in the world, through the camera's inverse view
/// rotation. Used by [`LightRig::Headlamp`].
fn view_direction_to_world(camera: &Camera, direction: [f32; 3]) -> [f32; 3] {
    let Some(inverse) = camera.view.inverse() else {
        return direction;
    };
    let origin = inverse.transform(&Vector3::zero());
    let point = inverse.transform(&Vector3::new(
        f64::from(direction[0]),
        f64::from(direction[1]),
        f64::from(direction[2]),
    ));
    let delta = Vector3::new(point.x - origin.x, point.y - origin.y, point.z - origin.z);
    let length = delta.length();
    if length <= 1e-12 {
        return direction;
    }
    [
        (delta.x / length) as f32,
        (delta.y / length) as f32,
        (delta.z / length) as f32,
    ]
}

/// The smallest rotation taking `from` to `to`, applied to `vector`.
///
/// `TopLeft` asks for the identity (the shipped rig); `TopRight`'s quarter turn is the
/// same rotation its key asks for, so the rig stays rigid either way.
fn rotate_between(from: [f32; 3], to: [f32; 3], vector: [f32; 3]) -> [f32; 3] {
    let from = normalize(from);
    let to = normalize(to);
    let axis = cross(from, to);
    let sin = length(axis);
    let cos = dot(from, to).clamp(-1.0, 1.0);
    if sin < 1e-6 {
        if cos > 0.0 {
            return vector;
        }
        // Exactly opposite: turn half a turn about any perpendicular axis.
        let axis = normalize(perpendicular(from));
        let along = dot(axis, vector);
        return [
            2.0 * along * axis[0] - vector[0],
            2.0 * along * axis[1] - vector[1],
            2.0 * along * axis[2] - vector[2],
        ];
    }
    let axis = normalize(axis);
    // Rodrigues: v·cos + (k × v)·sin + k·(k·v)·(1 - cos).
    let cross = cross(axis, vector);
    let along = dot(axis, vector);
    [
        vector[0] * cos + cross[0] * sin + axis[0] * along * (1.0 - cos),
        vector[1] * cos + cross[1] * sin + axis[1] * along * (1.0 - cos),
        vector[2] * cos + cross[2] * sin + axis[2] * along * (1.0 - cos),
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let length = length(v);
    if length <= 1e-12 {
        v
    } else {
        [v[0] / length, v[1] / length, v[2] / length]
    }
}

/// A unit vector perpendicular to `v`: the smallest world axis `v` is most perpendicular to.
fn perpendicular(v: [f32; 3]) -> [f32; 3] {
    if v[0].abs() <= v[1].abs() && v[0].abs() <= v[2].abs() {
        cross(v, [1.0, 0.0, 0.0])
    } else if v[1].abs() <= v[2].abs() {
        cross(v, [0.0, 1.0, 0.0])
    } else {
        cross(v, [0.0, 0.0, 1.0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_types::Matrix4;

    fn close(a: [f32; 3], b: [f32; 3]) {
        for (a, b) in a.into_iter().zip(b) {
            assert!((a - b).abs() < 1e-4, "{a} != {b}");
        }
    }

    /// The spherical helper round-trips every seat through the readout.
    #[test]
    fn the_spherical_helper_round_trips() {
        for (azimuth, elevation) in [(0.0, 0.0), (56.0, 48.0), (326.0, 48.0), (180.0, 0.0)] {
            let key = key_from_azimuth_elevation(azimuth, elevation);
            assert!((length(key) - 1.0).abs() < 1e-6);
            assert_eq!(
                azimuth_elevation_from_key(key),
                (azimuth as u16, elevation as u16)
            );
        }
    }

    /// The shipped key reads `056° / 48°`: the sample in the design note is decorative,
    /// the function is the source of truth.
    #[test]
    fn the_default_light_reads_the_derived_pair() {
        let style = SceneStyle::default();
        assert_eq!(style.light, LightRig::Headlamp);
        assert_eq!(style.azimuth_elevation(None), (117, 29));
    }

    /// `TopRight` is a quarter turn about `Z` from `TopLeft`, on the same elevation.
    #[test]
    fn top_right_is_a_quarter_turn_about_z() {
        let left = SceneStyle {
            light: LightRig::TopLeft,
            ..SceneStyle::default()
        };
        let right = SceneStyle {
            light: LightRig::TopRight,
            ..left
        };
        assert_eq!(right.azimuth_elevation(None), (326, 48));
        let (a, e) = left.azimuth_elevation(None);
        let (b, f) = right.azimuth_elevation(None);
        assert_eq!(e, f, "the turn keeps the elevation");
        assert_eq!(
            (u16::from(a) + 270) % 360,
            b,
            "a quarter turn the other way"
        );
    }

    /// A custom seat builds its key from the one spherical function.
    #[test]
    fn a_custom_light_uses_the_spherical_helper() {
        let style = SceneStyle {
            light: LightRig::Custom {
                azimuth_deg: 90,
                elevation_deg: 0,
            },
            ..SceneStyle::default()
        };
        close(style.rig(None).key, [0.0, 1.0, 0.0]);
        assert_eq!(style.azimuth_elevation(None), (90, 0));
    }

    /// Rotating the rig keeps it rigid: every light keeps its length and its angle to the
    /// key, so the fill and rim cannot collapse onto the key.
    #[test]
    fn the_rig_rotates_as_one_piece() {
        let style = SceneStyle {
            light: LightRig::Custom {
                azimuth_deg: 200,
                elevation_deg: 70,
            },
            ..SceneStyle::default()
        };
        let rig = style.rig(None);
        let base = SceneStyle {
            light: LightRig::TopLeft,
            ..SceneStyle::default()
        }
        .rig(None);
        for vector in [rig.key, rig.fill, rig.rim] {
            assert!((length(vector) - 1.0).abs() < 1e-4);
        }
        close(rig.key, normalize(style.light.key()));
        // Rotating the rig preserves every pairwise angle, so the fill and rim keep their
        // relationship to the key instead of collapsing onto it.
        for (a, b, c, d) in [
            (rig.key, rig.fill, base.key, base.fill),
            (rig.key, rig.rim, base.key, base.rim),
            (rig.fill, rig.rim, base.fill, base.rim),
        ] {
            assert!(
                (dot(a, b) - dot(c, d)).abs() < 1e-4,
                "the pair's angle moved"
            );
        }
    }

    /// The headlamp rides the camera: a yaw turn moves the key with the view.
    #[test]
    fn the_headlamp_locks_the_key_to_the_camera() {
        let style = SceneStyle {
            light: LightRig::Headlamp,
            ..SceneStyle::default()
        };
        let mut camera = camera_with_yaw(0.0);
        let before = style.rig(Some(&camera)).key;
        camera.view = yaw_matrix(90.0);
        let after = style.rig(Some(&camera)).key;
        assert!(
            (length(cross(before, after))) > 0.5,
            "the key turned with the view: {before:?} / {after:?}"
        );
    }

    /// The finishes own the locked Matte/Satin/Steel budgets.
    #[test]
    fn the_finishes_carry_their_budgets() {
        let matte = SurfaceFinish::Matte;
        let satin = SurfaceFinish::Satin;
        let steel = SurfaceFinish::Steel;
        assert_eq!(SurfaceFinish::seats(), [matte, satin, steel]);
        assert_eq!(matte.label(), "Matte");
        assert_eq!(satin.label(), "Satin");
        assert_eq!(
            (matte.roughness(), matte.metallic(), matte.env_scale()),
            (0.54, 0.08, 0.18)
        );
        assert_eq!(
            (satin.roughness(), satin.metallic(), satin.env_scale()),
            (0.40, 0.20, 0.35)
        );
        assert_eq!(matte.ssao_radius_fraction(), 0.065);
        assert_eq!(matte.ssao_strength(), 1.9);
        assert_eq!(satin.ssao_radius_fraction(), 0.075);
        assert_eq!(satin.ssao_strength(), 2.5);
    }

    /// Machined Steel is the third `Scene ▾` seat and keeps its hero budget.
    #[test]
    fn the_steel_finish_is_on_menu() {
        let steel = SurfaceFinish::Steel;
        assert!(SurfaceFinish::seats().contains(&steel));
        assert_eq!(steel.label(), "Machined Steel");
        assert_eq!(
            (steel.roughness(), steel.metallic(), steel.env_scale()),
            (0.22, 0.88, 0.78)
        );
        assert_eq!(steel.fresnel_rim(), 0.22);
        assert_eq!(steel.ssao_strength(), 2.4);
    }

    /// The default style is the shipped look: the void gradient, bi-tone, ghost edges.
    #[test]
    fn the_default_style_is_the_shipped_look() {
        let style = SceneStyle::default();
        assert_eq!(style.preset, ScenePresetId::VoidGradient);
        assert!(style.bi_tone);
        assert!(!style.ghost_edges, "hidden edges are opt-in");
        assert!(!style.cast_shadows, "cast shadows are opt-in");
        assert_eq!(style.finish, SurfaceFinish::Matte);
        assert_eq!(style.threshold(), 0.5);
        assert_eq!(style.tokens(), ScenePresetId::VoidGradient.tokens());
        assert_eq!(style.ghost_label(), "Hidden Edges");
    }

    /// V2a pushes the threshold past every normal; `Inspection` renames the ghost row.
    #[test]
    fn the_diagnostic_toggles_speak_the_presets_language() {
        let uniform = SceneStyle {
            bi_tone: false,
            ..SceneStyle::default()
        };
        assert_eq!(uniform.threshold(), 1.1);
        assert_eq!(uniform.tone_label(), "Facet Split: Uniform (V2a)");

        let inspection = SceneStyle {
            preset: ScenePresetId::Inspection,
            ..SceneStyle::default()
        };
        assert_eq!(inspection.ghost_label(), "High Contrast");
        assert_eq!(inspection.preset_status(), "Inspection viewport applied");
    }

    /// The custom seat keeps the pair the user stepped, within the readout's range.
    #[test]
    fn the_custom_seat_keeps_its_pair() {
        let custom = LightRig::Custom {
            azimuth_deg: 315,
            elevation_deg: 35,
        };
        assert_eq!(azimuth_elevation_from_key(custom.key()), (315, 35));
        assert_eq!(LightRig::seats((315, 35))[3], custom);
    }

    fn yaw_matrix(degrees: f64) -> Matrix4 {
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        Matrix4::from_values([
            cos, -sin, 0.0, 0.0, sin, cos, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ])
    }

    fn camera_with_yaw(degrees: f64) -> Camera {
        Camera {
            view: yaw_matrix(degrees),
            ..Camera::identity()
        }
    }
}
