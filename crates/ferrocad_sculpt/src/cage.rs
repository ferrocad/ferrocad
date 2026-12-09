//! The cage point grip: grab a control point of a Sculpt cage and drag it.
//!
//! The Sculpt display hook publishes a cage's control points as stage **vertices**
//! whose parts are named `Point0`, `Point1`, … (see
//! `python/ferrocad_sculpt`'s display provider). This manipulator is the other half
//! of that contract: it arms on a cage selection, draws a screen-invariant marker at
//! every control point, and a drag of one marker commits the point's new world
//! position.
//!
//! ```text
//! press on a marker ──▶ drag in the camera plane ──▶ release
//!                                                    │
//!                       cage_point/move, Point3, [x, y, z]
//!                                                    ▼
//!                         the app script's `interaction` provider:
//!                         one transaction → CagePoints[3] = (x, y, z) → recompute,
//!                         which rebuilds the preview mesh and the linked skin
//! ```
//!
//! The manipulator names no document: it reads the points from the stage and hands
//! its commit to whoever registered the `cage_point` verb. That keeps the edition's
//! geometry knowledge in one place (the bundle) and the interaction seam generic.
//!
//! The drag is **screen-parallel**: the point moves in the plane through its press
//! position that faces the camera. That is what a vertex drag should do, and it needs
//! no axis to pick. The typed twin ([`Manipulator::numeric_fields`]) is X/Y/Z, so a
//! value can be typed or nudged instead of dragged.

use ferrocad_geom::SelectionRef;
use ferrocad_graphics::Camera;
use ferrocad_stage::gizmo::GizmoStyle;
use ferrocad_stage::screen::{camera_right, camera_up, project_device, scale_for};
use ferrocad_stage::{DrawMode, InteractionCommit, Manipulator, NumericField, ShapeItem, Stage};
use ferrocad_types::Vector3;

/// The interaction verb a control-point drag reports (the app script's `manipulator`).
pub const CAGE_POINT_ID: &str = "cage_point";

/// The operation a control-point drag reports (the app script's `action`).
pub const CAGE_POINT_MOVE: &str = "move";

/// The interaction verb a hull-edge drag reports.
pub const CAGE_EDGE_ID: &str = "cage_edge";

/// The operation a hull-edge drag reports: both endpoints move by one delta.
pub const CAGE_EDGE_SLIDE: &str = "slide";

/// The interaction verb a cage-face drag reports.
pub const CAGE_FACE_ID: &str = "cage_face";

/// The operation a cage-face drag reports: pull the face along its normal.
pub const CAGE_FACE_EXTRUDE: &str = "extrude";

/// The prefix the display hook gives each control point's part name.
const POINT_PREFIX: &str = "Point";

/// The prefix the display hook gives each cage-face handle.
const FACE_PREFIX: &str = "Face";

/// The prefix the display hook gives each hull edge (`Edge<a>-<b>`).
const EDGE_PREFIX: &str = "Edge";

/// The marker's radius, in device pixels.
const MARKER_PIXELS: f64 = 5.0;

/// The smallest grab radius, in device pixels.
const MIN_HIT_RADIUS_PX: f64 = 8.0;

/// The pick id of the marker overlay. It is never selectable, so it only has to stay
/// clear of document entity ids and the other overlays' ranges.
const MARKER_PICK_ID: u32 = 3_900_000;

/// One control point, as the stage publishes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlPoint {
    /// The index in the cage's own `CagePoints` order.
    pub index: usize,
    /// The world position the marker sits on.
    pub position: Vector3,
}

/// What a handle edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandleKind {
    /// One control point (`Point<n>`); the commit names that point.
    Point(usize),
    /// A hull edge (`Edge<a>-<b>`); the commit is one world delta for both.
    Edge(usize, usize),
    /// A cage face (`Face<n>`); the commit is the new centroid, and the script
    /// projects it onto the face normal.
    Face(usize),
}

/// One draggable handle: what it edits and where its marker sits.
#[derive(Clone, Copy, Debug)]
struct CageHandle {
    kind: HandleKind,
    position: Vector3,
}

/// An active drag.
#[derive(Clone, Copy, Debug)]
struct CagePress {
    handle: HandleKind,
    /// The handle's position when the drag began.
    origin: Vector3,
    /// The pointer position at the press, in device pixels.
    device: [f64; 2],
    /// The current position.
    current: Vector3,
}

/// A grip over one cage's handles: its control points, hull edges and faces.
#[derive(Clone, Debug)]
pub struct CagePointGrip {
    /// The stage entity the cage is drawn as.
    target: u32,
    points: Vec<ControlPoint>,
    handles: Vec<CageHandle>,
    press: Option<CagePress>,
    /// The last released press whose commit the host is still deciding on. It keeps
    /// the readout (and the `✗`/`✓` pair hanging off it) beside the value after the
    /// pointer lets go.
    released: Option<CagePress>,
    hovered: Option<HandleKind>,
    style: GizmoStyle,
    markers: ShapeItem,
    preview: ShapeItem,
    /// The view and the positions the cached geometry was built for.
    view: Option<ferrocad_types::Matrix4>,
    built: Option<Vec<[f32; 3]>>,
}

impl CagePointGrip {
    /// A grip over `points` on stage entity `target`.
    ///
    /// This is the point-only form; [`cage_manipulator`] uses
    /// [`with_handles`](Self::with_handles) so a cage's hull edges and faces arm
    /// the same grip.
    pub fn new(target: u32, points: Vec<ControlPoint>) -> Self {
        let handles = points
            .iter()
            .map(|point| CageHandle {
                kind: HandleKind::Point(point.index),
                position: point.position,
            })
            .collect();
        Self::with_handles(target, points, handles)
    }

    /// A grip over `points` and `handles` on stage entity `target`.
    fn with_handles(target: u32, points: Vec<ControlPoint>, handles: Vec<CageHandle>) -> Self {
        let style = GizmoStyle::default();
        let ghost_alpha = style.ghost_alpha;
        let markers = ShapeItem::new(MARKER_PICK_ID)
            .with_draw_mode(DrawMode::Shaded)
            .with_selectable(false)
            .with_ribbon_aa();
        let preview = ShapeItem::new(MARKER_PICK_ID + 1)
            .with_draw_mode(DrawMode::Shaded)
            .with_selectable(false)
            .with_blended_surface()
            .with_ghost_surface()
            .with_ghost_alpha(ghost_alpha)
            .with_ribbon_aa();
        let mut grip = Self {
            target,
            points,
            handles,
            press: None,
            released: None,
            hovered: None,
            style,
            markers,
            preview,
            view: None,
            built: None,
        };
        grip.apply_color();
        grip
    }

    /// The entity the grip edits.
    pub fn target_id(&self) -> u32 {
        self.target
    }

    /// The control points, in the cage's order.
    pub fn points(&self) -> &[ControlPoint] {
        &self.points
    }

    /// The control point being dragged, if a point is (`None` for an edge or face).
    pub fn dragged(&self) -> Option<usize> {
        match self.press.map(|press| press.handle) {
            Some(HandleKind::Point(index)) => Some(index),
            _ => None,
        }
    }

    /// The handle being dragged or hovered.
    fn active(&self) -> Option<HandleKind> {
        self.press.map(|press| press.handle).or(self.hovered)
    }

    /// The press the readout describes: the live drag, else the released edit the
    /// host is holding for `✗`/`✓`.
    fn readout_press(&self) -> Option<CagePress> {
        self.press.or(self.released)
    }

    /// The marker item (drawn always) and the preview item (only while dragging).
    fn preview_item(&self) -> &ShapeItem {
        &self.preview
    }

    fn stroke_color(&self) -> [f32; 4] {
        let token = if self.press.is_some() || self.hovered.is_some() {
            self.style.active
        } else {
            self.style.inactive
        };
        [token[0], token[1], token[2], token[3] * self.style.opacity]
    }

    fn apply_color(&mut self) {
        let color = self.stroke_color();
        self.markers.set_surface_color(color);
        self.markers.set_edge_color(color);
        self.markers.set_ghost_alpha(self.style.ghost_alpha);
        let ghost = [
            self.style.active[0],
            self.style.active[1],
            self.style.active[2],
            self.style.active[3] * self.style.opacity * self.style.ghost_alpha,
        ];
        self.preview.set_surface_color(ghost);
        self.preview.set_edge_color(color);
        self.preview.set_ghost_alpha(self.style.ghost_alpha);
    }

    /// Apply the workspace gizmo style. Returns whether the style changed.
    pub fn set_style(&mut self, style: &GizmoStyle) -> bool {
        if self.style == *style {
            return false;
        }
        self.style = style.clone();
        self.built = None;
        self.apply_color();
        true
    }

    /// The stored position of `kind` (the handle's resting place).
    fn handle_position(&self, kind: HandleKind) -> Vector3 {
        self.handles
            .iter()
            .find(|handle| handle.kind == kind)
            .map_or(Vector3::zero(), |handle| handle.position)
    }

    /// The world position of a handle, using the drag's value for the handle being
    /// dragged.
    fn position(&self, kind: HandleKind) -> Vector3 {
        match self.press {
            Some(press) if press.handle == kind => press.current,
            _ => self.handle_position(kind),
        }
    }

    /// Where a handle is **drawn**: the live drag or the released value the host is
    /// still deciding on, so the preview does not snap back before `✓`.
    fn visual_position(&self, kind: HandleKind) -> Vector3 {
        match self.readout_press() {
            Some(press) if press.handle == kind => press.current,
            _ => self.handle_position(kind),
        }
    }

    /// A control point's position as the edit would leave it.
    ///
    /// A point drag moves one control point; an edge slide moves both endpoints by the
    /// same delta. A face extrude leaves the existing hull where it is (the commit
    /// duplicates the loop), so its corners stay at rest here.
    fn preview_control(&self, index: usize, press: &CagePress) -> Vector3 {
        let rest = self
            .points
            .iter()
            .find(|point| point.index == index)
            .map_or(Vector3::zero(), |point| point.position);
        match press.handle {
            HandleKind::Point(moved) if moved == index => press.current,
            HandleKind::Edge(first, second) if first == index || second == index => {
                rest.add(&press.current.sub(&press.origin))
            }
            _ => rest,
        }
    }

    /// The nearest handle to `device` within the grab radius.
    fn nearest(&self, camera: &Camera, device: [i32; 2]) -> Option<HandleKind> {
        let pointer = [f64::from(device[0]), f64::from(device[1])];
        let slop = self.style.hit_radius_px.max(MIN_HIT_RADIUS_PX);
        let mut best: Option<(f64, HandleKind)> = None;
        for handle in &self.handles {
            let Some(projected) = project_device(camera, self.position(handle.kind)) else {
                continue;
            };
            let dx = projected[0] - pointer[0];
            let dy = projected[1] - pointer[1];
            let distance = (dx * dx + dy * dy).sqrt();
            if distance <= slop && best.is_none_or(|(best, _)| distance < best) {
                best = Some((distance, handle.kind));
            }
        }
        best.map(|(_, kind)| kind)
    }

    /// Whether `device` is on a handle.
    pub fn hit(&self, camera: &Camera, device: [i32; 2]) -> bool {
        self.nearest(camera, device).is_some()
    }

    /// Begin a drag of the handle under `device`.
    pub fn begin_drag(&mut self, camera: &Camera, device: [i32; 2]) -> bool {
        let Some(kind) = self.nearest(camera, device) else {
            return false;
        };
        let origin = self.handle_position(kind);
        self.released = None;
        self.press = Some(CagePress {
            handle: kind,
            origin,
            device: [f64::from(device[0]), f64::from(device[1])],
            current: origin,
        });
        self.hovered = Some(kind);
        self.built = None;
        self.apply_color();
        true
    }

    /// Advance the drag in the camera plane. Returns whether the value changed.
    pub fn drag_to(&mut self, camera: &Camera, device: [i32; 2]) -> bool {
        let Some(press) = self.press else {
            return false;
        };
        let world_per_pixel = scale_for(camera, press.origin, 1.0).max(1e-12);
        let dx = (f64::from(device[0]) - press.device[0]) * world_per_pixel;
        let dy = (f64::from(device[1]) - press.device[1]) * world_per_pixel;
        let moved = press
            .origin
            .add(&camera_right(camera).scale(dx))
            .add(&camera_up(camera).scale(dy));
        if moved.sub(&press.current).length() <= 1e-12 {
            return false;
        }
        self.press = Some(CagePress {
            current: moved,
            ..press
        });
        true
    }

    /// End the drag, returning the commit (if the handle moved).
    pub fn end_drag(&mut self) -> Option<InteractionCommit> {
        let press = self.press.take()?;
        self.built = None;
        self.apply_color();
        if press.current.sub(&press.origin).length() <= 1e-12 {
            return None;
        }
        // Keep the value: the finish pair anchors to it until the host decides.
        self.released = Some(press);
        Some(self.commit(press.handle, press.current))
    }

    /// Cancel the drag. Returns whether a drag was active.
    pub fn cancel_drag(&mut self) -> bool {
        let Some(press) = self.press.take() else {
            return false;
        };
        let _ = press;
        self.released = None;
        self.built = None;
        self.apply_color();
        true
    }

    fn element(kind: HandleKind) -> String {
        match kind {
            HandleKind::Point(index) => format!("{POINT_PREFIX}{index}"),
            HandleKind::Edge(first, second) => format!("{EDGE_PREFIX}{first}-{second}"),
            HandleKind::Face(index) => format!("{FACE_PREFIX}{index}"),
        }
    }

    fn commit(&self, kind: HandleKind, current: Vector3) -> InteractionCommit {
        let (manipulator, action, values) = match kind {
            HandleKind::Point(_) => (
                CAGE_POINT_ID,
                CAGE_POINT_MOVE,
                [current.x, current.y, current.z],
            ),
            HandleKind::Edge(_, _) => {
                // The edge is one rigid move: both endpoints take the same delta, so
                // the commit is a world vector, not two positions.
                let delta = current.sub(&self.handle_position(kind));
                (
                    CAGE_EDGE_ID,
                    CAGE_EDGE_SLIDE,
                    [delta.x, delta.y, delta.z],
                )
            }
            HandleKind::Face(_) => (
                CAGE_FACE_ID,
                CAGE_FACE_EXTRUDE,
                [current.x, current.y, current.z],
            ),
        };
        InteractionCommit::new(manipulator, self.target, action)
            .with_element(Self::element(kind))
            .with_values(values)
            .with_readout(self.readout_for(kind, current))
    }

    fn readout_for(&self, kind: HandleKind, current: Vector3) -> String {
        match kind {
            HandleKind::Point(index) => format!(
                "P{index}  {:.2}, {:.2}, {:.2} mm",
                current.x, current.y, current.z
            ),
            HandleKind::Edge(first, second) => {
                let delta = current.sub(&self.handle_position(kind));
                format!(
                    "E{first}-{second}  {delta_x:+.2}, {delta_y:+.2}, {delta_z:+.2} mm",
                    delta_x = delta.x,
                    delta_y = delta.y,
                    delta_z = delta.z,
                )
            }
            HandleKind::Face(index) => format!(
                "F{index}  {:.2}, {:.2}, {:.2} mm",
                current.x, current.y, current.z
            ),
        }
    }

    /// Rebuild the handles (and the preview) after a camera or value change.
    fn rebuild(&mut self, camera: &Camera) {
        let radius = scale_for(
            camera,
            self.handles
                .first()
                .map_or(Vector3::zero(), |handle| handle.position),
            MARKER_PIXELS,
        );
        let mut positions_out = Vec::new();
        let mut triangles = Vec::new();
        let mut parts = Vec::new();
        for (slot, handle) in self.handles.iter().enumerate() {
            let position = self.visual_position(handle.kind);
            let marker = match handle.kind {
                HandleKind::Point(_) => radius,
                HandleKind::Edge(_, _) => radius * 0.8,
                HandleKind::Face(_) => radius * 0.65,
            };
            push_marker(
                [position.x as f32, position.y as f32, position.z as f32],
                marker,
                slot as u32,
                &mut positions_out,
                &mut triangles,
                &mut parts,
            );
        }
        self.markers
            .set_mesh(positions_out, Vec::new(), triangles, Vec::new(), parts);

        // The preview is the *cage's* answer, not just a rubber line: every hull edge is
        // redrawn with the edited control point (or both ends of a slid edge) at the
        // drag's value. The document half owns the subdivision, so the surface follows
        // on `✓`; the control hull is what the user is dragging, and it moves live.
        let mut preview_positions = Vec::new();
        let mut preview_triangles = Vec::new();
        let mut preview_parts = Vec::new();
        if let Some(press) = self.readout_press() {
            if !matches!(press.handle, HandleKind::Face(_)) {
                let width = radius * 0.18;
                for handle in &self.handles {
                    let HandleKind::Edge(first, second) = handle.kind else {
                        continue;
                    };
                    let head = self.preview_control(first, &press);
                    let tail = self.preview_control(second, &press);
                    push_segment(
                        [head.x as f32, head.y as f32, head.z as f32],
                        [tail.x as f32, tail.y as f32, tail.z as f32],
                        width,
                        &mut preview_positions,
                        &mut preview_triangles,
                        &mut preview_parts,
                    );
                }
            }
            let from = press.origin;
            let to = press.current;
            push_segment(
                [from.x as f32, from.y as f32, from.z as f32],
                [to.x as f32, to.y as f32, to.z as f32],
                radius * 0.25,
                &mut preview_positions,
                &mut preview_triangles,
                &mut preview_parts,
            );
            push_marker(
                [to.x as f32, to.y as f32, to.z as f32],
                radius * 1.5,
                1,
                &mut preview_positions,
                &mut preview_triangles,
                &mut preview_parts,
            );
        }
        self.preview.set_mesh(
            preview_positions,
            Vec::new(),
            preview_triangles,
            Vec::new(),
            preview_parts,
        );
        self.view = Some(camera.view);
        self.built = Some(
            self.handles
                .iter()
                .map(|handle| {
                    let position = self.position(handle.kind);
                    [position.x as f32, position.y as f32, position.z as f32]
                })
                .collect(),
        );
    }
}

/// Push one screen-invariant octahedron marker (`part` tags its triangles).
fn push_marker(
    centre: [f32; 3],
    radius: f64,
    part: u32,
    positions: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<u32>,
    parts: &mut Vec<u32>,
) {
    let base = positions.len() as u32;
    let r = radius as f32;
    let [x, y, z] = centre;
    positions.extend([
        [x + r, y, z],
        [x - r, y, z],
        [x, y + r, z],
        [x, y - r, z],
        [x, y, z + r],
        [x, y, z - r],
    ]);
    for (a, b, c) in [
        (0, 2, 4),
        (2, 1, 4),
        (1, 3, 4),
        (3, 0, 4),
        (2, 0, 5),
        (1, 2, 5),
        (3, 1, 5),
        (0, 3, 5),
    ] {
        triangles.extend([base + a, base + b, base + c]);
        parts.push(part);
    }
}

/// Push one thin screen-facing quad as the drag's rubber line.
fn push_segment(
    from: [f32; 3],
    to: [f32; 3],
    half_width: f64,
    positions: &mut Vec<[f32; 3]>,
    triangles: &mut Vec<u32>,
    parts: &mut Vec<u32>,
) {
    // A screen-parallel drag is drawn in a plane that faces the camera only
    // approximately; a flat quad between the two points, widened sideways in world X/Y
    // of the segment, is enough for a readout line and never picks.
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let length = (dx * dx + dy * dy).sqrt().max(1e-9);
    let nx = (-dy / length) * half_width as f32;
    let ny = (dx / length) * half_width as f32;
    let base = positions.len() as u32;
    positions.extend([
        [from[0] + nx, from[1] + ny, from[2]],
        [from[0] - nx, from[1] - ny, from[2]],
        [to[0] - nx, to[1] - ny, to[2]],
        [to[0] + nx, to[1] + ny, to[2]],
    ]);
    triangles.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    parts.extend([0, 0]);
}

impl Manipulator for CagePointGrip {
    fn id(&self) -> &str {
        CAGE_POINT_ID
    }

    fn items(&self) -> &[ShapeItem] {
        std::slice::from_ref(&self.markers)
    }

    fn preview_items(&self) -> &[ShapeItem] {
        std::slice::from_ref(self.preview_item())
    }

    fn is_dragging(&self) -> bool {
        self.press.is_some()
    }

    fn is_pending(&self) -> bool {
        // The released value is still shown (and the hull still deformed) until the
        // host's `✓`/`✗` decides it.
        self.released.is_some()
    }

    fn hit(&self, camera: &Camera, device: [i32; 2]) -> bool {
        CagePointGrip::hit(self, camera, device)
    }

    fn drag_begin(&mut self, camera: &Camera, device: [i32; 2]) -> bool {
        CagePointGrip::begin_drag(self, camera, device)
    }

    fn drag_update(&mut self, camera: &Camera, device: [i32; 2]) -> bool {
        let moved = CagePointGrip::drag_to(self, camera, device);
        if moved {
            self.rebuild(camera);
        }
        moved
    }

    fn drag_end(&mut self) -> Option<InteractionCommit> {
        CagePointGrip::end_drag(self)
    }

    fn drag_cancel(&mut self) -> bool {
        CagePointGrip::cancel_drag(self)
    }

    fn set_hovered(&mut self, hovered: bool) -> bool {
        let next = if hovered { self.hovered } else { None };
        if self.hovered == next {
            return false;
        }
        self.hovered = next;
        self.apply_color();
        true
    }

    fn refresh(&mut self, camera: &Camera) -> bool {
        self.rebuild(camera);
        true
    }

    fn set_style(&mut self, style: &GizmoStyle) -> bool {
        CagePointGrip::set_style(self, style)
    }

    fn anchor(&self) -> Option<Vector3> {
        let kind = self.active()?;
        Some(self.position(kind))
    }

    fn anchors(&self) -> Vec<(String, Vector3)> {
        // While a value is live or held, its handle is reported where the drag put it,
        // not where the marker rests: the pair the host shows hangs off that point.
        let readout = self.readout_press();
        self.handles
            .iter()
            .map(|handle| {
                let position = match readout {
                    Some(press) if press.handle == handle.kind => press.current,
                    _ => self.handle_position(handle.kind),
                };
                (Self::element(handle.kind), position)
            })
            .collect()
    }

    fn readout(&self) -> Option<String> {
        let press = self.readout_press()?;
        Some(self.readout_for(press.handle, press.current))
    }

    fn readout_anchor(&self, camera: &Camera) -> Option<[f64; 2]> {
        // The finish pair (`✗`/`✓`) hangs off the readout, so it follows the value
        // the drag is editing instead of the shell's fallback corner.
        let press = self.readout_press()?;
        project_device(camera, press.current)
    }

    fn numeric_fields(&self) -> Vec<NumericField> {
        let Some(kind) = self.active() else {
            return Vec::new();
        };
        let current = self.position(kind);
        match kind {
            HandleKind::Edge(_, _) => {
                // An edge slides rigidly, so its numbers are the delta from the press,
                // not a position: at rest the delta is zero.
                let delta = current.sub(&self.handle_position(kind));
                vec![
                    NumericField::millimetres("ΔX", delta.x),
                    NumericField::millimetres("ΔY", delta.y),
                    NumericField::millimetres("ΔZ", delta.z),
                ]
            }
            _ => vec![
                NumericField::millimetres("X", current.x),
                NumericField::millimetres("Y", current.y),
                NumericField::millimetres("Z", current.z),
            ],
        }
    }

    fn set_values(&mut self, values: &[f64]) -> bool {
        let (Some(&x), Some(&y), Some(&z)) = (values.first(), values.get(1), values.get(2)) else {
            return false;
        };
        let Some(kind) = self.active() else {
            return false;
        };
        let origin = match self.press {
            Some(press) => press.origin,
            None => self.handle_position(kind),
        };
        let current = match kind {
            HandleKind::Edge(_, _) => origin.add(&Vector3::new(x, y, z)),
            _ => Vector3::new(x, y, z),
        };
        if current.sub(&self.position(kind)).length() <= 1e-12 {
            return false;
        }
        self.press = Some(CagePress {
            handle: kind,
            origin,
            device: [0.0, 0.0],
            current,
        });
        true
    }

    fn pending_commit(&self) -> Option<InteractionCommit> {
        let press = self.press?;
        if press.current.sub(&press.origin).length() <= 1e-12 {
            return None;
        }
        Some(self.commit(press.handle, press.current))
    }
}

/// The Sculpt edition's manipulator factory.
///
/// Arms when the selection's item publishes cage control points (stage vertices whose
/// part names are `Point*`): the display hook is the only thing that produces those,
/// so a Part object, a mesh or the toy slab never arms this grip.
pub fn cage_manipulator(
    selection: &SelectionRef,
    stage: &Stage,
    _dress_up: ferrocad_stage::DressUpKind,
) -> Option<Box<dyn Manipulator>> {
    let item = stage.item(selection.object)?;
    let position_at = |index: u32| {
        item.positions()
            .get(index as usize)
            .map(|[x, y, z]| Vector3::new(f64::from(*x), f64::from(*y), f64::from(*z)))
    };
    let mut points = Vec::new();
    let mut handles = Vec::new();
    for &position in item.vertices() {
        let Some(part) = item.parts().get(position as usize) else {
            continue;
        };
        let Some(name) = item.part_name(*part) else {
            continue;
        };
        let Some(world) = position_at(position) else {
            continue;
        };
        if let Some(index) = part_index(name, POINT_PREFIX) {
            points.push(ControlPoint {
                index,
                position: world,
            });
            handles.push(CageHandle {
                kind: HandleKind::Point(index),
                position: world,
            });
        } else if let Some(index) = part_index(name, FACE_PREFIX) {
            handles.push(CageHandle {
                kind: HandleKind::Face(index),
                position: world,
            });
        }
    }
    // The hull edges are duplicated positions in the display row, so a segment's
    // part name survives: `Edge<a>-<b>` names the two cage points it joins.
    for segment in item.edges().chunks_exact(2) {
        let Some(part) = item.parts().get(segment[0] as usize) else {
            continue;
        };
        let Some(name) = item.part_name(*part) else {
            continue;
        };
        let Some((first, second)) = edge_indices(name) else {
            continue;
        };
        let (Some(head), Some(tail)) = (position_at(segment[0]), position_at(segment[1])) else {
            continue;
        };
        handles.push(CageHandle {
            kind: HandleKind::Edge(first, second),
            position: head.add(&tail).scale(0.5),
        });
    }
    if points.is_empty() {
        return None;
    }
    Some(Box::new(CagePointGrip::with_handles(
        selection.object,
        points,
        handles,
    )))
}

/// The number after `prefix` (`Point3` → `3`).
fn part_index(name: &str, prefix: &str) -> Option<usize> {
    name.strip_prefix(prefix)?.parse().ok()
}

/// The two indices in `Edge<a>-<b>`.
fn edge_indices(name: &str) -> Option<(usize, usize)> {
    let rest = name.strip_prefix(EDGE_PREFIX)?;
    let (first, second) = rest.split_once('-')?;
    Some((first.parse().ok()?, second.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_graphics::{Projection, Viewport};
    use ferrocad_stage::ShapeItem;
    use ferrocad_types::{Placement, Rotation};

    fn camera() -> Camera {
        Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -100.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 1000.0,
            },
            viewport: Viewport::new([400, 400], 1.0),
        }
    }

    /// A stage item shaped the way the Sculpt display hook shapes a cage: the surface
    /// triangles in part 0 and the control points as `Point*` vertices.
    fn cage_item() -> ShapeItem {
        let mut item = ShapeItem::new(7);
        item.set_tessellation(&ferrocad_geom::Tessellation {
            positions: vec![
                // Two surface triangles at part 0… (a quad's corners)
                [-10.0, -10.0, 0.0],
                [10.0, -10.0, 0.0],
                [10.0, 10.0, 0.0],
                [-10.0, 10.0, 0.0],
                // …then two control points.
                [0.0, 0.0, 0.0],
                [5.0, 5.0, 10.0],
            ],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 0, 2, 3],
            triangle_parts: vec![0, 0],
            edges: Vec::new(),
            segment_parts: Vec::new(),
            vertices: vec![4, 5],
            vertex_parts: vec![1, 2],
            parts: vec!["".to_string(), "Point0".to_string(), "Point1".to_string()],
        });
        item
    }

    /// The same row with one named hull edge and one face handle: the control points
    /// are indices 4 and 5, the edge's duplicated endpoints 6 and 7, the face centroid
    /// 8. The positions are far enough apart to hit them separately at 400 px.
    fn cage_item_with_handles() -> ShapeItem {
        let mut item = ShapeItem::new(7);
        item.set_tessellation(&ferrocad_geom::Tessellation {
            positions: vec![
                [-10.0, -10.0, 0.0],
                [10.0, -10.0, 0.0],
                [10.0, 10.0, 0.0],
                [-10.0, 10.0, 0.0],
                // Control points.
                [0.0, 0.0, 0.0],
                [20.0, 20.0, 20.0],
                // The hull edge's own endpoints (a duplicate of the two points).
                [0.0, 0.0, 0.0],
                [20.0, 20.0, 20.0],
                // The face centroid.
                [-20.0, 0.0, 0.0],
            ],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 0, 2, 3],
            triangle_parts: vec![0, 0],
            edges: vec![6, 7],
            segment_parts: vec![3],
            vertices: vec![4, 5, 8],
            vertex_parts: vec![1, 2, 4],
            parts: vec![
                "".to_string(),
                "Point0".to_string(),
                "Point1".to_string(),
                "Edge0-1".to_string(),
                "Face0".to_string(),
            ],
        });
        item
    }

    fn stage_with_cage() -> Stage {
        Stage::new().with_item(cage_item())
    }

    fn grip_with_handles() -> Box<dyn Manipulator> {
        let stage = Stage::new().with_item(cage_item_with_handles());
        cage_manipulator(
            &SelectionRef::whole(7),
            &stage,
            ferrocad_stage::DressUpKind::Fillet,
        )
        .expect("the cage arms")
    }

    fn device_of(camera: &Camera, point: Vector3) -> [i32; 2] {
        let projected = project_device(camera, point).expect("visible");
        [projected[0] as i32, projected[1] as i32]
    }

    #[test]
    fn the_factory_reads_the_published_control_points() {
        let stage = stage_with_cage();
        let mut grip = cage_manipulator(&SelectionRef::whole(7), &stage, ferrocad_stage::DressUpKind::Fillet).expect("a cage arms");
        assert_eq!(grip.id(), CAGE_POINT_ID);
        // The overlay is screen-invariant, so it is built on the first `refresh`.
        grip.refresh(&camera());
        // Two control points, each an eight-triangle marker: the surface itself is
        // not a control point, so it contributes nothing to the overlay.
        assert_eq!(grip.items()[0].triangles().len(), 2 * 8 * 3);
    }

    #[test]
    fn the_grip_keeps_the_cage_order_and_positions() {
        let grip = CagePointGrip::new(
            7,
            vec![
                ControlPoint {
                    index: 0,
                    position: Vector3::new(0.0, 0.0, 0.0),
                },
                ControlPoint {
                    index: 1,
                    position: Vector3::new(5.0, 5.0, 10.0),
                },
            ],
        );
        assert_eq!(grip.points().len(), 2);
        assert_eq!(grip.points()[1].index, 1);
        assert_eq!(grip.points()[1].position, Vector3::new(5.0, 5.0, 10.0));
    }

    #[test]
    fn the_grip_names_every_handle_for_the_inspector() {
        let grip = grip_with_handles();
        let anchors = grip.anchors();
        let names: Vec<&str> = anchors.iter().map(|(name, _)| name.as_str()).collect();
        // The names are exactly the commit elements, so a capture can press the
        // handle a script would name.
        assert_eq!(names, ["Point0", "Point1", "Face0", "Edge0-1"]);
        assert_eq!(anchors[1].1, Vector3::new(20.0, 20.0, 20.0));
        assert_eq!(anchors[2].1, Vector3::new(-20.0, 0.0, 0.0));
        // An edge anchor is the segment's midpoint, which is where its marker sits.
        assert_eq!(anchors[3].1, Vector3::new(10.0, 10.0, 10.0));
    }

    #[test]
    fn a_released_edit_keeps_its_readout_for_the_finish_pair() {
        let camera = camera();
        let mut grip = grip_with_handles();
        grip.refresh(&camera);
        let press = device_of(&camera, Vector3::new(0.0, 0.0, 0.0));
        assert!(grip.drag_begin(&camera, press));
        assert!(grip.drag_update(&camera, [press[0] + 20, press[1] + 10]));
        assert!(grip.readout().is_some(), "a live drag shows its value");
        assert!(grip.drag_end().is_some(), "the drag commits");

        // The release hands the value to the host's ✓/✗ pair. Both the readout and
        // the point that pair hangs off must survive taking the press, or the pair
        // jumps to the shell's fallback corner.
        assert!(
            grip.readout().is_some(),
            "the released value is still shown"
        );
        assert!(
            grip.readout_anchor(&camera).is_some(),
            "the pair stays beside the value"
        );
    }

    #[test]
    fn the_hull_follows_the_drag_and_holds_it_pending() {
        let camera = camera();
        let mut grip = grip_with_handles();
        grip.refresh(&camera);
        assert!(
            grip.preview_items()[0].positions().is_empty(),
            "no preview at rest"
        );

        let press = device_of(&camera, Vector3::new(0.0, 0.0, 0.0));
        assert!(grip.drag_begin(&camera, press));
        assert!(grip.drag_update(&camera, [press[0] - 30, press[1] + 30]));
        grip.refresh(&camera);
        let live = grip.preview_items()[0].positions().len();
        assert!(live > 0, "the drag previews the deformed hull");

        // The release hands the value to the ✓/✗ pair. The cage must keep its preview
        // until that decision, or the drag would look like it snapped back.
        assert!(grip.drag_end().is_some());
        assert!(grip.is_pending());
        grip.refresh(&camera);
        assert_eq!(
            grip.preview_items()[0].positions().len(),
            live,
            "the pending value keeps its preview"
        );
    }

    #[test]
    fn a_part_shape_does_not_arm_the_grip() {
        let mut stage = Stage::new();
        let mut item = ShapeItem::new(9);
        item.set_tessellation(&ferrocad_geom::Tessellation {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: Vec::new(),
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            edges: Vec::new(),
            segment_parts: Vec::new(),
            vertices: vec![0, 1, 2],
            vertex_parts: vec![0, 0, 0],
            parts: vec!["Vertex1".to_string()],
        });
        stage.add_item(item);
        assert!(cage_manipulator(&SelectionRef::whole(9), &stage, ferrocad_stage::DressUpKind::Fillet).is_none());
    }

    #[test]
    fn a_drag_commits_the_point_in_world_space() {
        let camera = camera();
        let stage = stage_with_cage();
        let mut grip = cage_manipulator(&SelectionRef::whole(7), &stage, ferrocad_stage::DressUpKind::Fillet).expect("a cage arms");
        let _ = grip.refresh(&camera);

        // The first control point projects to the camera's centre (400x400 device).
        let device = project_device(&camera, Vector3::new(0.0, 0.0, 0.0)).expect("visible");
        assert!(grip.hit(&camera, [device[0] as i32, device[1] as i32]));
        assert!(grip.drag_begin(&camera, [device[0] as i32, device[1] as i32]));

        // A right-ward drag of 20 px moves the point by 20 px worth of world units.
        let moved = grip.drag_update(&camera, [(device[0] + 20.0) as i32, device[1] as i32]);
        assert!(moved, "the drag moves the point");

        let commit = grip.drag_end().expect("the drag commits");
        assert_eq!(commit.manipulator, CAGE_POINT_ID);
        assert_eq!(commit.action, CAGE_POINT_MOVE);
        assert_eq!(commit.target, 7);
        assert_eq!(commit.element.as_deref(), Some("Point0"));
        assert_eq!(commit.values.len(), 3);
        // The x coordinate follows the drag; the point stays in the camera plane.
        assert!(commit.values[0] > 0.0, "{:?}", commit.values);
        assert!(commit.values[0] < 20.0, "{:?}", commit.values);
        assert!(commit.values[2].abs() < 1e-6, "{:?}", commit.values);
    }

    #[test]
    fn a_press_away_from_every_marker_misses() {
        let camera = camera();
        let stage = stage_with_cage();
        let mut grip = cage_manipulator(&SelectionRef::whole(7), &stage, ferrocad_stage::DressUpKind::Fillet).expect("a cage arms");
        assert!(!grip.hit(&camera, [5, 5]));
        assert!(!grip.drag_begin(&camera, [5, 5]));
        assert!(grip.drag_end().is_none());
    }

    #[test]
    fn the_factory_reads_hull_edges_and_face_handles() {
        let mut grip = grip_with_handles();
        grip.refresh(&camera());
        // Two points, one hull edge and one face: four markers, eight triangles each.
        assert_eq!(grip.items()[0].triangles().len(), 4 * 8 * 3);
    }

    #[test]
    fn an_edge_drag_commits_the_world_delta() {
        let camera = camera();
        let mut grip = grip_with_handles();
        let _ = grip.refresh(&camera);
        let midpoint = device_of(&camera, Vector3::new(10.0, 10.0, 10.0));
        assert!(grip.hit(&camera, midpoint), "the edge midpoint is a handle");
        assert!(grip.drag_begin(&camera, midpoint));

        assert!(grip.drag_update(&camera, [midpoint[0] + 20, midpoint[1]]));
        let commit = grip.drag_end().expect("the edge drag commits");
        assert_eq!(commit.manipulator, CAGE_EDGE_ID);
        assert_eq!(commit.action, CAGE_EDGE_SLIDE);
        assert_eq!(commit.element.as_deref(), Some("Edge0-1"));
        assert_eq!(commit.values.len(), 3);
        // The values are a delta from the press, so a 20 px drag is much less than
        // the midpoint's own x = 10.
        assert!(commit.values[0] > 0.0, "{:?}", commit.values);
        assert!(commit.values[0] < 10.0, "{:?}", commit.values);
    }

    #[test]
    fn a_face_drag_commits_the_new_centroid() {
        let camera = camera();
        let mut grip = grip_with_handles();
        let _ = grip.refresh(&camera);
        let centroid = device_of(&camera, Vector3::new(-20.0, 0.0, 0.0));
        assert!(grip.hit(&camera, centroid), "the centroid is a handle");
        assert!(grip.drag_begin(&camera, centroid));

        assert!(grip.drag_update(&camera, [centroid[0] + 20, centroid[1]]));
        let commit = grip.drag_end().expect("the face drag commits");
        assert_eq!(commit.manipulator, CAGE_FACE_ID);
        assert_eq!(commit.action, CAGE_FACE_EXTRUDE);
        assert_eq!(commit.element.as_deref(), Some("Face0"));
        assert_eq!(commit.values.len(), 3);
        // The centroid started at x = -20 and moved right.
        assert!(commit.values[0] > -20.0, "{:?}", commit.values);
        assert!(commit.values[0] < 0.0, "{:?}", commit.values);
    }

    #[test]
    fn an_edge_typed_value_is_its_delta() {
        let camera = camera();
        let mut grip = grip_with_handles();
        let midpoint = device_of(&camera, Vector3::new(10.0, 10.0, 10.0));
        grip.drag_begin(&camera, midpoint);

        let fields = grip.numeric_fields();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].label, "ΔX");
        assert_eq!(fields[0].value, 0.0);

        assert!(grip.set_values(&[0.0, 0.0, 2.0]));
        let commit = grip.pending_commit().expect("a typed delta is a commit");
        assert_eq!(commit.action, CAGE_EDGE_SLIDE);
        assert_eq!(commit.element.as_deref(), Some("Edge0-1"));
        assert_eq!(commit.values, vec![0.0, 0.0, 2.0]);
    }

    #[test]
    fn a_typed_value_is_the_numeric_twin_of_the_drag() {
        let camera = camera();
        let stage = stage_with_cage();
        let mut grip = cage_manipulator(&SelectionRef::whole(7), &stage, ferrocad_stage::DressUpKind::Fillet).expect("a cage arms");
        let device = project_device(&camera, Vector3::new(0.0, 0.0, 0.0)).expect("visible");
        grip.drag_begin(&camera, [device[0] as i32, device[1] as i32]);

        let fields = grip.numeric_fields();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].label, "X");

        assert!(grip.set_values(&[4.0, -2.0, 6.0]));
        let commit = grip.pending_commit().expect("a typed value is a commit");
        assert_eq!(commit.values, vec![4.0, -2.0, 6.0]);
        assert_eq!(commit.element.as_deref(), Some("Point0"));
    }
}
