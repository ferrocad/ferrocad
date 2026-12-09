//! The **Box** tool: the zero-mouse primitive and C2's canonical numeric strip.
//!
//! [`BoxTool`] is armed and does nothing else: it previews a box at the active
//! workplane (or on the face the pointer is over) and commits it on `Enter`/`✓`, so
//! `⊕ Box` then `Enter` creates a 20 × 20 × 20 box without touching the pointer — the
//! zero-mouse fast path the old static `Create Box` dock button had, now inside the
//! creation pill.
//!
//! It is also the tool the **field strip** exists for: `W`, `L` and `H` are
//! [`ToolField`]s, and [`Tool::set_field`] writes a typed value back into the tool, which
//! resizes the preview and the commit. A click anchors the corner (the same press binds a
//! face's plane, exactly as the drawing tools do); without a click the box sits at the
//! placement frame's origin.

use ferrocad_graphics::theme;
use ferrocad_types::Vector3;

use crate::frame::vector;
use crate::input::{MouseButton, PointerEvent, PointerKind};
use crate::interaction::{CreationHost, HoverTarget, InteractionCommit, TargetKind, ToolMode};
use crate::shape::ShapeItem;
use crate::snap::Snap;
use crate::tool::{
    CURSOR_COLOR, Tool, ToolField, ToolStatus, ghost_item, set_ghost_loop, set_polyline,
};

/// The tool's id in its status (the host's registry id is separate).
pub const BOX_TOOL_ID: &str = "box";
/// The manipulator id a committed box uses; the edition's `interaction` hook creates it.
pub const BOX_MANIPULATOR_ID: &str = "box";
/// The operation within the manipulator.
pub const BOX_ACTION_CREATE: &str = "create";
/// The operation a hosted **Cut** commit carries (`box`/`cut`).
pub const BOX_ACTION_CUT: &str = "cut";
/// The label the tool strip shows.
pub const BOX_TOOL_LABEL: &str = "Box";
/// The status hint: the box is ready immediately, and the numbers are the input.
pub const BOX_HINT: &str =
    "type a size · click to place the corner · Enter to create · Esc to cancel";
/// The hint once a face is bound: the box adds to it.
pub const BOX_ADD_HINT: &str =
    "type a size · click to place the corner · Enter to add · Esc to cancel";
/// The hint once a face is bound and the mode is `Cut`.
pub const BOX_CUT_HINT: &str =
    "type a size · click to place the corner · Enter to cut · Esc to cancel";
/// The default edge length of each side, in millimetres (upstream's Box default).
pub const BOX_DEFAULT_SIZE: f64 = 20.0;
/// The smallest acceptable side, in millimetres.
pub const BOX_MIN_SIZE: f64 = 1e-3;
/// The largest acceptable side, in millimetres.
pub const BOX_MAX_SIZE: f64 = 1e6;

/// The three field ids, in strip order.
pub const BOX_FIELDS: [&str; 3] = ["w", "l", "h"];

/// The identity and defaults of one **box-shaped placement** session.
///
/// The placement math is the same for a Part box and for a workbench's box-shaped
/// primitive — a footprint on the active plane, a height along its normal, `W`/`L`/`H`
/// as the numbers — so a workbench supplies the ids and defaults instead of a second
/// copy of it.
///
/// Two flags change the *look* rather than the geometry:
///
/// * `filled` — the ghost shows the solid's six faces (`true`, a primitive) or only
///   the hull's twelve edges (`false`, a control cage). A shaded ghost of a cage would
///   read as the surface it is about to subdivide into, which is a different object.
/// * `hosts` — whether a press on a planar face binds that body, offering `⊕ Add` /
///   `⊖ Cut`. A placement that creates its own object (a cage) has no boolean to
///   offer, so it never binds a host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxToolSpec {
    /// The tool id its status reports (`box`).
    pub id: &'static str,
    /// The label the strip shows (`Box`).
    pub label: &'static str,
    /// The manipulator id the commit carries; the workbench's `interaction` hook owns
    /// what that means.
    pub manipulator: &'static str,
    /// The starting width, length and height, in millimetres.
    pub default_size: [f64; 3],
    /// The one-line hint, once the placement is ready.
    pub hint: &'static str,
    /// Whether the ghost shows its faces (a solid) or only the hull's edges (a cage).
    pub filled: bool,
    /// Whether a press may bind a planar face as a boolean host.
    pub hosts: bool,
}

impl BoxToolSpec {
    /// The Part box: a 20 mm cube committed as `box/create`, with a shaded ghost and
    /// the face-hosted `⊕ Add` / `⊖ Cut` pair.
    pub const BOX: Self = Self {
        id: BOX_TOOL_ID,
        label: BOX_TOOL_LABEL,
        manipulator: BOX_MANIPULATOR_ID,
        default_size: [BOX_DEFAULT_SIZE; 3],
        hint: BOX_HINT,
        filled: true,
        hosts: true,
    };
}

/// A box with a width, a length and a height, committed on `Enter`.
#[derive(Clone, Debug)]
pub struct BoxTool {
    /// What the session is called and what its commit means.
    spec: BoxToolSpec,
    width: f64,
    length: f64,
    height: f64,
    /// The placement under the pointer (its frame decides the plane and the corner).
    hover: Option<HoverTarget>,
    /// The corner a press anchored, in world space.
    anchor: Option<Vector3>,
    /// The body (and face) a press bound. A face-hosted box can fuse or cut; a workplane
    /// box is always a new body.
    host: Option<CreationHost>,
    /// Whether a hosted box adds to the body or cuts out of it.
    mode: ToolMode,
    /// Two fixed slots — `[ghost, anchor cue]` — whose mesh identities are stable.
    items: Vec<ShapeItem>,
}

impl Default for BoxTool {
    fn default() -> Self {
        Self::new()
    }
}

impl BoxTool {
    /// A new tool with a 20 mm cube.
    pub fn new() -> Self {
        Self::with_spec(BoxToolSpec::BOX)
    }

    /// A placement session with another identity, size and ghost.
    ///
    /// See [`BoxToolSpec`]: a workbench that places a box-shaped primitive of its own
    /// (Sculpt's cage) shares this tool's pointer, field and commit contract and only
    /// changes what the commit is called and what the ghost shows.
    pub fn with_spec(spec: BoxToolSpec) -> Self {
        let [width, length, height] = spec.default_size;
        let mut tool = Self {
            spec,
            width,
            length,
            height,
            hover: None,
            anchor: None,
            host: None,
            mode: ToolMode::Add,
            items: vec![ghost_item(CURSOR_COLOR), ghost_item(CURSOR_COLOR)],
        };
        // The box is ready before any pointer event: the preview is the strip's numbers.
        tool.rebuild();
        tool
    }

    /// What this session is.
    pub fn spec(&self) -> BoxToolSpec {
        self.spec
    }

    /// The box's dimensions, in millimetres.
    pub fn size(&self) -> [f64; 3] {
        [self.width, self.length, self.height]
    }

    /// The corner the box grows from: the press, else the placement frame's origin,
    /// else the world origin.
    pub fn origin(&self) -> Vector3 {
        if let Some(anchor) = self.anchor {
            return anchor;
        }
        self.hover
            .as_ref()
            .map(|target| target.frame.origin)
            .unwrap_or_else(Vector3::zero)
    }

    /// The height the box is built with, **signed by the mode**.
    ///
    /// An additive box grows along the frame's normal; a face-hosted `Cut` grows along
    /// `−n` so it pockets the body it was placed on. The sign is the *only* thing the
    /// mode changes: the frame (and therefore the footprint under the pointer) is the
    /// face's either way, so switching `⊕ Add` → `⊖ Cut` does not move the box to the
    /// other side of the click and the commit reads one frame for both.
    pub fn signed_height(&self) -> f64 {
        if self.mode == ToolMode::Cut && self.host.is_some() {
            -self.height
        } else {
            self.height
        }
    }

    /// The placement basis: the hovered frame's, or the world's.
    ///
    /// It is the same frame for both modes. A `Cut` negates the **height** (see
    /// [`Self::signed_height`]) rather than the frame: flipping `u`/`n` to follow the
    /// normal would keep the frame right-handed but mirror the footprint across the
    /// anchor, so the pocket would jump to the other side of the click.
    fn basis(&self) -> [Vector3; 3] {
        self.hover.as_ref().map(|target| target.frame.basis).unwrap_or([
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
        ])
    }

    /// The box's eight corners: `origin + u·w + v·l + n·h`, with `h` signed.
    fn corners(&self) -> Vec<Vector3> {
        let [u, v, n] = self.basis();
        let origin = self.origin();
        let height = self.signed_height();
        let mut corners = Vec::with_capacity(8);
        for (a, b, c) in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (1.0, 1.0, 0.0),
            (0.0, 1.0, 0.0),
            (0.0, 0.0, 1.0),
            (1.0, 0.0, 1.0),
            (1.0, 1.0, 1.0),
            (0.0, 1.0, 1.0),
        ] {
            corners.push(
                origin
                    .add(&u.scale(a * self.width))
                    .add(&v.scale(b * self.length))
                    .add(&n.scale(c * height)),
            );
        }
        corners
    }

    /// The ghost mesh: twelve triangles and the twelve outline edges.
    fn rebuild(&mut self) {
        let corners = self.corners();
        let height = self.signed_height();
        let points: Vec<[f32; 3]> = corners
            .iter()
            .map(|corner| [corner.x as f32, corner.y as f32, corner.z as f32])
            .collect();
        // Six quads, two triangles each; the winding is outward for a right-handed
        // frame, so the ghost shades rather than showing its back faces. A negative
        // height mirrors the box along the normal, which mirrors the winding too, so a
        // cut reverses each triangle to keep the preview lit like the solid it becomes.
        let quads = [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        let mut triangles = Vec::with_capacity(36);
        for [a, b, c, d] in quads {
            if height < 0.0 {
                triangles.extend_from_slice(&[a, c, b, a, d, c]);
            } else {
                triangles.extend_from_slice(&[a, b, c, a, c, d]);
            }
        }
        // A hull-only ghost (a cage) draws its twelve edges and no faces: the object it
        // previews is a control hull, and filling it would show the surface it is about
        // to subdivide into instead.
        if !self.spec.filled {
            triangles.clear();
        }
        let mut edges = Vec::with_capacity(24);
        for quad in quads {
            for index in 0..4 {
                edges.push(quad[index] as u32);
                edges.push(quad[(index + 1) % 4] as u32);
            }
        }
        self.items[0].set_shape(points, Vec::new(), triangles, edges);
        // A workplane box keeps the neutral preview ink. A face-hosted one announces what
        // it will do: amber to add material, red to remove it.
        let ink = if self.host.is_some() {
            match self.mode {
                ToolMode::Add => theme::ADDITIVE_INK,
                ToolMode::Cut => theme::SUBTRACTIVE_INK,
            }
        } else {
            CURSOR_COLOR
        };
        self.items[0].set_surface_color(ink);
        self.items[0].set_edge_color(ink);
        // The anchor cue: a small square at the base corner, so the committed corner is
        // visible even when the ghost is edge-on.
        let cue = self
            .hover
            .as_ref()
            .map(|target| target.marker(super::tool::HOVER_MARKER_HALF))
            .unwrap_or_default();
        set_ghost_loop(&mut self.items[1], &cue);
        if self.anchor.is_some() {
            set_polyline(&mut self.items[1], &[]);
        }
    }

    /// The status hint for the current host/mode.
    fn hint(&self) -> &'static str {
        match (self.host.is_some(), self.mode) {
            (true, ToolMode::Add) => BOX_ADD_HINT,
            (true, ToolMode::Cut) => BOX_CUT_HINT,
            _ => self.spec.hint,
        }
    }

    /// The strip's fields, from the current size.
    fn fields(&self) -> Vec<ToolField> {
        [
            ("w", "W", self.width),
            ("l", "L", self.length),
            ("h", "H", self.height),
        ]
        .into_iter()
        .map(|(id, label, value)| ToolField {
            min: Some(BOX_MIN_SIZE),
            max: Some(BOX_MAX_SIZE),
            step: 1.0,
            ..ToolField::number(id, label, value, "mm")
        })
        .collect()
    }

    /// Set one side from typed text, refusing what is not a usable length.
    ///
    /// A **negative height** is the typed spelling of `⊖ Cut` (the design contract in
    /// `creation-loadout.md`): the magnitude is the depth and the sign selects the mode, so
    /// typing `-4` on a face pockets it 4 mm instead of being refused (which used to leave
    /// `-4` in the field while the commit kept the old depth). Width and length are plain
    /// extents, and an unhosted box has no body to cut, so those negatives stay refused.
    fn edit(&mut self, id: &str, text: &str) -> bool {
        let Ok(value) = text.trim().parse::<f64>() else {
            return false;
        };
        let magnitude = value.abs();
        if !value.is_finite() || !(BOX_MIN_SIZE..=BOX_MAX_SIZE).contains(&magnitude) {
            return false;
        }
        match id {
            "w" if value > 0.0 => self.width = value,
            "l" if value > 0.0 => self.length = value,
            // `-H` converts a hosted box into a cut; `+H` keeps the mode the chip shows.
            "h" if value < 0.0 => {
                if self.host.is_none() {
                    return false;
                }
                self.mode = ToolMode::Cut;
                self.height = magnitude;
            }
            "h" => self.height = value,
            _ => return false,
        }
        self.rebuild();
        true
    }
}

impl Tool for BoxTool {
    fn on_event(&mut self, event: &PointerEvent, snap: Option<Snap>) {
        let target = snap.map(|snap| snap.point).or_else(|| event.world());
        if event.kind == PointerKind::Down
            && event.button == Some(MouseButton::Left)
            && let Some(point) = target
        {
            // A press anchors the corner. It is not a completion: `Enter`/`✓` commits,
            // so the numbers can be typed after the placement (and a second press moves
            // the corner rather than creating a second box).
            self.anchor = Some(vector(point));
            // A press on a planar face binds that body: the box can fuse into it (Add)
            // or pocket it (Cut). Any other anchor is a free body, so `Cut` is withdrawn.
            // A session whose `hosts` is off (a cage) creates its own object and has no
            // boolean to offer, so it never binds one.
            self.host = if self.spec.hosts {
                self.hover
                    .as_ref()
                    .filter(|hover| hover.kind == TargetKind::Face)
                    .and_then(|hover| hover.host.clone())
            } else {
                None
            };
            if self.host.is_none() {
                self.mode = ToolMode::Add;
            }
            self.rebuild();
        }
    }

    fn items(&self) -> &[ShapeItem] {
        &self.items
    }

    fn hover(&mut self, target: Option<&HoverTarget>) {
        if self.anchor.is_some() {
            return;
        }
        self.hover = target.cloned();
        self.rebuild();
    }

    fn anchor(&self) -> Option<Vector3> {
        // The corner the box grows from: the press once it is placed, else the placement
        // the ghost is sitting on.
        self.anchor
            .or_else(|| self.hover.as_ref().map(|target| target.frame.origin))
    }

    fn status(&self) -> ToolStatus {
        ToolStatus::new(
            self.spec.id,
            self.spec.label,
            usize::from(self.anchor.is_some()),
            self.hint(),
        )
        .with_fields(self.fields())
        .with_mode(self.mode, self.host.is_some())
    }

    fn set_field(&mut self, id: &str, text: &str) -> bool {
        self.edit(id, text)
    }

    fn set_mode(&mut self, mode: ToolMode) -> bool {
        // Only a face anchor has a body to boolean against.
        if self.host.is_none() || self.mode == mode {
            return false;
        }
        self.mode = mode;
        self.rebuild();
        true
    }

    fn cancel(&mut self) -> bool {
        let had = self.hover.is_some() || self.anchor.is_some() || self.host.is_some();
        self.hover = None;
        self.anchor = None;
        self.host = None;
        self.mode = ToolMode::Add;
        self.rebuild();
        had
    }

    fn finish(&mut self) -> Option<InteractionCommit> {
        let [w, l, h] = self.size();
        if w < BOX_MIN_SIZE || l < BOX_MIN_SIZE || h < BOX_MIN_SIZE {
            return None;
        }
        let origin = self.origin();
        let [u, v, n] = self.basis();
        let cut = self.mode == ToolMode::Cut && self.host.is_some();
        let signed = self.signed_height();
        let action = if cut {
            BOX_ACTION_CUT
        } else {
            BOX_ACTION_CREATE
        };
        // `.creating()` stays true for a hosted box too: the tool shows the box as its
        // own ghost and the edition owns the transaction (a hidden tool body plus the
        // fuse/cut feature), exactly as a workplane box owns its `Part::Feature`.
        let mut commit = InteractionCommit::new(self.spec.manipulator, 0, action)
            .with_values(vec![
                w, l, signed, origin.x, origin.y, origin.z, u.x, u.y, u.z, v.x, v.y, v.z, n.x,
                n.y, n.z,
            ])
            .with_readout(format!(
                "{}{w:.1} × {l:.1} × {h:.1} mm",
                if cut || self.host.is_some() {
                    format!("{} ", self.mode.symbol())
                } else {
                    String::new()
                }
            ))
            .creating();
        if let Some(host) = self.host.clone() {
            commit = commit.with_host(host);
        }
        self.hover = None;
        self.anchor = None;
        self.host = None;
        self.mode = ToolMode::Add;
        self.rebuild();
        Some(commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workplane;
    use crate::gizmo::ManipulatorFrame;
    use crate::interaction::Tool;

    #[test]
    fn the_default_is_a_twenty_millimetre_cube_with_three_fields() {
        let tool = BoxTool::new();
        assert_eq!(tool.size(), [20.0, 20.0, 20.0]);
        let status = tool.status();
        assert!(status.active);
        assert_eq!(
            status.fields.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            vec!["w", "l", "h"]
        );
        assert_eq!(status.fields[0].value, "20.00");
        assert_eq!(status.fields[0].unit, "mm");
        // The ghost is already drawn: the box is ready before any click.
        assert_eq!(tool.items()[0].positions().len(), 8);
    }

    #[test]
    fn a_field_write_back_resizes_the_ghost_and_the_commit() {
        let mut tool = BoxTool::new();
        assert!(tool.set_field("w", "35.5"));
        assert_eq!(tool.size(), [35.5, 20.0, 20.0]);
        assert_eq!(tool.status().fields[0].value, "35.50");
        // The corner moved: the ghost's far corner is `origin + (35.5, 0, 0)`.
        let positions = tool.items()[0].positions().to_vec();
        assert_eq!(positions[1], [35.5, 0.0, 0.0]);

        // A refusal leaves the tool as it was.
        assert!(!tool.set_field("w", "wide"));
        assert!(!tool.set_field("w", "0"));
        assert!(!tool.set_field("q", "3"));
        assert_eq!(tool.size(), [35.5, 20.0, 20.0]);

        let commit = tool.finish().expect("a commit");
        assert!(commit.creates);
        assert_eq!(commit.manipulator, BOX_MANIPULATOR_ID);
        assert_eq!(&commit.values[0..3], &[35.5, 20.0, 20.0]);
        assert_eq!(&commit.values[3..6], &[0.0, 0.0, 0.0], "the world origin");
        assert_eq!(commit.readout, "35.5 × 20.0 × 20.0 mm");
    }

    #[test]
    fn a_hovering_face_places_the_box_on_that_plane() {
        let target = HoverTarget {
            frame: ManipulatorFrame {
                origin: Vector3::new(5.0, 5.0, 10.0),
                basis: [
                    Vector3::new(1.0, 0.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                    Vector3::new(0.0, 0.0, 1.0),
                ],
            },
            host: Some(crate::interaction::CreationHost::element(1, "Face6")),
            kind: crate::interaction::TargetKind::Face,
        };
        let mut tool = BoxTool::new();
        tool.hover(Some(&target));
        assert_eq!(tool.origin(), Vector3::new(5.0, 5.0, 10.0));
        let commit = tool.finish().expect("a commit");
        assert_eq!(&commit.values[3..6], &[5.0, 5.0, 10.0]);
        // A box is a new body, so it names no host.
        assert!(commit.host.is_none());
    }

    /// A press on a planar face binds that body, so the strip offers `⊕ Add` / `⊖ Cut`.
    /// A hover alone does not: the click is what anchors the frame.
    #[test]
    fn a_face_press_binds_the_host_and_the_mode_toggles() {
        use crate::input::PointerEvent;

        let target = HoverTarget {
            frame: ManipulatorFrame {
                origin: Vector3::new(5.0, 5.0, 10.0),
                basis: [
                    Vector3::new(1.0, 0.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                    Vector3::new(0.0, 0.0, 1.0),
                ],
            },
            host: Some(crate::interaction::CreationHost::element(1, "Face6")),
            kind: crate::interaction::TargetKind::Face,
        };
        let mut tool = BoxTool::new();
        tool.hover(Some(&target));
        assert!(
            !tool.status().mode_switchable,
            "a hover is not an anchor: no body is bound yet"
        );

        tool.on_event(
            &PointerEvent {
                kind: PointerKind::Down,
                position: [0, 0],
                button: Some(MouseButton::Left),
                hit: None,
                projection: None,
            },
            Some(Snap {
                point: [5.0, 5.0, 10.0],
                kind: crate::snap::SnapKind::Point,
                local: None,
                major: false,
            }),
        );
        let status = tool.status();
        assert_eq!(status.mode, Some(ToolMode::Add));
        assert!(status.mode_switchable, "the face is the host");
        assert!(tool.set_mode(ToolMode::Cut), "a hosted box can cut");
        assert_eq!(tool.status().mode, Some(ToolMode::Cut));

        let commit = tool.finish().expect("a commit");
        assert_eq!(commit.action, BOX_ACTION_CUT);
        assert!(commit.creates, "the edition owns the transaction");
        let host = commit.host.expect("the face rides on the commit");
        assert_eq!(host.element_name(), Some("Face6"));
        // A cut grows into the body along `-n`, expressed as a **negative height** in the
        // face's own frame — the frame itself is not flipped, so the footprint stays on
        // the side of the anchor the preview showed.
        assert_eq!(&commit.values[12..15], &[0.0, 0.0, 1.0], "the face normal");
        assert_eq!(commit.values[2], -20.0, "the signed height");
    }

    /// Switching `⊕ Add` → `⊖ Cut` keeps the footprint and the frame; only the height
    /// changes sign, so the pocket grows **into** the face under the pointer.
    ///
    /// This is the bug the first capture showed: flipping `u` to follow the normal kept
    /// the frame right-handed but mirrored the footprint across the anchor, so the box
    /// jumped to the other side of the click and the readout disagreed with the cursor.
    #[test]
    fn a_cut_keeps_the_add_footprint_and_only_turns_the_height_around() {
        use crate::input::PointerEvent;

        let target = HoverTarget {
            frame: ManipulatorFrame {
                origin: Vector3::new(5.0, 5.0, 10.0),
                basis: [
                    Vector3::new(1.0, 0.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                    Vector3::new(0.0, 0.0, 1.0),
                ],
            },
            host: Some(crate::interaction::CreationHost::element(1, "Face6")),
            kind: crate::interaction::TargetKind::Face,
        };
        let press = |tool: &mut BoxTool| {
            tool.hover(Some(&target));
            tool.on_event(
                &PointerEvent {
                    kind: PointerKind::Down,
                    position: [0, 0],
                    button: Some(MouseButton::Left),
                    hit: None,
                    projection: None,
                },
                Some(Snap {
                    point: [5.0, 5.0, 10.0],
                    kind: crate::snap::SnapKind::Point,
                    local: None,
                    major: false,
                }),
            );
        };

        let mut add = BoxTool::new();
        press(&mut add);
        let add_commit = add.finish().expect("an add commit");

        let mut cut = BoxTool::new();
        press(&mut cut);
        assert!(cut.set_mode(ToolMode::Cut));
        assert!(cut.signed_height() < 0.0, "a cut grows into the body");
        let cut_commit = cut.finish().expect("a cut commit");

        // The anchor and the frame are identical: same corner, same footprint axes.
        assert_eq!(&cut_commit.values[3..15], &add_commit.values[3..15]);
        assert_eq!(cut_commit.values[0], add_commit.values[0]);
        assert_eq!(cut_commit.values[1], add_commit.values[1]);
        // Only the height is turned around, so the box extends below the face.
        assert_eq!(cut_commit.values[2], -add_commit.values[2]);
    }

    /// Typing `H = -N` is the keyboard spelling of `⊖ Cut`.
    ///
    /// The strip shows the depth (positive) and the chip shows the direction; a refused
    /// negative used to leave `-N` in the field while the commit kept the old depth.
    #[test]
    fn a_negative_height_cuts_a_hosted_box() {
        use crate::input::PointerEvent;

        let target = HoverTarget {
            frame: ManipulatorFrame {
                origin: Vector3::new(5.0, 5.0, 10.0),
                basis: [
                    Vector3::new(1.0, 0.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                    Vector3::new(0.0, 0.0, 1.0),
                ],
            },
            host: Some(crate::interaction::CreationHost::element(1, "Face6")),
            kind: crate::interaction::TargetKind::Face,
        };
        let press = |tool: &mut BoxTool| {
            tool.hover(Some(&target));
            tool.on_event(
                &PointerEvent {
                    kind: PointerKind::Down,
                    position: [0, 0],
                    button: Some(MouseButton::Left),
                    hit: None,
                    projection: None,
                },
                Some(Snap {
                    point: [5.0, 5.0, 10.0],
                    kind: crate::snap::SnapKind::Point,
                    local: None,
                    major: false,
                }),
            );
        };

        let mut tool = BoxTool::new();
        press(&mut tool);
        assert_eq!(tool.status().mode, Some(ToolMode::Add));
        assert!(tool.set_field("h", "-7"), "a hosted negative height is a cut");
        assert_eq!(tool.status().mode, Some(ToolMode::Cut));
        assert_eq!(tool.size()[2], 7.0, "the field keeps the magnitude");
        assert_eq!(tool.signed_height(), -7.0);
        let commit = tool.finish().expect("a cut commit");
        assert_eq!(commit.action, BOX_ACTION_CUT);
        assert_eq!(commit.values[2], -7.0);

        // Nothing to cut into: an unhosted negative height is still refused, and the tool
        // keeps the value it had.
        let mut free = BoxTool::new();
        free.hover(Some(&HoverTarget::of_workplane(&Workplane::world())));
        assert!(!free.set_field("h", "-7"));
        assert_eq!(free.size()[2], BOX_DEFAULT_SIZE);
    }

    #[test]
    fn a_workplane_anchor_cannot_cut() {
        use crate::input::PointerEvent;

        let mut tool = BoxTool::new();
        tool.hover(Some(&HoverTarget::of_workplane(&Workplane::world())));
        tool.on_event(
            &PointerEvent {
                kind: PointerKind::Down,
                position: [0, 0],
                button: Some(MouseButton::Left),
                hit: None,
                projection: None,
            },
            Some(Snap {
                point: [2.0, 3.0, 0.0],
                kind: crate::snap::SnapKind::Point,
                local: None,
                major: false,
            }),
        );
        assert!(!tool.status().mode_switchable);
        assert!(!tool.set_mode(ToolMode::Cut), "there is no body to cut");
        let commit = tool.finish().expect("a commit");
        assert_eq!(commit.action, BOX_ACTION_CREATE);
        assert!(commit.host.is_none());
    }

    /// The tool publishes the corner it is working at, so a host can put the session's
    /// `✗`/`✓` pair **beside the box** instead of under the pointer (where the next click
    /// lands).
    #[test]
    fn the_anchor_is_the_corner_the_box_grows_from() {
        let mut tool = BoxTool::new();
        assert_eq!(tool.anchor(), None, "nothing placed and no hover: no anchor");

        // The hovered placement: the ghost's corner, before any click.
        let target = HoverTarget::of_workplane(&Workplane::world());
        tool.hover(Some(&target));
        assert_eq!(tool.anchor(), Some(target.frame.origin));

        // A press replaces it with the corner it anchored.
        tool.on_event(
            &PointerEvent {
                kind: PointerKind::Down,
                position: [0, 0],
                button: Some(MouseButton::Left),
                hit: None,
                projection: None,
            },
            Some(Snap {
                point: [2.0, 3.0, 4.0],
                kind: crate::snap::SnapKind::Point,
                local: None,
                major: false,
            }),
        );
        assert_eq!(tool.anchor(), Some(Vector3::new(2.0, 3.0, 4.0)));
    }

    #[test]
    fn a_click_anchors_the_corner_and_enter_still_finishes() {
        use crate::input::PointerEvent;

        let mut tool = BoxTool::new();
        assert_eq!(tool.status().points, 0);
        tool.on_event(
            &PointerEvent {
                kind: PointerKind::Down,
                position: [0, 0],
                button: Some(MouseButton::Left),
                hit: None,
                projection: None,
            },
            Some(Snap {
                point: [2.0, 3.0, 4.0],
                kind: crate::snap::SnapKind::Point,
                local: None,
                major: false,
            }),
        );
        assert_eq!(tool.status().points, 1);
        assert_eq!(tool.origin(), Vector3::new(2.0, 3.0, 4.0));
        // The click did not complete the tool: `Enter` is what creates the box.
        assert!(!tool.completed());
        let commit = tool.finish().expect("a commit");
        assert_eq!(&commit.values[3..6], &[2.0, 3.0, 4.0]);
        assert!(tool.hover.is_none() && tool.anchor.is_none(), "the commit owns the box");
    }

    /// A workbench's own box-shaped primitive: the same placement and fields, its own
    /// commit id, its own size, and a hull-only ghost that never binds a host.
    #[test]
    fn a_spec_renames_the_commit_and_can_draw_only_the_hull() {
        use crate::input::PointerEvent;

        let mut tool = BoxTool::with_spec(BoxToolSpec {
            id: "cage",
            label: "Cage",
            manipulator: "cage",
            default_size: [40.0, 30.0, 20.0],
            hint: "place it",
            filled: false,
            hosts: false,
        });
        let status = tool.status();
        assert_eq!(status.id, "cage");
        assert_eq!(status.label, "Cage");
        assert_eq!(status.hint, "place it");
        assert_eq!(
            status.fields.iter().map(|field| field.value.clone()).collect::<Vec<_>>(),
            vec!["40.00", "30.00", "20.00"]
        );
        // Twelve edges, no faces: the ghost is the control hull, not a solid.
        assert_eq!(tool.items()[0].positions().len(), 8);
        assert!(tool.items()[0].triangles().is_empty());

        // A press on a face still anchors, but binds no host, so no `⊕ Add` / `⊖ Cut`.
        let target = HoverTarget {
            frame: ManipulatorFrame {
                origin: Vector3::new(5.0, 5.0, 10.0),
                basis: [
                    Vector3::new(1.0, 0.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                    Vector3::new(0.0, 0.0, 1.0),
                ],
            },
            host: Some(crate::interaction::CreationHost::element(1, "Face6")),
            kind: crate::interaction::TargetKind::Face,
        };
        tool.hover(Some(&target));
        tool.on_event(
            &PointerEvent {
                kind: PointerKind::Down,
                position: [0, 0],
                button: Some(MouseButton::Left),
                hit: None,
                projection: None,
            },
            Some(Snap {
                point: [5.0, 5.0, 10.0],
                kind: crate::snap::SnapKind::Point,
                local: None,
                major: false,
            }),
        );
        assert!(!tool.status().mode_switchable, "a hull has no host to boolean");

        let commit = tool.finish().expect("a commit");
        assert_eq!(commit.manipulator, "cage");
        assert_eq!(commit.action, BOX_ACTION_CREATE);
        assert!(commit.creates);
        assert!(commit.host.is_none());
        assert_eq!(&commit.values[0..3], &[40.0, 30.0, 20.0]);
        assert_eq!(&commit.values[3..6], &[5.0, 5.0, 10.0]);
    }
}
