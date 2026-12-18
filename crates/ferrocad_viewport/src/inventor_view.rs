//! Presenting an [`InventorView`] inside a gpui window (the image path).
//!
//! `bite-gpui` exposes no wgpu shared-surface primitive yet — its `PaintSurface`
//! primitive is macOS/CoreVideo only, and the wgpu backend treats
//! `PrimitiveBatch::Surfaces` as a no-op — so this presents the rendered frame the
//! MVP way: draw, read the pixels back with [`InventorView::image`], wrap them as a
//! gpui [`RenderImage`], and paint them with [`img`].
//!
//! The viewport also owns the interaction loop, mirroring FreeCAD's
//! `View3DInventorViewer`: pointer events arrive in **logical** coordinates, are
//! converted to device pixels through the camera's [`Viewport`], picked against the
//! compiled scene, and delivered to an [`EventListener`] (the `SoEventCallback`
//! analogue) which may edit the scene — for example, to highlight a hovered object.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use web_time::Instant;

use ferrocad_geom::SelectionRef;
use ferrocad_graphics::{
    Camera, DepthCompare, DepthState, DrawPacket, Generation, Geometry, Hit, MeshId, PickId,
    Projection, RenderQueue, SHADOW_MAX, SceneStyle, ShaderProgram, ShadowFootprint, StateSnapshot,
    Topology, Vertex, Viewport, apply_shadows, pick_at_hit,
};
use ferrocad_graphics::WorkplaneFrame;
use ferrocad_inventor::{
    Directives, Event, EventListener, ImageData, InventorView, NaviCubeDirective, Node, NodeKind,
    Scene, ViewSpec, compile_diagnostic,
};
use ferrocad_inventor::overlays::OverlayScene;
use ferrocad_stage::Stage;
use ferrocad_stage::shape::{BLENDED_DEPTH, GHOST_DEPTH, OVERLAY_DEPTH, WIRE_DEPTH_BIAS};
use ferrocad_stage::{
    AxisStyle, FaceFrame, GizmoMode, GizmoModifiers, GizmoSet, GizmoStyle, GizmoTarget, GizmoValue,
    GridSpec, GridStyle, HoverTarget, InteractionCommit, Manipulator, MouseButton as StageButton,
    NumericField, PointerEvent, PointerKind, RingSweep, ShapeItem, SnapCandidate, SnapContext,
    SnapKind, Tool, ToolMode, ToolStatus, TransformGizmo, TransformTape, ViewProjection, Workplane, axis,
    feedback, grid, snap_to_geometry_with,
};
use ferrocad_stage::screen::{camera_position, point_segment_distance, project_device, scale_for};
use ferrocad_theme::ui::{
    CHROME_ACTIVE, CHROME_ACTIVE_BG, CHROME_LINE, FG, MUTED, WHEEL_GLASS,
};
use ferrocad_types::{Matrix4, Placement, Rotation, Vector3};
use gpui::{
    AnyElement, AppContext, Bounds, ClickEvent, Context, DragMoveEvent, EventEmitter, FocusHandle,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, Pixels, Point, Render, RenderImage, ScrollDelta, ScrollWheelEvent,
    Window, div, gpu_canvas, img, point, prelude::*, px, rgb, rgba,
};
use image::{Frame, ImageBuffer, Rgba};

use crate::navicube::{CHROME_WIDTH, Corner, NaviCube, NavicubeLabel, YawDirection, SnapAnimation};
use crate::presenter::{Presenter, PresenterStatus};

/// Where a click landed in the world.
///
/// A host anchors a gizmo here rather than at an abstract body centre: the control
/// belongs to the point of contact (the click on a face, edge or vertex), so dragging
/// it and reading its deltas stay local to what the user pointed at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionAnchor {
    /// The world-space intersection point.
    pub point: Vector3,
    /// The world-space surface normal at the hit (zero when the producer has none).
    pub normal: Vector3,
}

/// A selection update the viewport reports after a click.
///
/// The viewport reports **what was hit**, never a document object:
/// [`SelectionRef::object`] is the picked [`PickId`] and its `elements` are the kernel
/// names the mesh carries (`Face6`). The host maps the id to a document object; a
/// viewport never depends on the document or on a kernel.
#[derive(Clone, Debug, PartialEq)]
pub enum SelectionEvent {
    /// The click hit an object, whole or through one of its named sub-elements.
    Picked {
        reference: SelectionRef,
        /// The world point of the click, for anchoring the gizmo. `None` when the
        /// selection did not come from a viewport pick (a tree or command selection).
        anchor: Option<SelectionAnchor>,
        /// How many clicks the press was part of (gpui's `MouseDownEvent::click_count`):
        /// `1` for a single click, `2` for the second click of a double click. The
        /// viewport reports the sub-element it hit; the host uses the count to decide
        /// whether to keep that scope or upgrade to the whole body.
        click_count: usize,
    },
    /// The click hit nothing identifiable, so the selection should clear.
    Cleared,
}

/// What a click under the pointer would do, for the host's status line.
///
/// The viewport reports only neutral data: the scene target a click would select
/// (if any), and the overlay whose **interior** is under the pointer but will not
/// consume the click (`"navicube"` today). The shell turns this into text; no
/// document or workbench concept enters the viewport.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HoverReport {
    /// What the click would hit in the document.
    pub target: Option<SelectionRef>,
    /// The overlay under the pointer that will not consume the click.
    pub through: Option<&'static str>,
}

/// A resolved hover pick, with the pixel and camera it describes.
///
/// The answer is a texel of a frame drawn with `camera`, so it is only valid for that
/// camera and that pixel: a zoom, an orbit or a pointer move invalidates it. A click on
/// the same pixel reuses it instead of paying another blocking readback.
#[derive(Clone, Debug)]
struct HoverAnswer {
    device: [i32; 2],
    camera: Camera,
    /// `None` is resolved empty space, not "unknown".
    hit: Option<Hit>,
}

/// Which sub-element a click and hover should report.
///
/// The raw pick reports whatever primitive it hits (normally a face). A host whose
/// selection filter asks for edges sets [`Edge`](Self::Edge), and the viewport snaps
/// the pick to the nearest projected edge of the hit body, so a click near a drawn
/// edge reports `EdgeN` instead of the face behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PickScope {
    /// The primitive the ray hits (the historical behaviour).
    #[default]
    Raw,
    /// The nearest edge of the hit body, at any distance.
    Edge,
}

/// How close (device pixels) the pointer must be to a projected edge for
/// [`PickScope::Edge`] to claim it when the pointer hits **no** primitive.
///
/// A pointer over a body always resolves to that body's nearest edge (an explicit edge
/// mode never hands back the face). This tolerance is for the miss case only: `Wireframe`
/// draws no surface, and its lines are thin, so a pointer beside a line must still mean
/// that edge. Wider than the picker's 2 px line tolerance for exactly that reason, but
/// small enough that empty background does not snap to a distant body.
pub const EDGE_PICK_PIXELS: f64 = 8.0;

/// The distance an **empty** document opens at, in millimetres.
///
/// The startup camera is the sample cube's scale (a 2-unit object, the eye 4 units
/// out), which is right for the base app's demo scene and wrong for a CAD document:
/// an empty document then resolved its adaptive grid to tenths of a millimetre, and a
/// 40 mm primitive placed with a creation tool opened around the eye. 250 mm puts a
/// part of tens of millimetres comfortably in the view with a working grid step.
pub const DEFAULT_EMPTY_DISTANCE: f64 = 250.0;

/// A live gizmo drag, reported to a host that previews the whole selection itself.
#[derive(Clone, Debug, PartialEq)]
pub struct TransformPreview {
    /// The targeted entity.
    pub target_id: u32,
    /// Where the drag is in its lifecycle.
    pub phase: PreviewPhase,
    /// The transform accumulated since the drag began.
    pub total_transform: Matrix4,
    /// The constrained, snapped value this tick produced.
    ///
    /// Carried here so the host reads the gesture kind (linear, planar, angular) from
    /// the event, including on the release, rather than from viewport state that clears
    /// with the readout.
    pub value: GizmoValue,
    /// The ring's in-plane sweep, for the host's 3-D protractor. `None` for a
    /// translation drag.
    pub ring: Option<RingSweep>,
}

/// The lifecycle of a [`TransformPreview`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewPhase {
    /// The handle was grabbed; the host captures its current values as a baseline.
    Begin,
    /// The pointer moved; `total_transform` is relative to the drag's start.
    Update,
    /// The button was released. Nothing was committed; the host owns the decision.
    End,
}

/// The overlay anchors captured when a live preview began.
///
/// A preview is absolute (the host reports the distance from the object's document
/// pose), so each tick must offset from the **same** captured pose rather than from
/// the previous tick.
#[derive(Clone, Debug, Default)]
struct PreviewHome {
    /// The hosted gizmo entries that were on offer, with their origins.
    gizmos: Vec<(usize, Vector3)>,
    manipulators: Vec<Option<Vector3>>,
}

/// One projected handle, for a remote controller (a capture tool, MCP or a DevTools
/// inspector).
///
/// `rect`/`points`/`origin` are **window logical pixels, top-left origin** — the same
/// space gpui's pointer events and Chrome's `Input.dispatchMouseEvent` use. `points` is
/// only populated for line-like items (the handle's wire edges), so a stem or an arc
/// can be followed exactly; a filled arrow reports its bounding `rect` and `origin`.
#[derive(Clone, Debug)]
pub struct ScreenAnchor {
    /// `gizmo:<gizmo index>:<item index>` or `manipulator:<id>:<item index>`.
    pub id: String,
    /// The item's entity id (`0` for an overlay item that names no document object).
    pub entity: u32,
    /// The projected point the handle radiates from: a gizmo's origin, a stem's base.
    pub origin: Option<[f32; 2]>,
    /// The projected screen box `[x, y, width, height]` of the item's vertices.
    pub rect: Option<[f32; 4]>,
    /// Projected edge segments (pairs of points) for line-like items.
    pub points: Vec<[f32; 2]>,
}

/// A state change the viewport reports to its host on gpui's event channel.
///
/// The viewport itself never applies a selection or writes a document; it reports what
/// happened and lets the host (the shell) decide. [`EventEmitter`] queues the emission
/// until the current update returns, so a subscriber may update the viewport in turn.
#[derive(Clone, Debug)]
pub enum ViewportEvent {
    /// A click selected an object or sub-element, or cleared the selection.
    Selection(SelectionEvent),
    /// A workbench manipulator committed a value for the host to apply.
    Interaction(InteractionCommit),
    /// A gizmo drag tick. The host mirrors it into its editable values and previews the
    /// whole selection itself; it commits when its own editor accepts. Translation and
    /// rotation share this path: the matrix carries either, and the session names the
    /// gesture kind.
    TransformPreview(TransformPreview),
    /// The origin/centre handle was dragged and released. `point` is the snapped world
    /// pivot and `kind` names the snap that won. This is **not** a transform commit: the
    /// host stores it as session state (it is not undoable and not a document property).
    GizmoOrigin {
        /// The snapped world point the pivot moved to.
        point: Vector3,
        /// What the point snapped to.
        kind: SnapKind,
    },
    /// The active tool's status changed: it started, gained a point, finished, or was
    /// cancelled. `status.active` is false once the session ended, so the host hides
    /// its tool strip.
    ToolState(ToolStatus),
    /// A numeric tag was clicked after the drag that drew it. `0..=2` names the axis the
    /// tag measures (a tape ruler chip or a ring degree chip), so the host can put the
    /// caret in the matching distance or angle field. The tags are unpickable while a
    /// handle is dragged, so this only fires on a released click.
    FocusDelta(usize),
    /// A press landed on a ring (or the re-pivot disc) that a pending rotation has
    /// locked. The viewport consumed the press, so no drag, orbit or deselection
    /// happened; the host explains the lock and points at the finish pair.
    LockedRing {
        /// The axis the pending step owns (`X`, `Y` or `Z`).
        axis: ferrocad_stage::GizmoAxis,
    },
}

/// The host's grid-step policy: the configured levels, and whether a plane's own extent
/// may override them (the **adaptive** setting).
///
/// One policy serves every layer — the world ground, the bound plane, the hover preview,
/// the program (Coin) frame and the snap context — so switching it cannot make two grids
/// disagree about which step is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridPolicy {
    /// The configured minor (dot) step, in world units.
    pub minor: f64,
    /// The configured major (line) step, in world units.
    pub major: f64,
    /// Adaptive spacing: derive the pair from the extent the layer covers — a bound
    /// surface's in-plane radius, or the ground's disc radius.
    pub adaptive: bool,
    /// Whether the minor level is dots or a line lattice.
    pub minor_style: grid::MinorStyle,
    /// The major lines' stroke width, in device pixels.
    pub major_width: f64,
    /// The minor lattice's stroke width, in device pixels.
    pub minor_width: f64,
    /// The ink multiplier over the token alphas (`FerroCAD.Grid.opacity`). The resolved
    /// level alphas travel with the Coin frame, so the shader draws the same weight as
    /// the native generator instead of a strength of its own.
    pub alpha: f32,
}

impl Default for GridPolicy {
    fn default() -> Self {
        Self {
            minor: grid::MINOR_STEP,
            major: grid::MAJOR_STEP,
            adaptive: true,
            minor_style: grid::MinorStyle::default(),
            major_width: 1.0,
            minor_width: 1.0,
            alpha: 1.0,
        }
    }
}

// The viewport's active construction plane: the plane plus what to call it.
///
/// There is **always** an active plane — the world `XY` plane is the default and is
/// present from the first frame. `None` never means “no workplane”; it means “the world
/// plane”, which is why this is not an `Option`.
///
/// `label` is what the `WP` pill and the status line show (`"XY"`, `"Face3"`,
/// `"Datum"`); `plane.kind` stays the semantic source (the label is presentation, and a
/// world-aligned `XZ`/`YZ` plane keeps `kind = World` while reading `"XZ"`).
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveWorkplane {
    /// The plane: origin plus in-plane axes (the normal is `u × v`).
    pub plane: Workplane,
    /// The presentation label **without** the offset: the datum, face or `View`.
    pub label: String,
    /// The distance the plane has been shifted along its own normal, in mm, from the
    /// frame it was bound to. `0` is that frame itself.
    pub offset: f64,
    /// The in-plane radius of the **finite surface** the plane is bound to, if any.
    ///
    /// This is the grid's extent rule, not a preference: a plane on a face draws a patch
    /// around that face instead of the camera-following ground, so a tilted plane cannot
    /// fill the view with a wall of lines. `None` for every plane with no surface behind
    /// it (world, standard, view, three points).
    pub extent: Option<f64>,
}

impl From<&ActiveWorkplane> for ferrocad_stage::view::PublishedWorkplane {
    /// Project the viewport's state into the process-global publication the Python
    /// facade reads (S4.4). The plane itself is unchanged: a script sees exactly the
    /// frame the grid is drawn on.
    fn from(active: &ActiveWorkplane) -> Self {
        Self {
            plane: active.plane.clone(),
            label: active.label.clone(),
            offset: active.offset,
            extent: active.extent,
        }
    }
}

impl ActiveWorkplane {
    /// The default plane: world `XY` at the origin.
    pub fn world() -> Self {
        Self {
            plane: Workplane::world(),
            label: "XY".to_string(),
            offset: 0.0,
            extent: None,
        }
    }

    /// The plane of a resolved face, labelled by its element (`Face3`) or datum name.
    pub fn of(frame: &FaceFrame) -> Self {
        let label = match &frame.plane.kind {
            ferrocad_stage::WorkplaneKind::Face { element, .. } if !element.is_empty() => {
                element.clone()
            }
            ferrocad_stage::WorkplaneKind::Face { .. } => "Face".to_string(),
            ferrocad_stage::WorkplaneKind::Datum(name) => name.clone(),
            ferrocad_stage::WorkplaneKind::World => "XY".to_string(),
            ferrocad_stage::WorkplaneKind::Custom => "Custom".to_string(),
        };
        Self {
            plane: frame.plane.clone(),
            label,
            offset: 0.0,
            // A face is the one bound surface with a real in-plane size to draw.
            extent: Some(frame.radius),
        }
    }

    /// One of the three world-standard axis planes, labelled `XY`/`XZ`/`YZ`.
    pub fn standard(plane: ferrocad_stage::StandardPlane) -> Self {
        Self {
            plane: ferrocad_stage::Workplane::standard(plane),
            label: plane.label().to_string(),
            offset: 0.0,
            extent: None,
        }
    }

    /// A transient custom frame (the camera's view plane, an offset, a 3-point pick),
    /// labelled `label`.
    pub fn custom(frame: ferrocad_stage::Workplane, label: impl Into<String>) -> Self {
        Self {
            plane: frame,
            label: label.into(),
            offset: 0.0,
            extent: None,
        }
    }

    /// The program (Coin) grid's extent is the **same** radius the native grid draws, so the
    /// two backends show the same patch.
    ///
    /// A bound plane gets `max(3 × extent, 2 × major)` on its own effective major step; an
    /// unbound one gets the user's fixed extent when "Grid extent" is set, else the
    /// camera-following ground — **never** `0`. A zero radius means "unbounded" in the
    /// ABI, but sending it for a vertical or tilted plane left the plane cut only by the
    /// shader's edge-on fade: the locus where the view ray is parallel to the plane drew
    /// as a soft band straight through the model.
    ///
    /// The radius is host state, not a mod parameter, so a mod cannot claim a plane the
    /// viewport is not on.
    pub fn program_patch_radius(
        &self,
        camera: &Camera,
        policy: GridPolicy,
        fixed: Option<f64>,
    ) -> f32 {
        let (_, major) = self.effective_steps(camera, policy, fixed);
        self.radius_for(camera, major, fixed)
    }

    /// The `(minor, major)` steps this plane draws with: a bound surface's own, the
    /// ground's (adaptive) or the configured world steps otherwise, then the screen-space
    /// cull.
    ///
    /// The Coin grid draws exactly these two levels, so this is also what the shader
    /// receives in `Frame.workplane_steps`.
    fn effective_steps(
        &self,
        camera: &Camera,
        policy: GridPolicy,
        fixed: Option<f64>,
    ) -> (f64, f64) {
        let (minor, major) = plane_steps(self.extent, ground_radius(camera, fixed), policy);
        drawn_steps(camera, &self.plane, minor, major, policy)
    }

    /// The patch radius for an already-effective `major` step.
    fn radius_for(&self, camera: &Camera, major: f64, fixed: Option<f64>) -> f32 {
        match patch_radius(self.extent, major) {
            Some(patch) => patch as f32,
            None => ground_radius(camera, fixed) as f32,
        }
    }

    /// [`plane`](Self::plane) as the renderer-neutral [`WorkplaneFrame`] a [`ViewSpec`]
    /// carries, with the program grid's patch radius as [`radius`](WorkplaneFrame::radius).
    pub fn view_workplane(
        &self,
        camera: &Camera,
        policy: GridPolicy,
        fixed: Option<f64>,
    ) -> WorkplaneFrame {
        let (minor, major) = self.effective_steps(camera, policy, fixed);
        let plane = &self.plane;
        WorkplaneFrame {
            origin: [
                plane.origin.x as f32,
                plane.origin.y as f32,
                plane.origin.z as f32,
            ],
            u: [plane.u.x as f32, plane.u.y as f32, plane.u.z as f32],
            v: [plane.v.x as f32, plane.v.y as f32, plane.v.z as f32],
            n: [plane.n.x as f32, plane.n.y as f32, plane.n.z as f32],
            minor: minor as f32,
            major: major as f32,
            radius: self.radius_for(camera, major, fixed),
            minor_alpha: base_ink(self.extent, policy).0,
            major_alpha: base_ink(self.extent, policy).1,
            minor_lines: policy.minor_style == grid::MinorStyle::Lines,
            major_width: stroke_width(camera, plane, policy.major_width) as f32,
            minor_width: minor_width(camera, plane, policy) as f32,
        }
    }

    /// What the pill and the status line show: the name, plus the offset when the plane
    /// was shifted along its normal (`XY +25`, `Face3 -4`).
    pub fn display_label(&self) -> String {
        if self.offset == 0.0 {
            return self.label.clone();
        }
        let amount = format_offset(self.offset);
        let sign = if self.offset > 0.0 { "+" } else { "" };
        format!("{} {sign}{amount}", self.label)
    }

    /// Whether this is the default world `XY` plane (the only state that is “unbound”).
    ///
    /// The test is the **frame**, not the name: `offset = 0`, the label `XY` and exactly
    /// [`Workplane::world()`]. A frame that merely reads `XY` — a shifted origin, a
    /// rotated pair — is a bound plane, so a creation tool still binds it (Tier 1) and
    /// the pill still reports it in `CHROME_ACTIVE`.
    pub fn is_default(&self) -> bool {
        self.offset == 0.0 && self.label == "XY" && self.plane == Workplane::world()
    }
}

/// A millimetre amount for a label: up to three decimals, trailing zeros trimmed.
fn format_offset(amount: f64) -> String {
    let rounded = format!("{amount:.3}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// A gpui view that presents an [`InventorView`] (image path) and routes pointer
/// events into the scene.
pub struct InventorViewport<V: InventorView> {
    view: V,
    camera: Camera,
    scene: Scene,
    /// Declarative items drawn beside the inventor scene (the modern stack). They are
    /// compiled into the same queue, so both render in one pass over one depth buffer.
    stage: Stage,
    /// Set when the stage changed, so the queue is rebuilt before the next draw.
    stage_dirty: bool,
    /// The stage's world AABB, refreshed with the queue.
    ///
    /// The axis overlay ends its badges at the part's extents, and only the host can
    /// measure them. `None` is an empty stage, which clears the claim so the shader
    /// falls back to its own placement.
    stage_bounds: Option<([f32; 3], [f32; 3])>,
    /// Entity id → index into the stage's items, rebuilt with the queue.
    ///
    /// [`Stage::item`](ferrocad_stage::Stage::item) is a linear search and a
    /// transform-only patch asks once per packet, so the commit path was
    /// `items × packets`. The map makes each lookup constant; `set_stage`'s fast path
    /// keeps the item set (only placements move), so the queue is still the only place it
    /// has to be rebuilt.
    stage_index: std::collections::HashMap<u32, usize>,
    /// The union of the boxes of every item that is **not** moving, with the ids of the
    /// moving set it was measured for.
    ///
    /// A drag changes one item per event, and the other items' boxes are then unchanged,
    /// so their union is unchanged too — caching it keeps the per-event re-measure
    /// proportional to the moving set rather than to the scene. Cleared with the queue.
    stage_rest: Option<(Vec<u32>, ([f32; 3], [f32; 3]))>,
    /// Where the stage's packets sit in `queue`.
    ///
    /// `Stage::emit_batches` appends after the compiled scene and no stage packet is a
    /// program, so they are always one contiguous tail. That is what lets a transform-only
    /// change patch the packet state in place instead of re-emitting the stage — see
    /// [`patch_stage_transforms`](Self::patch_stage_transforms).
    stage_packets: std::ops::Range<usize>,
    /// The active interactive tool (the `SoEventCallback` replacement), if any.
    tool: Option<Box<dyn Tool>>,
    /// A tool status waiting to be emitted as [`ViewportEvent::ToolState`] by the next
    /// gpui handler. The pointer/key entry points are headless (no `cx`), so they queue
    /// here and the window handlers drain it.
    tool_state: Option<ToolStatus>,
    /// The tool's transient visuals, rebuilt on every dispatched event. Drawn as an
    /// overlay (on top, depth off) and never picked, so a rubber band cannot shadow the
    /// geometry under the cursor.
    transient: RenderQueue,
    /// The grid spacing for grid snapping, if enabled.
    snap_grid: Option<f64>,
    /// The **hosted set** of transform gizmos, in registry hit-priority order (the first
    /// entry answers the pointer) and narrowed to the session kind. A workbench gizmo and
    /// the shared triad can coexist; the set keeps the kinds it is not currently offering
    /// so [`set_gizmo_mode`](Self::set_gizmo_mode) re-narrows it in place. Drawn on top
    /// and picked **before** the tool and the scene, so a drag on a handle takes priority.
    gizmos: GizmoSet,
    /// The gizmo's handle batches (rebuilt when its scale, origin, mode or hover change).
    gizmo_queue: RenderQueue,
    /// The authored program that skins the gizmo's handles. The WGSL is supplied by
    /// the active provider through the shell (the shader ships with a mod), so this
    /// crate stays GPU- and source-agnostic: the viewport only knows that a skin
    /// program was injected.
    gizmo_skin: Option<Arc<ShaderProgram>>,
    /// The alpha multiplier for the hosted gizmos while they are a **hover-to-arm**
    /// preview (U5). `None` for a real selection arm. Presentation only: it never
    /// changes hit-testing or the commit.
    gizmo_idle_scale: Option<f32>,
    /// The workbench manipulators (the edge fillet arc, a thickness grip, …), in
    /// registration order. They are the most specific overlays: dispatched in reverse
    /// order, before the gizmo, the tool and the scene.
    manipulators: Vec<Box<dyn Manipulator>>,
    /// Their compiled overlay, rebuilt when any of them reports a change.
    manipulator_queue: RenderQueue,
    /// The active manipulator's display-only preview (the pending property), drawn under
    /// the handles and only while a drag is active.
    manipulator_preview_queue: RenderQueue,
    /// The last manipulator commit, for the host to apply.
    interaction_commit: Option<InteractionCommit>,
    /// The viewport's focus handle, created on the first paint. The Esc handler and the
    /// modifier state make the element focusable.
    focus: Option<FocusHandle>,
    /// The latest gizmo drag readout, while a drag is in progress.
    gizmo_value: Option<GizmoValue>,
    /// The logical pointer position of the latest gizmo drag tick (the ring tag anchor).
    gizmo_pointer: Option<[f32; 2]>,
    /// The in-progress re-pivot: the frame origin at the press (for `Esc`) and the
    /// snapped point/kind under the pointer.
    gizmo_origin_drag: Option<GizmoOriginDrag>,
    /// The released re-pivot waiting to be emitted as [`ViewportEvent::GizmoOrigin`].
    gizmo_origin: Option<(Vector3, SnapKind)>,
    /// A drag tick waiting for the next gpui handler to emit it.
    transform_preview: Option<TransformPreview>,
    /// A refused press on a locked ring, waiting for the next gpui handler to emit it.
    locked_ring_event: Option<ferrocad_stage::GizmoAxis>,
    /// The locked ring under the pointer, so the hover notice is emitted once per entry
    /// rather than on every pointer move.
    locked_hover: Option<ferrocad_stage::GizmoAxis>,
    /// The overlay anchors a live preview offsets from (see [`Self::preview_transform`]).
    preview_home: Option<PreviewHome>,
    queue: RenderQueue,
    /// The semantic directives the last compile produced (active `SoEventCallback` ids,
    /// navicube overlays). Invisible to the renderer; the viewport consumes them.
    directives: Directives,
    listeners: Vec<Box<dyn EventListener>>,
    /// The navigation-cube overlay, when enabled.
    navicube: Option<NaviCube>,
    /// Overlays built from `Directive::NaviCube` — one per directive, in scene order,
    /// beside the Rust-constructed `navicube`. Rebuilt only when the directive set
    /// changes (a camera move leaves it alone).
    directive_cubes: Vec<(NaviCubeDirective, NaviCube)>,
    /// An in-progress navigation-cube orbit drag (from the first `on_drag_move`).
    navicube_drag: Option<NavicubeDrag>,
    /// An in-progress main-camera orbit drag, started by a press on the scene.
    orbit_drag: Option<OrbitDrag>,
    /// A left press held back until the release decides click-or-drag (see
    /// [`PendingPress`]).
    pending_press: Option<PendingPress>,
    /// An in-progress compass-ring scrub.
    ring_drag: Option<RingDrag>,
    /// The smoothed orbit velocity while dragging (logical px/s).
    orbit_velocity: [f32; 2],
    /// When the orbit velocity was last sampled.
    last_drag_time: Option<Instant>,
    /// The inertial orbit running after the pointer was released.
    inertia: Option<Inertia>,
    /// An in-progress animated snap of the camera onto a cube piece.
    snap: Option<SnapAnimation>,
    /// The object currently under the pointer.
    hover: Option<PickId>,
    /// The sub-element id ([`Hit::part`]) under the pointer, mirroring
    /// [`hover`](Self::hover).
    hovered_part: Option<u32>,
    /// Which sub-element a click and hover report ([`PickScope`]).
    pick_scope: PickScope,
    /// The selection update produced by the last click, for the host to consume.
    selection: Option<SelectionEvent>,
    /// gpui's click count for the most recent left press. The release reports it with
    /// the selection so the host can tell a single click from a double click; the
    /// viewport itself only resolves what was hit.
    press_click_count: usize,
    /// A neutral summary of what a click would do under the pointer (A4).
    hover_report: HoverReport,
    /// The last resolved hover answer, with the pixel and camera it describes.
    ///
    /// A presentable hover pick is deferred, so this is what the viewport shows between
    /// answers — and a click on that same pixel needs no second pass.
    hover_answer: Option<HoverAnswer>,
    /// The pointer position (element-local) and modifiers of the last hover, so a
    /// deferred pick that lands after its frame can be re-dispatched without a move.
    last_hover: Option<([f32; 2], GizmoModifiers)>,
    /// The world point of the hovered pick, for a host that anchors a contextual
    /// action (the `Space` wheel, a gizmo) where the user is pointing.
    hover_anchor: Option<SelectionAnchor>,
    /// The reference grid's geometry (G2). Always allocated: `grid_enabled` decides
    /// whether the ground field is drawn and `axis.enabled` whether the triads are.
    grid: GridMesh,
    /// The world grid's visibility (`App_ToggleGrid`).
    grid_enabled: bool,
    /// The world triad, its origin node and axis tags (`App_ToggleAxisCross`). On by
    /// default, as upstream's axis cross is. The style also carries the colours, the
    /// screen-invariant geometry and the origin/label toggles.
    axis: AxisStyle,
    /// The workspace gizmo appearance and behaviour, shared by the transform gizmo and
    /// every hosted manipulator. It is also the host policy for `enabled` (draw/pick at
    /// all) and `show_readout` (the numeric pills).
    gizmo_style: GizmoStyle,
    /// The world grid's minor and major steps (mm, G5 preferences). With adaptive spacing
    /// these are the fallback, not the drawn step.
    grid_minor: f64,
    grid_major: f64,
    /// Whether the step follows the plane's extent (`FerroCAD.Grid.adaptive`) instead of
    /// the configured pair above.
    grid_adaptive: bool,
    /// The minor level's form (`FerroCAD.Grid.minor_style`).
    grid_minor_style: grid::MinorStyle,
    /// The major lines' stroke width, in device pixels (`FerroCAD.Grid.major_width`).
    grid_major_width: f64,
    /// The minor lattice's stroke width, in device pixels (`FerroCAD.Grid.minor_width`).
    grid_minor_width: f64,
    /// A fixed world-grid extent (mm); `None` derives it from the camera.
    grid_radius: Option<f64>,
    /// The world grid's linear ink (`FerroCAD.Grid.color`).
    grid_color: [f32; 4],
    /// A multiplier over the token alphas (`FerroCAD.Grid.opacity`).
    grid_alpha: f32,
    /// The viewport's **scene look**: preset tokens, light rig, facet split and the
    /// ghost gate. Session state, like the grid switches: no document field, no undo
    /// (`scene-lighting-presets.md` §5.5).
    scene_style: SceneStyle,
    /// The active local workplane (G3): sticky until `Esc` or another activation.
    active_workplane: ActiveWorkplane,
    /// The plane to restore when an **ephemeral** binding ends: the first click of a
    /// creation tool on a planar face binds that face for the session (there is no
    /// explicit activation step), and finishing or cancelling restores this.
    /// `None` means no ephemeral binding is in force.
    ephemeral_restore: Option<ActiveWorkplane>,
    /// The face under the pointer, resolved from the stage's display tessellation. Its
    /// grid blooms after [`FACE_DWELL`].
    hover_face: Option<FaceHover>,
    /// The grid's packets. Kept apart from [`queue`](Self::queue) so the grid draws in
    /// the same depth pass but never enters a pick: it is scaffolding, not geometry.
    grid_queue: RenderQueue,
    /// Whether the authored (shader) grid replaces the native ground
    /// (`ViewState.grid_overlay`, G4). When true the native ground (dots and lines) is
    /// hidden; the triad and the workplane are untouched. This flag never gates the
    /// drawn program packets: a registered overlay is drawn whenever it has one.
    grid_overlay: bool,
    /// The scene's program packets — those whose state carries a `ShaderProgram` — split
    /// out of [`queue`](Self::queue) so they draw **after** opaque geometry, in the same
    /// depth-tested pass, and can never enter a pick. Their parameters carry the scene's
    /// ground-shadow block (see [`shadow_footprints`](Self::shadow_footprints)).
    program_queue: RenderQueue,
    /// The **grid provider's** program packets, compiled apart from
    /// [`program_queue`](Self::program_queue).
    ///
    /// The hover bloom's copy of the grid overlay's program packets: the same shader and
    /// the same ABI as the bound plane, with **no** shadow block (the stage's footprints
    /// are measured in the active plane's `(u, v)` frame, which is the wrong frame for a
    /// candidate). A second `ViewSpec` draws it while the pointer rests on a face, so the
    /// plane a click binds is drawn by the backend the rest of the grid already uses.
    ///
    /// Only the overlay registered under [`GRID_OVERLAY_ROLE`] lands here, so a HUD or a
    /// gizmo overlay is never duplicated onto a plane its author did not ask for. Empty
    /// when no grid overlay is registered.
    grid_program_queue: RenderQueue,
    /// The grid overlay's program packets as the **bound** plane draws them (shadows and
    /// stage bounds applied). The authored grid is never part of
    /// [`program_queue`](Self::program_queue): keeping it apart is what lets the hover
    /// state drop the active-plane copy without dropping the other overlays with it.
    grid_main_queue: RenderQueue,
    /// Explicit ground-shadow footprints (world `x`/`y`), or `None` to derive them from
    /// the [`stage`](Self::stage) on every recompile. A host whose document is not a
    /// `Stage` (the legacy inventor path) sets these with
    /// [`set_shadow_footprints`](Self::set_shadow_footprints).
    shadow_footprints: Option<Vec<ShadowFootprint>>,
    /// The last shader-program assembly error, if any. The frame still renders (the
    /// malformed program is dropped, not the scene); the shell reports and clears it.
    shader_error: Option<String>,
    /// Pull-registered overlay scenes (G5). Merged under a synthetic separator beside
    /// the base scene on every recompile; the base scene itself is never modified. A
    /// scene carries the provider feature that registered it, which is how the grid
    /// overlay is told apart from the rest.
    overlays: Vec<OverlayScene>,
    /// The last pointer position in **device** pixels (bottom-left origin), for the
    /// workplane origin's proximity bloom.
    pointer: Option<[i32; 2]>,
    /// The snap under a tool's pointer (G4): the aurora, the rays and the pill's data.
    snap_feedback: Option<SnapFeedback>,
    /// The feedback's packets, drawn as an overlay above the scene.
    feedback_queue: RenderQueue,
    /// Stable meshes for the feedback, so a per-frame rebuild re-uploads rather than
    /// leaking a mesh identity.
    feedback_meshes: FeedbackMeshes,
    /// The transform session's measuring tape, when a pending offset is live. The shell
    /// owns the session and hands a copy here; the viewport draws it every paint.
    tape: Option<TransformTape>,
    /// The tape's line packets, rebuilt from the session and the camera each paint.
    tape_queue: RenderQueue,
    /// Stable meshes for the tape rebuild.
    tape_meshes: TapeMeshes,
    /// Whether the ruler tags may take a click (the host owns a Move form to focus).
    /// The tags stay non-occluding during a drag regardless: the handle must keep the
    /// gesture even when the pointer crosses a label.
    tape_labels_clickable: bool,
    /// The rotate session's protractor sweeps. The shell owns the session and the typed
    /// Euler breakdown; the viewport only draws the wedges.
    protractor: Vec<RingSweep>,
    /// The protractor's fan/spoke/tick packets, rebuilt each paint.
    protractor_queue: RenderQueue,
    /// Stable meshes for the protractor rebuild.
    protractor_meshes: ProtractorMeshes,
    frame: Option<Arc<RenderImage>>,
    /// The next paint was requested **by the image readback**, not by a new
    /// invalidation. Such a paint only collects the completed image; it does not
    /// redraw the scene (which would start another readback and spin).
    readback_poll: bool,
    /// The next paint was requested only so the **presenter** can hand over the frame the
    /// previous paint drew. Such a paint does not submit a frame of its own: the dma-buf
    /// ring only presents a frame whose GPU completion fence has already signalled, so the
    /// paint that draws a frame shows the one before it. A continuous gesture paints again
    /// anyway; a discrete update (a click, one hover move) needs this one extra paint or it
    /// is drawn and never shown until the next event — the "one event behind" ghost.
    /// Submitting again here would make the frame it drew the *next* one's business, so the
    /// flag would never clear.
    present_poll: bool,
    /// The scene has changed since the last draw, so the image in `frame` is stale.
    ///
    /// The image path draws only when this is set: a paint the readback asked for must
    /// not draw again, or it would start another copy and spin. It is therefore set where
    /// the **change happens** ([`input_changed`](Self::input_changed)) rather than inferred
    /// from the paint — the two coalesce. A click that arrived while a readback was in
    /// flight became a single paint that was both a poll and an invalidation; the poll's
    /// rule skipped the draw, and the landed image then ended the loop, so the click's
    /// frame only appeared on the *next* pointer event (one event behind).
    scene_dirty: bool,
    /// A host-supplied zero-copy presenter. When ready, its GPU target replaces the
    /// readback `frame`; `None` (the default) is the image path.
    presenter: Option<Rc<RefCell<Box<dyn Presenter>>>>,
    /// Frames spent waiting for the presenter's first paint. Bounds the startup loop
    /// when the canvas is never painted (a hidden or zero-sized element).
    presenter_frames: u8,
    /// The last `refresh_with` gave the presenter a frame. When the presenter defers
    /// presentation (the dma-buf ring), `render` has to ask for the paint that shows it.
    presenter_drew: bool,
    /// The element's window-space bounds, captured at prepaint. gpui reports pointer
    /// positions relative to the **window**, so this is subtracted to make them
    /// viewport-local (see [`to_local`](Self::to_local)).
    last_bounds: Option<Bounds<Pixels>>,
}

/// A navigation-cube orbit drag in progress.
struct NavicubeDrag {
    /// The last logical pointer position, for the next delta.
    last: [f32; 2],
    /// Accumulated movement, so a click (no drag) can snap instead of orbiting.
    moved: f32,
}

/// A main-camera orbit drag in progress.
struct OrbitDrag {
    /// The last logical pointer position, for the next delta.
    last: [f32; 2],
    /// Accumulated movement, so a click is not treated as a drag.
    moved: f32,
}

/// A left press the host is holding back while the pointer is down.
///
/// A press with a creation tool armed is only a **click** if the pointer comes back up in
/// place; dragged, it is the camera's. The tool therefore receives its press at the
/// release, at the point its ghost is showing then — the ghost keeps following the
/// pointer while the decision is open.
#[derive(Clone, Copy, Debug)]
struct PendingPress;

/// An inertial orbit after the pointer was released: the last (smoothed) velocity in
/// **logical pixels per second**, and when it was last integrated.
struct Inertia {
    velocity: [f32; 2],
    last: Instant,
}

/// A compass-ring scrub in progress.
struct RingDrag {
    /// The pointer's angle around the ring center, in radians (CCW from screen +X).
    last_angle: f64,
    /// The projection captured when the press began. The turntable is inside the rotating
    /// subtree, so measuring against the live rotation would feed the yaw we apply back
    /// into the next pointer angle; freezing it makes the scrub integrate exactly.
    reference: Rotation,
}

/// A re-pivot in progress. The frame moves live; `home` is what `Esc` restores.
#[derive(Clone, Copy, Debug)]
struct GizmoOriginDrag {
    /// The hosted entry whose origin handle was grabbed.
    index: usize,
    home: Vector3,
    point: Vector3,
    kind: SnapKind,
}

/// Yaw detents, in degrees: the ring snaps to these magnetic headings on release.
const RING_DETENT_DEGREES: f64 = 90.0;
/// How close (in degrees) a release must be to a detent to be captured.
const RING_DETENT_CAPTURE: f64 = 10.0;

/// The reference grid's cached geometry and its stable mesh identities.
///
/// One [`GridLayer`] is the world ground; two more are local: the **active** workplane
/// and a **hovered** face being previewed. The local layers are allocated once and
/// hidden when unused, so their mesh identities stay stable (a hover that comes and
/// goes never leaks a mesh the renderer has to keep). A layer's ground (dots and major
/// lines) is keyed on its spec and ink, so an orbit does not rebuild it; its triad is
/// keyed on the camera, because its ribbons are screen-facing. A rebuild bumps only
/// that half's generation, so the renderer re-uploads just it.
struct GridMesh {
    world: GridLayer,
    active: GridLayer,
    hover: GridLayer,
    /// The workplane origin's proximity node (G4).
    origin: MarkerLayer,
}

impl GridMesh {
    fn new() -> Self {
        Self {
            world: GridLayer::new(0.0),
            active: GridLayer::new(WIRE_DEPTH_BIAS),
            hover: GridLayer::new(WIRE_DEPTH_BIAS),
            origin: MarkerLayer::new(),
        }
    }

    /// Sync the world layer and the two local layers. Each layer draws its ground field
    /// and its triad independently: `App_ToggleGrid` owns the fields, `App_ToggleAxisCross`
    /// owns the triads.
    fn sync(
        &mut self,
        camera: &Camera,
        world: LayerSpec<'_>,
        active: Option<LayerSpec<'_>>,
        hover: Option<LayerSpec<'_>>,
    ) {
        sync_layer(&mut self.world, camera, Some(world));
        sync_layer(&mut self.active, camera, active);
        sync_layer(&mut self.hover, camera, hover);
    }

    /// Sync the origin node: on the active workplane when one is live (coplanar, so
    /// depth-biased), else on the world frame under the world triad. It belongs to the
    /// axis cross, not the grid.
    fn sync_origin(
        &mut self,
        workplane: &Workplane,
        camera: &Camera,
        bloomed: bool,
        depth_bias: f32,
        visible: bool,
    ) {
        self.origin.depth_bias = depth_bias;
        self.origin.visible = visible;
        self.origin.sync(workplane, camera, bloomed);
    }

    fn emit(&self, queue: &mut RenderQueue) {
        self.world.emit(queue);
        self.active.emit(queue);
        self.hover.emit(queue);
        self.origin.emit(queue);
    }
}

/// What one grid layer should draw this frame.
#[derive(Clone, Copy)]
struct LayerSpec<'a> {
    spec: &'a GridSpec,
    style: &'a GridStyle,
    /// The triad's ink and geometry (the axis-cross style).
    axis: &'a AxisStyle,
    /// The dots and major lines (the grid toggle).
    ground: bool,
    /// The triad stems at the layer's origin (the axis-cross toggle).
    triad: bool,
}

/// A single-mesh layer in the grid queue (the workplane origin node).
struct MarkerLayer {
    mesh: MeshId,
    generation: Generation,
    key: Option<u64>,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    depth_bias: f32,
    /// The axis-cross toggle owns this node, not the grid.
    visible: bool,
}

impl MarkerLayer {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 39);
        Self {
            mesh: MeshId(NEXT.fetch_add(1, Ordering::Relaxed)),
            generation: Generation(0),
            key: None,
            vertices: Vec::new(),
            indices: Vec::new(),
            depth_bias: 0.0,
            visible: false,
        }
    }

    fn sync(&mut self, workplane: &Workplane, camera: &Camera, bloomed: bool) {
        let key = feedback::origin_key(workplane, camera, bloomed);
        if self.key == Some(key) {
            return;
        }
        self.vertices = feedback::origin_node(workplane, camera, bloomed);
        self.indices = (0..self.vertices.len() as u32).collect();
        self.generation = Generation(self.generation.0 + 1);
        self.key = Some(key);
    }

    fn emit(&self, queue: &mut RenderQueue) {
        if !self.visible || self.vertices.is_empty() {
            return;
        }
        queue.packets.push(DrawPacket {
            mesh_id: self.mesh,
            generation: self.generation,
            topology: Topology::Lines,
            geometry: Some(Arc::new(Geometry {
                vertices: self.vertices.clone(),
                indices: self.indices.clone(),
            })),
            state: StateSnapshot {
                world_transform: Matrix4::identity(),
                color: [1.0, 1.0, 1.0, 1.0],
                shade: [0.0; 4],
                depth_bias: self.depth_bias,
                texture: None,
                id: PickId(0),
                depth: Default::default(),
                pickable: false,
                ribbon: false,
                sprite: false,
                lit_surface: false,
                program: None,
            },
        });
    }
}

/// Sync one layer, or hide both halves when it has no spec.
fn sync_layer(layer: &mut GridLayer, camera: &Camera, spec: Option<LayerSpec<'_>>) {
    match spec {
        Some(spec) => {
            layer.show_ground = spec.ground;
            layer.show_triad = spec.triad;
            layer.sync(camera, spec.spec, spec.style, spec.axis);
        }
        None => {
            layer.show_ground = false;
            layer.show_triad = false;
        }
    }
}

/// One level's built geometry: exactly what a packet hands the renderer.
///
/// [`GridLayer::emit`] runs on **every paint**, and building a packet there copies the
/// level's vertices — tens of thousands for a dot field or a wide lattice — which is
/// megabytes of copy per frame while an orbiting camera repaints. That copy was the grid's
/// share of the cost of a drag. The renderer keys its uploads on `(mesh, generation)` and
/// skips a generation it already holds, so handing it the same `Arc` again costs a
/// refcount and nothing else.
struct Level {
    geometry: Arc<Geometry>,
    topology: Topology,
    depth: DepthState,
}

impl Level {
    /// `hairline` is the topology of the **no-index** form (lines for a hairline lattice).
    /// A level that carries indices is a stroke's or a sprite's triangles and takes
    /// `triangles`' depth state — [`BLENDED_DEPTH`] for the ground (its fades live in the
    /// vertex alpha), the coplanar ghost pass for an occluded stem.
    fn new(
        vertices: &[Vertex],
        indices: &[u32],
        hairline: Topology,
        triangles: DepthState,
    ) -> Option<Self> {
        if vertices.is_empty() {
            return None;
        }
        let (topology, indices, depth) = if indices.is_empty() {
            (
                hairline,
                (0..vertices.len() as u32).collect(),
                DepthState::default(),
            )
        } else {
            (Topology::Triangles, indices.to_vec(), triangles)
        };
        Some(Self {
            geometry: Arc::new(Geometry {
                vertices: vertices.to_vec(),
                indices,
            }),
            topology,
            depth,
        })
    }
}

/// One grid's cached geometry: dots, the minor lattice, the major lines and the triad at
/// its origin.
struct GridLayer {
    dots_mesh: MeshId,
    minor_mesh: MeshId,
    lines_mesh: MeshId,
    triad_mesh: MeshId,
    /// The occluded stem pass (depth `Greater`, no write, 10 % alpha).
    triad_ghost_mesh: MeshId,
    ground_generation: Generation,
    triad_generation: Generation,
    triad_ghost_generation: Generation,
    ground_key: Option<u64>,
    triad_key: Option<u64>,
    dots: Option<Level>,
    minor_lines: Option<Level>,
    lines: Option<Level>,
    triad: Option<Level>,
    triad_ghost: Option<Level>,
    /// The coplanar lift for a face grid; `0` for the world ground.
    depth_bias: f32,
    /// The dots and major lines (`App_ToggleGrid`).
    show_ground: bool,
    /// The triad stems (`App_ToggleAxisCross`).
    show_triad: bool,
}

impl GridLayer {
    fn new(depth_bias: f32) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        // A range above the stage's ids (which start at 1 << 40) is not needed: the
        // stage's allocator is a different counter, so a shared range is fine as long
        // as the values are distinct in practice.
        static NEXT: AtomicU64 = AtomicU64::new(1 << 36);
        let next = || MeshId(NEXT.fetch_add(1, Ordering::Relaxed));
        Self {
            dots_mesh: next(),
            minor_mesh: next(),
            lines_mesh: next(),
            triad_mesh: next(),
            triad_ghost_mesh: next(),
            ground_generation: Generation(0),
            triad_generation: Generation(0),
            triad_ghost_generation: Generation(0),
            ground_key: None,
            triad_key: None,
            dots: None,
            minor_lines: None,
            lines: None,
            triad: None,
            triad_ghost: None,
            depth_bias,
            show_ground: false,
            show_triad: false,
        }
    }

    fn sync(&mut self, camera: &Camera, spec: &GridSpec, style: &GridStyle, axis: &AxisStyle) {
        let key = grid::ground_key(spec, style);
        if self.ground_key != Some(key) {
            let ground = grid::ground(spec, style);
            // A dot field is one screen-space sprite per intersection (triangles, expanded
            // by the renderer); a lattice or a wide stroke is lines or triangles, and the
            // geometry itself says which.
            self.dots = Level::new(
                &ground.dots,
                &ground.dot_indices,
                Topology::Triangles,
                BLENDED_DEPTH,
            );
            self.minor_lines = Level::new(
                &ground.minor_lines,
                &ground.minor_indices,
                Topology::Lines,
                BLENDED_DEPTH,
            );
            self.lines = Level::new(
                &ground.lines,
                &ground.line_indices,
                Topology::Lines,
                BLENDED_DEPTH,
            );
            self.ground_generation = Generation(self.ground_generation.0 + 1);
            self.ground_key = Some(key);
        }
        let key = axis::triad_key(
            &spec.workplane,
            camera,
            axis,
            matches!(spec.workplane.kind, ferrocad_stage::WorkplaneKind::Face { .. }),
        );
        if self.triad_key != Some(key) {
            // A plane on a face shows the in-plane `U`/`V` bracket: the normal is the
            // face manipulator's to draw (workplanes note, §3.2).
            let (vertices, indices) = match spec.workplane.kind {
                ferrocad_stage::WorkplaneKind::Face { .. } => {
                    axis::triad_in_plane(&spec.workplane, camera, axis)
                }
                _ => axis::triad(&spec.workplane, camera, axis),
            };
            self.triad_ghost = Level::new(
                &axis::ghost(&vertices, axis.ghost_alpha),
                &indices,
                Topology::Triangles,
                GHOST_DEPTH,
            );
            self.triad = Level::new(
                &vertices,
                &indices,
                Topology::Triangles,
                DepthState::default(),
            );
            self.triad_generation = Generation(self.triad_generation.0 + 1);
            self.triad_ghost_generation = Generation(self.triad_ghost_generation.0 + 1);
            self.triad_key = Some(key);
        }
    }

    fn emit(&self, queue: &mut RenderQueue) {
        if self.show_ground {
            // The dots are screen-space sprites; the two line levels are geometry.
            if let Some(level) = &self.dots {
                queue.packets.push(self.packet(
                    self.dots_mesh,
                    self.ground_generation,
                    level,
                    true,
                ));
            }
            for (mesh, level) in [
                (self.minor_mesh, &self.minor_lines),
                (self.lines_mesh, &self.lines),
            ] {
                if let Some(level) = level {
                    queue.packets.push(self.packet(
                        mesh,
                        self.ground_generation,
                        level,
                        false,
                    ));
                }
            }
        }
        if self.show_triad {
            if let Some(triad) = &self.triad {
                queue.packets.push(self.packet(
                    self.triad_mesh,
                    self.triad_generation,
                    triad,
                    false,
                ));
                // The stems behind a solid read at the occluded-axis ink instead of
                // disappearing or floating over the front face.
                if let Some(ghost) = &self.triad_ghost {
                    queue.packets.push(self.packet(
                        self.triad_ghost_mesh,
                        self.triad_ghost_generation,
                        ghost,
                        false,
                    ));
                }
            }
        }
    }

    /// The grid is deliberately **not pickable**: it is emitted into its own queue that
    /// no pick path sees, and it carries the untagged id besides.
    ///
    /// The packet reuses the level's `Arc`: `emit` runs on every paint, and the renderer
    /// skips a `(mesh, generation)` it already holds, so an unchanged level costs a
    /// refcount here instead of a copy of its vertices.
    ///
    /// A wide stroke binds [`BLENDED_DEPTH`] (see [`Level::new`]) because the opaque base
    /// pipeline is `BlendState::REPLACE` and every fade the grid has — the radial patch
    /// fade, the edge-on `grazing` factor and the user's `Grid.opacity` — lives in the
    /// vertex alpha. A dot field asks for the **sprite** stage (`state.sprite`): its mark
    /// is expanded to a fixed pixel size instead of being sized in the world.
    fn packet(
        &self,
        mesh_id: MeshId,
        generation: Generation,
        level: &Level,
        sprite: bool,
    ) -> DrawPacket {
        DrawPacket {
            mesh_id,
            generation,
            topology: level.topology,
            geometry: Some(Arc::clone(&level.geometry)),
            state: StateSnapshot {
                world_transform: Matrix4::identity(),
                color: [1.0, 1.0, 1.0, 1.0],
                shade: [0.0; 4],
                depth_bias: self.depth_bias,
                texture: None,
                id: PickId(0),
                depth: level.depth,
                pickable: false,
                // The grid's lines never use the ribbon stage: their strokes are geometry,
                // and the MSAA target antialiases their edges without a per-pixel feather.
                ribbon: false,
                sprite,
                lit_surface: false,
                program: None,
            },
        }
    }
}

/// `style` with the host policy's stroke: its minor form, and its pixel widths converted
/// to widths in the plane's own units.
///
/// A 1 px request is the renderer's hairline (`0.0`, a `LineList`), so the default look and
/// its geometry are exactly what they were; anything wider becomes an in-plane stripe and
/// is drawn through the anti-aliased ribbon stage.
fn with_stroke(
    mut style: GridStyle,
    camera: &Camera,
    plane: &Workplane,
    policy: GridPolicy,
) -> GridStyle {
    style.minor_style = policy.minor_style;
    style.major_width = stroke_width(camera, plane, policy.major_width);
    style.minor_width = minor_width(camera, plane, policy);
    style
}

/// The token style a plane's two levels start from.
///
/// A plane bound to a finite surface keeps the workplane's `1:2` minor:major ratio; the
/// unbounded ground uses the world's equal pair. The hover preview, the native layer and
/// the Coin frame all start here, so binding a face cannot change its ink and the two
/// backends cannot disagree about it.
fn level_style(extent: Option<f64>) -> GridStyle {
    match extent {
        Some(extent) if extent.is_finite() && extent > 0.0 => GridStyle::workplane(),
        _ => GridStyle::default(),
    }
}

/// The base ink of a plane's two levels: the token alphas the native generator starts
/// from (a bound plane keeps its `1:2` minor:major ratio), times the user's opacity.
///
/// The Coin shader receives these instead of a strength of its own, so the two backends
/// draw the same lattice at the same weight — a shader drawing 4× heavier ink reads as a
/// thicker line even at the same width and colour.
fn base_ink(extent: Option<f64>, policy: GridPolicy) -> (f32, f32) {
    let style = level_style(extent);
    (
        style.minor_alpha * policy.alpha,
        style.major_alpha * policy.alpha,
    )
}

/// A stroke width in device pixels as a width in the plane's units.
fn stroke_width(camera: &Camera, plane: &Workplane, pixels: f64) -> f64 {
    if !(pixels.is_finite() && pixels > 1.0) {
        return 0.0;
    }
    scale_for(camera, plane.origin, pixels)
}

/// The minor level's width in the plane's units: a stroke for the lattice, and **nothing**
/// for the dot field.
///
/// A dot is a screen-space sprite: four vertices at the intersection that the renderer
/// expands to a fixed number of device pixels. Sizing it in world units instead makes it a
/// quad whose size follows the camera — near dots bigger than far ones, exactly the "the
/// grid is 3D geometry" look — and, worse, it puts a camera-dependent width into
/// [`GridStyle`], whose key ([`grid::ground_key`]) then changes on **every** camera move:
/// the whole lattice is rebuilt on every orbiting frame, which is the difference between a
/// smooth orbit and a stuttering one. The Coin backend's dot is a screen-space disc, so the
/// two backends draw the same mark.
fn minor_width(camera: &Camera, plane: &Workplane, policy: GridPolicy) -> f64 {
    match policy.minor_style {
        grid::MinorStyle::Dots => 0.0,
        grid::MinorStyle::Lines => stroke_width(camera, plane, policy.minor_width),
    }
}

/// The spec and style of the workplane a pointer is hovering: the same steps and the
/// same patch as the plane once it is active, so binding it does not jump the grid.
fn local_grid(camera: &Camera, frame: &FaceFrame, policy: GridPolicy) -> (GridSpec, GridStyle) {
    let (minor, major) = plane_steps(Some(frame.radius), 0.0, policy);
    let (minor, major) = drawn_steps(camera, &frame.plane, minor, major, policy);
    (
        GridSpec {
            workplane: frame.plane.clone(),
            minor,
            major,
            radius: patch_radius(Some(frame.radius), major).unwrap_or(frame.radius),
        },
        with_resolution(
            with_stroke(
                level_style(Some(frame.radius)),
                camera,
                &frame.plane,
                policy,
            ),
            camera,
            &frame.plane,
            minor,
            major,
        ),
    )
}

/// The grid for the active plane: the same generator, the same fade and the same
/// steps **for this plane**. A bound plane derives its step from the face (see
/// [`plane_steps`]) when spacing is adaptive, so it reads as a construction patch around
/// the face rather than the world grid stretched across it.
///
/// `step_extent` is what the *step* is derived from when the plane is bound to a surface;
/// `patch_extent` is what the *radius* is derived from and is deliberately only ever a
/// bound surface's, so an adaptive world ground stays camera-following rather than
/// becoming a patch around the model.
fn active_grid(
    camera: &Camera,
    plane: &Workplane,
    policy: GridPolicy,
    color: [f32; 4],
    alpha: f32,
    patch_extent: Option<f64>,
    ground_radius: f64,
) -> (GridSpec, GridStyle) {
    let (minor, major) = plane_steps(patch_extent, ground_radius, policy);
    let (minor, major) = drawn_steps(camera, plane, minor, major, policy);
    let mut style = level_style(patch_extent);
    style.color = color;
    style.minor_alpha *= alpha;
    style.major_alpha *= alpha;
    style = with_stroke(style, camera, plane, policy);
    style = with_resolution(style, camera, plane, minor, major);
    (
        GridSpec {
            workplane: plane.clone(),
            minor,
            major,
            radius: active_radius(camera, patch_extent, major),
        },
        style,
    )
}

/// The patch radius of a plane bound to a finite surface: `max(3 × extent, 2 × major)`,
/// or `None` when no surface is behind the plane.
///
/// Shared by the native grid (which falls back to the camera-following ground) and the
/// program grid's `Frame.workplane_origin.w` (which is `0`, "no patch"). It is
/// deliberately **not** clamped to [`grid::RADIUS_RANGE`]: that range exists so the world
/// ground does not collapse when zoomed in, and applying it would force a 40 mm face to
/// carry a 500 mm grid.
fn patch_radius(extent: Option<f64>, major: f64) -> Option<f64> {
    extent
        .filter(|extent| extent.is_finite() && *extent > 0.0)
        .map(|extent| (3.0 * extent).max(2.0 * major))
}

/// The `(minor, major)` steps of a plane bound to a finite surface.
///
/// A bound plane is sized in world units by the face it sits on, so its **step** has to
/// follow the face too: about ten major cells across the `3 × extent` patch, on the
/// 1-2-5 ladder. Keeping the world's configured steps here (100 mm major) let the
/// `2 × major` floor dominate the extent — a 20 mm face carried a 200 mm patch, which is
/// the wall that fills the view when the plane is seen at a grazing angle.
///
/// This is also the step rule for the **scene** when spacing is adaptive: the world
/// ground and a face patch then differ only in what `extent` means, so "ten cells across"
/// is one law rather than two.
fn patch_steps(extent: f64) -> (f64, f64) {
    let major = nice_step(0.3 * extent);
    (major / 10.0, major)
}

/// The smallest 1-2-5 step at or above `value`.
///
/// The ladder keeps a patch to a whole number of cells without an arbitrary constant: a
/// face twice as large gets one step up, not twice the cells.
fn nice_step(value: f64) -> f64 {
    if !(value.is_finite() && value > 0.0) {
        return grid::LOCAL_MAJOR_STEP;
    }
    let decade = 10f64.powf(value.log10().floor());
    if !(decade.is_finite() && decade > 0.0) {
        return grid::LOCAL_MAJOR_STEP;
    }
    let scaled = value / decade;
    let mantissa = if scaled <= 1.0 {
        1.0
    } else if scaled <= 2.0 {
        2.0
    } else if scaled <= 5.0 {
        5.0
    } else {
        10.0
    };
    mantissa * decade
}

/// The steps a grid layer uses, from the extent the layer covers and the host's policy.
///
/// **Adaptive** (the default) sizes the pair to the layer's own extent: a bound surface's
/// in-plane radius ([`patch_steps`]) or the ground's disc radius ([`ground_steps`]).
/// **Non-adaptive** uses the configured steps on every plane, exactly: the drawn pitch is
/// the setting, whatever the zoom. A step too fine to cover the whole disc is not
/// coarsened — [`grid::ground`] clips the minor level's *extent* instead (see
/// [`grid::minor_radius`]) — and it is not promoted by the screen-space cull either
/// ([`drawn_steps`]): it [dissolves](grid::resolve_fade) when the view cannot resolve it,
/// so the subdivisions never change under the camera.
///
/// This is the single source of truth for the drawn grid, the hover preview, the program
/// (Coin) patch and [`snap_context`](InventorViewport::snap_context), so a snap always
/// lands on a line that is on screen.
fn plane_steps(extent: Option<f64>, ground_radius: f64, policy: GridPolicy) -> (f64, f64) {
    if !policy.adaptive {
        return (policy.minor, policy.major);
    }
    let (minor, major, radius) = match extent.filter(|extent| extent.is_finite() && *extent > 0.0)
    {
        Some(extent) => {
            let (minor, major) = patch_steps(extent);
            (minor, major, (3.0 * extent).max(2.0 * major))
        }
        None => {
            let (minor, major) = ground_steps(ground_radius);
            (minor, major, ground_radius)
        }
    };
    // Adaptive dots are kept inside the generator's point budget: the dot level is
    // coarsened (a ladder step, never finer than the line level) rather than left so fine
    // that `grid::ground` would clip it away. Both backends receive the result, so the Coin
    // dots and the native dots stay at the same spacing.
    let budget = nice_step(radius / DOT_COLUMNS).min(major);
    (minor.max(budget).min(major), major)
}

/// How many dots a layer may put across its radius before the level is coarsened.
///
/// `grid::ground` clips a dot field to `DOT_COLUMNS` columns, and the guard counts a disc,
/// so a disc of radius `r` holds about `π · (r/minor)²` dots: 112 dot columns per radius is
/// the largest field that fits the point budget. Coarsening the *dot* level keeps the lines
/// where they are, which is what makes an adaptive grid still read as a grid.
const DOT_COLUMNS: f64 = grid::DOT_COLUMNS;

/// The adaptive steps for a ground disc of `radius`.
///
/// The world ground is drawn over a radius derived from the camera, not over the model's
/// bounds, so *that* radius is the extent it covers — and it is the only scale the step
/// can safely follow. Sizing it from the scene instead fails at both ends: a 10 mm part
/// asks for sub-millimetre cells across a 500 mm disc (hundreds of thousands of
/// vertices), and a 1 m part inspected at a 10 mm feature asks for 300 mm cells, i.e. an
/// empty grid. Twenty-five major cells across the disc put about ten across the visible
/// frame at the default field of view, so the ground keeps the configured grid's density
/// at the default zoom without depending on the model's size.
fn ground_steps(radius: f64) -> (f64, f64) {
    let major = nice_step(radius / 25.0);
    (major / 10.0, major)
}

/// The extent of a plane's grid: a patch when the plane is bound to a finite surface,
/// the camera-following ground otherwise.
///
/// A face-bound plane gets `max(3 × face radius, 2 × major step)` so the patch reads as a
/// construction area around the face and cannot become a wall that fills the view. The
/// generator's own smooth fade gives the patch its soft edge, so this is a radius, not a
/// style.
fn active_radius(camera: &Camera, extent: Option<f64>, major: f64) -> f64 {
    patch_radius(extent, major).unwrap_or_else(|| ground_radius(camera, None))
}

/// The ground's disc radius for `camera`: the user's fixed "Grid extent", else the
/// camera-following one, clamped to [`grid::RADIUS_RANGE`].
///
/// This is both the ground's drawn extent and the scale its adaptive step is sized from,
/// so the two can never disagree about how large the ground is.
fn ground_radius(camera: &Camera, fixed: Option<f64>) -> f64 {
    fixed.map_or_else(
        || GridSpec::radius_for(camera),
        |radius| radius.clamp(grid::RADIUS_RANGE.0, grid::RADIUS_RANGE.1),
    )
}

/// Apply the user's ink and alpha multiplier to an existing style. The multiplier scales
/// the token alphas, so a workplane keeps its `1:2` minor:major ratio.
fn with_grid_ink(mut style: GridStyle, color: [f32; 4], alpha: f32) -> GridStyle {
    style.color = color;
    style.minor_alpha *= alpha;
    style.major_alpha *= alpha;
    style
}

/// Dim a grid layer the way the Coin shader does: one factor for the whole plane, from
/// the camera's angle to it. Only the **grid** dims — the triad keeps its ink, because
/// it is what still tells you where the plane is when you are looking along it.
fn with_grazing(mut style: GridStyle, camera: &Camera, plane: &Workplane) -> GridStyle {
    let grazing = grid::grazing(camera, plane);
    style.minor_alpha *= grazing;
    style.major_alpha *= grazing;
    style
}

/// Dissolve each level the view cannot resolve, at the pitch it is drawn at.
///
/// A configured pair never moves (see [`drawn_steps`]), so the level that outgrows the
/// view loses its ink instead of re-spacing: `1` at the cull threshold and above, `0` at
/// half of it. An **adaptive** step arrives here already promoted by
/// [`grid::effective_steps`], so its fade is `1` and this is a no-op for it.
fn with_resolution(
    mut style: GridStyle,
    camera: &Camera,
    plane: &Workplane,
    minor: f64,
    major: f64,
) -> GridStyle {
    style.minor_alpha *= grid::resolve_fade(camera, plane, minor);
    style.major_alpha *= grid::resolve_fade(camera, plane, major);
    style
}

/// The steps a layer actually draws with, after the screen-space rules for its policy.
///
/// **Adaptive** steps come from an extent, which can be decades finer than the view, so
/// they go through [`grid::effective_steps`], whose cull promotes a level until it draws.
/// A **configured** pair is the user's setting: it is drawn exactly
/// ([`grid::fixed_steps`]) and a level too fine for the view is
/// [faded](grid::resolve_fade) instead of promoted, so zooming out never re-spaces a
/// pinned lattice.
fn drawn_steps(
    camera: &Camera,
    plane: &Workplane,
    minor: f64,
    major: f64,
    policy: GridPolicy,
) -> (f64, f64) {
    if policy.adaptive {
        grid::effective_steps(camera, plane, minor, major)
    } else {
        grid::fixed_steps(minor, major)
    }
}

/// The face under the pointer, resolved to a workplane the pointer may activate.
struct FaceHover {
    entity: u32,
    part: u32,
    /// The stage item's geometry generation at resolution time, so a reshaped item is
    /// re-resolved without resetting the dwell.
    generation: Generation,
    frame: FaceFrame,
    /// When the pointer first rested on this face; the grid blooms after [`FACE_DWELL`].
    since: Instant,
}

/// How long the pointer rests on a face before its grid blooms. An immediate bloom
/// flickers while crossing an edge; the face highlight stays instant.
const FACE_DWELL: Duration = Duration::from_millis(120);

/// The provider feature whose overlay is replayed on a candidate plane.
///
/// The role comes from the registry (`FerroCADGui.registerProvider("grid", …)`), not
/// from a mod naming itself, so every backend of the feature — the native one, the
/// Coin shader, a page — is previewed by the same rule.
const GRID_OVERLAY_ROLE: &str = "grid";

/// The snap a tool is currently working from, for the aurora, the rays and the pill.
struct SnapFeedback {
    snap: ferrocad_stage::Snap,
    /// The plane the snap's local coordinates refer to (the rays lie in it).
    plane: Option<Workplane>,
    /// When this snap point was acquired; the aurora flashes for [`feedback::FLASH`].
    since: Instant,
}

/// Stable mesh identities for the feedback overlay.
struct FeedbackMeshes {
    aurora: MeshId,
    rays: MeshId,
    generation: Generation,
}

impl FeedbackMeshes {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 38);
        let next = || MeshId(NEXT.fetch_add(1, Ordering::Relaxed));
        Self {
            aurora: next(),
            rays: next(),
            generation: Generation(0),
        }
    }
}

/// Stable mesh identities for the session's measuring tape.
struct TapeMeshes {
    ring: MeshId,
    legs: MeshId,
    ticks: MeshId,
    generation: Generation,
}

impl TapeMeshes {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 39);
        let next = || MeshId(NEXT.fetch_add(1, Ordering::Relaxed));
        Self {
            ring: next(),
            legs: next(),
            ticks: next(),
            generation: Generation(0),
        }
    }
}

/// Stable mesh identities for the rotate session's protractor.
struct ProtractorMeshes {
    fan: MeshId,
    spokes: MeshId,
    ticks: MeshId,
    generation: Generation,
}

impl ProtractorMeshes {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
        let next = || MeshId(NEXT.fetch_add(1, Ordering::Relaxed));
        Self {
            fan: next(),
            spokes: next(),
            ticks: next(),
            generation: Generation(0),
        }
    }
}

/// A cap on the tessellated edge segments considered for an edge-midpoint snap; beyond
/// it the mesh is too dense for a midpoint to mean anything.
const MAX_EDGE_CANDIDATES: usize = 1024;

/// A triad axis tag: `X`/`Y`/`Z` at a workplane's `U`/`V`/`N` stem tip.
#[derive(Clone, Copy, Debug)]
struct AxisLabel {
    text: char,
    /// Element-local logical pixels.
    position: [f32; 2],
    /// sRGB ink.
    color: u32,
    /// The style's opacity, as an 8-bit sRGB alpha.
    alpha: u8,
}

/// Pack a **linear** RGB colour as an sRGB `0xRRGGBB` (the gpui text layer's ink).
fn packed_srgb(color: [f32; 4]) -> u32 {
    let channel = |value: f32| {
        let value = value.clamp(0.0, 1.0);
        let srgb = if value <= 0.003_130_8 {
            value * 12.92
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round() as u32
    };
    channel(color[0]) << 16 | channel(color[1]) << 8 | channel(color[2])
}

/// A draw packet for the feedback overlay: untagged (never picked) and depth-free, so
/// the aurora and rays are drawn over the scene.
fn feedback_packet(
    mesh_id: MeshId,
    generation: Generation,
    topology: Topology,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
) -> DrawPacket {
    DrawPacket {
        mesh_id,
        generation,
        topology,
        geometry: Some(Arc::new(Geometry { vertices, indices })),
        state: StateSnapshot {
            world_transform: Matrix4::identity(),
            color: [1.0, 1.0, 1.0, 1.0],
            shade: [0.0; 4],
            depth_bias: 0.0,
            texture: None,
            id: PickId(0),
            depth: Default::default(),
            pickable: false,
            ribbon: false,
            sprite: false,
            lit_surface: false,
            program: None,
        },
    }
}

/// A draw packet for the measuring tape: untagged (never picked) and always-on-top, so
/// a measurement stays readable even when the object is inside the model.
fn tape_packet(
    mesh_id: MeshId,
    generation: Generation,
    topology: Topology,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
) -> DrawPacket {
    let mut packet = feedback_packet(mesh_id, generation, topology, vertices, indices);
    packet.state.depth = OVERLAY_DEPTH;
    packet
}

/// How quickly a released orbit slows down (the velocity's time constant).
const ORBIT_INERTIA_TAU: f32 = 0.18;
/// The minimum release speed (logical px/s) that starts a glide.
const ORBIT_INERTIA_START: f32 = 120.0;
/// The glide stops below this speed (logical px/s).
const ORBIT_INERTIA_STOP: f32 = 12.0;

/// The marker type gpui's drag system tracks for viewport orbit gestures.
struct ViewportDragMarker;

/// The (invisible) preview gpui renders while a viewport drag is active.
struct ViewportDragPreview;

impl Render for ViewportDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl<V: InventorView> InventorViewport<V> {
    /// Wrap `view`, drawing `scene` with `camera`.
    pub fn new(view: V, camera: Camera, scene: Scene) -> Self {
        let mut stage = Stage::new();
        let (queue, directives, shader_error, _) = merge_queue(&scene, &stage, &camera.viewport);
        let (queue, mut program_queue) = split_programs(queue);
        apply_program_shadows(&mut program_queue, &stage.shadow_footprints());
        let mut viewport = Self {
            view,
            camera,
            scene,
            stage,
            stage_dirty: false,
            stage_bounds: None,
            stage_index: std::collections::HashMap::new(),
            stage_rest: None,
            stage_packets: 0..0,
            tool: None,
            tool_state: None,
            transient: RenderQueue::default(),
            snap_grid: None,
            gizmos: GizmoSet::default(),
            gizmo_queue: RenderQueue::default(),
            gizmo_skin: None,
            gizmo_idle_scale: None,
            manipulators: Vec::new(),
            manipulator_queue: RenderQueue::default(),
            manipulator_preview_queue: RenderQueue::default(),
            interaction_commit: None,
            focus: None,
            gizmo_value: None,
            gizmo_pointer: None,
            gizmo_origin_drag: None,
            gizmo_origin: None,
            transform_preview: None,
            locked_ring_event: None,
            locked_hover: None,
            preview_home: None,
            queue,
            directives,
            listeners: Vec::new(),
            navicube: None,
            directive_cubes: Vec::new(),
            navicube_drag: None,
            orbit_drag: None,
            pending_press: None,
            ring_drag: None,
            orbit_velocity: [0.0, 0.0],
            last_drag_time: None,
            inertia: None,
            snap: None,
            hover: None,
            hovered_part: None,
            pick_scope: PickScope::Raw,
            selection: None,
            press_click_count: 1,
            hover_report: HoverReport::default(),
            hover_answer: None,
            last_hover: None,
            hover_anchor: None,
            grid: GridMesh::new(),
            grid_enabled: false,
            axis: AxisStyle::default(),
            gizmo_style: GizmoStyle::default(),
            grid_minor: grid::MINOR_STEP,
            grid_major: grid::MAJOR_STEP,
            grid_adaptive: GridPolicy::default().adaptive,
            grid_minor_style: GridPolicy::default().minor_style,
            grid_major_width: GridPolicy::default().major_width,
            grid_minor_width: GridPolicy::default().minor_width,
            grid_radius: None,
            grid_color: grid::GRID_COLOR,
            grid_alpha: 1.0,
            scene_style: SceneStyle::default(),
            active_workplane: ActiveWorkplane::world(),
            ephemeral_restore: None,
            hover_face: None,
            grid_queue: RenderQueue::default(),
            grid_overlay: false,
            program_queue,
            grid_program_queue: RenderQueue::default(),
            grid_main_queue: RenderQueue::default(),
            shadow_footprints: None,
            shader_error,
            overlays: Vec::new(),
            pointer: None,
            snap_feedback: None,
            feedback_queue: RenderQueue::default(),
            feedback_meshes: FeedbackMeshes::new(),
            tape: None,
            tape_queue: RenderQueue::default(),
            tape_meshes: TapeMeshes::new(),
            tape_labels_clickable: false,
            protractor: Vec::new(),
            protractor_queue: RenderQueue::default(),
            protractor_meshes: ProtractorMeshes::new(),
            frame: None,
            readback_poll: false,
            present_poll: false,
            scene_dirty: true,
            presenter: None,
            presenter_frames: 0,
            presenter_drew: false,
            last_bounds: None,
        };
        viewport.sync_directive_cubes();
        viewport
    }

    /// Add a listener that reacts to pointer events (a `SoEventCallback`). Every
    /// listener sees every event, in the order added.
    pub fn with_listener(mut self, listener: Box<dyn EventListener>) -> Self {
        self.listeners.push(listener);
        self
    }

    /// Present frames through a host-supplied zero-copy presenter instead of the
    /// readback image path. The presenter falls back to the image path when the
    /// window has no compatible GPU device.
    pub fn with_presenter(mut self, presenter: Box<dyn Presenter>) -> Self {
        self.presenter = Some(Rc::new(RefCell::new(presenter)));
        self
    }

    /// The presenter's lifecycle state, or `None` when the image path is in use.
    pub fn presenter_status(&self) -> Option<PresenterStatus> {
        self.presenter
            .as_ref()
            .map(|presenter| presenter.borrow().status())
    }

    /// Whether a frame this paint handed the presenter needs a paint of its own to reach
    /// the window (see [`Presenter::defers_presentation`]).
    fn presenter_defers_presentation(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|presenter| presenter.borrow().defers_presentation())
    }

    /// The presenter's technical reason for using the image path, if it fell back.
    ///
    /// The shell shows this in its copyable diagnostics notice. `None` while the
    /// presenter is pending or accelerated.
    pub fn presenter_note(&self) -> Option<String> {
        self.presenter
            .as_ref()
            .and_then(|presenter| presenter.borrow().status_note().map(str::to_owned))
    }

    /// Show a navigation cube in the viewport corner.
    pub fn with_navicube(mut self, navicube: NaviCube) -> Self {
        self.navicube = Some(navicube);
        self
    }

    /// Activate an interactive tool: pointer events are dispatched to it and its
    /// transient visuals are drawn over the scene (see [`Tool`]).
    pub fn with_tool(mut self, tool: Box<dyn Tool>) -> Self {
        self.set_tool(Some(tool));
        self
    }

    /// Replace (or clear) the active tool. Starting one queues its
    /// [`ToolStatus`] for the host's strip.
    pub fn set_tool(&mut self, tool: Option<Box<dyn Tool>>) {
        // A press held back for the camera belongs to the session that was armed when it
        // went down: a new session must not receive it.
        self.pending_press = None;
        if tool.is_none() {
            self.set_snap_feedback(None, None);
            self.restore_ephemeral_workplane();
        }
        self.tool_state = tool.as_ref().map(|tool| tool.status());
        self.tool = tool;
        self.rebuild_transient();
    }

    /// End an ephemeral workplane binding, if one is in force.
    ///
    /// The first click of a creation tool on a planar face binds that face for the
    /// session; ending the session puts the previous plane back (usually world `XY`).
    /// An explicit binding never sets this, so it survives a tool.
    fn restore_ephemeral_workplane(&mut self) -> bool {
        let Some(previous) = self.ephemeral_restore.take() else {
            return false;
        };
        self.set_active_workplane(previous)
    }

    /// The active tool, if any.
    pub fn tool(&self) -> Option<&dyn Tool> {
        self.tool.as_deref()
    }

    /// The active tool's live status, if a tool session is installed.
    pub fn tool_status(&self) -> Option<ToolStatus> {
        self.tool.as_ref().map(|tool| tool.status())
    }

    /// Write one of the tool strip's fields back into the active tool.
    ///
    /// The tool parses the text and decides; a refusal leaves the tool, its preview and
    /// the queued status untouched, so a stray key cannot resize a shape to nonsense.
    /// Returns whether the edit was accepted.
    pub fn set_tool_field(&mut self, id: &str, text: &str) -> bool {
        let Some(tool) = self.tool.as_mut() else {
            return false;
        };
        if !tool.set_field(id, text) {
            return false;
        }
        let status = tool.status();
        self.rebuild_transient();
        self.tool_state = Some(status);
        true
    }

    /// Take the tool status queued for the host (the next gpui handler emits it as
    /// [`ViewportEvent::ToolState`]).
    pub fn take_tool_state(&mut self) -> Option<ToolStatus> {
        self.tool_state.take()
    }

    /// Switch the active tool's additive/subtractive mode (the strip's `⊕ Add` /
    /// `⊖ Cut` segment). Returns whether the tool accepted it; the fresh status is
    /// queued for the host exactly as a field edit is.
    pub fn set_tool_mode(&mut self, mode: ToolMode) -> bool {
        let Some(tool) = self.tool.as_mut() else {
            return false;
        };
        if !tool.set_mode(mode) {
            return false;
        }
        let status = tool.status();
        self.rebuild_transient();
        self.tool_state = Some(status);
        true
    }

    /// Cancel the active tool (the `Esc` path and the host's Cancel button): clear its
    /// transient geometry, end the session, and queue an inactive status for the host.
    /// No [`InteractionCommit`] is produced. Returns whether a session was active.
    pub fn cancel_tool(&mut self) -> bool {
        let Some(tool) = self.tool.as_mut() else {
            return false;
        };
        let status = tool.status().ended();
        tool.cancel();
        self.tool = None;
        self.pending_press = None;
        self.restore_ephemeral_workplane();
        self.set_snap_feedback(None, None);
        self.rebuild_transient();
        self.tool_state = Some(status);
        true
    }

    /// Finish the active tool (the `Enter` / **Finish** path): end the session, clear its
    /// transient visuals, and hand the geometry the tool wants committed to the host
    /// ([`take_interaction_commit`](Self::take_interaction_commit)).
    ///
    /// A tool that produces nothing returns no commit, so finishing an empty or
    /// single-point session still writes nothing. Returns whether a session was active.
    pub fn finish_tool(&mut self) -> bool {
        let Some(tool) = self.tool.as_mut() else {
            return false;
        };
        let status = tool.status().ended();
        // A picker may resolve a *frame* instead of geometry (the three-point
        // workplane). Read it off the tool before `finish` ends the session, and apply
        // it below: `finish` still runs and returns nothing for such a tool.
        let plane = tool.workplane();
        // The tool owns its geometry until it ends; this is where it hands it over.
        self.interaction_commit = tool.finish();
        self.tool = None;
        self.pending_press = None;
        self.restore_ephemeral_workplane();
        if let Some(plane) = plane {
            // This does not fight `restore_ephemeral_workplane` above: that restore only
            // fires when `ephemeral_restore` is set, which only the first-press face
            // binding sets. The resolved frame is an explicit pick, so it is applied
            // after the session's own binding has been undone.
            self.set_workplane_frame(plane.origin, plane.u, plane.v);
        }
        self.set_snap_feedback(None, None);
        self.rebuild_transient();
        self.tool_state = Some(status);
        true
    }

    /// Set the grid snapping spacing (device-independent world units); `None` disables
    /// grid snapping (geometry snapping still applies over a hit, and a creation tool still
    /// places on the workplane under the pointer — unsnapped). Every hosted gizmo uses the
    /// same step for its linear drags.
    pub fn set_snap_grid(&mut self, grid: Option<f64>) {
        self.snap_grid = grid;
        for gizmo in self.gizmos.gizmos_mut() {
            gizmo.set_linear_snap(grid);
        }
    }

    /// Show a transform gizmo (drawn on top, picked before the tool and the scene).
    ///
    /// This is the **one-gizmo host** form: the control answers every session verb, as
    /// it did before the registry hosted a set ([`GizmoSet::single`]). Use
    /// [`set_gizmos`](Self::set_gizmos) for a registry set.
    pub fn with_gizmo(mut self, gizmo: TransformGizmo) -> Self {
        self.set_gizmo(Some(gizmo));
        self
    }

    /// Replace (or clear) the **hosted set** of transform gizmos, in registry priority
    /// order.
    ///
    /// The set stays narrowed to the session kind the viewport already holds (the wheel
    /// verbs set it through [`set_gizmo_mode`](Self::set_gizmo_mode)), so re-arming a
    /// selection applies the verb that is current rather than the registry's default.
    /// Every entry is given the workspace style, the grid step and the origin policy.
    pub fn set_gizmos(&mut self, gizmos: GizmoSet) {
        let session = self.gizmos.session();
        self.host_gizmos(gizmos, session);
    }

    /// Lock the two rings a pending rotation does not own, or clear the lock.
    ///
    /// The host derives this from its session (`(axis, angle)` where `angle != 0`); the
    /// viewport keeps the visuals and refuses a press on a sibling ring, so the pending
    /// step is the only one that can change. Returns whether the hosted gizmos changed.
    pub fn set_locked_ring(&mut self, axis: Option<usize>) -> bool {
        let axis = axis.map(|index| match index {
            0 => ferrocad_stage::GizmoAxis::X,
            1 => ferrocad_stage::GizmoAxis::Y,
            _ => ferrocad_stage::GizmoAxis::Z,
        });
        let changed = self.gizmos.set_locked_ring(axis);
        if changed {
            self.rebuild_gizmo_queue();
        }
        changed
    }

    /// Replace (or clear) a **single** transform gizmo, the historical one-gizmo form.
    ///
    /// A lone control has no alternative kind to offer, so it is registered as
    /// serving every session and takes the current one
    /// ([`GizmoSet::single`]). A registry set goes through
    /// [`set_gizmos`](Self::set_gizmos) instead and keeps only the kinds its edition
    /// declared.
    pub fn set_gizmo(&mut self, gizmo: Option<TransformGizmo>) {
        let session = self.gizmos.session();
        match gizmo {
            Some(gizmo) => {
                let session = gizmo.kind();
                self.host_gizmos(GizmoSet::single(gizmo), session);
            }
            None => self.host_gizmos(GizmoSet::default(), session),
        }
    }

    /// Adopt `gizmos` as the hosted set, narrowed to `session`, with the host policy
    /// applied to every entry.
    fn host_gizmos(&mut self, mut gizmos: GizmoSet, session: GizmoMode) {
        let style = self.hosted_gizmo_style();
        for gizmo in gizmos.gizmos_mut() {
            gizmo.set_linear_snap(self.snap_grid);
            gizmo.set_style(&style);
        }
        gizmos.set_session(session);
        self.gizmos = gizmos;
        self.gizmo_value = None;
        self.gizmo_pointer = None;
        self.gizmo_origin_drag = None;
        self.gizmo_origin = None;
        self.preview_home = None;
        self.rebuild_gizmo_queue();
    }

    /// The first hosted gizmo's origin in **window-space** logical pixels.
    ///
    /// A host uses this to float a HUD beside the handles without duplicating the
    /// camera projection. `None` when no gizmo is offered or its origin is behind the
    /// camera.
    pub fn gizmo_anchor(&self) -> Option<Point<Pixels>> {
        let index = self.gizmos.primary()?;
        let device = self.gizmos.gizmos()[index].origin_anchor(&self.camera)?;
        Some(self.window_point(device))
    }

    /// An arbitrary **world point** in window-space logical pixels.
    ///
    /// The host uses this to place a surface relative to the session's tape without
    /// duplicating the camera projection: projecting the session datum gives the ghost
    /// origin the move started from. `None` when the point is behind the camera.
    pub fn world_anchor(&self, world: Vector3) -> Option<Point<Pixels>> {
        let device = project_device(&self.camera, world)?;
        Some(self.window_point(device))
    }

    /// Screen-space unit directions of the triad's three stems, for a host that must
    /// keep a floating control out of them.
    ///
    /// The vectors point from the origin towards the +X/+Y/+Z tips as drawn, so their
    /// sum is the direction the triad "occupies" on screen. `None` when no gizmo is
    /// offered or a tip is behind the camera; a stem that collapses to the origin on
    /// screen reports `[0, 0]`.
    pub fn gizmo_stem_directions(&self) -> Option<[[f32; 2]; 3]> {
        let index = self.gizmos.primary()?;
        let gizmo = &self.gizmos.gizmos()[index];
        let origin = self.window_point(gizmo.origin_anchor(&self.camera)?);
        let frame = gizmo.frame();
        // The direction survives any positive stem length; the world radius keeps the
        // projected tip on the drawn arrow rather than `scale * 0` at the origin.
        let scale = if gizmo.scale() > 0.0 { gizmo.scale() } else { 1.0 };
        let mut directions = [[0.0f32; 2]; 3];
        for (direction, axis) in directions.iter_mut().zip(frame.basis) {
            let tip = frame.origin.add(&axis.scale(scale));
            let device = project_device(&self.camera, tip)?;
            let tip = self.window_point(device);
            let dx = tip.x.0 - origin.x.0;
            let dy = tip.y.0 - origin.y.0;
            let length = (dx * dx + dy * dy).sqrt();
            *direction = if length > 1.0 {
                [dx / length, dy / length]
            } else {
                [0.0, 0.0]
            };
        }
        Some(directions)
    }

    /// The hosted triad's ring radius in **logical** pixels.
    ///
    /// The style's `size` is device pixels and the handles are screen-invariant; the
    /// finish pill is placed in logical pixels, so a host needs the converted radius to
    /// keep the pill outside the ring sphere on a HiDPI window.
    pub fn gizmo_radius_logical(&self) -> Option<f32> {
        let gizmo = self.gizmo()?;
        let ratio = f64::from(self.camera.viewport.device_pixel_ratio()).max(f64::EPSILON);
        Some((gizmo.style().size / ratio) as f32)
    }

    /// The screen-space unit direction from the triad origin to the swept arc's midpoint.
    ///
    /// The finish pill is steered away from the protractor as well as the stems, so a
    /// rotate release never lands on the wedge that just grew under the pointer. `None`
    /// when no protractor is published or the midpoint collapses to the origin on screen.
    pub fn gizmo_sweep_direction(&self) -> Option<[f32; 2]> {
        let sweep = self.protractor.first()?;
        let origin = self.window_point(project_device(&self.camera, sweep.origin)?);
        let midpoint = sweep
            .origin
            .add(&sweep.midpoint().scale(sweep.radius));
        let midpoint = self.window_point(project_device(&self.camera, midpoint)?);
        let dx = midpoint.x.0 - origin.x.0;
        let dy = midpoint.y.0 - origin.y.0;
        let length = (dx * dx + dy * dy).sqrt();
        (length > 1.0).then_some([dx / length, dy / length])
    }

    /// Device coordinates → the window-space point the element is painted at.
    fn window_point(&self, device: [f64; 2]) -> Point<Pixels> {
        let logical = self
            .camera
            .viewport
            .to_logical([device[0].round() as i32, device[1].round() as i32]);
        let origin = self
            .last_bounds
            .as_ref()
            .map(|bounds| point(bounds.origin.x, bounds.origin.y))
            .unwrap_or_else(|| point(px(0.0), px(0.0)));
        point(
            px(origin.x.0 + logical[0]),
            px(origin.y.0 + logical[1]),
        )
    }

    /// The centre of the viewport element in window-space logical pixels.
    ///
    /// A floating HUD uses this when no gizmo is armed: the panel stays over the
    /// canvas the user is looking at instead of wherever the pointer happened to be
    /// last (which can be over the chrome or off-canvas).
    pub fn viewport_anchor(&self) -> Option<Point<Pixels>> {
        let bounds = self.last_bounds?;
        Some(point(
            bounds.origin.x + px(bounds.size.width.0 / 2.0),
            bounds.origin.y + px(bounds.size.height.0 / 2.0),
        ))
    }

    /// The highest-priority hosted gizmo on offer for the session, if any.
    pub fn gizmo(&self) -> Option<&TransformGizmo> {
        self.gizmos.primary().map(|index| &self.gizmos.gizmos()[index])
    }

    /// The hosted set, for a host that draws or inspects several entries.
    pub fn gizmos(&self) -> &GizmoSet {
        &self.gizmos
    }

    /// Which handles the hosted set shows (translate, rotate or both). Returns whether
    /// the hosted handles changed.
    ///
    /// The mode **re-narrows the hosted set in place**: every entry whose registered
    /// kind can serve `mode` takes it, and the others stay hosted but stop being offered
    /// (so switching back needs no re-selection). The mode changes the handle set, so the
    /// compiled overlay is rebuilt; a host that changes it through
    /// [`gizmo_mut`](Self::gizmo_mut) would leave the old handles drawn and pickable.
    pub fn set_gizmo_mode(&mut self, mode: GizmoMode) -> bool {
        let changed = self.gizmos.set_session(mode);
        if !changed {
            return false;
        }
        // The mode changes the handle set: rebuild the geometry from the current camera
        // before compiling it, or the overlay would keep the old handles until the next
        // paint.
        for gizmo in self.gizmos.gizmos_mut() {
            gizmo.update(&self.camera);
        }
        self.rebuild_gizmo_queue();
        true
    }

    /// The session kind the hosted set is narrowed to.
    pub fn gizmo_session(&self) -> GizmoMode {
        self.gizmos.session()
    }

    /// The workspace gizmo style every hosted gizmo and manipulator is given.
    pub fn gizmo_style(&self) -> &GizmoStyle {
        &self.gizmo_style
    }

    /// The injected gizmo skin program, if any.
    pub fn gizmo_skin(&self) -> Option<&Arc<ShaderProgram>> {
        self.gizmo_skin.as_ref()
    }

    /// Inject (or clear) the authored program that skins the gizmo's handles.
    ///
    /// The source is compiled to a *geometry* program
    /// ([`ShaderProgram::with_geometry`]), so the renderer draws the gizmo's own handle
    /// meshes with the authored shader rather than a full-screen placeholder. The source
    /// is provider-supplied through the shell (the shader ships with a mod), so this
    /// crate stays GPU- and source-agnostic: the viewport only knows that a skin program
    /// exists, and draws it whenever the style is enabled.
    ///
    /// The skin changes **materials only**: `gizmo_handle_at`, `drag_begin`/`drag_to`/
    /// `drag_end`, the readout and the commit routing all still use the native
    /// [`TransformGizmo`]. Returns whether the stored program changed; a change rebuilds
    /// the gizmo queue.
    pub fn set_gizmo_skin(&mut self, source: Option<Arc<str>>) -> bool {
        let program = source
            .map(|source| Arc::new(ShaderProgram::from_source(source).with_geometry()));
        let changed = match (&self.gizmo_skin, &program) {
            (None, None) => false,
            (Some(stored), Some(incoming)) => stored != incoming,
            _ => true,
        };
        if changed {
            self.gizmo_skin = program;
            self.rebuild_manipulator_queue();
            self.rebuild_gizmo_queue();
        }
        changed
    }

    /// Enable or disable the hosted gizmos' origin/centre handle.
    ///
    /// A host disables it while the floating Move HUD is open: the HUD is anchored to
    /// the visible origin and must not slide under the user's typing. Returns whether
    /// the handle state changed on any hosted entry.
    pub fn set_gizmo_origin_enabled(&mut self, enabled: bool) -> bool {
        if !enabled {
            self.cancel_gizmo_origin_drag();
        }
        let mut changed = false;
        for gizmo in self.gizmos.gizmos_mut() {
            changed |= gizmo.set_origin_enabled(enabled);
        }
        if !changed {
            return false;
        }
        for gizmo in self.gizmos.gizmos_mut() {
            gizmo.update(&self.camera);
        }
        self.rebuild_gizmo_queue();
        true
    }

    /// Take the released re-pivot, for the host to emit as
    /// [`ViewportEvent::GizmoOrigin`].
    pub fn take_gizmo_origin(&mut self) -> Option<(Vector3, SnapKind)> {
        self.gizmo_origin.take()
    }

    /// Take the queued drag tick (a gpui handler emits it as a
    /// [`ViewportEvent::TransformPreview`]).
    pub fn take_transform_preview(&mut self) -> Option<TransformPreview> {
        self.transform_preview.take()
    }

    /// Take the refused-press notice a locked ring queued (tests and a host that wants to
    /// read it without an event loop).
    pub fn take_locked_ring(&mut self) -> Option<ferrocad_stage::GizmoAxis> {
        self.locked_ring_event.take()
    }

    /// Emit a queued drag tick. The gpui pointer handlers call this after every update.
    fn flush_transform_preview(&mut self, cx: &mut Context<Self>)
    where
        V: 'static,
    {
        // A refused press is a one-shot notice; emit it before any drag tick so the host's
        // status line names the lock rather than the next preview.
        if let Some(axis) = self.locked_ring_event.take() {
            cx.emit(ViewportEvent::LockedRing { axis });
        }
        if let Some(preview) = self.take_transform_preview() {
            cx.emit(ViewportEvent::TransformPreview(preview));
        }
    }

    /// Queue a drag tick for the host.
    ///
    /// Every drag is previewed: the host owns the uncommitted value and decides when
    /// (or whether) to apply it, so a release never commits here. The matrix carries a
    /// translation or a rotation; `value` names which, and with which constraint.
    fn queue_transform_preview(
        &mut self,
        phase: PreviewPhase,
        total_transform: Matrix4,
        value: GizmoValue,
        ring: Option<RingSweep>,
    ) {
        let Some(target_id) = self
            .gizmos
            .dragging()
            .or_else(|| self.gizmos.primary())
            .map(|index| self.gizmos.gizmos()[index].target_id())
        else {
            return;
        };
        self.transform_preview = Some(TransformPreview {
            target_id,
            phase,
            total_transform,
            value,
            ring,
        });
    }

    /// Replace the workspace gizmo style and forward it to every hosted gizmo and
    /// manipulator. A style change (including toggling `enabled`) rebuilds both
    /// overlays, so a disabled style draws and picks nothing while keeping the objects
    /// hosted. Returns whether the stored style or any hosted object changed.
    pub fn set_gizmo_style(&mut self, style: GizmoStyle) -> bool {
        let stored_changed = self.gizmo_style != style;
        if stored_changed {
            self.gizmo_style = style;
        }
        let mut changed = stored_changed;
        let gizmo_style = self.hosted_gizmo_style();
        for manipulator in &mut self.manipulators {
            changed |= manipulator.set_style(&self.gizmo_style);
        }
        for gizmo in self.gizmos.gizmos_mut() {
            changed |= gizmo.set_style(&gizmo_style);
        }
        if changed {
            self.rebuild_manipulator_queue();
            self.rebuild_gizmo_queue();
        }
        changed
    }

    /// Dim the hosted gizmos by `scale` for a **hover-to-arm** preview (U5).
    ///
    /// The scale multiplies the workspace style's `opacity`; it never changes
    /// hit-testing. The host sets it for the idle triad it shows over an unselected
    /// body and clears it when the body is promoted or the pointer leaves.
    /// Returns whether a hosted gizmo's visuals changed.
    pub fn set_gizmo_idle_scale(&mut self, scale: Option<f32>) -> bool {
        if self.gizmo_idle_scale == scale {
            return false;
        }
        self.gizmo_idle_scale = scale;
        let style = self.hosted_gizmo_style();
        let mut changed = false;
        for gizmo in self.gizmos.gizmos_mut() {
            changed |= gizmo.set_style(&style);
        }
        if changed {
            self.rebuild_gizmo_queue();
        }
        changed
    }

    /// The style the hosted gizmos draw with: the workspace style, dimmed while a
    /// hover-to-arm preview is active.
    fn hosted_gizmo_style(&self) -> GizmoStyle {
        match self.gizmo_idle_scale {
            Some(scale) => self.gizmo_style.clone().scaled_opacity(scale),
            None => self.gizmo_style.clone(),
        }
    }

    /// Whether the pointer is on a hosted gizmo grab target.
    ///
    /// The hover report is empty there (the gizmo consumes the move), so a host
    /// uses this to keep a hover-armed preview alive while the pointer travels from
    /// the body onto its own handles.
    pub fn gizmo_hovered(&self) -> bool {
        self.pointer.is_some()
            && self
                .gizmos
                .gizmos()
                .iter()
                .any(|gizmo| gizmo.hovered_target().is_some())
    }

    /// The latest gizmo drag readout, if a drag is in progress.
    pub fn gizmo_value(&self) -> Option<GizmoValue> {
        self.gizmo_value
    }

    /// Cancel the active gizmo drag and clear its preview and readout, restoring the
    /// target's pre-drag transform. Returns whether a drag was active.
    ///
    /// A re-pivot is a gizmo drag too: cancelling it restores the frame origin from
    /// before the gesture (the host clears its session user origin separately).
    pub fn cancel_gizmo_drag(&mut self) -> bool {
        let origin = self.cancel_gizmo_origin_drag();
        let mut cancelled = false;
        for gizmo in self.gizmos.gizmos_mut() {
            cancelled |= gizmo.cancel_drag();
        }
        if cancelled || origin {
            // The host owns translation previews; clearing the whole stage also restores
            // the overlay anchors the drag captured.
            self.preview_transform(&[], None);
            self.gizmo_value = None;
            self.gizmo_pointer = None;
            self.transform_preview = None;
            self.rebuild_gizmo_queue();
        }
        cancelled || origin
    }

    /// Begin a re-pivot from the origin/centre handle of hosted entry `index` at
    /// `device`.
    fn begin_gizmo_origin_drag(&mut self, index: usize, device: [i32; 2]) -> bool {
        let Some(home) = self.gizmos.gizmos().get(index).map(TransformGizmo::origin) else {
            return false;
        };
        let hit = self.pick(device);
        let Some((point, kind)) = self.gizmo_origin_snap(device, hit.as_ref()) else {
            return false;
        };
        self.gizmo_origin = None;
        self.gizmo_origin_drag = Some(GizmoOriginDrag {
            index,
            home,
            point,
            kind,
        });
        self.apply_gizmo_origin(point);
        true
    }

    /// Advance a live re-pivot to `device`, moving the **real** frame (a pivot drag has
    /// no solver, so it needs no draw-only offset). Returns whether anything changed.
    fn update_gizmo_origin_drag(&mut self, device: [i32; 2]) -> bool {
        let hit = self.pick(device);
        let Some((point, kind)) = self.gizmo_origin_snap(device, hit.as_ref()) else {
            return false;
        };
        let Some(mut drag) = self.gizmo_origin_drag else {
            return false;
        };
        let changed = drag.point != point || drag.kind != kind;
        drag.point = point;
        drag.kind = kind;
        self.gizmo_origin_drag = Some(drag);
        if !changed {
            return false;
        }
        self.apply_gizmo_origin(point);
        true
    }

    /// Release the re-pivot: queue [`ViewportEvent::GizmoOrigin`] with the snapped point
    /// and kind. Nothing is committed to the document.
    fn finish_gizmo_origin_drag(&mut self) -> bool {
        let Some(drag) = self.gizmo_origin_drag.take() else {
            return false;
        };
        self.gizmo_origin = Some((drag.point, drag.kind));
        self.rebuild_gizmo_queue();
        true
    }

    /// Abort a live re-pivot, restoring the frame origin from the press. Returns whether
    /// a drag was active.
    pub fn cancel_gizmo_origin_drag(&mut self) -> bool {
        let Some(drag) = self.gizmo_origin_drag.take() else {
            return false;
        };
        self.gizmo_origin = None;
        if let Some(gizmo) = self.gizmos.gizmo_mut(drag.index) {
            gizmo.set_origin(drag.home);
            gizmo.update(&self.camera);
        }
        self.rebuild_gizmo_queue();
        true
    }

    /// Move the grabbed frame (the re-pivot's entry, or the highest-priority entry) to
    /// the snapped pivot and redraw the handles there.
    fn apply_gizmo_origin(&mut self, point: Vector3) {
        let index = self
            .gizmo_origin_drag
            .map(|drag| drag.index)
            .or_else(|| self.gizmos.primary());
        if let Some(gizmo) = index.and_then(|index| self.gizmos.gizmo_mut(index)) {
            gizmo.set_origin(point);
            gizmo.update(&self.camera);
        }
        self.rebuild_gizmo_queue();
    }

    /// Resolve the pivot under `device` through the viewport's own snap pipeline: a
    /// topological vertex, edge midpoint, face centre or workplane origin within
    /// [`ferrocad_stage::snap::FEATURE_PIXELS`] wins, then the ray's point on the hovered
    /// body, then the active workplane/grid. `None` when no snap applies.
    fn gizmo_origin_snap(
        &self,
        device: [i32; 2],
        hit: Option<&Hit>,
    ) -> Option<(Vector3, SnapKind)> {
        let event = PointerEvent {
            kind: PointerKind::Move,
            position: device,
            button: None,
            hit: hit.copied(),
            projection: Some(ViewProjection::from_camera(&self.camera)),
        };
        let candidates = self.snap_candidates(hit);
        let context = self.snap_context();
        let snap = snap_to_geometry_with(&event, &self.camera, Some(&context), &candidates)?;
        // The re-pivot aims at a point the user picked out — a feature, the grid, a
        // surface — not at the bare plane under the pointer.
        if snap.kind == SnapKind::Plane {
            return None;
        }
        Some((
            Vector3::new(
                f64::from(snap.point[0]),
                f64::from(snap.point[1]),
                f64::from(snap.point[2]),
            ),
            snap.kind,
        ))
    }

    /// Handle a key press. `Esc` cancels the active tool first, then a manipulator
    /// drag, a gizmo drag, and finally an active workplane. `Enter` finishes an active
    /// tool (without committing anything).
    pub fn handle_key(&mut self, event: &KeyDownEvent) -> bool {
        let changed = self.key_pressed(event);
        self.input_changed(changed)
    }

    /// The body of [`handle_key`](Self::handle_key).
    fn key_pressed(&mut self, event: &KeyDownEvent) -> bool {
        match event.keystroke.key.as_str() {
            "escape" => {
                if self.cancel_tool() {
                    return true;
                }
                if self.cancel_manipulator_drag() {
                    return true;
                }
                if self.cancel_gizmo_drag() {
                    return true;
                }
                self.clear_workplane()
            }
            "enter" => self.finish_tool(),
            key => self.tool_key(key, event.keystroke.modifiers.control),
        }
    }

    /// Forward an editing key the viewport does not own (`Backspace`/`Delete`,
    /// `Ctrl+Z`, …) to the active tool. A tool that ignores it leaves the key to the
    /// host, so a document-level binding still works when no tool session cares.
    fn tool_key(&mut self, key: &str, ctrl: bool) -> bool {
        let Some(tool) = self.tool.as_mut() else {
            return false;
        };
        if !tool.on_key(key, ctrl) {
            return false;
        }
        self.rebuild_transient();
        if let Some(tool) = self.tool.as_ref() {
            self.tool_state = Some(tool.status());
        }
        true
    }

    /// The highest-priority hosted gizmo, mutably (e.g. to move its origin).
    pub fn gizmo_mut(&mut self) -> Option<&mut TransformGizmo> {
        let index = self.gizmos.primary()?;
        self.gizmos.gizmo_mut(index)
    }

    /// Add a workbench manipulator (the edge fillet arc, a thickness grip, …).
    ///
    /// Manipulators are picked in reverse registration order, so the most recently
    /// added one wins. The viewport knows nothing about what a manipulator commits: it
    /// reports [`InteractionCommit`]s and lets the host route them to the workbench
    /// that registered the manipulator.
    pub fn with_manipulator(mut self, manipulator: Box<dyn Manipulator>) -> Self {
        self.add_manipulator(manipulator);
        self
    }

    /// Add a manipulator, replacing any with the same [`Manipulator::id`].
    pub fn add_manipulator(&mut self, mut manipulator: Box<dyn Manipulator>) {
        manipulator.set_style(&self.gizmo_style);
        self.remove_manipulator(manipulator.id());
        self.manipulators.push(manipulator);
        self.interaction_commit = None;
        self.preview_home = None;
        self.rebuild_manipulator_queue();
    }

    /// Replace every manipulator: the shape of a selection (one target, one manipulator).
    pub fn set_manipulators(&mut self, mut manipulators: Vec<Box<dyn Manipulator>>) {
        for manipulator in &mut manipulators {
            manipulator.set_style(&self.gizmo_style);
        }
        self.manipulators = manipulators;
        self.interaction_commit = None;
        self.preview_home = None;
        self.rebuild_manipulator_queue();
    }

    /// Remove the manipulator registered as `id`, if any.
    pub fn remove_manipulator(&mut self, id: &str) {
        let before = self.manipulators.len();
        self.manipulators
            .retain(|manipulator| manipulator.id() != id);
        if self.manipulators.len() != before {
            self.interaction_commit = None;
            self.preview_home = None;
            self.rebuild_manipulator_queue();
        }
    }

    /// The manipulator registered as `id`.
    pub fn manipulator(&self, id: &str) -> Option<&dyn Manipulator> {
        self.manipulators
            .iter()
            .find(|manipulator| manipulator.id() == id)
            .map(|manipulator| &**manipulator)
    }

    /// The manipulator registered as `id`, mutably (e.g. to bound its range from the
    /// document). The overlay is rebuilt before the next draw, so a value written here
    /// is shown.
    pub fn manipulator_mut(&mut self, id: &str) -> Option<&mut dyn Manipulator> {
        for manipulator in &mut self.manipulators {
            if manipulator.id() == id {
                return Some(&mut **manipulator);
            }
        }
        None
    }

    /// The viewport's frame in window logical pixels: `[x, y, width, height]`.
    ///
    /// A remote controller uses this to turn the `rect`/`points` of
    /// [`inspect_anchors`](Self::inspect_anchors) into clicks without knowing the layout.
    pub fn inspect_frame(&self) -> [f32; 4] {
        let [width, height] = self.camera.viewport.device_size();
        let ratio = f64::from(self.camera.viewport.device_pixel_ratio()).max(1e-6);
        let [x, y] = self.inspect_origin();
        [
            x,
            y,
            width as f32 / ratio as f32,
            height as f32 / ratio as f32,
        ]
    }

    /// Project the current gizmo and manipulator handles to window logical pixels.
    ///
    /// The handles are the ones the last draw built, so a caller queries after the
    /// viewport has settled (a capture, a `?inspect=` probe, an inspector step). Every
    /// item is one `ScreenAnchor`; the `gizmo` indices follow the hosted set's order and
    /// the `manipulator` id is the registered workbench id.
    pub fn inspect_anchors(&self) -> Vec<ScreenAnchor> {
        let mut out = Vec::new();
        for (gizmo_index, gizmo) in self.gizmos.gizmos().iter().enumerate() {
            let origin = gizmo
                .origin_anchor(&self.camera)
                .and_then(|device| self.device_to_window(device));
            for (item_index, item) in gizmo.items().iter().enumerate() {
                out.push(self.inspect_item(
                    format!("gizmo:{gizmo_index}:{item_index}"),
                    item,
                    origin,
                ));
            }
        }
        for manipulator in self.manipulators.iter() {
            let origin = manipulator
                .anchor_device(&self.camera)
                .and_then(|device| self.device_to_window(device));
            let id = manipulator.id().to_string();
            for (item_index, item) in manipulator.items().iter().enumerate() {
                out.push(self.inspect_item(
                    format!("manipulator:{id}:{item_index}"),
                    item,
                    origin,
                ));
            }
            // A multi-handle manipulator draws every marker into one item, so its
            // rect is the whole group. The handles it names individually are what a
            // capture or an inspector addresses, so publish one zero-size anchor at
            // each handle's projected position.
            for (name, position) in manipulator.anchors() {
                let Some(window) = self
                    .camera
                    .project(position)
                    .and_then(|device| self.device_to_window(device))
                else {
                    continue;
                };
                out.push(ScreenAnchor {
                    id: format!("manipulator:{id}:{name}"),
                    entity: 0,
                    origin: None,
                    rect: Some([window[0], window[1], 0.0, 0.0]),
                    points: Vec::new(),
                });
            }
        }
        out
    }

    fn inspect_origin(&self) -> [f32; 2] {
        self.last_bounds
            .map(|bounds| [bounds.origin.x.0, bounds.origin.y.0])
            .unwrap_or([0.0, 0.0])
    }

    fn device_to_window(&self, device: [f64; 2]) -> Option<[f32; 2]> {
        let logical = self
            .camera
            .viewport
            .to_logical([device[0].round() as i32, device[1].round() as i32]);
        let [x, y] = self.inspect_origin();
        Some([x + logical[0], y + logical[1]])
    }

    fn inspect_item(&self, id: String, item: &ShapeItem, origin: Option<[f32; 2]>) -> ScreenAnchor {
        let world = item.world_matrix();
        let positions = item.positions();
        let [offset_x, offset_y] = self.inspect_origin();
        let project = |position: &[f32; 3]| -> Option<[f32; 2]> {
            let world = world.transform(&Vector3::new(
                f64::from(position[0]),
                f64::from(position[1]),
                f64::from(position[2]),
            ));
            let device = self.camera.project(world)?;
            let logical = self
                .camera
                .viewport
                .to_logical([device[0].round() as i32, device[1].round() as i32]);
            Some([offset_x + logical[0], offset_y + logical[1]])
        };
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for position in positions {
            if let Some(screen) = project(position) {
                min[0] = min[0].min(screen[0]);
                min[1] = min[1].min(screen[1]);
                max[0] = max[0].max(screen[0]);
                max[1] = max[1].max(screen[1]);
            }
        }
        let rect = min[0]
            .is_finite()
            .then(|| [min[0], min[1], (max[0] - min[0]).max(0.0), (max[1] - min[1]).max(0.0)]);
        let mut points = Vec::new();
        let edges = item.edges();
        // A filled handle can carry thousands of wire edges; only the line-like items
        // (a stem, an arc) are worth following point by point.
        if !edges.is_empty() && edges.len() <= 512 {
            for pair in edges.chunks(2) {
                if let [start, end] = *pair {
                    if let (Some(start), Some(end)) =
                        (positions.get(start as usize), positions.get(end as usize))
                    {
                        if let (Some(start), Some(end)) = (project(start), project(end)) {
                            points.push(start);
                            points.push(end);
                        }
                    }
                }
            }
        }
        ScreenAnchor {
            id,
            entity: item.entity_id(),
            origin,
            rect,
            points,
        }
    }

    /// Drive one armed manipulator's gesture with no pointer: press on the stroke, pull
    /// `pixels` outward, release, and leave the commit for [`take_interaction_commit`].
    ///
    /// The manipulator's own `drag_begin`/`drag_update`/`drag_end` decide the hit and the
    /// value; only the device events are synthesised, so this exercises the same arm a
    /// pointer does. The press lands on the point of the stroke **farthest from the
    /// gesture's anchor** — the far end is on the stroke and gives the pull a usable
    /// direction, where a point near the base would not. Returns the device point the
    /// press used, or `None` when no manipulator took it.
    pub fn probe_manipulator_drag(&mut self, pixels: f64) -> Option<[i32; 2]> {
        if !self.gizmo_style.enabled || pixels.abs() < 1.0 {
            return None;
        }
        let camera = &self.camera;
        let (handle, anchor) = {
            let mut aim = None;
            for manipulator in self.manipulators.iter().rev() {
                let anchor = manipulator.anchor_device(camera);
                let mut chosen: Option<[f64; 2]> = None;
                for item in manipulator.items() {
                    for [x, y, z] in item.positions() {
                        let point = Vector3::new(f64::from(*x), f64::from(*y), f64::from(*z));
                        let Some(device) = project_device(camera, point) else {
                            continue;
                        };
                        let distance = |at: [f64; 2]| match anchor {
                            Some(anchor) => (at[0] - anchor[0]).hypot(at[1] - anchor[1]),
                            None => 0.0,
                        };
                        if chosen.is_none_or(|current| distance(device) > distance(current)) {
                            chosen = Some(device);
                        }
                    }
                }
                if let Some(point) = chosen {
                    aim = Some((point, anchor));
                    break;
                }
            }
            aim?
        };
        let from = [handle[0].round() as i32, handle[1].round() as i32];
        // The gesture's maths measures distance from `anchor` (an arc's centre, a stem's
        // base), so the pull is outward along that line.
        let (dx, dy) = match anchor {
            Some(anchor) if (handle[0] - anchor[0]).hypot(handle[1] - anchor[1]) > 2.0 => {
                (handle[0] - anchor[0], handle[1] - anchor[1])
            }
            _ => (1.0, 0.0),
        };
        let length = dx.hypot(dy).max(1e-9);
        let to = [
            from[0] + (dx / length * pixels).round() as i32,
            from[1] + (dy / length * pixels).round() as i32,
        ];

        let mut pressed = None;
        for manipulator in self.manipulators.iter_mut().rev() {
            if manipulator.drag_begin(camera, from) {
                pressed = Some(manipulator);
                break;
            }
        }
        let manipulator = pressed?;
        // A scrub is a sequence of moves; the manipulator keeps the last value.
        for step in 1..=4i32 {
            let part = f64::from(step) / 4.0;
            let device = [
                from[0] + (f64::from(to[0] - from[0]) * part).round() as i32,
                from[1] + (f64::from(to[1] - from[1]) * part).round() as i32,
            ];
            manipulator.drag_update(camera, device);
        }
        self.interaction_commit = manipulator.drag_end();
        self.rebuild_manipulator_queue();
        Some(from)
    }

    /// The manipulators, in registration order.
    pub fn manipulators(&self) -> &[Box<dyn Manipulator>] {
        &self.manipulators
    }

    /// Drop every manipulator.
    pub fn clear_manipulators(&mut self) {
        if self.manipulators.is_empty() {
            return;
        }
        self.manipulators.clear();
        self.interaction_commit = None;
        self.rebuild_manipulator_queue();
    }

    /// The last manipulator commit, if a drag has ended.
    pub fn last_interaction_commit(&self) -> Option<&InteractionCommit> {
        self.interaction_commit.as_ref()
    }

    /// Take the last manipulator commit, for the host to apply.
    pub fn take_interaction_commit(&mut self) -> Option<InteractionCommit> {
        self.interaction_commit.take()
    }

    /// Cancel an active manipulator drag, restoring its press value. Returns whether a
    /// drag was active.
    pub fn cancel_manipulator_drag(&mut self) -> bool {
        let cancelled = self
            .manipulators
            .iter_mut()
            .find(|manipulator| manipulator.is_dragging())
            .is_some_and(|manipulator| manipulator.drag_cancel());
        if cancelled {
            self.rebuild_manipulator_queue();
        }
        cancelled
    }

    /// The wrapped view (e.g. to borrow its shared surface once that path exists).
    pub fn view(&self) -> &V {
        &self.view
    }

    /// The scene currently being drawn.
    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// The declarative stage drawn beside the inventor scene.
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    /// The stage, for adding or removing items. The queue is rebuilt before the next
    /// draw (call this from an event handler that then notifies, e.g. `cx.notify()`).
    pub fn stage_mut(&mut self) -> &mut Stage {
        self.stage_dirty = true;
        &mut self.stage
    }

    /// Replace the stage wholesale; the queue is rebuilt before the next draw.
    ///
    /// A commit that only moved something takes the cheap path: the queue already holds
    /// the vertices, because `ShapeItem::emit` writes the world matrix into the packet
    /// state rather than baking it into them, and the renderer already holds each mesh
    /// under the item's `MeshId`. So when the incoming stage differs only in *where* its
    /// items are, the new transform is adopted on the items we already have and the
    /// packets are patched — packet count instead of vertex count, and no fresh mesh ids
    /// for the renderer to re-upload. Anything else (a different body, a new item, a
    /// colour or a highlight) still rebuilds.
    ///
    /// "Where" is the placement, the preview transform and the origin (the placement's
    /// base point, which the gizmo hugs) — the trio a rigid move changes.
    pub fn set_stage(&mut self, stage: Stage) {
        if !self.stage_dirty && self.stage.same_rigid_items(&stage) {
            let mut moved = false;
            for (item, next) in self.stage.items_mut().iter_mut().zip(stage.items()) {
                if item.placement() != next.placement() {
                    item.set_placement(next.placement());
                    moved = true;
                }
                if item.temporary_transform() != next.temporary_transform() {
                    item.set_temporary_transform(next.temporary_transform());
                    moved = true;
                }
                if item.origin() != next.origin() {
                    item.set_origin(next.origin());
                    moved = true;
                }
            }
            // `Some` means the queue was in a state to patch, so it is now current — even
            // when nothing actually moved (`Some(false)`): the packets already carry the
            // matrix, which is what a drag preview patched in.
            if !moved || self.patch_stage_transforms(None).is_some() {
                return;
            }
            // The queue was never emitted (or was resized under us): rebuild it below.
        }
        self.stage = stage;
        self.stage_dirty = true;
    }

    /// The Inspect hand's target: what a click would select under the active filter.
    ///
    /// `targets` are the references the current hand would select, with the host's
    /// topology filter already applied. The first target naming an item wins: an empty
    /// element list paints every part (the whole body), while named elements paint just
    /// those parts (`Face6`, `Edge3`). Returns whether any item's highlight changed, so
    /// a host can avoid a repaint when the pointer stays on the same scope.
    pub fn set_inspect_highlight(&mut self, targets: &[SelectionRef]) -> bool {
        fn parts_for(item: &ShapeItem, targets: &[SelectionRef]) -> Vec<u32> {
            let Some(reference) = targets
                .iter()
                .find(|target| target.object == item.entity_id())
            else {
                return Vec::new();
            };
            if reference.elements.is_empty() {
                let mut parts = item.parts().to_vec();
                parts.sort_unstable();
                parts.dedup();
                // An untagged mesh places every vertex at part 0.
                if parts.is_empty() {
                    parts.push(0);
                }
                return parts;
            }
            let mut parts: Vec<u32> = reference
                .elements
                .iter()
                .filter_map(|name| {
                    item.part_names()
                        .iter()
                        .position(|part| part == name)
                        .map(|index| index as u32)
                })
                .collect();
            // `set_highlight` stores a sorted, deduplicated list, so compare against the
            // same shape or a multi-element target would look changed on every notify.
            parts.sort_unstable();
            parts.dedup();
            parts
        }
        let changed = self
            .stage
            .items()
            .iter()
            .any(|item| item.highlight() != parts_for(item, targets).as_slice());
        if !changed {
            return false;
        }
        self.stage_dirty = true;
        for item in self.stage.items_mut() {
            let parts = parts_for(item, targets);
            item.set_highlight(parts);
        }
        true
    }

    /// Replace the inventor scene drawn beside the stage.
    ///
    /// The host decides whether the sample scene is a placeholder or real content. A
    /// document stage makes the shell start from an empty scene, but a viewport created
    /// before the document arrived still carries the sample: `set_scene(Scene::default())`
    /// drops it, so the two are not drawn (or picked) together.
    pub fn set_scene(&mut self, scene: Scene) {
        self.scene = scene;
        self.recompile();
    }

    /// Replace the pull-registered overlay scenes (G5).
    ///
    /// Each overlay's root is merged under a synthetic separator beside the base
    /// scene, then compiled through the ordinary [`merge_queue`]/[`split_programs`]
    /// path: an overlay's program packets land in [`program_queue`](Self::program_queue)
    /// exactly like a scene program. The base scene, the stage and the native grid
    /// are untouched.
    ///
    /// A scene registered without a provider feature has no role: it draws, and it is
    /// never replayed on a candidate plane. See
    /// [`set_overlays_tagged`](Self::set_overlays_tagged).
    pub fn set_overlays(&mut self, overlays: Vec<Scene>) {
        self.set_overlays_tagged(
            overlays
                .into_iter()
                .map(|scene| OverlayScene { role: None, scene })
                .collect(),
        );
    }

    /// [`set_overlays`](Self::set_overlays) carrying each scene's provider feature.
    ///
    /// The grid overlay is the scene whose role is [`GRID_OVERLAY_ROLE`]: its program
    /// packets are also compiled into [`grid_main_queue`](Self::grid_main_queue) (the
    /// bound plane) and [`grid_program_queue`](Self::grid_program_queue) (the hover
    /// bloom), and are kept out of [`program_queue`](Self::program_queue) so the grid is
    /// drawn once, on whichever plane is current.
    pub fn set_overlays_tagged(&mut self, overlays: Vec<OverlayScene>) {
        self.overlays = overlays;
        self.recompile();
    }

    /// The overlay scenes currently merged into the draw, with their roles.
    pub fn overlays(&self) -> &[OverlayScene] {
        &self.overlays
    }

    /// Take the last shader-program error, if any. The frame still rendered (the
    /// malformed program was dropped); the shell reports it once and clears it.
    pub fn take_shader_error(&mut self) -> Option<String> {
        self.shader_error.take()
    }

    /// The ground-shadow footprints the program packets will carry, in the active
    /// plane's `(u, v)` frame.
    ///
    /// By default they are derived from the [`stage`](Self::stage)'s items; a host on
    /// the legacy inventor path can replace them with
    /// [`set_shadow_footprints`](Self::set_shadow_footprints). Empty means the shadow
    /// block is cleared and `shadow_count` is `0`.
    ///
    /// Takes `&mut self` because each item caches its footprint against the transform it
    /// was measured at (see [`ShapeItem::shadow_footprint`]); a first read walks every
    /// vertex, and a moved item after that is a shifted box.
    pub fn shadow_footprints(&mut self) -> Vec<ShadowFootprint> {
        self.effective_shadow_footprints()
    }

    /// Replace the derived stage footprints with explicit ones, **in the active plane's
    /// `(u, v)` frame** (world `(x, y)` on the default plane).
    ///
    /// Use this when the document is not drawn as a [`Stage`] (the legacy inventor
    /// path), or when the host has better bounds than the display tessellation. The
    /// producer clamps the list to the ABI's 64 slots and writes `shadow_count`; an
    /// empty list disables the shadow loop. Returns whether the set changed.
    pub fn set_shadow_footprints(&mut self, footprints: Vec<ShadowFootprint>) -> bool {
        // Keep the stored list bounded: the ABI has 64 slots, so an oversized host list
        // is truncated here as well as at pack time.
        let mut footprints = footprints;
        footprints.truncate(SHADOW_MAX);
        if self.shadow_footprints.as_deref() == Some(footprints.as_slice()) {
            return false;
        }
        self.shadow_footprints = Some(footprints);
        self.recompile();
        true
    }

    /// Return to deriving the footprints from the [`stage`](Self::stage). Returns
    /// whether the override was present.
    pub fn clear_shadow_footprints(&mut self) -> bool {
        if self.shadow_footprints.is_none() {
            return false;
        }
        self.shadow_footprints = None;
        self.recompile();
        true
    }

    /// The stage's world AABB, from its placed vertices.
    ///
    /// O(items) after the first measure: each item caches its world box against its
    /// transform (see [`ShapeItem::world_bounds`]), so the per-frame re-measure a drag
    /// needs is a transform of one box rather than a walk of every vertex. `None` is an
    /// empty stage.
    fn measure_stage_bounds(&mut self) -> Option<([f32; 3], [f32; 3])> {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for item in self.stage.items_mut() {
            let Some((low, high)) = item.world_bounds() else {
                continue;
            };
            for (axis, (low, high)) in low.iter().zip(high.iter()).enumerate() {
                min[axis] = min[axis].min(*low);
                max[axis] = max[axis].max(*high);
            }
        }
        (min[0].is_finite() && max[0].is_finite()).then_some((min, max))
    }

    /// The stage AABB after a transform-only patch, given the entities that moved.
    ///
    /// While the **same** items keep moving — every event of a drag — the union of all the
    /// others cannot change, so only the moving items are re-unionned onto the cached rest:
    /// the cost follows the drag, not the scene. A different moving set (a second part, or
    /// the drag ending and something else settling) falls back to the full measure, which
    /// also refreshes the cache.
    fn measure_bounds_after(&mut self, moved: &mut Vec<u32>) -> Option<([f32; 3], [f32; 3])> {
        moved.sort_unstable();
        moved.dedup();
        if self
            .stage_rest
            .as_ref()
            .is_some_and(|(known, _)| known == moved)
        {
            let rest = self
                .stage_rest
                .as_ref()
                .map(|(_, bounds)| *bounds)
                .expect("the rest was cached for this moving set");
            return self.union_of(moved, rest);
        }
        let bounds = self.measure_stage_bounds();
        let rest = self.union_without(moved);
        self.stage_rest = rest.map(|rest| (moved.clone(), rest));
        bounds
    }

    /// `rest` extended by the boxes of the items named in `moved`.
    fn union_of(&mut self, moved: &[u32], rest: ([f32; 3], [f32; 3])) -> Option<([f32; 3], [f32; 3])> {
        let mut min = rest.0;
        let mut max = rest.1;
        for entity in moved {
            let Some(index) = self.stage_index.get(entity).copied() else {
                continue;
            };
            let Some(item) = self.stage.items_mut().get_mut(index) else {
                continue;
            };
            let Some((low, high)) = item.world_bounds() else {
                continue;
            };
            for axis in 0..3 {
                min[axis] = min[axis].min(low[axis]);
                max[axis] = max[axis].max(high[axis]);
            }
        }
        let finite = min.iter().chain(max.iter()).all(|value| value.is_finite());
        finite.then_some((min, max))
    }

    /// The union of every item's box **except** those named in `moved`.
    fn union_without(&mut self, moved: &[u32]) -> Option<([f32; 3], [f32; 3])> {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for item in self.stage.items_mut() {
            if moved.binary_search(&item.entity_id()).is_ok() {
                continue;
            }
            let Some((low, high)) = item.world_bounds() else {
                continue;
            };
            for axis in 0..3 {
                min[axis] = min[axis].min(low[axis]);
                max[axis] = max[axis].max(high[axis]);
            }
        }
        (min[0].is_finite() && max[0].is_finite()).then_some((min, max))
    }

    /// The explicit override when set, else the stage's per-item footprints **in the
    /// active plane's `(u, v)` frame**. The list is truncated to the ABI's
    /// [`SHADOW_MAX`] slots.
    ///
    /// The frame matters: the shader projects a footprint with `(pu, pv)`, so the same
    /// world `(x, y)` box would land in the wrong place on a vertical workplane — a
    /// slab's shadow appeared beside it on `XZ`. The producer projects into the plane,
    /// so every plane gets its own footprint.
    fn effective_shadow_footprints(&mut self) -> Vec<ShadowFootprint> {
        let plane = self.active_workplane.plane.clone();
        let mut footprints = match &self.shadow_footprints {
            Some(footprints) => footprints.clone(),
            None => self.stage.shadow_footprints_on(&plane),
        };
        footprints.truncate(SHADOW_MAX);
        footprints
    }

    /// Frame the stage: move the eye along the current view direction so the document's
    /// bounding sphere around the pivot fits the view. Returns whether the stage has any
    /// geometry.
    ///
    /// A host calls this once, after it has built the stage, so a document whose scene is
    /// much larger or smaller than the default camera is not opened from inside it. The
    /// pivot stays the world origin (the camera's orbit centre) and the clip window
    /// follows the new distance.
    pub fn frame_stage(&mut self) -> bool {
        let radius = self.stage.items().iter().fold(0.0f64, |radius, item| {
            let matrix = item.world_matrix();
            item.positions().iter().fold(radius, |radius, position| {
                let world = matrix.transform(&Vector3::new(
                    f64::from(position[0]),
                    f64::from(position[1]),
                    f64::from(position[2]),
                ));
                radius.max(world.length())
            })
        });
        if radius <= 1e-9 {
            return false;
        }

        match &mut self.camera.projection {
            Projection::Perspective { fov_y, .. } => {
                let distance = radius / ((*fov_y) / 2.0).sin().max(1e-6) * 1.15;
                self.set_camera_distance(distance);
            }
            Projection::Orthographic { extent, .. } => {
                *extent = radius * 1.15;
            }
            Projection::Matrix(_) => return false,
        }
        self.camera.fit_clip();
        // Fit moves the camera only; the queue is world space.
        self.camera_moved();
        true
    }

    /// Open an **empty** document at the default working scale.
    ///
    /// [`frame_stage`](Self::frame_stage) has nothing to frame when the document draws
    /// nothing, so an empty document kept the startup camera's distance — the **sample
    /// cube's** scale (a 2-unit object, the eye 4 units out). That is right for the base
    /// app's demo scene and wrong for a CAD document: on an empty document the adaptive
    /// grid resolved to tenths of a millimetre, and a 40 mm primitive placed with a
    /// creation tool opened around the eye instead of in front of it.
    ///
    /// This puts the eye at [`DEFAULT_EMPTY_DISTANCE`] on the same orientation and
    /// recomputes the clip window. Returns whether it moved.
    pub fn frame_empty_document(&mut self) -> bool {
        let moved = match &mut self.camera.projection {
            Projection::Perspective { .. } => {
                self.set_camera_distance(DEFAULT_EMPTY_DISTANCE);
                true
            }
            Projection::Orthographic { extent, .. } => {
                if (*extent - DEFAULT_EMPTY_DISTANCE).abs() <= f64::EPSILON {
                    false
                } else {
                    *extent = DEFAULT_EMPTY_DISTANCE;
                    true
                }
            }
            Projection::Matrix(_) => false,
        };
        if moved {
            self.camera.fit_clip();
            self.camera_moved();
        }
        moved
    }

    /// Put the eye `distance` from the pivot along the current view direction, keeping
    /// the orientation. The view matrix's translation is `-R·eye`, so scaling it scales
    /// the distance.
    fn set_camera_distance(&mut self, distance: f64) {
        let base = Vector3::new(
            self.camera.view.m[3],
            self.camera.view.m[7],
            self.camera.view.m[11],
        );
        let current = base.length();
        if current <= 1e-9 || distance <= 1e-9 {
            return;
        }
        self.camera.view = Placement::new(
            base.scale(distance / current),
            Rotation::from_matrix(&self.camera.view),
        )
        .to_matrix();
    }

    /// Replace the camera and recompile (the device-pixel ratio lives in the camera).
    pub fn set_camera(&mut self, camera: Camera) {
        self.camera = camera;
        self.recompile();
    }

    /// The object currently under the pointer, if any.
    pub fn hovered(&self) -> Option<PickId> {
        self.hover
    }

    /// The sub-element id ([`Hit::part`]) under the pointer, if the pointer is over
    /// geometry. `0` when the producer does not tag sub-elements.
    pub fn hovered_part(&self) -> Option<u32> {
        self.hovered_part
    }

    /// Which sub-element a click and hover report ([`PickScope`]).
    pub fn pick_scope(&self) -> PickScope {
        self.pick_scope
    }

    /// Prefer edges (or the raw primitive) for clicks and hovers.
    ///
    /// The host sets this from its topology filter. When a primitive is already under a
    /// parked pointer its report is re-resolved immediately, so the host's highlight
    /// follows the pill; over empty space the report refreshes on the next move (there is
    /// nothing to re-resolve, and a consumed report must not be re-armed). Returns
    /// whether the scope changed.
    pub fn set_pick_scope(&mut self, scope: PickScope) -> bool {
        if self.pick_scope == scope {
            return false;
        }
        self.pick_scope = scope;
        // Only a live report is re-resolved: a consumed hover (a gizmo), the chrome, the
        // navicube and empty space all have no target to rewrite, and the next move will
        // report them under the new scope anyway.
        if let Some(id) = self.hover.filter(|_| self.hover_report.target.is_some()) {
            let part = self.hovered_part.unwrap_or(0);
            let device = self.pointer.unwrap_or_default();
            let target = match scope {
                PickScope::Raw => self.selection_ref(id.0, part),
                PickScope::Edge => self
                    .edge_reference(id.0, device)
                    .or_else(|| self.selection_ref(id.0, part)),
            };
            self.hover_report.target = target;
        }
        true
    }

    /// The object under the pointer resolved to a [`SelectionRef`], if it is
    /// identifiable.
    ///
    /// This is the hover mirror of [`take_selection`](Self::take_selection): the same
    /// entity/part resolution, without consuming anything. A host that previews a
    /// selection on hover can read it in `render`.
    pub fn hovered_selection(&self) -> Option<SelectionRef> {
        let device = self.pointer.unwrap_or_default();
        match self.hover {
            Some(id) => {
                let part = self.hovered_part.unwrap_or(0);
                match self.pick_scope {
                    PickScope::Raw => self.selection_ref(id.0, part),
                    PickScope::Edge => self
                        .edge_reference(id.0, device)
                        .or_else(|| self.selection_ref(id.0, part)),
                }
            }
            // No primitive at all: `Wireframe` draws no surface, so the nearest drawn
            // edge within tolerance is still what the pointer is aiming at.
            None if self.pick_scope == PickScope::Edge => self.nearest_edge_reference(device),
            None => None,
        }
    }

    /// Take the selection update produced by the last click, if any.
    ///
    /// A click is a left press and release that did **not** orbit the camera (or the
    /// navigation cube), did **not** move a gizmo handle, and was not consumed by an
    /// active tool or the chrome. The host maps [`SelectionRef::object`] to a document
    /// object; the viewport only ever reports pick ids and element names.
    pub fn take_selection(&mut self) -> Option<SelectionEvent> {
        self.selection.take()
    }

    /// The last selection update, without consuming it.
    pub fn selection(&self) -> Option<&SelectionEvent> {
        self.selection.as_ref()
    }

    /// What a click under the pointer would do (the neutral hover report).
    ///
    /// `target` is the scene object a click would select and `through` names the
    /// overlay whose interior is under the pointer but will not consume the click.
    /// Empty when the pointer is away, over a consuming overlay, or in a drag.
    pub fn hover_report(&self) -> &HoverReport {
        &self.hover_report
    }

    /// The world point of the pick under the pointer, when one is hovered.
    ///
    /// The companion to [`hover_report`](Self::hover_report): a host that turns a
    /// keyboard gesture into a spatial one anchors it here, matching what a click
    /// would have used.
    pub fn hover_anchor(&self) -> Option<SelectionAnchor> {
        self.hover_anchor
    }

    /// Resolve a hit's `(entity, part)` into a [`SelectionRef`].
    ///
    /// The part id indexes the stage item's name table, so a click on `Face6` reports
    /// `Face6`; a mesh with no names reports the whole object. `PickId(0)` is the
    /// compiler's untagged default (and what a non-selectable
    /// [`ShapeItem`](ferrocad_stage::ShapeItem) emits), so it never resolves to an
    /// object.
    fn selection_ref(&self, entity: u32, part: u32) -> Option<SelectionRef> {
        if entity == PickId::default().0 {
            return None;
        }
        Some(match self.part_name(entity, part) {
            Some(name) => SelectionRef::element(entity, name),
            None => SelectionRef::whole(entity),
        })
    }

    /// The element name a stage item carries for `(entity, part)`.
    ///
    /// Read from the live stage rather than a cache, so a host that assembles a stage
    /// with [`stage_mut`](Self::stage_mut) and clicks before the next paint still gets
    /// the current names.
    fn part_name(&self, entity: u32, part: u32) -> Option<&str> {
        self.stage
            .items()
            .iter()
            .find(|item| item.entity_id() == entity)
            .and_then(|item| item.part_name(part))
    }

    /// Resolve a pick under the active [`PickScope`].
    fn scoped_reference(&self, hit: &Hit, device: [i32; 2]) -> Option<SelectionRef> {
        match self.pick_scope {
            PickScope::Raw => self.selection_ref(hit.id.0, hit.part),
            // An explicit edge mode never falls back to the face under the pointer: the
            // nearest drawn edge (at any distance on the hit body) is the answer the
            // readout and the highlight promise. A mesh with no drawn edges keeps the
            // raw primitive.
            PickScope::Edge => self
                .edge_reference(hit.id.0, device)
                .or_else(|| self.selection_ref(hit.id.0, hit.part)),
        }
    }

    /// [`scoped_reference`](Self::scoped_reference) for a pointer that may have hit
    /// nothing at all.
    ///
    /// Under [`PickScope::Edge`] a miss still resolves to the nearest drawn edge within
    /// tolerance: `Wireframe` draws no surface to hit, and a click a pixel off a line
    /// must select the edge it is beside instead of clearing the selection. The other
    /// scopes keep the historic "nothing under the pointer means nothing selected".
    fn scoped_reference_near(&self, hit: Option<&Hit>, device: [i32; 2]) -> Option<SelectionRef> {
        match hit {
            Some(hit) => self.scoped_reference(hit, device),
            None if self.pick_scope == PickScope::Edge => self.nearest_edge_reference(device),
            None => None,
        }
    }

    /// The nearest edge of `entity` to the pointer, at any distance.
    ///
    /// Segments are projected through the camera; the winner is the nearest in **screen**
    /// space, so an occluded back edge cannot beat the boundary the user is aiming at.
    /// An untagged segment falls back to the whole object through
    /// [`selection_ref`](Self::selection_ref).
    fn edge_reference(&self, entity: u32, device: [i32; 2]) -> Option<SelectionRef> {
        let item = self.stage.item(entity)?;
        let pointer = [f64::from(device[0]), f64::from(device[1])];
        let (_, part) = Self::nearest_edge_on(item, &self.camera, pointer, None)?;
        self.selection_ref(entity, part)
    }

    /// The nearest drawn edge among **all** selectable items, when one is within
    /// [`EDGE_PICK_PIXELS`].
    ///
    /// [`edge_reference`](Self::edge_reference) is scoped to the body under the pointer;
    /// this is the [`PickScope::Edge`] fallback for a pointer that hit no primitive at
    /// all (a wireframe line is thin, and nothing is drawn between the lines). The
    /// tolerance keeps it from reaching across empty space.
    fn nearest_edge_reference(&self, device: [i32; 2]) -> Option<SelectionRef> {
        let pointer = [f64::from(device[0]), f64::from(device[1])];
        let mut nearest: Option<(f64, u32, u32)> = None;
        for item in self.stage.items() {
            if !item.selectable() {
                continue;
            }
            let Some((distance, part)) =
                Self::nearest_edge_on(item, &self.camera, pointer, Some(EDGE_PICK_PIXELS))
            else {
                continue;
            };
            if nearest.is_none_or(|(best, _, _)| distance < best) {
                nearest = Some((distance, item.entity_id(), part));
            }
        }
        let (_, entity, part) = nearest?;
        self.selection_ref(entity, part)
    }

    /// The nearest drawn edge of `item` to `pointer`, in screen space. Returns
    /// `(distance, part)`. `limit` rejects edges farther than that many device pixels
    /// (`None` accepts any distance).
    fn nearest_edge_on(
        item: &ferrocad_stage::ShapeItem,
        camera: &Camera,
        pointer: [f64; 2],
        limit: Option<f64>,
    ) -> Option<(f64, u32)> {
        let world = item.world_matrix();
        let positions = item.positions();
        let parts = item.parts();
        let mut nearest: Option<(f64, u32)> = None;
        for segment in item.edges().chunks_exact(2) {
            let (Some(a), Some(b)) = (
                positions.get(segment[0] as usize),
                positions.get(segment[1] as usize),
            ) else {
                continue;
            };
            let a = world.transform(&Vector3::new(
                f64::from(a[0]),
                f64::from(a[1]),
                f64::from(a[2]),
            ));
            let b = world.transform(&Vector3::new(
                f64::from(b[0]),
                f64::from(b[1]),
                f64::from(b[2]),
            ));
            let (Some(a), Some(b)) = (project_device(camera, a), project_device(camera, b)) else {
                continue;
            };
            let (distance, _) = point_segment_distance(pointer, a, b);
            if limit.is_some_and(|limit| distance > limit) {
                continue;
            }
            if nearest.is_none_or(|(best, _)| distance < best) {
                let part = parts.get(segment[0] as usize).copied().unwrap_or(0);
                nearest = Some((distance, part));
            }
        }
        nearest
    }

    /// Convert a **window-relative** logical point (what gpui reports to an element's
    /// mouse listeners) into a **viewport-local** logical point, by subtracting the
    /// element's window-space origin captured at prepaint.
    ///
    /// Everything below the host — [`handle_pointer`](Self::handle_pointer), picking and
    /// the camera's [`Viewport`] — works in viewport-local coordinates, so this runs at
    /// the gpui boundary. Before the first prepaint (no bounds yet) the point is passed
    /// through unchanged.
    pub(crate) fn to_local(&self, position: Point<Pixels>) -> [f32; 2] {
        match self.last_bounds {
            Some(bounds) => [
                (position.x - bounds.origin.x).0,
                (position.y - bounds.origin.y).0,
            ],
            None => [position.x.0, position.y.0],
        }
    }

    /// Keep the camera's [`Viewport`] (and the backend's render target) at the element's
    /// **physical** size, from the window-space bounds captured at the last prepaint.
    ///
    /// gpui reports an element's bounds in **logical** window pixels; multiplied by the
    /// window scale factor that is the device size the renderer, picking and the overlays
    /// work in. Returns whether the size changed. A no-op until the first prepaint.
    fn sync_size(&mut self, window: &Window) -> bool {
        match self.last_bounds {
            Some(bounds) => self.apply_element_size(
                [bounds.size.width.0, bounds.size.height.0],
                window.scale_factor(),
            ),
            None => false,
        }
    }

    /// Apply a logical element size (and display scale) to the camera viewport, the
    /// render target and the navigation-cube overlay, recompiling if the device-pixel
    /// ratio changed (it seeds screen-space nodes). Returns whether anything changed.
    fn apply_element_size(&mut self, logical: [f32; 2], scale: f32) -> bool {
        let scale = scale.max(1.0);
        let device = [
            (logical[0] * scale).round().max(1.0) as u32,
            (logical[1] * scale).round().max(1.0) as u32,
        ];
        let viewport = Viewport::new(device, scale);
        if viewport == self.camera.viewport {
            return false;
        }
        self.camera.viewport = viewport;
        self.view.resize(device);
        if let Some(presenter) = &self.presenter {
            presenter.borrow_mut().set_size(device);
        }
        if let Some(cube) = self.navicube.as_mut() {
            cube.set_viewport(viewport);
        }
        for (_, cube) in &mut self.directive_cubes {
            cube.set_viewport(viewport);
        }
        self.recompile();
        true
    }

    /// Deliver a pointer move, in **viewport-local logical** pixels (top-left origin).
    ///
    /// Over the navigation cube this hovers its faces; over the gizmo it drags or
    /// hovers a handle; over the scene it picks the main scene. Returns whether the
    /// scene changed (and so needs repainting).
    pub fn handle_pointer(&mut self, logical: [f32; 2]) -> bool {
        self.handle_pointer_with_modifiers(logical, GizmoModifiers::default())
    }

    /// [`handle_pointer`](Self::handle_pointer) from a **window-space** position.
    ///
    /// The render listeners convert every move through
    /// [`to_local`](Self::to_local); a host uses this before a contextual action (for
    /// example a right-press) so the pick reflects that exact position even when no
    /// move preceded it. It runs the full hover pipeline, so the pick is the same one
    /// a click uses — including the presenter's G-buffer when the backend supports it.
    pub fn handle_pointer_at(&mut self, position: Point<Pixels>) -> bool {
        self.handle_pointer_with_modifiers(self.to_local(position), GizmoModifiers::default())
    }

    /// [`handle_pointer`](Self::handle_pointer) with the current keyboard modifiers. The
    /// modifiers drive an active gizmo drag (`Ctrl` frees the ring detents).
    pub fn handle_pointer_with_modifiers(
        &mut self,
        logical: [f32; 2],
        modifiers: GizmoModifiers,
    ) -> bool {
        let changed = self.pointer_moved(logical, modifiers);
        self.input_changed(changed)
    }

    /// The body of [`handle_pointer_with_modifiers`](Self::handle_pointer_with_modifiers).
    fn pointer_moved(&mut self, logical: [f32; 2], modifiers: GizmoModifiers) -> bool {
        note_pointer_move();
        let device = self.camera.viewport.to_device(logical);
        // Kept even during a drag or over the chrome: the origin node's proximity bloom
        // reads it, and stale coordinates would bloom the wrong node.
        self.pointer = Some(device);
        self.hover_anchor = None;
        // Remembered so a deferred pick can be re-dispatched after it lands (see
        // `render`): a resting pointer sends no further moves.
        self.last_hover = Some((logical, modifiers));
        // An active drag is owned by `drag_move`: hovering here would rebuild the cube per
        // event and can clear the ring's active state mid-scrub. A press the host is still
        // deciding is **not** a drag yet — the tool keeps its ghost under the pointer, so a
        // click places exactly where the ghost sits when the button comes up (`pending_press`).
        let orbiting = self.orbit_drag.as_ref().is_some_and(|drag| {
            drag.moved >= navicube_drag_threshold(self.camera.viewport.device_pixel_ratio())
                || self.pending_press.is_none()
        });
        if self.ring_drag.is_some() || self.navicube_drag.is_some() || orbiting {
            self.hover_report = HoverReport::default();
            return false;
        }
        // The chrome bar is gpui, not the 3D scene: keep the pointer out of picking and
        // out of the cube's proximity state.
        if self.chrome_contains(logical) {
            self.hover_report = HoverReport::default();
            let mut changed = false;
            if let Some(cube) = self.navicube.as_mut() {
                changed |= cube.set_hilite(None);
                changed |= cube.set_proximity(false);
            }
            return changed;
        }
        let mut changed = false;
        // A live re-pivot owns the move: the real frame follows the snapped pointer.
        if self.gizmo_origin_drag.is_some() {
            let changed = self.update_gizmo_origin_drag(device);
            self.hover_report = HoverReport::default();
            return changed;
        }
        let mut in_cube = false;
        let mut cube_hit = None;
        let mut ring = false;
        if let Some(cube) = self.navicube.as_mut() {
            in_cube = cube.rect().contains(device);
            changed |= cube.set_proximity(in_cube);
            if in_cube {
                // Pieces win over the ring: their pick targets reach into the ring band
                // near a corner, and a corner click must not start a scrub.
                let hit = cube.hit(device);
                if let Some(piece) = hit {
                    self.hover = None;
                    self.hovered_part = None;
                    changed |= cube.set_hilite(Some(piece));
                    changed |= cube.set_ring_active(false);
                    cube_hit = Some(piece);
                } else {
                    // A scrub keeps the ring lit even when the pointer strays off it.
                    ring = self.ring_drag.is_some() || cube.ring_hit(device);
                    changed |= cube.set_ring_active(ring);
                    changed |= cube.set_hilite(None);
                    self.hover = None;
                    self.hovered_part = None;
                }
            } else {
                changed |= cube.set_hilite(None);
                changed |= cube.set_ring_active(false);
            }
        }
        // A piece or the ring consumes the hover; the negative space around them falls
        // through to the gizmo/tool/scene beneath.
        if in_cube && (ring || cube_hit.is_some()) {
            self.hover_report = HoverReport::default();
            return changed;
        }

        // Workbench manipulators are the most specific overlays: an active drag
        // consumes the move; otherwise each claims only its grab targets, and its
        // interior falls through. The most recently added manipulator owns the hover.
        // A disabled style neither draws nor picks them, so the move falls through.
        if self.gizmo_style.enabled
            && self
                .manipulators
                .iter()
                .any(|manipulator| manipulator.is_dragging())
        {
            self.hover_report = HoverReport::default();
            let changed = self
                .manipulators
                .iter_mut()
                .find(|manipulator| manipulator.is_dragging())
                .is_some_and(|manipulator| manipulator.drag_update(&self.camera, device));
            if changed {
                self.rebuild_manipulator_queue();
            }
            return changed;
        }
        let manipulator_hover = if self.gizmo_style.enabled {
            let hits: Vec<bool> = self
                .manipulators
                .iter()
                .map(|manipulator| manipulator.hit(&self.camera, device))
                .collect();
            let top = hits.iter().rposition(|hit| *hit);
            let mut changed = false;
            for (index, manipulator) in self.manipulators.iter_mut().enumerate() {
                changed |= manipulator.set_hovered(Some(index) == top);
            }
            if changed {
                self.rebuild_manipulator_queue();
            }
            (top.is_some(), changed)
        } else {
            (false, false)
        };
        if manipulator_hover.1 {
            self.hover_report = HoverReport::default();
            return true;
        }
        let manipulator_hover = manipulator_hover.0;

        // The gizmos take priority: an active drag consumes the move; otherwise the
        // highest-priority entry claiming the pointer is hovered. Like the manipulators,
        // they only participate while the style enables them.
        let dragging = self.gizmos.dragging();
        let mut gizmo_hover = self.gizmo_style.enabled && dragging.is_some();
        if let (true, Some(index)) = (self.gizmo_style.enabled, dragging) {
            let event = self
                .gizmos
                .gizmo_mut(index)
                .and_then(|gizmo| gizmo.drag_to_with_modifiers(&self.camera, device, modifiers));
            if let Some(event) = event {
                let ring = self.gizmos.gizmos()[index].active_ring_sweep();
                self.queue_transform_preview(
                    PreviewPhase::Update,
                    event.total_transform,
                    event.value,
                    ring,
                );
                self.gizmo_value = Some(event.value);
                self.gizmo_pointer = Some(logical);
                self.hover_report = HoverReport::default();
                return true;
            }
        } else if self.gizmo_style.enabled && self.gizmos.primary().is_some() {
            let target = self.gizmo_handle_at(device);
            gizmo_hover = target.is_some();
            // Hovering a locked sibling explains the lock (once per entry); the gizmo
            // itself suppresses its hover cue, so only the status line changes.
            let locked_now = target.and_then(|(index, target)| {
                let locked = self.gizmos.gizmos()[index].locked_ring()?;
                ring_press_is_locked(locked, target).then_some(locked)
            });
            if locked_now != self.locked_hover {
                self.locked_hover = locked_now;
                if let Some(locked) = locked_now {
                    self.locked_ring_event = Some(locked);
                }
            }
            // Only the entry that claimed the pointer shows the hover cue; an entry the
            // pointer is merely near keeps its idle ink.
            let mut recoloured = false;
            for (index, gizmo) in self.gizmos.gizmos_mut().iter_mut().enumerate() {
                recoloured |= gizmo.set_hovered_target(
                    target
                        .filter(|(hit_index, _)| *hit_index == index)
                        .map(|(_, target)| target),
                );
            }
            if recoloured {
                // The hover cue widens the hovered handle, so rebuild its geometry
                // before recompiling the overlay (the colour change alone would need
                // only the queue rebuild).
                for gizmo in self.gizmos.gizmos_mut() {
                    gizmo.update(&self.camera);
                }
                self.rebuild_gizmo_queue();
                self.hover_report = HoverReport::default();
                return true;
            }
        }

        let hit = self.hover_pick(device);
        let consumed = manipulator_hover || gizmo_hover;
        let previous_target = self.hover_report.target.clone();
        self.hover_report = HoverReport {
            target: if consumed {
                None
            } else {
                self.scoped_reference_near(hit.as_ref(), device)
            },
            through: if consumed {
                None
            } else if in_cube {
                Some("navicube")
            } else {
                None
            },
        };
        // The scoped target can change while the raw primitive under the pointer does
        // not (walking toward an edge keeps the same face). The host's highlight follows
        // the report, so a new target is a repaint too.
        changed |= self.hover_report.target != previous_target;
        self.hover_anchor = if consumed {
            None
        } else {
            hit.as_ref().map(Self::anchor_of)
        };
        // A **placement** needs a hit for *this* pixel. The presenter's pick answers one
        // submission late, so until it lands `hover_pick` reports the previous pixel's hit;
        // `dispatch_tool` takes its plane from it but never its point (see there).
        let hit_is_current = !self.hover_pick_is_stale(device);
        changed |= self.dispatch_tool(
            PointerKind::Move,
            device,
            None,
            hit.as_ref(),
            hit_is_current,
        );
        changed | self.dispatch_hover(device, hit.as_ref())
    }

    /// Deliver a mouse-button change, in **viewport-local logical** pixels.
    ///
    /// A press over the navigation cube starts a cube orbit; a release that did not
    /// orbit snaps the main camera onto the piece under the pointer. A press on the
    /// scene starts a possible main-camera orbit, which becomes real once the drag
    /// passes the threshold. Gizmo handles and active tools keep priority.
    pub fn handle_button(&mut self, logical: [f32; 2], button: u8, down: bool) -> bool {
        self.handle_button_with_modifiers_and_click_count(
            logical,
            button,
            down,
            GizmoModifiers::default(),
            1,
        )
    }

    /// [`handle_button`](Self::handle_button) with the keyboard state captured at the
    /// press. `Shift` on a gizmo axis starts a planar drag; the value is carried into the
    /// drag/commit events.
    pub fn handle_button_with_modifiers(
        &mut self,
        logical: [f32; 2],
        button: u8,
        down: bool,
        modifiers: GizmoModifiers,
    ) -> bool {
        self.handle_button_with_modifiers_and_click_count(logical, button, down, modifiers, 1)
    }

    /// [`handle_button_with_modifiers`](Self::handle_button_with_modifiers) carrying
    /// gpui's click count for the press.
    ///
    /// The release event has no count of its own, so the press stores it and the
    /// selection reports it: a double click can upgrade the pick to the whole body at
    /// the host without the viewport guessing timing or distance.
    pub fn handle_button_with_modifiers_and_click_count(
        &mut self,
        logical: [f32; 2],
        button: u8,
        down: bool,
        modifiers: GizmoModifiers,
        click_count: usize,
    ) -> bool {
        let changed = self.button_changed(logical, button, down, modifiers, click_count);
        self.input_changed(changed)
    }

    /// The body of
    /// [`handle_button_with_modifiers_and_click_count`](Self::handle_button_with_modifiers_and_click_count).
    fn button_changed(
        &mut self,
        logical: [f32; 2],
        button: u8,
        down: bool,
        modifiers: GizmoModifiers,
        click_count: usize,
    ) -> bool {
        // The selection is built on the release; remember the press's count for it.
        if down && button == 1 {
            self.press_click_count = click_count.max(1);
        }
        // A button change ends the readout; the drag/commit event carries the value.
        self.gizmo_value = None;
        self.gizmo_pointer = None;
        // Whether the gesture was an orbit (past the min-drag threshold) rather than a
        // click: an orbit must not also snap on release.
        let threshold = navicube_drag_threshold(self.camera.viewport.device_pixel_ratio());
        let cube_orbited = self
            .navicube_drag
            .as_ref()
            .is_some_and(|drag| drag.moved >= threshold);
        // Any button event ends the gesture state it observed.
        let was_orbiting = self.navicube_drag.is_some() || self.orbit_drag.is_some();
        // A click that never passed the orbit threshold selects instead of navigating.
        let orbit_clicked = self
            .orbit_drag
            .as_ref()
            .is_some_and(|drag| drag.moved < threshold);
        let ring_was_active = self.ring_drag.is_some();
        self.navicube_drag = None;
        self.orbit_drag = None;
        self.snap = None;
        if down {
            // Grabbing the view stops a glide; velocity starts fresh.
            self.inertia = None;
            self.orbit_velocity = [0.0, 0.0];
            self.last_drag_time = None;
            self.ring_drag = None;
        } else if was_orbiting {
            self.start_inertia();
        }
        if !down && ring_was_active {
            self.ring_drag = None;
            return self.finish_ring_drag();
        }
        let device = self.camera.viewport.to_device(logical);
        // A re-pivot release is not a transform commit: it moves the frame and reports
        // the snapped pivot to the host. Finish it before the chrome/cube/scene gestures
        // so a release that strayed over the chrome still ends the drag.
        if !down && self.gizmo_origin_drag.is_some() {
            self.update_gizmo_origin_drag(device);
            return self.finish_gizmo_origin_drag();
        }
        // The release that ends a held-back press (see the press path below): in place it is
        // a click, so the tool receives the press it never saw; travelled, it was an orbit
        // and the tool hears nothing. A session that ended while the button was down (Esc,
        // the host's Cancel) hears nothing either. The delivery is resolved before the
        // chrome/cube/scene branches so a release that strays over the chrome still
        // completes the click it began on the canvas.
        let mut delivered = false;
        if !down
            && button == 1
            && self.pending_press.take().is_some()
            && orbit_clicked
            && self.tool.is_some()
        {
            // The release's own position and pick: the ghost kept following the pointer
            // while the press was held, so the point lands where the ghost is now.
            let hit = self.pick(device);
            self.bind_face_for_tool(hit.as_ref());
            delivered = self.dispatch_tool(
                PointerKind::Down,
                device,
                Some(StageButton::Left),
                hit.as_ref(),
                true,
            );
            delivered |= self.dispatch(
                &Event::MouseButton {
                    position: device,
                    button: 1,
                    down: true,
                },
                hit.as_ref(),
            );
        }
        if self.chrome_contains(logical) {
            return delivered;
        }
        let in_cube = self
            .navicube
            .as_ref()
            .is_some_and(|cube| cube.rect().contains(device));
        let cube_hit = if in_cube {
            self.navicube.as_ref().and_then(|cube| cube.hit(device))
        } else {
            None
        };
        // The ring only owns points the pieces did not already claim.
        let ring_hit = in_cube
            && cube_hit.is_none()
            && self
                .navicube
                .as_ref()
                .is_some_and(|cube| cube.ring_hit(device));
        if ring_hit {
            if down {
                // A ring scrub owns the gesture; a click without movement does nothing.
                // Freeze the projection at press time (see `RingDrag::reference`).
                let reference = Rotation::from_matrix(&self.camera.view);
                self.ring_drag = self
                    .navicube
                    .as_ref()
                    .and_then(|cube| cube.ring_angle_for(device, reference))
                    .map(|last_angle| RingDrag {
                        last_angle,
                        reference,
                    });
                if let Some(cube) = self.navicube.as_mut() {
                    cube.set_ring_active(true);
                }
            }
            return false;
        }
        let cube_hit = if in_cube {
            self.navicube.as_ref().and_then(|cube| cube.hit(device))
        } else {
            None
        };
        if in_cube && cube_orbited {
            return false; // an orbit does not snap
        }
        if in_cube && cube_hit.is_some() {
            if down {
                // A click (no drag) snaps on release; a drag orbits the cube.
                self.navicube_drag = Some(NavicubeDrag {
                    last: logical,
                    moved: 0.0,
                });
                return false;
            }
            if let Some(piece) = cube_hit {
                // Animate the snap rather than jumping: the camera turns onto the
                // piece's face, edge or corner.
                self.snap = Some(SnapAnimation::to(
                    piece.orientation(),
                    &self.camera,
                    Duration::from_millis(220),
                ));
                return true;
            }
        }
        // Negative space inside the gizmo rect (or a click outside it) continues to the
        // gizmo, tool and scene below.
        // A workbench manipulator takes priority over the gizmo and the scene: it is
        // the interaction the current selection asked for. A disabled style neither
        // draws nor picks them, so the button falls through (a drag interrupted by a
        // disable keeps its state but is not serviced or committed).
        if self.gizmo_style.enabled {
            if down {
                let started = self
                    .manipulators
                    .iter_mut()
                    .rev()
                    .any(|manipulator| manipulator.drag_begin(&self.camera, device));
                if started {
                    self.rebuild_manipulator_queue();
                    return true;
                }
            } else {
                let commit = self
                    .manipulators
                    .iter_mut()
                    .rev()
                    .find(|manipulator| manipulator.is_dragging())
                    .and_then(|manipulator| manipulator.drag_end());
                if let Some(commit) = commit {
                    self.interaction_commit = Some(commit);
                    self.rebuild_manipulator_queue();
                    return true;
                }
            }
        }

        // The hosted gizmos take priority over the tool and the scene. The pointer is
        // dispatched to the entry the set's hit priority named, so a lower-priority
        // gizmo can never steal a press from the one that claimed it.
        if self.gizmo_style.enabled && self.gizmos.primary().is_some() {
            if down {
                if let Some((index, target)) = self.gizmo_handle_at(device) {
                    // A pending rotation owns one ring. A press on a sibling ring (or on
                    // the re-pivot disc) is refused **here**, so it cannot start a drag,
                    // orbit the camera or clear the selection; the host then explains the
                    // lock and points at the finish pair.
                    if let Some(locked) = self.gizmos.gizmos()[index].locked_ring()
                        && ring_press_is_locked(locked, target)
                    {
                        self.locked_ring_event = Some(locked);
                        return true;
                    }
                    if target == GizmoTarget::Origin {
                        // The origin/centre handle moves that entry's frame, not the target.
                        if self.begin_gizmo_origin_drag(index, device) {
                            return true;
                        }
                    } else if let Some(handle) = target.handle() {
                        let started = self
                            .gizmos
                            .gizmo_mut(index)
                            .is_some_and(|gizmo| {
                                gizmo.begin_drag_with_modifiers(
                                    handle,
                                    &self.camera,
                                    device,
                                    modifiers,
                                )
                            });
                        if started {
                            // Every drag is preview-only: the host owns the uncommitted
                            // value and commits its session. The press publishes the
                            // gesture kind so a ring is known before its first tick.
                            if let Some(value) = self
                                .gizmos
                                .gizmo_mut(index)
                                .and_then(|gizmo| gizmo.active_value())
                            {
                                let ring = self
                                    .gizmos
                                    .gizmo_mut(index)
                                    .and_then(|gizmo| gizmo.active_ring_sweep());
                                self.gizmo_value = Some(value);
                                self.queue_transform_preview(
                                    PreviewPhase::Begin,
                                    Matrix4::identity(),
                                    value,
                                    ring,
                                );
                            }
                            self.rebuild_gizmo_queue();
                            return true;
                        }
                    }
                }
            } else if let Some(index) = self.gizmos.dragging() {
                // Capture the ring sweep before `end_drag` clears the active drag: the
                // host needs the final wedge on the release.
                let ring = self.gizmos.gizmos()[index].active_ring_sweep();
                let commit = self
                    .gizmos
                    .gizmo_mut(index)
                    .and_then(|gizmo| gizmo.end_drag());
                if let Some(commit) = commit {
                    // The host owns the commit: leave its preview in place and let it
                    // decide when (or whether) to apply the value. The release carries
                    // the final gesture value, so the host does not read it back from
                    // the readout state that the button change just cleared.
                    self.queue_transform_preview(
                        PreviewPhase::End,
                        commit.total_transform,
                        commit.value,
                        ring,
                    );
                    self.rebuild_gizmo_queue();
                    return true;
                }
            }
        }

        // A left press with a creation tool armed is **held back**: released in place it is
        // a click and the tool places its point then; dragged it is the camera's, so a
        // drag orbits the view instead of being swallowed by an armed pill. A press the
        // tool claims as its own gesture (dragging a placed vertex) is delivered now and
        // starts no orbit. The middle button always navigates.
        let hit = self.pick(device);
        // A button event resolves its **own** pick — it cannot be satisfied by a deferred
        // one (`pick` waits on the device) — so what the pointer is over is known here, for
        // this pixel. The hover report is what the host's Inspect highlight is drawn from,
        // and leaving it on the deferred hover's answer meant a click landed with the
        // highlight still missing until the next move.
        let previous_target = self.hover_report.target.clone();
        self.hover_report.target = self.scoped_reference_near(hit.as_ref(), device);
        self.hover_anchor = hit.as_ref().map(Self::anchor_of);
        self.hover = hit.map(|hit| hit.id);
        self.hovered_part = hit.map(|hit| hit.part);
        self.refresh_hover_face();
        let mut changed = self.hover_report.target != previous_target;
        let event = PointerEvent {
            kind: PointerKind::Down,
            position: device,
            button: Some(StageButton::Left),
            hit,
            projection: Some(ViewProjection::from_camera(&self.camera)),
        };
        let tool_takes_press =
            down && button == 1 && self.tool.as_ref().is_some_and(|tool| tool.owns_press(&event));
        if down && (button == 2 || (button == 1 && !tool_takes_press)) {
            self.orbit_drag = Some(OrbitDrag {
                last: logical,
                moved: 0.0,
            });
        }
        if down && button == 1 && !tool_takes_press && self.tool.is_some() {
            self.pending_press = Some(PendingPress);
            // Nothing is placed yet, but the press did resolve what the pointer is over,
            // so a report that changed must still repaint it.
            return changed;
        }

        let kind = if down {
            PointerKind::Down
        } else {
            PointerKind::Up
        };
        // Tier 1: a creation tool that starts on a planar face binds that face for the
        // session, with no explicit activation step.
        if down && button == 1 {
            self.bind_face_for_tool(hit.as_ref());
        }
        // `pick` resolved this pixel's hit (it waits for it), so the tool may use its point.
        changed |=
            self.dispatch_tool(kind, device, stage_button(button), hit.as_ref(), true);
        changed |= delivered;
        let event = Event::MouseButton {
            position: device,
            button,
            down,
        };
        changed |= self.dispatch(&event, hit.as_ref());

        // A left click that reached the scene selects what is under the pointer (or
        // clears the selection on empty space). A gizmo commit, the navigation cube, a
        // ring scrub, an orbit drag and an active tool all returned or are excluded
        // above, so their gestures never also select.
        if !down && button == 1 && self.tool.is_none() && orbit_clicked {
            self.selection =
                Some(self.selection_event(hit.as_ref(), self.press_click_count, device));
            changed = true;
        }
        changed
    }

    /// End a pointer gesture from a mouse-up, in **window** pixels.
    ///
    /// gpui only delivers `mouse_up` to an element the pointer is still over, so the
    /// viewport also binds this to `on_mouse_up_out`: a drag that is let go over the
    /// chrome, another overlay or outside the window must still end what its press
    /// began. A release nobody sees strands the orbit (and the armed tool's held press),
    /// which reads as a frozen ghost and a dead pill.
    fn release_pointer(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>)
    where
        V: 'static,
    {
        // A release off the canvas still **ends** the gesture, but its click decision
        // belongs to the last place the pointer was on the canvas: a release over the
        // chrome or outside the window must not select or place out in the scene.
        let inside = self
            .last_bounds
            .is_none_or(|bounds| bounds.contains(&event.position));
        let local = if inside {
            self.to_local(event.position)
        } else {
            self.pointer
                .map(|device| self.camera.viewport.to_logical(device))
                .unwrap_or_else(|| self.to_local(event.position))
        };
        let modifiers = gizmo_modifiers(event.modifiers);
        let changed = self.handle_button_with_modifiers(
            local,
            mouse_button(event.button),
            false,
            modifiers,
        );
        // Report what the click produced. `emit` queues the effect until this update
        // returns, so the host may update this viewport in response.
        let selection = self.take_selection();
        let commit = self.take_interaction_commit();
        let origin = self.take_gizmo_origin();
        let tool_state = self.take_tool_state();
        self.flush_transform_preview(cx);
        if changed {
            self.changed(cx);
        }
        if let Some(status) = tool_state {
            cx.emit(ViewportEvent::ToolState(status));
        }
        if let Some(selection) = selection {
            cx.emit(ViewportEvent::Selection(selection));
        }
        if let Some(commit) = commit {
            cx.emit(ViewportEvent::Interaction(commit));
        }
        if let Some((point, kind)) = origin {
            cx.emit(ViewportEvent::GizmoOrigin { point, kind });
        }
    }

    /// Bind the session's plane to the face under a press, tier 1 of the creation
    /// placement.
    ///
    /// Only the session's **first** press binds — a later click on another face must not
    /// slide the plane out from under points already placed. An explicitly bound plane is
    /// sticky and is never overridden by a click. A **plane-picking** tool is excluded:
    /// its points are the input, so binding the first face would flatten the other two
    /// onto its plane.
    fn bind_face_for_tool(&mut self, hit: Option<&Hit>) -> bool {
        if !self.active_workplane.is_default()
            || !self
                .tool
                .as_ref()
                .is_some_and(|tool| tool.status().points == 0 && !tool.picks_workplane())
        {
            return false;
        }
        let Some(frame) = hit.and_then(|hit| self.face_frame_at(hit)) else {
            return false;
        };
        self.ephemeral_restore = Some(self.active_workplane.clone());
        self.set_active_workplane(ActiveWorkplane::of(&frame));
        true
    }

    /// Turn a pick into the host-facing selection event.
    ///
    /// The hit's world point and normal travel with the reference so the host can
    /// anchor a gizmo at the point of contact instead of the body's centre.
    fn selection_event(
        &self,
        hit: Option<&Hit>,
        click_count: usize,
        device: [i32; 2],
    ) -> SelectionEvent {
        let Some(reference) = self.scoped_reference_near(hit, device) else {
            return SelectionEvent::Cleared;
        };
        SelectionEvent::Picked {
            reference,
            anchor: hit.map(Self::anchor_of),
            click_count,
        }
    }

    /// The world point and normal of a hit.
    fn anchor_of(hit: &Hit) -> SelectionAnchor {
        SelectionAnchor {
            point: Vector3::new(
                f64::from(hit.point[0]),
                f64::from(hit.point[1]),
                f64::from(hit.point[2]),
            ),
            normal: Vector3::new(
                f64::from(hit.normal[0]),
                f64::from(hit.normal[1]),
                f64::from(hit.normal[2]),
            ),
        }
    }

    /// Zoom the main camera by `lines` wheel notches (positive = towards the scene).
    ///
    /// The orbit point is the current camera pivot (the origin of its view space), so
    /// zoom keeps the view direction: a perspective camera moves its eye, an
    /// orthographic one scales its extent.
    pub fn handle_scroll(&mut self, lines: f32) -> bool {
        let changed = self.zoomed(lines);
        self.input_changed(changed)
    }

    /// The body of [`handle_scroll`](Self::handle_scroll).
    fn zoomed(&mut self, lines: f32) -> bool {
        if !lines.is_finite() || lines == 0.0 {
            return false;
        }
        const ZOOM_PER_LINE: f64 = 1.15;
        self.snap = None;
        self.inertia = None;
        let factor = ZOOM_PER_LINE.powf(-f64::from(lines));
        let next = crate::navicube::zoom_view(&self.camera, factor);
        if next == self.camera.view {
            return false;
        }
        self.camera.view = next;
        // Perspective zoom is the eye distance; an orthographic view zooms by its extent.
        self.camera.zoom_projection(factor);
        // Keep the clip window around the new distance: a fixed near/far would cut the
        // scene off when zoomed in (near) or out (far).
        self.camera.fit_clip();
        // A wheel notch changes the camera, not the geometry: the queue is world space
        // and the renderer takes the view as a uniform. Recompiling here re-emitted
        // every stage item on every notch (measured at ~0.9 s on the 900a assembly,
        // and it grows with the document) — the same cost `camera_moved` removed from
        // orbiting.
        self.camera_moved();
        true
    }

    /// The camera the viewport draws with.
    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Whether the camera is currently orthographic.
    pub fn is_orthographic(&self) -> bool {
        self.camera.is_orthographic()
    }

    /// Replace the projection. Framing is preserved only when the caller chooses
    /// projection parameters consistent with the current eye distance; the chrome uses
    /// [`set_orthographic`](Self::set_orthographic), which does. Returns whether it
    /// changed.
    pub fn set_projection(&mut self, projection: Projection) -> bool {
        if !self.camera.set_projection(projection) {
            return false;
        }
        // The projection is a uniform; nothing in the queue depends on it.
        self.camera_moved();
        true
    }

    /// Switch perspective/orthographic, preserving the apparent size at the pivot.
    /// Returns whether it changed.
    pub fn set_orthographic(&mut self, orthographic: bool) -> bool {
        if orthographic == self.camera.is_orthographic() {
            return false;
        }
        if !self.camera.toggle_projection() {
            return false;
        }
        self.camera_moved();
        true
    }

    /// Toggle perspective/orthographic (see [`set_orthographic`](Self::set_orthographic)).
    pub fn toggle_projection(&mut self) -> bool {
        if !self.camera.toggle_projection() {
            return false;
        }
        self.camera_moved();
        true
    }

    /// Animate the camera back to the home orientation (the chrome's Home control).
    pub fn go_home(&mut self) -> bool {
        self.inertia = None;
        self.snap = Some(SnapAnimation::to(
            crate::navicube::home_orientation(),
            &self.camera,
            Duration::from_millis(220),
        ));
        true
    }

    /// Yaw the view ±90° about the vertical (+Z) axis, animated (the chrome's arrows).
    /// Yaw keeps the horizon level and the turntable horizontal, so the angle readout
    /// changes by ±90° and the navicube's `T` stays upright.
    ///
    /// The target composes from a pending animation's target, not from the partially
    /// animated camera: otherwise two quick opposite clicks would both start from a
    /// half-turned pose and the view would not return to where it started.
    pub fn yaw(&mut self, direction: YawDirection) -> bool {
        self.inertia = None;
        let base = if let Some(snap) = self.snap.as_ref() {
            Camera {
                view: Placement::new(
                    Vector3::new(
                        self.camera.view.m[3],
                        self.camera.view.m[7],
                        self.camera.view.m[11],
                    ),
                    snap.target(),
                )
                .to_matrix(),
                ..self.camera.clone()
            }
        } else {
            self.camera.clone()
        };
        let target = Rotation::from_matrix(&crate::navicube::yaw_view(&base, direction.angle()));
        self.snap = Some(SnapAnimation::to(
            target,
            &self.camera,
            Duration::from_millis(220),
        ));
        true
    }

    /// The chrome bar's logical rect `[left, top, right, bottom]`, if the navigation cube
    /// is placed.
    fn chrome_rect(&self) -> Option<[f32; 4]> {
        self.navicube.as_ref().map(chrome_bar_rect)
    }

    /// Whether `logical` is over the gpui chrome bar. The bar sits inside the viewport
    /// element, so pointer events bubble to the viewport's handlers; the handlers ignore
    /// them here and let the bar's own buttons own the click.
    fn chrome_contains(&self, logical: [f32; 2]) -> bool {
        self.chrome_rect().is_some_and(|[left, top, right, bottom]| {
            logical[0] >= left && logical[0] <= right && logical[1] >= top && logical[1] <= bottom
        })
    }

    /// Deliver a pointer event to the active tool (if any) and rebuild its transient
    /// visuals. The pick is taken from the scene-and-stage queue, so a tool never snaps
    /// to its own transient items. Returns whether a tool is active.
    fn dispatch_tool(
        &mut self,
        kind: PointerKind,
        device: [i32; 2],
        button: Option<StageButton>,
        hit: Option<&Hit>,
        hit_is_current: bool,
    ) -> bool {
        if self.tool.is_none() {
            return false;
        }
        let before_status = self.tool.as_ref().map(|tool| tool.status());
        // The plane the tool is drawing on, and whether the pointer's own pick names the
        // point. On a **face** plane the grid is the placement — that is what drawing on a
        // face means — so a pick there names the plane, not the point: the snap unprojects
        // onto the face's grid instead of landing on the raw surface point.
        let (context, grid_wins) = self.placement_context(hit);
        // A **stale** hit names a plane (the pointer is still on that surface, as far as
        // the deferred pick knows) but its `point` is the previous pixel's. Snapping to it
        // put the ghost where the pointer used to be, so it stayed put and jumped on the
        // next event. Only a hit for *this* pixel may name the point; the plane is still
        // the best answer there is until the pick lands.
        let point_hit = if grid_wins || !hit_is_current {
            None
        } else {
            hit
        };
        let projection = Some(ViewProjection::from_camera(&self.camera));
        let pointer = |hit: Option<&Hit>| PointerEvent {
            kind,
            position: device,
            button,
            hit: hit.copied(),
            // A tool hit-tests its own geometry through this (screen space, so the
            // threshold is zoom-independent).
            projection,
        };
        let candidates = self.snap_candidates(hit);
        let snap = snap_to_geometry_with(&pointer(point_hit), &self.camera, Some(&context), &candidates);
        // The aurora is a **snap** cue: a plane point is where the tool simply places, not
        // something the pointer was pulled to, so it lights nothing and the status line
        // stays quiet.
        self.set_snap_feedback(
            snap.filter(|snap| snap.kind != SnapKind::Plane),
            Some(context.workplane.clone()),
        );
        let event = pointer(hit);
        // A creation tool that has placed nothing yet follows the pointer with its
        // placement frame: the face's plane, the edge's direction, or the active
        // workplane. It is resolved from the **snapped** point, so the ghost sits where
        // the press will land and on the same plane the press binds.
        let hover = if kind != PointerKind::Up
            && self
                .tool
                .as_ref()
                .is_some_and(|tool| tool.status().points == 0 && !tool.picks_workplane())
        {
            Some(self.hover_target(hit, snap.map(|snap| snap.point)))
        } else {
            None
        };
        if let Some(tool) = self.tool.as_mut() {
            if let Some(target) = hover.as_ref() {
                tool.hover(Some(target));
            }
            tool.on_event(&event, snap);
        }
        // A tool that needs no more input ends itself here: the second rectangle
        // corner completes the box. `finish_tool` hands the commit to the host on the
        // same path `Enter` uses, and the pointer-up that follows this press emits it.
        if self.tool.as_ref().is_some_and(|tool| tool.completed()) {
            self.finish_tool();
            return true;
        }
        self.rebuild_transient();
        // Report a status change (a placed point, a changed hint); a plain cursor move
        // leaves the status equal and emits nothing.
        if let Some(tool) = self.tool.as_ref() {
            let status = tool.status();
            if before_status.as_ref() != Some(&status) {
                self.tool_state = Some(status);
            }
        }
        true
    }

    /// Rebuild the transient queue from the active tool's items.
    fn rebuild_transient(&mut self) {
        let mut queue = RenderQueue::default();
        if let Some(tool) = self.tool.as_ref() {
            for item in tool.items() {
                item.emit(&mut queue);
            }
        }
        self.transient = queue;
    }

    /// The placement a creation tool would use at `hit` (or on the active workplane).
    ///
    /// A planar face wins, then an edge, then the active workplane — the three rows of
    /// `docs/developer/interaction/creation-loadout.md` §3.1. The frame's origin is the
    /// point the press would use (the snap, or the ray hit), so the ghost and the
    /// committed geometry are the same placement; a face or edge also names its body,
    /// which is what makes the commit an **imprint** rather than a separate object.
    fn hover_target(&self, hit: Option<&Hit>, snapped: Option<[f32; 3]>) -> HoverTarget {
        let origin = snapped.map(|[x, y, z]| {
            Vector3::new(f64::from(x), f64::from(y), f64::from(z))
        });
        if let Some(hit) = hit {
            if let Some(face) = self.face_frame_at(hit) {
                let element = self.part_name(hit.id.0, hit.part).unwrap_or_default();
                let mut target = HoverTarget::of_face(hit.id.0, element, &face);
                if let Some(origin) = origin {
                    target = target.with_origin(origin);
                }
                return target;
            }
            if let Some(name) = self.part_name(hit.id.0, hit.part)
                && name.starts_with("Edge")
                && let Some(points) = self
                    .stage
                    .items()
                    .iter()
                    .find(|item| item.entity_id() == hit.id.0)
                    .and_then(|item| item.edge_polyline(name))
                && let Some(mut target) = HoverTarget::of_edge(hit.id.0, name, &points)
            {
                if let Some(origin) = origin {
                    target = target.with_origin(origin);
                }
                return target;
            }
        }
        let mut target = HoverTarget::of_workplane(&self.active_workplane.plane);
        if let Some(origin) = origin {
            target = target.with_origin(origin);
        }
        target
    }

    /// The hosted gizmo entry and its target under a device position, if any. The set
    /// owns an **analytic** screen-space hit test (2 px stroke + 10 px grab padding,
    /// plus the 10 px origin disc), so the triad's empty interior never claims a click
    /// meant for the scene. Entries are tried in registry priority order, so the first
    /// one to claim the pointer answers. A disabled style picks nothing, so the click
    /// falls through to the scene beneath.
    fn gizmo_handle_at(&self, device: [i32; 2]) -> Option<(usize, GizmoTarget)> {
        if !self.gizmo_style.enabled {
            return None;
        }
        self.gizmos.hit(&self.camera, device)
    }

    /// The target the hosted set claims at `device` (the highest-priority entry's), for
    /// a caller that only needs to know *what* was hit.
    #[cfg(test)]
    fn gizmo_target_at(&self, device: [i32; 2]) -> Option<GizmoTarget> {
        self.gizmo_handle_at(device).map(|(_, target)| target)
    }

    /// Whether the gizmo queue draws the authored skin rather than the native look.
    ///
    /// The style must be enabled and a skin program must have been injected with
    /// [`set_gizmo_skin`](Self::set_gizmo_skin). The backend id is the shell's business
    /// (it clears the skin when the active provider supplies none), so it does not gate
    /// skinning here. Otherwise the native packets are drawn exactly as before.
    fn skin_active(&self) -> bool {
        self.gizmo_style.enabled && self.gizmo_skin.is_some()
    }

    /// Rebuild the gizmos' handle batches from the hosted set, in priority order. A
    /// disabled style draws nothing (the gizmos stay hosted).
    ///
    /// When [`skin_active`](Self::skin_active) the handles are re-materialised with the
    /// injected skin program; otherwise they draw the native look. The skin changes
    /// materials only: [`gizmo_handle_at`](Self::gizmo_handle_at), the drag entry points,
    /// the readout and the commit routing all still use the native [`TransformGizmo`].
    fn rebuild_gizmo_queue(&mut self) {
        let mut queue = RenderQueue::default();
        if self.gizmo_style.enabled {
            let skin = self.gizmo_skin.as_ref().filter(|_| self.skin_active()).cloned();
            for index in self.gizmos.offered() {
                let gizmo = &self.gizmos.gizmos()[index];
                match skin.as_ref() {
                    Some(program) => {
                        // The outline pass stays native: it is the contrast aid, and a
                        // skin must not be able to remove it.
                        for item in gizmo.halos() {
                            item.emit(&mut queue);
                        }
                        for item in gizmo.skinned_items(program) {
                            item.emit(&mut queue);
                        }
                    }
                    None => {
                        for item in gizmo.halos() {
                            item.emit(&mut queue);
                        }
                        for item in gizmo.items() {
                            item.emit(&mut queue);
                        }
                    }
                }
            }
        }
        self.gizmo_queue = queue;
    }

    /// Rebuild the manipulators' overlay from their current items. A disabled style
    /// draws nothing (the manipulators stay hosted).
    ///
    /// Like the gizmo, an active skin re-materialises every item with the injected
    /// program, so a workspace-wide skin cannot leave one overlay looking native. The
    /// manipulator still supplies the geometry and the readout.
    fn rebuild_manipulator_queue(&mut self) {
        let mut queue = RenderQueue::default();
        if self.gizmo_style.enabled {
            for manipulator in &mut self.manipulators {
                manipulator.refresh(&self.camera);
            }
            let skin = self.gizmo_skin.as_ref().filter(|_| self.skin_active());
            for manipulator in &self.manipulators {
                for item in manipulator.items() {
                    match skin {
                        Some(program) => {
                            let mut skinned = item.clone();
                            skinned.set_program(Some(Arc::clone(program)));
                            skinned.emit(&mut queue);
                        }
                        None => item.emit(&mut queue),
                    }
                }
            }
        }
        self.manipulator_queue = queue;

        // A manipulator's pending edit is a property preview: display-only, unpickable,
        // and shown while the gesture is live **or** while the host holds its commit for
        // ✓/✗ (a held value keeps its ghost, so it can still be seen and re-dragged).
        let mut preview = RenderQueue::default();
        if self.gizmo_style.enabled {
            for manipulator in &self.manipulators {
                if !manipulator.is_dragging() && !manipulator.is_pending() {
                    continue;
                }
                for item in manipulator.preview_items() {
                    item.emit(&mut preview);
                }
            }
        }
        self.manipulator_preview_queue = preview;
    }

    /// The gizmo's numeric pill: the active drag's readout text and its logical anchor.
    /// `None` while the gizmo is disabled, readouts are hidden, or no drag is active.
    ///
    /// A **translation** drag is deliberately absent: its numbers live on the tape's
    /// ruler tags ([`ruler_tags`]), one at each leg's midpoint, so the tip-anchored pill
    /// no longer duplicates the form and the 3-D measurement. The pivot and the ring
    /// keep this pill — they have no tape to sit on.
    fn gizmo_readout(&self) -> Option<(String, [f32; 2])> {
        if !self.gizmo_style.enabled || !self.gizmo_style.show_readout {
            return None;
        }
        let drag = self.gizmo_origin_drag.as_ref()?;
        let anchor = project_device(&self.camera, drag.point)
            .map(|device| {
                self.camera
                    .viewport
                    .to_logical([device[0].round() as i32, device[1].round() as i32])
            })
            .or(self.gizmo_pointer)
            .unwrap_or([0.0, 0.0]);
        Some((format!("pivot · {}", snap_name(drag.kind)), anchor))
    }

    /// The ring degree chips, one per published protractor sweep.
    ///
    /// Unlike the pivot pill these **persist after the release**, while the session is
    /// pending, and become click-to-focus exactly like the tape's ruler tags: the host's
    /// `focus_move_axis` puts the caret in the matching `ΔθX/ΔθY/ΔθZ` field. A sub-28 px
    /// chord has no chip (the wedge is not readable yet).
    fn rotation_tags(&self) -> Vec<RulerTag> {
        let mut tags = Vec::new();
        if !self.gizmo_style.enabled || !self.gizmo_style.show_readout {
            return tags;
        }
        let Some(gizmo) = self.gizmo() else {
            return tags;
        };
        let radius = gizmo.scale();
        if radius <= 0.0 {
            return tags;
        }
        let active_axis = gizmo.active_ring_sweep().map(|sweep| world_axis_index(sweep.axis));
        for sweep in &self.protractor {
            let axis = world_axis_index(sweep.axis);
            let start = sweep.origin.add(&sweep.start.scale(radius));
            let current = sweep.origin.add(&sweep.current.scale(radius));
            let (Some(start), Some(current)) = (
                project_device(&self.camera, start),
                project_device(&self.camera, current),
            ) else {
                continue;
            };
            if (start[0] - current[0]).hypot(start[1] - current[1]) < 28.0 {
                continue;
            }
            let midpoint = sweep.origin.add(&sweep.midpoint().scale(radius));
            let Some(midpoint) = project_device(&self.camera, midpoint) else {
                continue;
            };
            tags.push(RulerTag {
                axis,
                text: format!("{:+.1}°", sweep.degrees),
                anchor: self.camera.viewport.to_logical([
                    midpoint[0].round() as i32,
                    midpoint[1].round() as i32,
                ]),
                active: active_axis == Some(axis),
            });
        }
        tags
    }

    /// The topmost manipulator's numeric pill: its readout text and logical anchor.
    /// `None` while the overlays are disabled or readouts are hidden.
    fn manipulator_readout(&self) -> Option<(String, [f32; 2])> {
        if !self.gizmo_style.enabled || !self.gizmo_style.show_readout {
            return None;
        }
        let (text, anchor) = self.manipulator_readout_raw()?;
        let logical = self
            .camera
            .viewport
            .to_logical([anchor[0].round() as i32, anchor[1].round() as i32]);
        Some((text, logical))
    }

    /// The topmost manipulator's readout text and its **device-pixel** anchor.
    ///
    /// Unfiltered: the style's readout policy hides the pill but not the host's finish
    /// pair, which is a control rather than a label.
    fn manipulator_readout_raw(&self) -> Option<(String, [f64; 2])> {
        self.manipulators.iter().rev().find_map(|manipulator| {
            Some((
                manipulator.readout()?,
                manipulator.readout_anchor(&self.camera)?,
            ))
        })
    }

    /// The armed tool's own anchor in window-logical pixels, for the finish pair.
    ///
    /// A creation tool's session ends with the same `✗`/`✓` pair the Move form and a
    /// released manipulator use, and it belongs **beside the work**: this projects the
    /// tool's [`Tool::anchor`] — the corner a box grows
    /// from, the centre a circle grows around, the frontier of a polyline — so the control
    /// never sits under the pointer, which is where the next click lands. `None` when no
    /// tool is armed, the tool has no anchor, or the point is behind the camera; the host
    /// then falls back to the canvas.
    pub fn tool_finish_anchor(&self) -> Option<Point<Pixels>> {
        let world = self.tool.as_ref()?.anchor()?;
        Some(self.window_point(project_device(&self.camera, world)?))
    }

    /// The topmost manipulator's dimension-pill anchor in window-logical pixels.
    ///
    /// The host places its `✗`/`✓` finish pair beside the number it decides on. A
    /// manipulator has no triad to anchor to, so the readout tip is the only point that
    /// follows the gesture. `None` when no manipulator reports an anchor.
    pub fn manipulator_finish_anchor(&self) -> Option<Point<Pixels>> {
        let (_, anchor) = self.manipulator_readout_raw()?;
        Some(self.window_point(anchor))
    }

    /// Whether any armed manipulator is mid-drag.
    ///
    /// The host hides the finish pair while the pointer owns a stroke, so a release can
    /// never land on the pair that is about to appear.
    pub fn manipulator_dragging(&self) -> bool {
        self.manipulators
            .iter()
            .any(|manipulator| manipulator.is_dragging())
    }

    /// The topmost armed manipulator that publishes a typed numeric twin: its id and its
    /// fields, in the commit's order.
    ///
    /// The host builds the docked row from this, so the viewport still names no
    /// manipulator: a stem publishes one distance and a scrubber one radius, and a
    /// manipulator with no honest number publishes nothing.
    pub fn numeric_manipulator(&self) -> Option<(String, Vec<NumericField>)> {
        self.manipulators.iter().rev().find_map(|manipulator| {
            let fields = manipulator.numeric_fields();
            (!fields.is_empty()).then(|| (manipulator.id().to_string(), fields))
        })
    }

    /// The typed fields of the manipulator `id`, in its own order.
    ///
    /// The host reads these after a typed edit to see what the manipulator actually took
    /// (a bound may have clamped it), so the field and the ghost cannot disagree.
    pub fn manipulator_fields(&self, id: &str) -> Option<Vec<NumericField>> {
        let fields = self
            .manipulators
            .iter()
            .find(|manipulator| manipulator.id() == id)?
            .numeric_fields();
        (!fields.is_empty()).then_some(fields)
    }

    /// Write typed values into the manipulator `id`, in its own field order.
    ///
    /// The manipulator clamps and snaps them and rebuilds its preview; the host then
    /// re-reads the commit with [`manipulator_commit`](Self::manipulator_commit). Returns
    /// whether the value changed.
    pub fn set_manipulator_values(&mut self, id: &str, values: &[f64]) -> bool {
        let Some(manipulator) = self
            .manipulators
            .iter_mut()
            .find(|manipulator| manipulator.id() == id)
        else {
            return false;
        };
        if !manipulator.set_values(values) {
            return false;
        }
        self.rebuild_manipulator_queue();
        true
    }

    /// The commit the manipulator's current value would produce, without a release.
    ///
    /// A typed value has no gesture to end, so this is what the host holds for `✓`.
    pub fn manipulator_commit(&self, id: &str) -> Option<InteractionCommit> {
        self.manipulators
            .iter()
            .find(|manipulator| manipulator.id() == id)?
            .pending_commit()
    }

    /// Give the manipulator `id` a **hard** range measured outside it (the kernel's).
    ///
    /// The manipulator clamps its value and rebuilds its preview; the host then re-reads
    /// the commit with [`manipulator_commit`](Self::manipulator_commit), since a held
    /// value may have moved into the new range. Returns whether anything changed.
    pub fn set_manipulator_value_bounds(
        &mut self,
        id: &str,
        min: Option<f64>,
        max: Option<f64>,
    ) -> bool {
        let Some(manipulator) = self
            .manipulators
            .iter_mut()
            .find(|manipulator| manipulator.id() == id)
        else {
            return false;
        };
        if !manipulator.set_value_bounds(min, max) {
            return false;
        }
        self.rebuild_manipulator_queue();
        true
    }

    /// Seed the manipulator `id` with the value an existing feature holds.
    ///
    /// Unlike [`set_manipulator_values`](Self::set_manipulator_values) this is not a
    /// pending edit: the handle opens at that value and only a gesture or a typed number
    /// commits. Returns whether anything changed.
    pub fn seed_manipulator_values(&mut self, id: &str, values: &[f64]) -> bool {
        let Some(manipulator) = self
            .manipulators
            .iter_mut()
            .find(|manipulator| manipulator.id() == id)
        else {
            return false;
        };
        if !manipulator.seed_values(values) {
            return false;
        }
        self.rebuild_manipulator_queue();
        true
    }

    /// Attach the document half's note to the manipulator `id`'s numeric row.
    pub fn set_manipulator_note(&mut self, id: &str, note: Option<String>) -> bool {
        let Some(manipulator) = self
            .manipulators
            .iter_mut()
            .find(|manipulator| manipulator.id() == id)
        else {
            return false;
        };
        manipulator.set_note(note)
    }

    /// The numeric readout the viewport would show, if the style allows one.
    ///
    /// The render path asks the two helpers separately (it positions two pills); this is
    /// the unioned form the tests use to assert the `show_readout` gate.
    #[cfg(test)]
    fn readout_text(&self) -> Option<String> {
        self.gizmo_readout()
            .map(|(text, _)| text)
            .or_else(|| self.manipulator_readout().map(|(text, _)| text))
    }

    /// Preview a world-space transform on the given entity ids without touching the
    /// document.
    ///
    /// This is the typed twin of a gizmo drag: it composes a temporary transform after
    /// each item's placement, so nothing is re-uploaded and nothing enters the undo
    /// stack. The matrix form (rather than a bare delta) exists so a transform session
    /// can preview a rotation, not just a translation. An empty `entities` or `None`
    /// clears the preview. Returns whether the stage changed (the caller still decides
    /// when to repaint).
    pub fn preview_transform(&mut self, entities: &[u32], transform: Option<Matrix4>) -> bool {
        self.preview_transform_impl(entities, transform, false)
    }

    /// Like [`preview_transform`](Self::preview_transform), but **settles** the hosted
    /// gizmos at the previewed pose even if the viewport still reports an active drag.
    ///
    /// A drag's `End` is the moment the uncommitted value becomes the resting pose: the
    /// handles must stop being a draw-only offset and take the real frame, or a later
    /// style/selection refresh clears the offset and the triad appears to snap back.
    pub fn preview_transform_settled(
        &mut self,
        entities: &[u32],
        transform: Option<Matrix4>,
    ) -> bool {
        self.preview_transform_impl(entities, transform, true)
    }

    fn preview_transform_impl(
        &mut self,
        entities: &[u32],
        transform: Option<Matrix4>,
        settle: bool,
    ) -> bool {
        // An empty selection is a cancel, even when a matrix was supplied.
        let transform = transform.filter(|_| !entities.is_empty());
        let mut changed = match &transform {
            Some(transform) => {
                // The overlays follow the preview **through the same matrix** as the item:
                // a translation moves them by its delta, and a rotation about the datum
                // leaves the pivot handle where it is (a rotated frame would feed back
                // into the drag math, so only the anchor point is transformed).
                // The gizmos are the control while one is being dragged; otherwise
                // they travel with the previewed object. A settled release always
                // takes the real frame. Grips always follow.
                let include_gizmo = settle || self.gizmos.dragging().is_none();
                self.apply_preview_overlays(transform, include_gizmo)
            }
            None => self.restore_preview_overlays(),
        };
        let touched = self.set_items_transform(entities, transform);
        if touched || transform.is_none() {
            // A preview moves the item; it does not change one vertex. `ShapeItem::emit`
            // puts the world matrix in the packet state, so patching that state is enough
            // — and it is what keeps a drag tick at packet count instead of vertex count
            // (a full `recompile` re-emits every position: ~570 ms per tick on a
            // 1.25 M-triangle document, which is what a drag felt like).
            let scope = transform.is_some().then_some(entities);
            if self.patch_stage_transforms(scope).is_none() {
                self.stage_dirty = true;
            }
            changed = true;
        }
        if changed {
            // A draw-only gizmo offset changes the emitted packets without marking the
            // gizmo geometry dirty, so rebuild the overlay queue explicitly.
            self.rebuild_gizmo_queue();
            self.rebuild_manipulator_queue();
        }
        changed
    }

    /// Hand the viewport the session's measuring tape, or clear it.
    ///
    /// The shell owns the session; the viewport only draws. The tape is rebuilt from this
    /// snapshot and the camera each paint, so a camera orbit keeps the dash and tick sizes
    /// screen-invariant. Returns whether the stored tape changed.
    pub fn set_transform_tape(&mut self, tape: Option<TransformTape>) -> bool {
        if self.tape == tape {
            return false;
        }
        self.tape = tape;
        self.rebuild_tape_queue();
        true
    }

    /// The tape the viewport is drawing, if it has a non-zero offset.
    pub fn transform_tape(&self) -> Option<TransformTape> {
        self.tape.filter(|tape| tape.is_visible())
    }

    /// Hand the viewport the rotate session's protractor sweeps, or clear them.
    ///
    /// The shell owns the session; the viewport only draws. A sweep carries the press
    /// vector, the applied sweep and the ring radius, so the fan and its ticks are
    /// screen-invariant and follow the camera. Returns whether the stored set changed.
    pub fn set_protractor(&mut self, sweeps: Option<Vec<RingSweep>>) -> bool {
        let sweeps = sweeps.unwrap_or_default();
        if self.protractor == sweeps {
            return false;
        }
        self.protractor = sweeps;
        self.rebuild_protractor_queue();
        true
    }

    /// The protractor sweeps the viewport is drawing.
    pub fn protractor(&self) -> &[RingSweep] {
        &self.protractor
    }

    /// Allow (or refuse) a click on a numeric tag: a tape ruler chip or a ring degree chip.
    ///
    /// The host sets this while a form is open to focus (the Move or the angular row); a
    /// click then focuses the matching `ΔX/ΔY/ΔZ` or `ΔθX/ΔθY/ΔθZ` field. It is host
    /// state, not tape state, because the viewport has no form to focus. Returns whether
    /// the flag changed.
    pub fn set_tape_labels_clickable(&mut self, clickable: bool) -> bool {
        if self.tape_labels_clickable == clickable {
            return false;
        }
        self.tape_labels_clickable = clickable;
        true
    }

    /// Whether a ruler tag may take a click.
    pub fn tape_labels_clickable(&self) -> bool {
        self.tape_labels_clickable
    }

    /// The viewport's keyboard focus handle, once it has painted.
    ///
    /// The host hands the keyboard back here after a Move HUD finishes, so `Esc`, the
    /// loadout digits and the gizmo keys reach the canvas again.
    pub fn focus_handle(&self) -> Option<FocusHandle> {
        self.focus.clone()
    }

    /// Write `transform` onto exactly the listed items, or clear every item's
    /// temporary transform when `transform` is `None`.
    ///
    /// This is the single owner of item-preview writes, so a preview started by one
    /// path cannot leak into another. Clearing deliberately sweeps the whole stage
    /// rather than only `entities`: a cancelled preview must also drop a temporary
    /// transform another path left behind, otherwise it strands a ghost. Returns
    /// whether any listed entity was touched (the stage-dirty signal).
    fn set_items_transform(&mut self, entities: &[u32], transform: Option<Matrix4>) -> bool {
        let mut touched = false;
        for item in self.stage.items_mut() {
            if entities.contains(&item.entity_id()) {
                item.set_temporary_transform(transform);
                touched = true;
            } else if transform.is_none() {
                item.set_temporary_transform(None);
            }
        }
        touched
    }

    /// Re-apply the item world matrices to the packets already in the queue.
    ///
    /// A preview changes *where* an item is, not its vertices: `ShapeItem::emit` writes the
    /// world matrix into [`DrawPacket::state`], so the geometry the queue holds is still
    /// correct. Patching the state is packet count; re-emitting the stage is vertex count —
    /// ~570 ms per tick on a 1.25 M-triangle document, which is what made dragging slow.
    ///
    /// `entities` limits the patch; `None` re-applies every stage item (the path a cleared
    /// preview takes, since it clears them all). Returns `None` when the queue is not in a
    /// state to patch — not built yet, or the stage emitted nothing — so the caller falls
    /// back to a full recompile.
    fn patch_stage_transforms(&mut self, entities: Option<&[u32]>) -> Option<bool> {
        if self.stage_dirty {
            return None;
        }
        let range = self.stage_packets.clone();
        if range.is_empty() || range.end > self.queue.packets.len() {
            return None;
        }
        let mut changed = Vec::new();
        for packet in &mut self.queue.packets[range] {
            let entity = packet.state.id.0;
            if entities.is_some_and(|list| !list.contains(&entity)) {
                continue;
            }
            let Some(index) = self.stage_index.get(&entity).copied() else {
                continue;
            };
            let Some(item) = self.stage.items_mut().get_mut(index) else {
                continue;
            };
            let world = item.world_matrix();
            if packet.state.world_transform != world {
                packet.state.world_transform = world;
                changed.push(entity);
            }
        }
        if !changed.is_empty() {
            // The cached hover describes where the geometry used to be.
            self.hover_answer = None;
            // A program's shadow block follows the items it shades, and so does the stage
            // AABB: the axis overlay places its badges from it, so a part that only moved
            // used to keep its badges marking where it had been. The footprints walk
            // every vertex, so both are gated on a program actually being drawn.
            if !self.program_queue.is_empty() {
                let footprints = self.effective_shadow_footprints();
                apply_program_shadows(&mut self.program_queue, &footprints);
                let bounds = self.measure_bounds_after(&mut changed);
                if bounds != self.stage_bounds {
                    self.stage_bounds = bounds;
                    apply_program_bounds(&mut self.program_queue, bounds);
                }
            }
        }
        Some(!changed.is_empty())
    }

    /// Offset the overlays from the pose captured when the preview began.
    ///
    /// Absolute per tick, so a typed value and a drag cannot accumulate. **Every** hosted
    /// kind moves, not only the offered ones: the set keeps the other kinds hosted for a
    /// later verb, and a set re-narrow that promoted a stale entry used to reveal a second
    /// triad at the old origin. The manipulators (a height grip on the top face) always
    /// follow. Each anchor is put through the item's matrix, so a rotation about the
    /// pivot leaves that pivot where it is instead of orbiting the world origin.
    fn apply_preview_overlays(&mut self, transform: &Matrix4, include_gizmo: bool) -> bool {
        let offset = |point: Vector3| transform.transform(&point).sub(&point);
        if self.preview_home.is_none() {
            let gizmos = self
                .gizmos
                .gizmos()
                .iter()
                .enumerate()
                .map(|(index, gizmo)| (index, gizmo.origin()))
                .collect();
            self.preview_home = Some(PreviewHome {
                gizmos,
                manipulators: self
                    .manipulators
                    .iter()
                    .map(|manipulator| manipulator.anchor())
                    .collect(),
            });
        }
        let Some(home) = self.preview_home.as_ref() else {
            return false;
        };
        let home_gizmos = home.gizmos.clone();
        let mut changed = false;
        for (index, origin) in home_gizmos {
            let delta = offset(origin);
            let Some(gizmo) = self.gizmos.gizmo_mut(index) else {
                continue;
            };
            if include_gizmo {
                // Not dragging: the real frame follows, so hit-testing agrees with the draw.
                gizmo.set_display_offset(None);
                gizmo.set_origin(origin.add(&delta));
                // `set_origin` only marks the frame dirty: the handle geometry is rebuilt
                // by `update`, which `set_display_offset` does not need but a real frame
                // move does. Without this the typed preview moved the object and the HUD
                // anchor while the drawn triad stayed at its old pose.
                gizmo.update(&self.camera);
            } else {
                // A gizmo is the control: freeze its interaction frame and move only the
                // drawing, so the triad stays glued to the surface without feeding back
                // into the drag math. `delta` is measured from the captured home, and the
                // frame may already sit at a previous drag's end (a deferred HUD keeps the
                // preview between drags), so offset by where the preview puts the triad
                // from where it actually is — not by `delta` again.
                let draw = origin.add(&delta);
                gizmo.set_display_offset(Some(draw.sub(&gizmo.origin())));
            }
            changed = true;
        }
        for (manipulator, anchor) in self.manipulators.iter_mut().zip(home.manipulators.iter()) {
            if let Some(anchor) = anchor {
                changed |= manipulator.set_anchor(anchor.add(&offset(*anchor)));
            }
        }
        changed
    }

    /// Restore the overlays to their pre-preview pose and forget the snapshot.
    fn restore_preview_overlays(&mut self) -> bool {
        let Some(home) = self.preview_home.take() else {
            return false;
        };
        let mut changed = false;
        for (index, origin) in home.gizmos {
            if let Some(gizmo) = self.gizmos.gizmo_mut(index) {
                gizmo.set_display_offset(None);
                gizmo.set_origin(origin);
                // The restored frame needs its handle geometry rebuilt, exactly as a
                // typed preview does (see `apply_preview_overlays`), and clearing the
                // draw-only offset always changes the emitted packets.
                let _ = gizmo.update(&self.camera);
                changed = true;
            }
        }
        for (manipulator, anchor) in self.manipulators.iter_mut().zip(home.manipulators.iter()) {
            if let Some(anchor) = anchor {
                changed |= manipulator.set_anchor(*anchor);
            }
        }
        changed
    }

    /// Handle a gpui drag-move: orbit the navigation cube or the main camera,
    /// depending on where the press began. Reports whether the view changed. The
    /// modifier-aware form is the production path; this convenience is for tests.
    #[cfg(test)]
    fn drag_move(&mut self, logical: [f32; 2]) -> bool {
        self.drag_move_with_modifiers(logical, GizmoModifiers::default())
    }

    /// [`drag_move`](Self::drag_move) with the current keyboard modifiers. Gizmo drags
    /// are also serviced here so a pointer that leaves the element still updates them
    /// through gpui's drag system.
    fn drag_move_with_modifiers(&mut self, logical: [f32; 2], modifiers: GizmoModifiers) -> bool {
        note_drag_move();
        if self.chrome_contains(logical) {
            return false;
        }
        // A live re-pivot owns the drag, including moves outside the element.
        if self.gizmo_origin_drag.is_some() {
            let device = self.camera.viewport.to_device(logical);
            return self.update_gizmo_origin_drag(device);
        }
        // An active manipulator drag owns the gesture, even when the pointer leaves the
        // element (gpui keeps delivering the drag). A disabled style stops servicing
        // the drag without dropping its state.
        if self.gizmo_style.enabled
            && self
                .manipulators
                .iter()
                .any(|manipulator| manipulator.is_dragging())
        {
            let device = self.camera.viewport.to_device(logical);
            let changed = self
                .manipulators
                .iter_mut()
                .find(|manipulator| manipulator.is_dragging())
                .is_some_and(|manipulator| manipulator.drag_update(&self.camera, device));
            if changed {
                self.rebuild_manipulator_queue();
            }
            return changed;
        }
        if let (true, Some(index)) = (self.gizmo_style.enabled, self.gizmos.dragging()) {
            let device = self.camera.viewport.to_device(logical);
            let event = self
                .gizmos
                .gizmo_mut(index)
                .and_then(|gizmo| gizmo.drag_to_with_modifiers(&self.camera, device, modifiers));
            if let Some(event) = event {
                let ring = self.gizmos.gizmos()[index].active_ring_sweep();
                self.queue_transform_preview(
                    PreviewPhase::Update,
                    event.total_transform,
                    event.value,
                    ring,
                );
                self.gizmo_value = Some(event.value);
                self.gizmo_pointer = Some(logical);
                return true;
            }
            return false;
        }
        self.snap = None; // a drag cancels any in-progress snap
        self.inertia = None;
        if self.ring_drag.is_some() {
            let device = self.camera.viewport.to_device(logical);
            let (last, reference) = {
                let drag = self.ring_drag.as_ref().expect("ring drag");
                (drag.last_angle, drag.reference)
            };
            let angle = self
                .navicube
                .as_ref()
                .and_then(|cube| cube.ring_angle_for(device, reference));
            let Some(angle) = angle else {
                return false;
            };
            let delta = shortest_angle(angle - last);
            if delta.abs() < 1e-6 {
                return false;
            }
            if let Some(drag) = self.ring_drag.as_mut() {
                drag.last_angle = angle;
            }
            self.camera.view = crate::navicube::yaw_view(&self.camera, delta);
            self.camera_moved();
            return true;
        }
        let threshold = navicube_drag_threshold(self.camera.viewport.device_pixel_ratio());
        let delta = if let Some(state) = self.navicube_drag.as_mut() {
            let delta = [logical[0] - state.last[0], logical[1] - state.last[1]];
            state.last = logical;
            state.moved += (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            (state.moved >= threshold).then_some(delta)
        } else if let Some(state) = self.orbit_drag.as_mut() {
            let delta = [logical[0] - state.last[0], logical[1] - state.last[1]];
            state.last = logical;
            state.moved += (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            (state.moved >= threshold).then_some(delta)
        } else {
            None
        };
        let Some(delta) = delta else {
            return false;
        };
        self.track_orbit_velocity(delta);
        self.camera.view = crate::navicube::drag_view(&self.camera, delta);
        self.camera_moved();
        true
    }

    /// Settle a finished ring scrub on the nearest 90° heading when the release is close
    /// enough to a detent. Returns whether a snap animation started.
    fn finish_ring_drag(&mut self) -> bool {
        if let Some(cube) = self.navicube.as_mut() {
            cube.set_ring_active(false);
        }
        let (azimuth, _) = camera_angles(&self.camera);
        let target = (azimuth / RING_DETENT_DEGREES).round() * RING_DETENT_DEGREES;
        let delta = (target - azimuth).rem_euclid(360.0);
        let delta = if delta > 180.0 { delta - 360.0 } else { delta };
        if delta.abs() > RING_DETENT_CAPTURE {
            return false;
        }
        if delta.abs() < 1e-6 {
            return false; // already on the detent
        }
        let target_view = crate::navicube::yaw_view(&self.camera, delta.to_radians());
        self.snap = Some(SnapAnimation::to(
            Rotation::from_matrix(&target_view),
            &self.camera,
            Duration::from_millis(180),
        ));
        true
    }

    /// Feed one orbit delta into the smoothed release velocity (logical px/s). A pause
    /// longer than the sample window drops the velocity, so releasing after a stop does
    /// not fling the view.
    fn track_orbit_velocity(&mut self, delta: [f32; 2]) {
        let now = Instant::now();
        if let Some(last) = self.last_drag_time {
            let dt = now.saturating_duration_since(last).as_secs_f32();
            if (1e-3..=0.2).contains(&dt) {
                let sample = [delta[0] / dt, delta[1] / dt];
                const SMOOTHING: f32 = 0.35;
                self.orbit_velocity[0] += (sample[0] - self.orbit_velocity[0]) * SMOOTHING;
                self.orbit_velocity[1] += (sample[1] - self.orbit_velocity[1]) * SMOOTHING;
            } else if dt > 0.2 {
                self.orbit_velocity = [0.0, 0.0];
            }
        }
        self.last_drag_time = Some(now);
    }

    /// Begin an inertial glide from the release velocity, if the pointer was still moving
    /// when it let go.
    fn start_inertia(&mut self) {
        self.inertia = None;
        if self
            .last_drag_time
            .is_none_or(|last| last.elapsed() > Duration::from_millis(150))
        {
            self.orbit_velocity = [0.0, 0.0];
        }
        let [vx, vy] = self.orbit_velocity;
        if (vx * vx + vy * vy).sqrt() >= ORBIT_INERTIA_START {
            self.inertia = Some(Inertia {
                velocity: self.orbit_velocity,
                last: Instant::now(),
            });
        }
        self.orbit_velocity = [0.0, 0.0];
    }

    /// Advance the inertial orbit by the time since its last step, returning whether it is
    /// still running (the render loop requests frames until it is done).
    fn step_inertia(&mut self) -> bool {
        let Some(inertia) = self.inertia.as_ref() else {
            return false;
        };
        let now = Instant::now();
        let dt = now.saturating_duration_since(inertia.last);
        if let Some(inertia) = self.inertia.as_mut() {
            inertia.last = now;
        }
        self.step_inertia_by(dt)
    }

    /// The deterministic core of [`step_inertia`](Self::step_inertia).
    fn step_inertia_by(&mut self, dt: Duration) -> bool {
        let Some(inertia) = self.inertia.as_ref() else {
            return false;
        };
        let seconds = dt.as_secs_f32().min(0.1);
        if seconds <= 0.0 {
            return true;
        }
        let velocity = inertia.velocity;
        let delta = [velocity[0] * seconds, velocity[1] * seconds];
        if delta == [0.0, 0.0] {
            self.inertia = None;
            return false;
        }
        let decay = (-seconds / ORBIT_INERTIA_TAU).exp();
        let next = [velocity[0] * decay, velocity[1] * decay];
        let speed = (next[0] * next[0] + next[1] * next[1]).sqrt();
        self.camera.view = crate::navicube::drag_view(&self.camera, delta);
        self.camera_moved();
        if speed < ORBIT_INERTIA_STOP {
            self.inertia = None;
            false
        } else {
            if let Some(inertia) = self.inertia.as_mut() {
                inertia.velocity = next;
            }
            true
        }
    }

    /// Deliver a pointer leave.
    pub fn handle_pointer_leave(&mut self) -> bool {
        let changed = self.pointer_left();
        self.input_changed(changed)
    }

    /// The body of [`handle_pointer_leave`](Self::handle_pointer_leave).
    fn pointer_left(&mut self) -> bool {
        let had_bloom = self.origin_bloomed();
        self.hover = None;
        self.hovered_part = None;
        self.pointer = None;
        self.hover_report = HoverReport::default();
        let had_feedback = self.snap_feedback.is_some();
        self.set_snap_feedback(None, None);
        let mut changed = had_feedback || had_bloom;
        if let Some(cube) = self.navicube.as_mut() {
            changed |= cube.set_hilite(None);
            changed |= cube.set_proximity(false);
            changed |= cube.set_ring_active(false);
        }
        changed | self.dispatch(&Event::MouseLeave, None)
    }

    /// The hit under a device position.
    ///
    /// Priority: the presenter's G-buffer pick (the window's device, which already
    /// holds the frame it drew), then the fallback view's hardware pick, then the CPU
    /// ray cast. All three consume the same scene-and-stage queue and camera, so this
    /// is one pick, not three parallel implementations.
    fn pick(&mut self, device: [i32; 2]) -> Option<Hit> {
        let started = Instant::now();
        let hit = self.pick_untimed(device);
        report_pick_time(started.elapsed());
        hit
    }

    /// The scene pick for a hover.
    ///
    /// A GPU presenter answers asynchronously ([`Presenter::hover_pick_at`]) and keeps at
    /// most one pick in flight, which is what bounds hover to the device's pick rate
    /// instead of the pointer's event rate. Until the answer for the new pixel lands this
    /// reports the previous one: the screen still shows the last drawn frame, so a hover
    /// cannot be fresher than that anyway.
    fn hover_pick(&mut self, device: [i32; 2]) -> Option<Hit> {
        let started = Instant::now();
        let hit = if self.presenter_defers_pick() {
            let presenter = self.presenter.as_ref().expect("checked above");
            let answer = presenter
                .borrow_mut()
                .hover_pick_at(&self.queue, &self.camera, device);
            match answer {
                Some(hit) => {
                    self.hover_answer = Some(HoverAnswer {
                        device,
                        camera: self.camera.clone(),
                        hit,
                    });
                    hit
                }
                None => self
                    .hover_answer
                    .as_ref()
                    .filter(|answer| {
                        answer.camera.view_projection() == self.camera.view_projection()
                    })
                    .and_then(|answer| answer.hit),
            }
        } else {
            self.pick_untimed(device)
        };
        report_pick_time(started.elapsed());
        hit
    }

    /// The hover answer already resolved for exactly this pixel and camera, if any.
    ///
    /// `Some(None)` is a resolved *empty space*: a click there must not pick again. The
    /// camera is part of the identity because the answer is a texel of a frame drawn with
    /// it — a zoom or an orbit since then invalidates it.
    fn resolved_hover(&self, device: [i32; 2]) -> Option<Option<Hit>> {
        let answer = self.hover_answer.as_ref()?;
        if answer.device != device
            || answer.camera.view_projection() != self.camera.view_projection()
        {
            return None;
        }
        Some(answer.hit)
    }

    /// Whether the presenter's pick is the GPU round trip worth deferring.
    fn presenter_defers_pick(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|presenter| presenter.borrow().supports_pick())
    }

    /// Whether the hover pick in hand belongs to a **different** pixel.
    ///
    /// The presenter's pick is deferred: `hover_pick` reports the previous answer while a
    /// new one is in flight, which is right for a tint and wrong for anything that turns the
    /// hit into a world point.
    fn hover_pick_is_stale(&self, device: [i32; 2]) -> bool {
        self.presenter_defers_pick() && self.resolved_hover(device).is_none()
    }

    /// Whether the presenter still owes the answer to a hover pick it already took.
    fn hover_pick_outstanding(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|presenter| presenter.borrow().hover_pick_pending())
    }

    /// The pointer's pick, without the timing wrapper.
    fn pick_untimed(&mut self, device: [i32; 2]) -> Option<Hit> {
        // A click lands on the pixel the hover already resolved in the common case, and a
        // blocking pick there is a device-wide wait (20–175 ms measured): reuse it.
        if let Some(hit) = self.resolved_hover(device) {
            return hit;
        }
        if let Some(presenter) = self.presenter.as_ref() {
            let mut presenter = presenter.borrow_mut();
            if presenter.supports_pick() {
                // Authoritative: `None` here means empty space, not "try elsewhere".
                // The grid lives in its own queue, so the pick never sees it.
                return presenter.pick_at(&self.queue, &self.camera, device);
            }
        }
        if self.view.supports_pick() {
            self.view.pick_at(&self.queue, &self.camera, device)
        } else {
            pick_at_hit(&self.queue, &self.camera, device)
        }
    }

    /// Update the hover target and run the `MouseMove` listeners for `hit`.
    fn dispatch_hover(&mut self, device: [i32; 2], hit: Option<&Hit>) -> bool {
        let next_hover = hit.map(|hit| hit.id);
        let next_part = hit.map(|hit| hit.part);
        let changed = self.hover != next_hover || self.hovered_part != next_part;
        self.hover = next_hover;
        self.hovered_part = next_part;
        self.refresh_hover_face();
        let event = Event::MouseMove { position: device };
        changed | self.dispatch(&event, hit)
    }

    /// Run the listeners on an event and recompile if any changed the scene.
    ///
    /// Every listener sees every event (an observation-only listener, like the
    /// Python `SoEventCallback` bridge, must not stop a later one from running). The
    /// listeners also receive the last compile's directives, so a Python bridge can
    /// route the event to the active callbacks without rescanning the scene.
    fn dispatch(&mut self, event: &Event, hit: Option<&Hit>) -> bool {
        let mut changed = false;
        for listener in &mut self.listeners {
            if listener.on_event(event, hit, &mut self.scene, &self.directives) {
                changed = true;
            }
        }
        if changed {
            self.recompile();
        }
        changed
    }

    /// Apply a camera-only change: the view moved, the geometry did not.
    ///
    /// [`recompile`](Self::recompile) re-emits the whole queue, and `ShapeItem::emit`
    /// allocates a fresh `Vertex` per position — for a document with a million
    /// positions that is ~100 MB per call, per pointer move while orbiting. A camera
    /// move changes no vertex: the queue is world space and the renderer takes the
    /// view as a uniform. The camera-dependent parts are rebuilt by
    /// [`refresh`](Self::refresh) (the screen-invariant gizmos and the manipulators) and
    /// by [`sync_grid`](Self::sync_grid) below.
    fn camera_moved(&mut self) {
        self.sync_grid();
    }

    fn recompile(&mut self) {
        // A rebuilt scene is a stale image: the paint that recompiled it has to draw (see
        // `scene_dirty`). A host sets state and notifies from one update, and that paint can
        // coalesce with a readback poll, whose rule is to skip the draw.
        self.scene_dirty = true;
        // Keep the no-overlay path allocation-free: it is the common case and the
        // base scene can be large.
        let (mut queue, directives, shader_error, stage_start) = if self.overlays.is_empty() {
            merge_queue(&self.scene, &self.stage, &self.camera.viewport)
        } else {
            let merged = self.merged_scene();
            merge_queue(&merged, &self.stage, &self.camera.viewport)
        };
        // The ghost gate is a compile-time decision, like `set_grid`: with occluded edges
        // off, document shapes keep one clean exterior silhouette. The packet flag
        // (`ShapeItem::with_ghost_edges`) stays the document's opt-in, and overlays and
        // gizmos never opted in, so they are untouched. The stage tail is split off first
        // so its surviving packet count still marks the patchable range.
        let stage_count = if self.scene_style.ghost_edges {
            queue.packets.len() - stage_start
        } else {
            let mut tail = queue.packets.split_off(stage_start);
            let gate = |packet: &DrawPacket| packet.state.depth.compare != DepthCompare::Greater;
            queue.packets.retain(gate);
            tail.retain(gate);
            let count = tail.len();
            queue.packets.extend(tail);
            count
        };
        let (queue, mut program_queue) = split_programs(queue);
        // Splitting the programs out drops packets before the stage; the stage's own are
        // never programs, so they are still the tail of what is left.
        let scene_len = queue.packets.len();
        self.stage_packets = (scene_len - stage_count)..scene_len;
        self.stage_index = self
            .stage
            .items()
            .iter()
            .enumerate()
            .map(|(index, item)| (item.entity_id(), index))
            .collect();
        self.stage_rest = None;
        self.stage_bounds = self.measure_stage_bounds();
        let footprints = self.effective_shadow_footprints();
        apply_program_shadows(&mut program_queue, &footprints);
        apply_program_bounds(&mut program_queue, self.stage_bounds);
        self.queue = queue;
        self.program_queue = program_queue;
        // The authored grid draws on its **own** pass, so it is one draw on whichever plane
        // is current: the bound one, or the face the pointer is previewing. Two copies are
        // kept because the candidate must not carry shadows measured in the active plane's
        // frame; with the native ground in charge both stay empty.
        if self.grid_overlay {
            // Compiled **once**, then cloned: the compiled queue is a handful of packets over
            // shared `Arc`s, and a second `compile_diagnostic` per recompile is wasted work.
            let mut bound = self.compile_grid_overlay();
            self.grid_program_queue = bound.clone();
            apply_program_shadows(&mut bound, &footprints);
            apply_program_bounds(&mut bound, self.stage_bounds);
            self.grid_main_queue = bound;
        } else {
            self.grid_main_queue = RenderQueue::default();
            self.grid_program_queue = RenderQueue::default();
        }
        self.directives = directives;
        self.shader_error = shader_error;
        self.stage_dirty = false;
        // The scene changed, so a hover answer describes a document that no longer exists.
        self.hover_answer = None;
        self.sync_grid();
        self.sync_directive_cubes();
    }

    /// The base scene with every overlay root under one `Separator`.
    ///
    /// Only called when at least one overlay is registered; the extra level is
    /// introduced then, so the no-overlay path keeps exactly the packets it had
    /// before G5.
    fn merged_scene(&self) -> Scene {
        let mut children = Vec::with_capacity(self.overlays.len() + 1);
        children.push(self.scene.root.clone());
        children.extend(
            self.overlays
                .iter()
                // The grid provider owns a program and its placeholder, nothing else, and it
                // is drawn from `grid_main_queue` on the plane that is current. Leaving it in
                // the merged scene would put a second grid on the **active** plane while the
                // hover bloom previews another one.
                .filter(|overlay| overlay.role.as_deref() != Some(GRID_OVERLAY_ROLE))
                .map(|overlay| overlay.scene.root.clone()),
        );
        Scene {
            root: Node {
                kind: NodeKind::Separator,
                children,
            },
        }
    }

    /// The grid provider's program packets, compiled on their own.
    ///
    /// The hover bloom replays **these** on the candidate plane, through the same
    /// shader and the same ABI the active plane uses, so a click does not change the
    /// renderer that draws the lattice. Compiling them apart from the merged scene
    /// buys two things a filtered copy of [`program_queue`](Self::program_queue) could
    /// not: a non-grid overlay (a HUD, a gizmo) never lands on a plane its author did
    /// not ask for, and the preview carries **no shadow block** — the stage's
    /// footprints are measured in the *active* plane's `(u, v)` frame, which is the
    /// wrong frame for a candidate.
    fn compile_grid_overlay(&self) -> RenderQueue {
        let Some(grid) = self
            .overlays
            .iter()
            .find(|overlay| overlay.role.as_deref() == Some(GRID_OVERLAY_ROLE))
        else {
            return RenderQueue::default();
        };
        let scene = Scene {
            root: grid.scene.root.clone(),
        };
        let (queue, _directives, _error) =
            compile_diagnostic(&scene, &self.camera.viewport, None);
        split_programs(queue).1
    }

    /// Rebuild the `Directive::NaviCube` overlays when the set of requests changed.
    ///
    /// The set is stable across camera moves, so this is usually a no-op; a scene that
    /// adds, removes or reconfigures a `SoNaviCube` rebuilds only the affected overlays.
    fn sync_directive_cubes(&mut self) {
        let wanted: Vec<NaviCubeDirective> = self.directives.navicubes().copied().collect();
        let unchanged = wanted.len() == self.directive_cubes.len()
            && wanted
                .iter()
                .zip(&self.directive_cubes)
                .all(|(directive, (current, _))| directive == current);
        if unchanged {
            return;
        }
        self.directive_cubes = wanted
            .into_iter()
            .map(|directive| {
                (
                    directive,
                    NaviCube::from_directive(self.camera.viewport, directive),
                )
            })
            .collect();
    }

    /// Show or hide the reference grid's ground field (G2, `App_ToggleGrid`). The
    /// triads are the axis cross's business, not the grid's. Returns whether it changed.
    pub fn set_grid(&mut self, enabled: bool) -> bool {
        if enabled == self.grid_enabled {
            return false;
        }
        self.grid_enabled = enabled;
        self.recompile();
        true
    }

    /// Whether the reference grid's ground field is shown.
    pub fn grid_enabled(&self) -> bool {
        self.grid_enabled
    }

    /// Show or hide the axis cross: the world triad, its origin node and the axis tags
    /// (`App_ToggleAxisCross`, on by default as upstream's axis cross is). This is the
    /// legacy boolean alias for [`axis`](AxisStyle::enabled). Returns whether it changed.
    pub fn set_axis_cross(&mut self, enabled: bool) -> bool {
        if enabled == self.axis.enabled {
            return false;
        }
        self.axis.enabled = enabled;
        self.sync_grid();
        true
    }

    /// Whether the axis cross is shown.
    pub fn axis_cross(&self) -> bool {
        self.axis.enabled
    }

    /// Replace the axis cross's whole appearance (colours, opacity, geometry, toggles).
    /// Returns whether anything changed.
    pub fn set_axis_style(&mut self, style: AxisStyle) -> bool {
        if style == self.axis {
            return false;
        }
        self.axis = style;
        self.sync_grid();
        true
    }

    /// The axis cross's current style.
    pub fn axis_style(&self) -> &AxisStyle {
        &self.axis
    }

    /// Set the world grid's minor and major steps (mm). Invalid pairs (non-positive, or
    /// a major below the minor) are ignored. Returns whether the grid changed.
    pub fn set_grid_steps(&mut self, minor: f64, major: f64) -> bool {
        if !(minor.is_finite() && minor > 0.0 && major.is_finite() && major > 0.0)
            || major < minor - 1e-9
        {
            return false;
        }
        if (self.grid_minor - minor).abs() < 1e-12 && (self.grid_major - major).abs() < 1e-12 {
            return false;
        }
        self.grid_minor = minor;
        self.grid_major = major;
        self.recompile();
        true
    }

    /// The world grid's `(minor, major)` steps, in millimetres.
    ///
    /// These are the **configured** pair. With adaptive spacing the drawn step is derived
    /// from the plane's extent instead; the request's step is what a plane with no extent
    /// (an empty scene, a very small model) falls back to.
    pub fn grid_steps(&self) -> (f64, f64) {
        (self.grid_minor, self.grid_major)
    }

    /// Whether grid spacing follows the plane's extent (`FerroCAD.Grid.adaptive`).
    ///
    /// Returns whether the grid changed. This is a step policy, so only the grid layers
    /// are rebuilt; the scene queue is untouched.
    pub fn set_grid_adaptive(&mut self, adaptive: bool) -> bool {
        if self.grid_adaptive == adaptive {
            return false;
        }
        self.grid_adaptive = adaptive;
        self.sync_grid();
        true
    }

    /// Whether grid spacing is adaptive.
    pub fn grid_adaptive(&self) -> bool {
        self.grid_adaptive
    }

    /// Set the grid's stroke: the minor level's form and the two line widths, in device
    /// pixels. Returns whether the grid changed.
    pub fn set_grid_stroke(
        &mut self,
        minor_style: grid::MinorStyle,
        major_width: f64,
        minor_width: f64,
    ) -> bool {
        if !(major_width.is_finite() && minor_width.is_finite()) {
            return false;
        }
        let major_width = major_width.clamp(grid::MIN_STROKE_PIXELS, grid::MAX_STROKE_PIXELS);
        let minor_width = minor_width.clamp(grid::MIN_STROKE_PIXELS, grid::MAX_STROKE_PIXELS);
        if self.grid_minor_style == minor_style
            && (self.grid_major_width - major_width).abs() < 1e-9
            && (self.grid_minor_width - minor_width).abs() < 1e-9
        {
            return false;
        }
        self.grid_minor_style = minor_style;
        self.grid_major_width = major_width;
        self.grid_minor_width = minor_width;
        self.sync_grid();
        true
    }

    /// The grid's stroke: `(minor_style, major_width_px, minor_width_px)`.
    pub fn grid_stroke(&self) -> (grid::MinorStyle, f64, f64) {
        (
            self.grid_minor_style,
            self.grid_major_width,
            self.grid_minor_width,
        )
    }

    /// The host's step policy, as the grid, the Coin frame and the snap context read it.
    fn grid_policy(&self) -> GridPolicy {
        GridPolicy {
            minor: self.grid_minor,
            major: self.grid_major,
            adaptive: self.grid_adaptive,
            minor_style: self.grid_minor_style,
            major_width: self.grid_major_width,
            minor_width: self.grid_minor_width,
            alpha: self.grid_alpha,
        }
    }

    /// Fix the world grid's extent (mm), or return to the camera-derived radius with
    /// `None`. A non-positive radius is ignored.
    pub fn set_grid_radius(&mut self, radius: Option<f64>) -> bool {
        if radius.is_some_and(|radius| !(radius.is_finite() && radius > 0.0)) {
            return false;
        }
        if self.grid_radius == radius {
            return false;
        }
        self.grid_radius = radius;
        self.recompile();
        true
    }

    /// The fixed world-grid extent, or `None` when it follows the camera.
    pub fn grid_radius(&self) -> Option<f64> {
        self.grid_radius
    }

    /// Set the world grid's ink (linear RGBA). A non-finite or out-of-range component
    /// is ignored. Returns whether the grid changed.
    pub fn set_grid_color(&mut self, color: [f32; 4]) -> bool {
        if !color
            .iter()
            .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
        {
            return false;
        }
        if self.grid_color == color {
            return false;
        }
        self.grid_color = color;
        self.recompile();
        true
    }

    /// The world grid's linear ink.
    pub fn grid_color(&self) -> [f32; 4] {
        self.grid_color
    }

    /// Set a multiplier over the grid tokens' alphas. Both the world level and a
    /// workplane's own grid scale by it, so the workplane keeps its `1:2`
    /// minor:major ratio. A non-finite or out-of-range value is ignored. Returns
    /// whether the grid changed.
    pub fn set_grid_alpha(&mut self, alpha: f32) -> bool {
        if !(alpha.is_finite() && (0.0..=1.0).contains(&alpha)) {
            return false;
        }
        if (self.grid_alpha - alpha).abs() < f32::EPSILON {
            return false;
        }
        self.grid_alpha = alpha;
        self.recompile();
        true
    }

    /// The multiplier over the grid tokens' alphas.
    pub fn grid_alpha(&self) -> f32 {
        self.grid_alpha
    }

    /// Adopt a scene look: which preset's tokens the canvas and ink follow, where the
    /// key light comes from, whether the facets split, and whether document shapes keep
    /// their occluded wire pass.
    ///
    /// Session state, like [`set_grid`](Self::set_grid): it rebuilds the compiled scene
    /// (the ghost gate is a compile-time decision) and never touches the document.
    /// Returns whether anything changed.
    pub fn set_scene_style(&mut self, style: SceneStyle) -> bool {
        if style == self.scene_style {
            return false;
        }
        self.scene_style = style;
        self.recompile();
        true
    }

    /// The viewport's active scene look.
    pub fn scene_style(&self) -> SceneStyle {
        self.scene_style
    }

    /// Whether the authored (shader) grid replaces the native ground
    /// (`ViewState.grid_overlay`).
    pub fn grid_overlay(&self) -> bool {
        self.grid_overlay
    }

    /// Select the authored grid: when `enabled`, the native ground (dots and lines) is
    /// hidden on every plane — the world ground and a bound workplane alike — while the
    /// triad, the workplane frame and the origin node are unaffected. Returns whether the
    /// flag changed.
    ///
    /// The flag does **not** gate the program packets. They are held in
    /// [`program_queue`](Self::program_queue) and drawn whenever non-empty — a
    /// registered overlay is visible without a second opt-in — and are never picked.
    pub fn set_grid_overlay(&mut self, enabled: bool) -> bool {
        if self.grid_overlay == enabled {
            return false;
        }
        self.grid_overlay = enabled;
        self.recompile();
        true
    }

    /// The candidate face a click would bind, when the hover preview is live.
    ///
    /// One predicate for both halves of the preview: the native hover layer
    /// ([`sync_grid`](Self::sync_grid)) and the provider replay
    /// ([`preview_workplane`](Self::preview_workplane)). The preview is the Tier 1
    /// auto-workplane hint, so it needs an open creation tool, the default plane still
    /// active (once a tool binds a face the plane is no longer the default), a face the
    /// pointer has rested on past [`FACE_DWELL`], and a plane that is not already active.
    /// While it is up it is drawn **in addition** to the plane in force: a hint may not
    /// take a grid away.
    fn hover_candidate(&self) -> Option<FaceFrame> {
        self.hover_face
            .as_ref()
            .filter(|_| {
                self.grid_enabled && self.tool.is_some() && self.active_workplane.is_default()
            })
            .filter(|face| face.since.elapsed() >= FACE_DWELL)
            .filter(|face| self.active_workplane.plane.kind != face.frame.plane.kind)
            .map(|face| face.frame.clone())
    }

    /// The candidate plane the hover preview is drawing, as the program grid's frame.
    ///
    /// It derives the frame through the same [`ActiveWorkplane::view_workplane`] the
    /// click will use, so the steps, patch radius, ink and stroke are the ones the
    /// provider draws once the face is bound. A second `ViewSpec`, encoded **after** the
    /// pass on the plane in force, replays [`grid_program_queue`](Self::grid_program_queue)
    /// with this frame, so the preview and the bound plane are the same renderer as well as
    /// the same lattice — and the current plane keeps its grid while the hint is up.
    ///
    /// Scheduled by [`refresh_with`](Self::refresh_with) at draw time: a provider never
    /// names a plane, so the hover frame stays private to the viewport.
    fn preview_workplane(&self) -> Option<WorkplaneFrame> {
        let frame = self.hover_candidate()?;
        Some(ActiveWorkplane::of(&frame).view_workplane(
            &self.camera,
            self.grid_policy(),
            self.grid_radius,
        ))
    }

    /// Rebuild the reference geometry for the current camera: the effective steps
    /// (screen-space culling), the radius, and the screen-facing triads.
    ///
    /// Three layers can contribute: the world layer, the active workplane and a hovered
    /// face (each when present). `App_ToggleGrid` owns the ground fields, the axis-cross
    /// flag owns the triads and the origin node, so they can be shown independently.
    /// There is **one locked grid**: while a non-default plane is active the world ground
    /// is not drawn at all (the active layer replaces it), and only the world **triad**
    /// recedes to [`grid::WORLD_TRIAD_DIM`] so the global origin stays locatable.
    ///
    /// A **hover** is not a lock. The preview patch is drawn *in addition* to the active
    /// grid, which keeps its ink: hovering a face is a hint about what a click would bind,
    /// and a hint must not take the grid the user is already working on off the screen —
    /// the plane comes back the moment the pointer moves, so displacing it flickered.
    /// Hovering never previews while a plane is bound ([`hover_candidate`](Self::hover_candidate)),
    /// so there is at most one preview and it never competes with a locked plane.
    /// When the shader
    /// grid overlay is on, the **world ground** is hidden (two coplanar line grids
    /// z-fight); the triad, the workplane's own grid and the origin node stay, and the
    /// hover preview's ground is drawn by the provider on the candidate plane
    /// ([`preview_workplane`](Self::preview_workplane)), leaving only its triad native.
    /// The packets go to their own queue ([`grid_queue`](Self::grid_queue)) so nothing
    /// here is ever picked.
    ///
    /// The native cross is `axis.enabled && !axis.overlay`: an authored (Coin)
    /// backend claims the axis with `view.axis.overlay`, which hides the native triad,
    /// origin node and labels without touching the grid or the user's switch.
    fn sync_grid(&mut self) {
        self.grid_queue = RenderQueue::default();
        self.refresh_hover_face();

        let grid_on = self.grid_enabled;
        // The Coin backend claims the axis with `view.axis.overlay`; the native triad,
        // origin node and labels step aside while the claim stands.
        let cross = self.axis.enabled && !self.axis.overlay;
        let active = self.active_workplane.clone();
        // The default world `XY` plane is drawn by the world layer; only a non-default
        // plane gets a layer of its own (and hides the coplanar world ground).
        let local = !active.is_default();
        // Do not preview the face that is already active, and do not preview at all unless a
        // click could act on it: the preview is the Tier 1 auto-workplane hint, so it needs
        // an open creation tool **and** the default plane (once a tool binds a face, the
        // plane is no longer the default and the preview stops). Idle hovering only reports
        // the face; it never adds a second grid.
        let hover = self.hover_candidate();

        let world_plane = Workplane::world();
        // `Inspection` brightens the **major** level only, so a glare-lit screen keeps a
        // readable lattice without turning the minor dots into noise.
        let major_scale = self.scene_style.tokens().grid_major_alpha_scale;
        let policy = self.grid_policy();
        let world_radius = ground_radius(&self.camera, self.grid_radius);
        let (minor, major) = plane_steps(None, world_radius, policy);
        let (minor, major) = drawn_steps(&self.camera, &world_plane, minor, major, policy);
        let world_spec = GridSpec {
            workplane: world_plane,
            minor,
            major,
            radius: world_radius,
        };
        // The world style is the ground ink at its own strength. A **hover preview is not**
        // **a lock**: it is a hint drawn on top, so it neither hides the world ground nor
        // dims it — moving the pointer must not change the grid the user is working on. A
        // bound plane does replace the ground (see `world` below).
        let mut world_style = with_stroke(
            level_style(None),
            &self.camera,
            &world_spec.workplane,
            policy,
        );
        world_style.color = self.grid_color;
        world_style.minor_alpha *= self.grid_alpha * grid::grazing(&self.camera, &world_spec.workplane);
        world_style.major_alpha *=
            self.grid_alpha * grid::grazing(&self.camera, &world_spec.workplane) * major_scale;
        world_style = with_resolution(
            world_style,
            &self.camera,
            &world_spec.workplane,
            world_spec.minor,
            world_spec.major,
        );
        // The world triad uses the same style as a local one, receding when a local frame
        // is in play — a bound plane, or the face a click would bind — so the plane's own
        // cross is the only full-strength one (§8.1). The world **ground** is a different
        // matter: it is not drawn at all under a bound plane (see `world` below), and a
        // hover preview leaves it exactly as it is — the grid the user is placing on must
        // not change because the pointer crossed a face.
        let mut world_axis = self.axis.clone();
        if local || hover.is_some() {
            world_axis = world_axis.scaled_opacity(grid::WORLD_TRIAD_DIM);
        }
        if local {
            world_style.dim = grid::WORLD_DIM;
        }
        let active_layer = (local && (grid_on || cross)).then(|| {
            let (spec, style) = active_grid(
                &self.camera,
                &active.plane,
                policy,
                self.grid_color,
                self.grid_alpha,
                active.extent,
                world_radius,
            );
            let mut style = with_grazing(style, &self.camera, &active.plane);
            style.major_alpha *= major_scale;
            (spec, style, grid_on)
        });
        let hover_layer = hover.as_ref().map(|frame| {
            let (spec, style) = local_grid(&self.camera, frame, policy);
            let mut style = with_grazing(
                with_grid_ink(style, self.grid_color, self.grid_alpha),
                &self.camera,
                &frame.plane,
            );
            style.major_alpha *= major_scale;
            (spec, style)
        });
        // The origin node sits on the active workplane (the world origin at the default).
        let origin_plane = active.plane.clone();
        let bloomed = self.origin_bloomed();
        let origin_bias = if local { WIRE_DEPTH_BIAS } else { 0.0 };

        let world = LayerSpec {
            spec: &world_spec,
            style: &world_style,
            axis: &world_axis,
            // One **locked** grid: a non-default active plane *is* the grid, so the world
            // ground steps aside for it rather than stacking a second, dimmer lattice
            // under it. A hover preview is not a lock — it is drawn in addition, so the
            // ambient ground stays exactly as it is while the pointer rests on a face.
            ground: grid_on && !self.grid_overlay && !local,
            triad: cross,
        };
        let active = active_layer
            .as_ref()
            .map(|(spec, style, ground)| LayerSpec {
                spec,
                style,
                axis: &self.axis,
                // The authored grid replaces the native ground on **every** plane, not
                // only the world one: a bound plane is still the grid. The triad and the
                // origin node stay, so the frame is still readable under the overlay.
                ground: *ground && !self.grid_overlay,
                triad: cross,
            });
        let hover = hover_layer.as_ref().map(|(spec, style)| LayerSpec {
            spec,
            style,
            axis: &self.axis,
            // The ground yields to the provider while the authored grid is on: the
            // preview patch is drawn on the candidate plane by the same shader, in its own
            // `ViewSpec`. Only the triad stays native here.
            ground: !self.grid_overlay,
            triad: cross,
        });

        let mesh = &mut self.grid;
        mesh.sync(&self.camera, world, active, hover);
        mesh.sync_origin(
            &origin_plane,
            &self.camera,
            bloomed,
            origin_bias,
            cross && self.axis.origin,
        );
        mesh.emit(&mut self.grid_queue);
    }

    /// The planar face under `hit`, resolved to a frame, when the hit is a planar part.
    fn face_frame_at(&self, hit: &Hit) -> Option<FaceFrame> {
        self.face_frame_for(hit.id.0, hit.part)
    }

    /// Item `entity`'s part `part`, resolved to a frame when that part is planar.
    fn face_frame_for(&self, entity: u32, part: u32) -> Option<FaceFrame> {
        let item = self
            .stage
            .items()
            .iter()
            .find(|item| item.entity_id() == entity)?;
        let name = item.part_name(part)?;
        FaceFrame::resolve(
            entity,
            name,
            item.positions(),
            item.triangles(),
            item.parts(),
            part,
        )
    }

    /// Resolve the face under the pointer into a [`FaceFrame`], keeping the dwell timer
    /// across frames unless the face (or its geometry) actually changed.
    fn refresh_hover_face(&mut self) {
        let key = self.hover.map(|id| (id.0, self.hovered_part.unwrap_or(0)));
        let item = key.and_then(|(entity, _)| {
            self.stage
                .items()
                .iter()
                .find(|item| item.entity_id() == entity)
        });
        let generation = item.map(|item| item.generation());
        let same = match key {
            Some(key) => self.hover_face.as_ref().is_some_and(|face| {
                (face.entity, face.part) == key && Some(face.generation) == generation
            }),
            None => self.hover_face.is_none(),
        };
        if same {
            return;
        }

        let since = match (&key, &self.hover_face) {
            (Some(key), Some(face)) if (face.entity, face.part) == *key => face.since,
            _ => Instant::now(),
        };
        self.hover_face = key.and_then(|(entity, part)| {
            let item = item?;
            let frame = self.face_frame_for(entity, part)?;
            Some(FaceHover {
                entity,
                part,
                generation: item.generation(),
                frame,
                since,
            })
        });
    }

    /// The active local workplane and its grid extent, if one is active.
    pub fn active_workplane(&self) -> &ActiveWorkplane {
        &self.active_workplane
    }

    /// Set the active plane directly — the world `XY` plane, a standard `XZ`/`YZ`, a
    /// resolved face, or a custom frame. Returns whether the active plane changed.
    ///
    /// This is the **only** way to change the plane, and there is no "no plane": the type
    /// has no absence, so a caller cannot silently mean the default by passing nothing. A
    /// reset is [`ActiveWorkplane::world`], which is the same call as any other binding
    /// (`clear_workplane` is that, spelled for the `Esc` path).
    pub fn set_active_workplane(&mut self, plane: ActiveWorkplane) -> bool {
        if self.active_workplane == plane {
            return false;
        }
        self.active_workplane = plane;
        self.hover_face = None;
        self.recompile();
        true
    }

    /// Activate the face under the pointer, if one resolved. Returns whether a workplane
    /// became active.
    pub fn activate_hovered_workplane(&mut self) -> bool {
        self.refresh_hover_face();
        let Some(frame) = self.hover_face.as_ref().map(|face| face.frame.clone()) else {
            return false;
        };
        self.set_active_workplane(ActiveWorkplane::of(&frame))
    }

    /// Activate one of the three world-standard axis planes (`XY`, `XZ`, `YZ`).
    /// Returns whether the active plane changed.
    pub fn set_standard_plane(&mut self, plane: ferrocad_stage::StandardPlane) -> bool {
        self.set_active_workplane(ActiveWorkplane::standard(plane))
    }

    /// Activate an **explicit frame**: `origin` plus the in-plane axes `u` and `v` (the
    /// normal is their cross product), labelled `Custom`. Returns whether the plane
    /// changed; a degenerate frame (a zero axis, or parallel axes) is refused and leaves
    /// the active plane alone.
    ///
    /// This is the seam behind the `"set"` workplane request and any picking tool that
    /// resolves three points: the caller owns the math, the viewport owns the state.
    pub fn set_workplane_frame(
        &mut self,
        origin: Vector3,
        u: Vector3,
        v: Vector3,
    ) -> bool {
        let Some(frame) = Workplane::new(origin, u, v, ferrocad_stage::WorkplaneKind::Custom)
        else {
            return false;
        };
        self.set_active_workplane(ActiveWorkplane::custom(frame, "Custom"))
    }

    /// Shift the **active plane** along its own normal by `delta` mm — the `Offset
    /// Workplane…` action. The plane keeps its name and orientation; the label gains the
    /// offset (`XY +25`) so the pill says where the grid actually is. Returns whether
    /// the plane changed.
    pub fn offset_workplane(&mut self, delta: f64) -> bool {
        if !delta.is_finite() || delta == 0.0 {
            return false;
        }
        let mut next = self.active_workplane.clone();
        next.plane.origin = next.plane.origin.add(&next.plane.n.scale(delta));
        next.offset += delta;
        self.set_active_workplane(next)
    }

    /// Adopt the camera's **view plane**: `u` is screen-right, `v` is screen-up, and the
    /// normal points at the viewer, through the point the camera looks at. Returns
    /// whether the active plane changed.
    ///
    /// This is the plane a 2D sketch drawn “on the screen” lives on, so it is only as
    /// stable as the camera; `Set WP` from a face is the durable way in.
    pub fn set_view_plane(&mut self) -> bool {
        let m = &self.camera.view.m;
        // The view matrix stores the screen basis in its rows (row-major, translation in
        // the fourth column): `right`, `up` and `toward the viewer`.
        let right = Vector3::new(m[0], m[1], m[2]);
        let up = Vector3::new(m[4], m[5], m[6]);
        let toward_viewer = Vector3::new(m[8], m[9], m[10]);
        let eye = camera_position(&self.camera.view);
        // The camera orbits a pivot on its own view axis; put the plane through it so a
        // panned or zoomed view still sketches where the user is looking.
        let origin = eye.sub(&toward_viewer.scale(self.camera.eye_distance()));
        let Some(frame) =
            ferrocad_stage::Workplane::new(origin, right, up, ferrocad_stage::WorkplaneKind::Custom)
        else {
            return false;
        };
        self.set_active_workplane(ActiveWorkplane::custom(frame, "View"))
    }

    /// Activate `entity`'s named element (`"Face6"`) as the workplane, when that element
    /// is a planar face. Returns whether a workplane became active.
    ///
    /// This is the explicit path (“Set from Selection”): the frame comes from the face's
    /// own centroid and normal, not from where the pointer happened to click.
    pub fn set_workplane_from_element(&mut self, entity: u32, element: Option<&str>) -> bool {
        let Some(element) = element else {
            return false;
        };
        let Some(part) = self
            .stage
            .items()
            .iter()
            .find(|item| item.entity_id() == entity)
            .and_then(|item| item.part_names().iter().position(|name| name == element))
        else {
            return false;
        };
        let Some(frame) = self.face_frame_for(entity, part as u32) else {
            return false;
        };
        self.set_active_workplane(ActiveWorkplane::of(&frame))
    }

    /// Reset the active workplane to the world `XY` plane. Returns whether it was
    /// anything else (resetting at the default is a no-op).
    pub fn clear_workplane(&mut self) -> bool {
        self.set_active_workplane(ActiveWorkplane::world())
    }

    /// Orient the camera down the active workplane's normal, with the plane's `V` axis
    /// up (the `View → Workplane` command, G5). The camera keeps its eye distance and
    /// animates there. Returns whether a workplane is active.
    pub fn view_workplane(&mut self) -> bool {
        // There is always an active plane: at the default this looks down world `-Z`,
        // which is the top view.
        let plane = &self.active_workplane.plane;
        let n = plane.n;
        // Roll-free: the screen up is the world vertical (`+Z`, the axis the navicube
        // canonicalises on) projected into the plane. Looking down a face whose normal is
        // nearly the world vertical has no such up, so fall back to the plane's own `V`.
        // A rolled camera could not be represented by the navicube.
        let world_up = Vector3::new(0.0, 0.0, 1.0);
        let mut up = world_up.sub(&n.scale(world_up.dot(&n)));
        if up.length() < 1e-6 {
            up = plane.v.sub(&n.scale(plane.v.dot(&n)));
        }
        if up.length() < 1e-6 {
            up = plane.u;
        }
        let up = up.normalize();
        let right = up.cross(&n).normalize();
        // The view basis: `right`, `up`, and `N` toward the eye (view-space +Z).
        let view = Matrix4 {
            m: [
                right.x, right.y, right.z, 0.0, up.x, up.y, up.z, 0.0, n.x, n.y, n.z, 0.0, 0.0,
                0.0, 0.0, 1.0,
            ],
        };
        let target = Rotation::from_matrix(&view);
        self.snap = Some(SnapAnimation::to(
            target,
            &self.camera,
            Duration::from_millis(220),
        ));
        true
    }

    /// The triad's axis tags (`X`/`Y`/`Z` for the world, `U`/`V`/`N` for a workplane),
    /// projected at the stem tips. Empty while the axis cross (or its labels) is off, or
    /// while an authored backend owns the axis (`overlay`).
    fn axis_labels(&self) -> Vec<AxisLabel> {
        if !self.axis.enabled || self.axis.overlay || !self.axis.labels {
            return Vec::new();
        }
        let (plane, letters) = if self.active_workplane.is_default() {
            (Workplane::world(), ['X', 'Y', 'Z'])
        } else {
            (self.active_workplane.plane.clone(), ['U', 'V', 'N'])
        };
        let colors = self.axis.colors.map(packed_srgb);
        let alpha = (self.axis.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        // A face-bound plane shows the in-plane `U`/`V` bracket only, matching the stems
        // drawn by the grid layer; the `N` letter would label a stem that is not there.
        let in_plane = matches!(
            self.active_workplane.plane.kind,
            ferrocad_stage::WorkplaneKind::Face { .. }
        );
        let axes: &[Vector3] = if in_plane {
            &[plane.u, plane.v]
        } else {
            &[plane.u, plane.v, plane.n]
        };
        // A hair beyond the ribbon tip, so the glyph does not sit on the stem.
        let length = scale_for(&self.camera, plane.origin, self.axis.length * 1.08);
        axes.iter()
            .zip(letters)
            .zip(colors)
            .filter_map(|((axis, text), color)| {
                let tip = plane.origin.add(&axis.scale(length));
                let device = project_device(&self.camera, tip)?;
                Some(AxisLabel {
                    text,
                    position: self
                        .camera
                        .viewport
                        .to_logical([device[0].round() as i32, device[1].round() as i32]),
                    color,
                    alpha,
                })
            })
            .collect()
    }

    /// The plane a creation tool's pointer lands on, and whether its own pick names the
    /// point.
    ///
    /// The first press of a creation tool **binds** the planar face under it (tier 1), and
    /// that face's grid blooms before the click, so the snap must already be on the face's
    /// grid — otherwise the ghost and the click land on the session plane under a grid that
    /// says otherwise. A face plane is where the drawing happens, so its grid is the
    /// placement and a pick only chooses the plane; the world plane is a reference, so a
    /// pick over a body still names the point there (and the click binds that face).
    fn placement_context(&self, hit: Option<&Hit>) -> (SnapContext, bool) {
        if let Some(frame) = self.binding_frame(hit) {
            return (self.face_snap_context(&frame), true);
        }
        let context = self.snap_context();
        let face = matches!(
            context.workplane.kind,
            ferrocad_stage::WorkplaneKind::Face { .. }
        );
        let grid_wins = face && context.minor > 0.0;
        (context, grid_wins)
    }

    /// The face a creation tool's first press would bind to the session plane.
    fn binding_frame(&self, hit: Option<&Hit>) -> Option<FaceFrame> {
        if !self.active_workplane.is_default() {
            return None;
        }
        let tool = self.tool.as_ref()?;
        if tool.status().points > 0 || tool.picks_workplane() {
            return None;
        }
        self.face_frame_at(hit?)
    }

    /// A face's snapping context: the same steps and the same screen-density promotion as
    /// the patch the layer draws on it (`local_grid`).
    fn face_snap_context(&self, frame: &FaceFrame) -> SnapContext {
        let policy = self.grid_policy();
        let (minor, major) = plane_steps(Some(frame.radius), 0.0, policy);
        let (minor, major) = drawn_steps(&self.camera, &frame.plane, minor, major, policy);
        SnapContext {
            workplane: frame.plane.clone(),
            minor,
            major,
        }
    }

    /// The snapping context: the active workplane and the steps to round a point to.
    ///
    /// Grid snapping is what makes a click land on a **drawn** line, so the steps follow
    /// the grid the plane's layer draws: the default plane follows the ground grid, a
    /// bound plane the patch it draws. A zero step means "the plane, unsnapped" — the
    /// grid is hidden, or no step is configured — and the plane is still a placement
    /// surface, so a creation tool keeps working with nothing to snap to.
    fn snap_context(&self) -> SnapContext {
        let policy = self.grid_policy();
        let radius = ground_radius(&self.camera, self.grid_radius);
        let workplane = self.active_workplane.plane.clone();
        // The same screen-density promotion the layer itself applies, so a snap lands on a
        // line the grid really drew rather than on a level the camera culled.
        let drawn = |minor: f64, major: f64| {
            drawn_steps(&self.camera, &workplane, minor, major, policy)
        };
        let (minor, major) = if self.active_workplane.is_default() {
            match self.snap_grid {
                // An explicit step is the pitch the caller asked for: never re-spaced.
                Some(minor) => (minor, minor * 10.0),
                // Snapping follows the grid you can see; with it hidden there is nothing to
                // snap to, so the plane point stays unsnapped.
                None if !self.grid_enabled => (0.0, 0.0),
                None => {
                    let (minor, major) = plane_steps(None, radius, policy);
                    drawn(minor, major)
                }
            }
        } else {
            let (minor, major) = plane_steps(self.active_workplane.extent, radius, policy);
            drawn(minor, major)
        };
        SnapContext {
            workplane,
            minor,
            major,
        }
    }

    /// Whether a hovered face's grid is still waiting out [`FACE_DWELL`]. The renderer
    /// requests frames while this holds, so the bloom arrives without pointer motion.
    fn face_dwell_pending(&self) -> bool {
        // Only the tool-scoped bloom waits out a dwell, so idle hovering must not ask for
        // frames: nothing is going to appear.
        let bloom_pending = self.tool.is_some() && self.active_workplane.is_default();
        bloom_pending
            && self
                .hover_face
                .as_ref()
                .is_some_and(|face| face.since.elapsed() < FACE_DWELL)
    }

    /// The candidates the pointer may snap to: the hovered item's topological vertices
    /// and edge midpoints, its face centre, and the workplane origin. Ordered from most
    /// to least specific, which breaks ties in [`nearest_feature`].
    ///
    /// The item comes from the **current** hit rather than the stored hover: a tool is
    /// dispatched before the hover state is published, and must still snap.
    fn snap_candidates(&self, hit: Option<&Hit>) -> Vec<SnapCandidate> {
        let mut candidates = Vec::new();
        let item = hit.and_then(|hit| {
            self.stage
                .items()
                .iter()
                .find(|item| item.entity_id() == hit.id.0)
        });
        if let (Some(hit), Some(item)) = (hit, item) {
            let positions = item.positions();
            let at = |index: u32| {
                positions.get(index as usize).map(|position| {
                    Vector3::new(
                        f64::from(position[0]),
                        f64::from(position[1]),
                        f64::from(position[2]),
                    )
                })
            };
            for index in item.vertices() {
                if let Some(point) = at(*index) {
                    candidates.push(SnapCandidate {
                        point,
                        kind: SnapKind::Vertex,
                    });
                }
            }
            if item.edges().len() <= 2 * MAX_EDGE_CANDIDATES {
                for pair in item.edges().chunks_exact(2) {
                    if let (Some(a), Some(b)) = (at(pair[0]), at(pair[1])) {
                        candidates.push(SnapCandidate {
                            point: a.add(&b).scale(0.5),
                            kind: SnapKind::EdgeMid,
                        });
                    }
                }
            }
            if let Some(name) = item.part_name(hit.part) {
                if let Some(frame) = FaceFrame::resolve(
                    hit.id.0,
                    name,
                    item.positions(),
                    item.triangles(),
                    item.parts(),
                    hit.part,
                ) {
                    candidates.push(SnapCandidate {
                        point: frame.plane.origin,
                        kind: SnapKind::Centre,
                    });
                }
            }
        }
        let origin = self.active_workplane.plane.origin;
        candidates.push(SnapCandidate {
            point: origin,
            kind: SnapKind::Origin,
        });
        candidates
    }

    /// Record (or clear) the snap a tool is working from, restarting the aurora's flash
    /// only when the snapped point actually changed.
    fn set_snap_feedback(&mut self, snap: Option<ferrocad_stage::Snap>, plane: Option<Workplane>) {
        let same = match (&self.snap_feedback, &snap) {
            (Some(current), Some(next)) => {
                current.snap.point == next.point && current.snap.kind == next.kind
            }
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.snap_feedback = snap.map(|snap| SnapFeedback {
            snap,
            plane,
            since: Instant::now(),
        });
        self.rebuild_feedback();
    }

    /// Rebuild the feedback overlay: the aurora at the snap, and (for a grid snap) the
    /// dashed rays to the workplane's axes.
    fn rebuild_feedback(&mut self) {
        let Some(feedback) = self.snap_feedback.as_ref().map(|feedback| {
            (
                Vector3::new(
                    f64::from(feedback.snap.point[0]),
                    f64::from(feedback.snap.point[1]),
                    f64::from(feedback.snap.point[2]),
                ),
                feedback::aurora_alpha(feedback.since.elapsed()),
                feedback.snap.kind,
                feedback.snap.local,
                feedback.plane.clone(),
            )
        }) else {
            self.feedback_queue = RenderQueue::default();
            return;
        };
        let (point, alpha, kind, local, plane) = feedback;
        self.feedback_meshes.generation = Generation(self.feedback_meshes.generation.0 + 1);
        let generation = self.feedback_meshes.generation;

        let mut queue = RenderQueue::default();
        let (vertices, indices) = feedback::aurora(point, &self.camera, alpha);
        queue.packets.push(feedback_packet(
            self.feedback_meshes.aurora,
            generation,
            Topology::Triangles,
            vertices,
            indices,
        ));
        // The rays only make sense for a point that lies **on** the plane, which a grid
        // snap does by construction.
        if kind == SnapKind::Grid {
            if let (Some(plane), Some(local)) = (plane.as_ref(), local) {
                let vertices = feedback::rays(plane, local, &self.camera);
                let indices = (0..vertices.len() as u32).collect();
                queue.packets.push(feedback_packet(
                    self.feedback_meshes.rays,
                    generation,
                    Topology::Lines,
                    vertices,
                    indices,
                ));
            }
        }
        self.feedback_queue = queue;
    }

    /// Rebuild the session's measuring tape.
    ///
    /// The dash, tick and ring sizes are screen-invariant, so this runs each paint (a
    /// handful of line vertices, like the feedback overlay).
    fn rebuild_tape_queue(&mut self) {
        let Some(tape) = self.tape.filter(|tape| tape.is_visible()) else {
            self.tape_queue = RenderQueue::default();
            return;
        };
        let geometry = ferrocad_stage::measure_tape::build(&tape, &self.camera);
        if geometry.is_empty() {
            self.tape_queue = RenderQueue::default();
            return;
        }
        self.tape_meshes.generation = Generation(self.tape_meshes.generation.0 + 1);
        let generation = self.tape_meshes.generation;
        let mut queue = RenderQueue::default();
        let mut push = |mesh, vertices: Vec<Vertex>| {
            if vertices.is_empty() {
                return;
            }
            let indices = (0..vertices.len() as u32).collect();
            queue.packets.push(tape_packet(
                mesh,
                generation,
                Topology::Lines,
                vertices,
                indices,
            ));
        };
        push(self.tape_meshes.ring, geometry.ring);
        push(self.tape_meshes.legs, geometry.legs);
        push(self.tape_meshes.ticks, geometry.ticks);
        self.tape_queue = queue;
    }

    /// Rebuild the rotate session's protractor.
    ///
    /// Like the tape, the dash/tick sizes depend on the camera, so this runs each paint.
    /// The fan is a triangle packet; the spokes and detents are line packets.
    fn rebuild_protractor_queue(&mut self) {
        if self.protractor.is_empty() {
            self.protractor_queue = RenderQueue::default();
            return;
        }
        // The stored sweeps carry the radius from when they were published. The ring is
        // screen-invariant and its world radius follows the camera, so use the current
        // scale or a zoom would leave the fan bigger/smaller than the ring.
        let sweeps: Vec<RingSweep> = {
            let radius = self.gizmo().map(TransformGizmo::scale).filter(|r| *r > 0.0);
            self.protractor
                .iter()
                .map(|sweep| match radius {
                    Some(radius) => RingSweep { radius, ..*sweep },
                    None => *sweep,
                })
                .collect()
        };
        let geometry = ferrocad_stage::protractor::build(&sweeps, &self.camera);
        if geometry.is_empty() {
            self.protractor_queue = RenderQueue::default();
            return;
        }
        self.protractor_meshes.generation =
            Generation(self.protractor_meshes.generation.0 + 1);
        let generation = self.protractor_meshes.generation;
        let mut queue = RenderQueue::default();
        let mut push = |mesh, topology, vertices: Vec<Vertex>| {
            if vertices.is_empty() {
                return;
            }
            let indices = (0..vertices.len() as u32).collect();
            queue.packets.push(tape_packet(
                mesh, generation, topology, vertices, indices,
            ));
        };
        push(
            self.protractor_meshes.fan,
            Topology::Triangles,
            geometry.fan,
        );
        push(
            self.protractor_meshes.spokes,
            Topology::Lines,
            geometry.spokes,
        );
        push(
            self.protractor_meshes.ticks,
            Topology::Lines,
            geometry.ticks,
        );
        self.protractor_queue = queue;
    }

    /// Whether the aurora is still in its acquisition flash (the renderer keeps asking
    /// for frames until it settles).
    fn feedback_flash_pending(&self) -> bool {
        self.snap_feedback
            .as_ref()
            .is_some_and(|feedback| feedback.since.elapsed() < feedback::FLASH)
    }

    /// The local `(u, v)` of the tool's current snap, for the host and the dimension
    /// pill. `None` when no tool is snapping or no workplane is known.
    pub fn snap_local(&self) -> Option<[f64; 2]> {
        self.snap_feedback
            .as_ref()
            .and_then(|feedback| feedback.snap.local)
    }

    /// What the tool's pointer snapped to, if anything.
    pub fn snap_kind(&self) -> Option<SnapKind> {
        self.snap_feedback
            .as_ref()
            .map(|feedback| feedback.snap.kind)
    }

    /// The logical anchor of the snap's dimension pill: the snapped point, projected.
    fn snap_pill_anchor(&self) -> Option<[f32; 2]> {
        let feedback = self.snap_feedback.as_ref()?;
        let point = Vector3::new(
            f64::from(feedback.snap.point[0]),
            f64::from(feedback.snap.point[1]),
            f64::from(feedback.snap.point[2]),
        );
        let device = project_device(&self.camera, point)?;
        Some(
            self.camera
                .viewport
                .to_logical([device[0].round() as i32, device[1].round() as i32]),
        )
    }

    /// Whether the pointer is within the origin node's proximity radius (G4).
    fn origin_bloomed(&self) -> bool {
        let Some(device) = self.pointer else {
            return false;
        };
        let origin = self.active_workplane.plane.origin;
        project_device(&self.camera, origin).is_some_and(|projected| {
            (projected[0] - f64::from(device[0])).hypot(projected[1] - f64::from(device[1]))
                <= feedback::ORIGIN_PROXIMITY_PIXELS
        })
    }

    /// Whether the scene has changed since the last draw, so the image in hand is stale.
    ///
    /// The host does not need this to repaint (a `cx.notify()` does that); it is what the
    /// image path uses to decide whether that paint may skip the draw.
    pub fn scene_dirty(&self) -> bool {
        self.scene_dirty
    }

    /// Record that an input entry point changed the scene.
    ///
    /// The image path draws only when [`scene_dirty`](Self::scene_dirty) is set, because a
    /// paint the deferred readback asked for must not draw again (it would start another
    /// copy and spin). Marking it **where the change happens** is what keeps a change from
    /// being lost when it coalesces with such a poll: a click delivered while a readback was
    /// in flight produced one paint that was both, the poll rule skipped the draw, and the
    /// landed image ended the loop — so the click's frame appeared only on the next pointer
    /// event, one event behind.
    fn input_changed(&mut self, changed: bool) -> bool {
        if changed {
            self.scene_dirty = true;
        }
        changed
    }

    /// Report an input handler's change: mark the scene for a redraw, then repaint.
    ///
    /// A handler that only notifies is not enough on the image path — see
    /// [`input_changed`](Self::input_changed).
    fn changed(&mut self, cx: &mut Context<Self>)
    where
        V: 'static,
    {
        self.input_changed(true);
        cx.notify();
    }

    /// Step a running snap animation, applying the interpolated camera. Returns
    /// whether another frame is needed.
    fn step_snap(&mut self) -> bool {
        let Some(snap) = self.snap.as_ref() else {
            return false;
        };
        let view = snap.view_at(snap.elapsed());
        let done = snap.is_done();
        self.camera.view = view;
        // A snap animates the camera; it does not touch a vertex.
        self.camera_moved();
        if done {
            self.snap = None;
            false
        } else {
            true
        }
    }

    /// Draw the scene (and the navigation cube, when enabled) and read it back,
    /// refreshing the cached frame.
    /// Whether a drag owns the pointer right now.
    ///
    /// Every gesture that repaints per move goes through one of these, and `render` asks for
    /// the next frame while one is live: a move only schedules a paint if the window happens
    /// to take the notify, and a drag that waits for the next move looks like a stutter.
    fn drag_active(&self) -> bool {
        self.gizmos.dragging().is_some()
            || self.gizmo_origin_drag.is_some()
            || self.ring_drag.is_some()
            || self.navicube_drag.is_some()
            || self.orbit_drag.is_some()
            || self
                .manipulators
                .iter()
                .any(|manipulator| manipulator.is_dragging())
    }

    /// The test/headless entry point: a refresh that always draws.
    #[cfg(test)]
    fn refresh(&mut self) {
        self.refresh_with(true);
    }

    /// A refresh, optionally **without** drawing the scene.
    ///
    /// The image path's readback is deferred (S4.6/P6.2): while one is in flight the
    /// UI still needs the compile/sync half of a paint (the pick stage, the grid and
    /// the hover state follow it), but a second draw would only replace a target the
    /// outstanding copy is reading. A paint that was requested merely to collect the
    /// completed image therefore passes `draw = false`.
    fn refresh_with(&mut self, draw: bool) {
        if self.stage_dirty {
            let started = Instant::now();
            self.recompile();
            report_recompile_time(started.elapsed(), self.stage.len());
        }
        // The grid and axis cross follow the camera and the hovered face, none of which
        // marks the stage dirty. `sync_grid` is a key comparison when nothing changed.
        self.sync_grid();
        // The aurora's flash decays over 120 ms and the camera sets its size, so the
        // feedback is rebuilt per paint (a handful of vertices).
        self.rebuild_feedback();
        self.rebuild_tape_queue();
        self.rebuild_protractor_queue();
        if let Some(cube) = self.navicube.as_mut() {
            cube.sync(&self.camera);
        }
        // A directive-driven overlay with no explicit orientation mirrors the main
        // camera; one with an orientation is fixed (set once from the directive).
        for (directive, cube) in &mut self.directive_cubes {
            if directive.orientation.is_none() {
                cube.sync(&self.camera);
            }
        }

        // The gizmos' screen-invariant scale follows the camera; rebuild when it changes.
        let mut gizmo_rebuilt = false;
        for gizmo in self.gizmos.gizmos_mut() {
            gizmo_rebuilt |= gizmo.update(&self.camera);
        }
        if gizmo_rebuilt {
            self.rebuild_gizmo_queue();
        }
        // A manipulator's overlay is camera-facing, so it rebuilds with the view too.
        let mut manipulators_rebuilt = false;
        for manipulator in &mut self.manipulators {
            manipulators_rebuilt |= manipulator.refresh(&self.camera);
        }
        if manipulators_rebuilt {
            self.rebuild_manipulator_queue();
        }

        // The program (Coin) grid is the only draw that reads the construction plane
        // from the `Frame` uniform; the scene and the native grid already draw in world
        // space. The extent is the native grid's (a face patch, the user's fixed
        // "Grid extent", or the camera-following ground), never `0`.
        let workplane = self.active_workplane.view_workplane(
            &self.camera,
            self.grid_policy(),
            self.grid_radius,
        );

        // One pass: the scene (legacy + stage) first, then the overlays (the tool's
        // transient visuals, the gizmo and the navigation cubes, depth off and on top).
        let mut views = Vec::with_capacity(7);
        views.push(ViewSpec {
            queue: &self.queue,
            camera: &self.camera,
            rect: None,
            overlay: false,
            workplane: None,
        });
        if !self.grid_queue.is_empty() {
            // A second non-overlay view: the same depth pass, so the grid occludes and is
            // occluded by the scene, but it is never part of a pick.
            views.push(ViewSpec {
                queue: &self.grid_queue,
                camera: &self.camera,
                rect: None,
                overlay: false,
                workplane: None,
            });
        }
        if self.grid_overlay
            && (!self.grid_main_queue.is_empty() || !self.grid_program_queue.is_empty())
        {
            // One **locked** grid on the plane in force, and — while the pointer rests on a
            // face a click would bind — the preview patch on the candidate **in addition**.
            // The preview is a hint, not a new state: the prompt to bind a face must not
            // take the grid on the current plane away. Under the other overlay programs:
            // the grid is the base layer they annotate.
            if !self.grid_main_queue.is_empty() {
                views.push(ViewSpec {
                    queue: &self.grid_main_queue,
                    camera: &self.camera,
                    rect: None,
                    overlay: false,
                    workplane: Some(workplane),
                });
            }
            if let Some(candidate) = self.preview_workplane() {
                if !self.grid_program_queue.is_empty() {
                    views.push(ViewSpec {
                        queue: &self.grid_program_queue,
                        camera: &self.camera,
                        rect: None,
                        overlay: false,
                        workplane: Some(candidate),
                    });
                }
            }
        }
        if !self.program_queue.is_empty() {
            // Registered program overlays (G5): drawn after opaque geometry and the native
            // grid, in the same depth-tested pass. Their pipeline writes no depth by
            // default, so an opaque box in front of the plane still occludes them.
            // `grid_overlay` only hides the native ground; it never hides an overlay.
            views.push(ViewSpec {
                queue: &self.program_queue,
                camera: &self.camera,
                rect: None,
                overlay: false,
                workplane: Some(workplane),
            });
        }
        if !self.transient.is_empty() {
            views.push(ViewSpec {
                queue: &self.transient,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.feedback_queue.is_empty() {
            // The aurora and its rays are pointer feedback: depth-free, on top.
            views.push(ViewSpec {
                queue: &self.feedback_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.tape_queue.is_empty() {
            // The session tape is a measurement: depth-off, and behind the controls.
            views.push(ViewSpec {
                queue: &self.tape_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.protractor_queue.is_empty() {
            // The rotate session's protractor is a measurement too: depth-off glass under
            // the handles.
            views.push(ViewSpec {
                queue: &self.protractor_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.manipulator_preview_queue.is_empty() {
            // A manipulator's property preview sits under the controls but over the scene.
            views.push(ViewSpec {
                queue: &self.manipulator_preview_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.gizmo_queue.is_empty() {
            views.push(ViewSpec {
                queue: &self.gizmo_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if !self.manipulator_queue.is_empty() {
            views.push(ViewSpec {
                queue: &self.manipulator_queue,
                camera: &self.camera,
                rect: None,
                overlay: true,
                workplane: None,
            });
        }
        if let Some(cube) = self.navicube.as_ref() {
            views.push(cube.view());
        }
        for (_, cube) in &self.directive_cubes {
            views.push(cube.view());
        }

        // The look is session state, so it is pushed down every frame: the image path's
        // backend and the presenter each adopt it before they draw.
        self.view.set_scene_style(self.scene_style);
        if let Some(presenter) = &self.presenter {
            presenter.borrow_mut().set_scene_style(self.scene_style);
        }

        // A ready presenter draws into its own GPU target. Until it is ready (and
        // whenever it is unavailable) keep the image path: those frames double as the
        // fallback while the host negotiates with the window's device.
        //
        // A **present-only** paint (`draw == false`, see `present_poll`) must not submit
        // another frame: the one it is here to hand over is already on the target, and a
        // new submission would make itself the next paint's business, so the loop would
        // never end. Claiming the canvas without drawing is what lets `present` composite
        // the frame the previous paint drew.
        let mut presented = false;
        let mut drew = false;
        if let Some(presenter) = &self.presenter {
            let mut presenter = presenter.borrow_mut();
            if presenter.status() == PresenterStatus::Ready {
                drew = draw && presenter.draw(&views);
                presented = drew || !draw;
            }
        }
        self.presenter_drew = drew;
        if drew {
            // The frame on the presenter's target was drawn from this state, so nothing
            // is left for the next paint to redraw. (The image path clears the same flag
            // in its own branch below.)
            self.scene_dirty = false;
        }
        // A change the paint decision could not see — the compile half rebuilt the stage,
        // the grid sync marked one — still asks for a draw once the target is free: the
        // caller's decision was made before `refresh_with` ran. The pending check is the
        // same one the caller made, re-taken because the readback may have landed since.
        let draw = draw || self.scene_dirty;
        if draw && !presented && !self.view.image_pending() {
            if self.view.draw_frame(&views).is_ok() {
                self.scene_dirty = false;
                if !self.view.begin_image() {
                    if let Ok(image) = self.view.image() {
                        self.frame = Some(Arc::new(render_image(image)));
                    }
                }
            }
        }
    }
}

/// Count a pointer move under `FERROCAD_TIMING`.
///
/// A drag repaints once per move, so this is the ceiling on how smooth one can be:
/// `frames` below `moves` means the window is not keeping up with the pointer, while
/// `moves` itself being low means the platform delivered them slowly.
fn note_pointer_move() {
    let Some(mut window) = timing_window() else {
        return;
    };
    if let Some(state) = window.as_mut() {
        state.moves += 1;
    }
}

/// Count a pointer move that moved a drag, under `FERROCAD_TIMING`.
fn note_drag_move() {
    let Some(mut window) = timing_window() else {
        return;
    };
    if let Some(state) = window.as_mut() {
        state.drag_moves += 1;
    }
}

/// Report a full stage re-emit under `FERROCAD_TIMING`.
///
/// `recompile` re-encodes every vertex of every stage item, so a frame that runs one is
/// not comparable to the frames around it — it lands in `prepare`, not in the window's
/// passes, and 1.24 M triangles cost hundreds of milliseconds. A commit used to pay it
/// even when only a placement had moved; `set_stage` now patches packet state instead, so
/// seeing this line after a move means the patch path was not taken.
fn report_recompile_time(recompiled: std::time::Duration, items: usize) {
    if std::env::var_os("FERROCAD_TIMING").is_none() {
        return;
    }
    if recompiled > std::time::Duration::from_millis(5) {
        eprintln!(
            "ferrocad: stage recompile {:.1} ms ({items} items)",
            recompiled.as_secs_f64() * 1000.0
        );
    }
}

/// Report a slow pointer pick under `FERROCAD_TIMING`.
///
/// A native pick is a G-buffer render plus a texel readback that blocks on the device,
/// and it runs on every pointer move — so it is not part of `refresh`'s preparation and
/// would otherwise be invisible in the frame numbers.
fn report_pick_time(picked: std::time::Duration) {
    let Some(mut window) = timing_window() else {
        return;
    };
    if let Some(state) = window.as_mut() {
        state.picked += picked;
        state.picks += 1;
    }
    if picked > std::time::Duration::from_millis(5) {
        eprintln!("ferrocad: pick {:.1} ms", picked.as_secs_f64() * 1000.0);
    }
}

/// Report the paint half of a frame (present + the canvas composite), under
/// `FERROCAD_TIMING`.
///
/// [`report_frame_time`] covers the draw — it runs inside `refresh` — so this is the
/// other half: the dma-buf hand-off and whatever the window does with it. A frame that
/// is slow here and fast there is the present path, not the renderer.
fn report_present_time(presented: std::time::Duration) {
    let Some(mut window) = timing_window() else {
        return;
    };
    if let Some(state) = window.as_mut() {
        state.presented += presented;
        state.presents += 1;
    }
    if presented > std::time::Duration::from_millis(10) {
        eprintln!(
            "ferrocad: present {:.1} ms",
            presented.as_secs_f64() * 1000.0
        );
    }
}

/// One second of timing, shared by the frame, present and pick reports.
///
/// The three are measured in different places — the draw inside `refresh`, the paint in
/// the `gpu_canvas` closure, the pick in the pointer handler — and a second can be slow
/// in exactly one of them. Only adding them up makes the second's budget readable and
/// shows what is *not* accounted for.
struct TimingWindow {
    started: Instant,
    /// When the previous frame started; the frame cadence is the number that separates
    /// "our work is slow" from "the window only paints a dozen times a second".
    last_frame: Option<Instant>,
    intervals: std::time::Duration,
    worst_interval: std::time::Duration,
    frames: u32,
    prepared: std::time::Duration,
    presented: std::time::Duration,
    presents: u32,
    picked: std::time::Duration,
    picks: u32,
    /// Pointer moves delivered in this window.
    ///
    /// The frame cadence alone cannot say whether a drag is choppy because the window
    /// paints rarely or because the platform delivers moves rarely: a drag repaints once
    /// per move, so `moves` and `frames` are the same number unless one of them is short.
    moves: u32,
    /// Of those, the moves that moved a drag.
    ///
    /// A hover move only repaints when the hovered item changes, so a second of hovering
    /// is correctly quiet — `moves` alone would read as a stall. This is the count that
    /// has to match `frames` when the pointer is dragging something.
    drag_moves: u32,
    worst: std::time::Duration,
}

impl TimingWindow {
    fn new(now: Instant, last_frame: Option<Instant>) -> Self {
        Self {
            started: now,
            last_frame,
            intervals: std::time::Duration::ZERO,
            worst_interval: std::time::Duration::ZERO,
            frames: 0,
            prepared: std::time::Duration::ZERO,
            presented: std::time::Duration::ZERO,
            presents: 0,
            picked: std::time::Duration::ZERO,
            picks: 0,
            moves: 0,
            drag_moves: 0,
            worst: std::time::Duration::ZERO,
        }
    }
}

/// The shared window, or `None` when `FERROCAD_TIMING` is off.
fn timing_window() -> Option<std::sync::MutexGuard<'static, Option<TimingWindow>>> {
    use std::sync::{Mutex, OnceLock};

    if std::env::var_os("FERROCAD_TIMING").is_none() {
        return None;
    }
    static WINDOW: OnceLock<Mutex<Option<TimingWindow>>> = OnceLock::new();
    let mut window = WINDOW
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    window.get_or_insert_with(|| TimingWindow::new(Instant::now(), None));
    Some(window)
}

/// Report frames per second and what the second was spent on, under `FERROCAD_TIMING`.
///
/// The gap between two `render` calls is *not* the frame rate: the element only
/// repaints when something invalidates it, so an idle second reads as one very slow
/// frame. Counting renders over a wall-clock second is the honest number, and it is
/// printed once a second while the timing is on.
fn report_frame_time(refreshed: std::time::Duration) {
    let Some(mut window) = timing_window() else {
        return;
    };
    let Some(state) = window.as_mut() else {
        return;
    };
    let now = Instant::now();
    if let Some(last) = state.last_frame {
        let interval = now - last;
        state.intervals += interval;
        state.worst_interval = state.worst_interval.max(interval);
    }
    state.last_frame = Some(now);
    state.frames += 1;
    state.prepared += refreshed;
    state.worst = state.worst.max(refreshed);
    let elapsed = now - state.started;
    if elapsed < std::time::Duration::from_secs(1) {
        return;
    }
    let ms = |total: std::time::Duration| total.as_secs_f64() * 1000.0 / state.frames as f64;
    let fps = state.frames as f64 / elapsed.as_secs_f64();
    // `interval` is the cadence, `prepare` + `present` + `pick` is what we spent of it.
    // The difference is the window's own paint and composite — not this crate's.
    eprintln!(
        "ferrocad: fps {fps:.1}, interval avg {:.1} ms (worst {:.1} ms), \
         prepare avg {:.1} ms, present {}/avg {:.1} ms, pick avg {:.1} ms ({}), moves {} ({} dragging)",
        ms(state.intervals),
        state.worst_interval.as_secs_f64() * 1000.0,
        ms(state.prepared),
        state.presents,
        ms(state.presented),
        if state.picks == 0 {
            0.0
        } else {
            state.picked.as_secs_f64() * 1000.0 / state.picks as f64
        },
        state.picks,
        state.moves,
        state.drag_moves
    );
    *window = Some(TimingWindow::new(now, state.last_frame));
}

impl<V: InventorView + 'static> EventEmitter<ViewportEvent> for InventorViewport<V> {}

impl<V: InventorView + 'static> Render for InventorViewport<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_started = Instant::now();
        // Whether some *other* mechanism already asked for the next frame. A paint that
        // draws while one is pending is presented by that next frame; a paint nobody is
        // going to follow up on needs one (see the presenter's present-only paint below).
        let mut next_frame_pending = false;
        // Follow the element's physical size before drawing (the bounds were captured at
        // the previous prepaint). A change needs one more frame to take effect.
        if self.sync_size(window) {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        // MVP: render and read back during paint, on the UI thread. An inertial orbit or
        // a snap animation keeps requesting frames until it settles.
        if self.step_inertia() {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        if self.step_snap() {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        // A hovered face's grid blooms after a dwell; keep painting until it does.
        if self.face_dwell_pending() {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        // The snap aurora's flash decays over 120 ms.
        if self.feedback_flash_pending() {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        // A drag repaints once per pointer move, and a move is only a *request*: when the
        // window does not take it (a coalesced notify, a missed frame callback) the body
        // stops following the pointer until the next one, which reads as "sticks, then
        // jumps". Asking for the next frame while a drag is live makes the drag run at the
        // window's rate instead of at whatever rate notifies happen to land.
        if self.drag_active() {
            next_frame_pending = true;
            window.request_animation_frame();
        }
        // The presenter negotiates with the window's device on its first paint; ask for
        // the frame that can then draw and present into it. Bound the requests so a
        // canvas that never paints cannot spin the window forever.
        const PRESENTER_STARTUP_FRAMES: u8 = 8;
        let presenter_status = self.presenter_status();
        if presenter_status == Some(PresenterStatus::Pending) {
            if self.presenter_frames < PRESENTER_STARTUP_FRAMES {
                self.presenter_frames += 1;
                next_frame_pending = true;
                window.request_animation_frame();
            }
        }
        // A deferred hover pick answers one submission late, and a resting pointer sends
        // no further moves: re-dispatch the hover for the last position so the highlight
        // (and the face dwell it starts) catches up, and keep painting until it lands.
        if self.hover_pick_outstanding() {
            if let Some((logical, modifiers)) = self.last_hover {
                self.handle_pointer_with_modifiers(logical, modifiers);
            }
            if self.hover_pick_outstanding() {
                next_frame_pending = true;
                window.request_animation_frame();
            }
        }
        // This paint is the one the previous paint asked for so the presenter could hand
        // its frame over (see the end of `render`): it presents and draws nothing.
        let present_poll = std::mem::take(&mut self.present_poll);
        // The image path's readback is deferred: collect the completed image here. A
        // paint that was requested only to poll for it does not mark the scene dirty,
        // so the loop stops once the image lands; a real invalidation does, and the next
        // draw captures the newer state. A **present-only** paint is the same shape for the
        // presenter: it must not mark the scene, or it would submit a frame of its own.
        let poll = std::mem::take(&mut self.readback_poll) || present_poll;
        if !poll {
            self.scene_dirty = true;
        }
        if let Some(result) = self.view.take_image() {
            if let Ok(image) = result {
                self.frame = Some(Arc::new(render_image(image)));
            }
        }
        let draw = self.scene_dirty && !self.view.image_pending();
        self.refresh_with(draw);
        // The zero-copy ring can only hand gpui a frame whose GPU work has already
        // completed, which is never the frame this paint just gave it: a paint shows the
        // frame the previous paint drew. An animation paints again anyway, so the trail is
        // invisible — but a discrete update (a click, one hover move) would be drawn and
        // never shown until some later event repainted it, which is exactly the "the ghost
        // stays, then the next event moves it" report. Ask for one more paint, and let it
        // be present-only (`present_poll`): drawing again would give the presenter another
        // unshowable frame and the wait would repeat forever. The ask is made here, after
        // the draw, because `present` runs later in this same paint — a signal from there
        // would arrive too late to schedule anything.
        if self.presenter_drew && !next_frame_pending && self.presenter_defers_presentation() {
            self.present_poll = true;
            window.request_animation_frame();
        }
        if self.view.image_pending() {
            self.readback_poll = true;
            window.request_animation_frame();
        }
        let refreshed = frame_started.elapsed();
        report_frame_time(refreshed);

        // A tool installed directly (outside a pointer or key handler) reports its
        // start here; the pointer/key handlers drain the same queue themselves.
        if let Some(status) = self.take_tool_state() {
            cx.emit(ViewportEvent::ToolState(status));
        }

        // Face and compass labels are gpui text over the overlay image (crisp, in the
        // app's font). They follow the same view rotation and rect as the 3D overlay.
        let labels = self
            .navicube
            .as_ref()
            .map(NaviCube::labels)
            .unwrap_or_default();

        let content: AnyElement = match (&self.presenter, presenter_status) {
            // Pending presents an empty canvas while `prepare` runs; Unsupported (and a
            // presenter that never got a paint) falls through to the image path.
            (Some(presenter), Some(status))
                if status != PresenterStatus::Unsupported
                    && !(status == PresenterStatus::Pending
                        && self.presenter_frames >= PRESENTER_STARTUP_FRAMES) =>
            {
                let presenter = presenter.clone();
                gpu_canvas(move |gpu| {
                    let started = Instant::now();
                    let mut presenter = presenter.borrow_mut();
                    presenter.prepare(gpu);
                    if presenter.status() == PresenterStatus::Ready {
                        presenter.present(gpu);
                    }
                    report_present_time(started.elapsed());
                })
                .w_full()
                .h_full()
                .into_any_element()
            }
            _ => match &self.frame {
                Some(image) => img(image.clone())
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Fill)
                    .into_any_element(),
                None => div().w_full().h_full().into_any_element(),
            },
        };

        let entity = cx.entity();
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let root = div()
            .relative()
            .w_full()
            .h_full()
            // Record the element's window-space bounds each frame, so the window-relative
            // positions gpui reports can be made viewport-local (see `to_local`).
            .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _window, cx| {
                // The canvas fills the element; the chrome bar is a smaller absolutely
                // positioned sibling, so take the largest child as the element's bounds.
                let largest = bounds
                    .iter()
                    .max_by(|a, b| {
                        let area = |bounds: &Bounds<Pixels>| {
                            bounds.size.width.0 * bounds.size.height.0
                        };
                        area(a).total_cmp(&area(b))
                    })
                    .copied();
                if let Some(bounds) = largest {
                    entity.update(cx, |this, _cx| this.last_bounds = Some(bounds));
                }
            })
            .id("ferrocad-inventor-viewport")
            .track_focus(&focus)
            .focusable()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                let changed = this.handle_key(event);
                if let Some(status) = this.take_tool_state() {
                    cx.emit(ViewportEvent::ToolState(status));
                }
                if changed {
                    this.changed(cx);
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _window, cx| {
                // Scrolling over the chrome bar must not zoom the scene.
                if this.chrome_contains(this.to_local(event.position)) {
                    return;
                }
                // A wheel notch is a line; a trackpad reports pixels.
                let lines = match event.delta {
                    ScrollDelta::Lines(lines) => lines.y,
                    ScrollDelta::Pixels(pixels) => pixels.y.as_f32() / 40.0,
                };
                if this.handle_scroll(lines) {
                    this.changed(cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                let local = this.to_local(event.position);
                let modifiers = gizmo_modifiers(event.modifiers);
                let mut changed = false;
                // gpui's drag system carries a left-button drag (and its moves outside
                // the element) through `on_drag_move`; a middle-button orbit has no
                // such gesture, so it is read from the pressed state here.
                if event.pressed_button == Some(MouseButton::Middle) {
                    changed |= this.drag_move_with_modifiers(local, modifiers);
                }
                changed |= this.handle_pointer_with_modifiers(local, modifiers);
                this.flush_transform_preview(cx);
                if let Some(status) = this.take_tool_state() {
                    cx.emit(ViewportEvent::ToolState(status));
                }
                if changed {
                    this.changed(cx);
                }
            }))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if let Some(focus) = &this.focus {
                    window.focus(focus, cx);
                }
                let local = this.to_local(event.position);
                let modifiers = gizmo_modifiers(event.modifiers);
                let changed = this.handle_button_with_modifiers_and_click_count(
                    local,
                    mouse_button(event.button),
                    true,
                    modifiers,
                    event.click_count,
                );
                this.flush_transform_preview(cx);
                if let Some(status) = this.take_tool_state() {
                    cx.emit(ViewportEvent::ToolState(status));
                }
                if changed {
                    this.changed(cx);
                }
            }))
            // A release in bounds and a release anywhere else both end the gesture: gpui
            // only delivers `mouse_up` to an element the pointer is still over, so the
            // `_out` pair is what keeps a drag let go over the chrome, another overlay or
            // outside the window from stranding the orbit and the tool's held press.
            .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                this.release_pointer(event, cx);
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.release_pointer(event, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.release_pointer(event, cx);
                }),
            )
            .on_drag(ViewportDragMarker, |_, _, _, cx| {
                cx.new(|_| ViewportDragPreview)
            })
            .on_drag_move::<ViewportDragMarker>(cx.listener(
                |this, event: &DragMoveEvent<ViewportDragMarker>, _window, cx| {
                    let position = this.to_local(event.event.position);
                    let changed = this
                        .drag_move_with_modifiers(position, gizmo_modifiers(event.event.modifiers));
                    this.flush_transform_preview(cx);
                    if changed {
                        this.changed(cx);
                    }
                },
            ))
            .on_mouse_exit(cx.listener(|this, _event: &MouseExitEvent, _window, cx| {
                if this.handle_pointer_leave() {
                    this.changed(cx);
                }
            }))
            .child(content);

        // Labels sit between the image and the chrome: above the 3D overlay, below the
        // controls. A plain text layer has no hitboxes, so pointer events still reach the
        // viewport handlers.
        let root = if labels.is_empty() {
            root
        } else {
            root.child(navicube_labels(&labels))
        };

        // The triad's `X`/`Y`/`Z` (or `U`/`V`/`N`) tags, at the projected stem tips.
        let axis = self.axis_labels();
        let root = if axis.is_empty() {
            root
        } else {
            root.child(axis_labels(&axis))
        };

        // The gizmo's numeric tag follows the pivot drag or the active ring. It is a
        // text layer with no hitboxes. `gizmo_readout` honours the style's
        // `enabled`/`show_readout` policy, and deliberately has nothing to say about a
        // translation drag: that is measured on the tape below.
        let root = match self.gizmo_readout() {
            Some((text, anchor)) => root.child(readout_pill(text, anchor)),
            None => root,
        };

        // The rotation degree chips: one per published protractor sweep, at the arc
        // midpoint. They persist while the rotation is pending (so the number stays on
        // screen after the release) and become click-to-focus like the tape's tags.
        let ring_tags = self.rotation_tags();
        let root = if ring_tags.is_empty() {
            root
        } else {
            let clickable = self.tape_labels_clickable && self.gizmos.dragging().is_none();
            let mut root = root;
            for tag in &ring_tags {
                let axis = tag.axis;
                let mut chip = ruler_tag(tag).id(("ring-tag", axis));
                if clickable {
                    chip = chip.occlude().cursor_pointer().on_click(cx.listener(
                        move |_this, _event: &ClickEvent, _window, cx| {
                            cx.emit(ViewportEvent::FocusDelta(axis));
                        },
                    ));
                }
                root = root.child(chip);
            }
            root
        };

        // The session's per-leg dimension tags: one chip at each dashed leg's 3-D
        // midpoint, so the stair-step measurement carries its own numbers instead of
        // piling a second pill on the triad. They are plain text while a handle owns the
        // gesture, and become click-to-focus once released (the host decides whether a
        // Move form exists to focus).
        let root = if let Some(tape) = self
            .transform_tape()
            .filter(|_| self.gizmo_style.enabled && self.gizmo_style.show_readout)
        {
            let active = match self.gizmo_value {
                Some(GizmoValue::Linear { axis, .. }) => Some(match axis {
                    ferrocad_stage::GizmoAxis::X => 0,
                    ferrocad_stage::GizmoAxis::Y => 1,
                    ferrocad_stage::GizmoAxis::Z => 2,
                }),
                _ => None,
            };
            let clickable = self.tape_labels_clickable && self.gizmos.dragging().is_none();
            let mut root = root;
            for tag in ruler_tags(&tape, &self.camera, active) {
                let axis = tag.axis;
                let mut chip = ruler_tag(&tag).id(("ruler-tag", axis));
                if clickable {
                    // Only the released tag is a hitbox: during a drag the pointer must
                    // keep reaching the handle even when it crosses a label.
                    chip = chip.occlude().cursor_pointer().on_click(cx.listener(
                        move |_this, _event: &ClickEvent, _window, cx| {
                            cx.emit(ViewportEvent::FocusDelta(axis));
                        },
                    ));
                }
                root = root.child(chip);
            }
            root
        } else {
            root
        };

        // The snap's dimension pill: `ΔU`/`ΔV` in the active workplane's coordinates
        // (G4). It follows the snapped point, not the raw cursor, so it does not jitter
        // while the pointer moves inside one grid cell.
        let root = match self
            .snap_feedback
            .as_ref()
            .and_then(|feedback| Some((feedback.snap.local?, self.snap_pill_anchor()?)))
        {
            Some((local, anchor)) => root.child(snap_pill(local, anchor)),
            None => root,
        };

        // A manipulator's dimension pill (the edge arc's `R 3.50 mm`): the manipulator
        // supplies both the text and where it sits, so the viewport names none of them.
        // `manipulator_readout` honours the style's readout policy.
        let root = match self.manipulator_readout() {
            Some((text, anchor)) => root.child(readout_pill(text, anchor)),
            None => root,
        };

        // The chrome bar is gpui, beside the 3D overlay. It is positioned from the
        // cube's freshly synced rect, so it tracks the same device-pixel rounding as the
        // overlay. Build it last so its listeners' use of `cx` does not overlap the
        // handlers above.
        if let Some(cube) = self.navicube.as_ref() {
            let rect = chrome_bar_rect(cube);
            let orthographic = self.camera.is_orthographic();
            let angles = camera_angles(&self.camera);
            root.child(navicube_chrome(rect, orthographic, angles, cx))
        } else {
            root
        }
    }
}

/// Compile the inventor scene — its draw packets and its semantic directives — and
/// append the stage's batches, so the two producers share one queue (and thus one
/// render pass and one depth buffer).
fn merge_queue(
    scene: &Scene,
    stage: &Stage,
    viewport: &Viewport,
) -> (RenderQueue, Directives, Option<String>, usize) {
    let (mut queue, directives, error) = compile_diagnostic(scene, viewport, None);
    // Where the stage's packets begin: `Stage::emit_batches` appends, and a transform-only
    // change patches that tail rather than re-emitting it.
    let stage_start = queue.packets.len();
    stage.emit_batches(&mut queue);
    (
        queue,
        directives,
        error.map(|error| error.to_string()),
        stage_start,
    )
}

/// Split the program packets out of the scene queue.
///
/// A packet whose state carries a shader program is kept out of every pick and drawn
/// after the opaque scene. A **geometry** program (`ShaderProgram::with_geometry`) draws
/// the packet's own mesh with the authored shader; a plain program draws a full-screen
/// placeholder instead of its own geometry. Either way the packet belongs in the
/// program queue, never in the scene queue.
fn split_programs(queue: RenderQueue) -> (RenderQueue, RenderQueue) {
    let mut scene = RenderQueue::default();
    let mut programs = RenderQueue::default();
    for packet in queue.packets {
        if packet.state.program.is_some() {
            programs.packets.push(packet);
        } else {
            scene.packets.push(packet);
        }
    }
    (scene, programs)
}

/// Write the scene's shadow block into every program packet's parameters.
///
/// The fixed ABI reserves `counts.x` and the 80-`vec4` block for every program, so a
/// producer can populate it without knowing which shader declared it; a program whose
/// `shadow_opacity` is `0` (or which ignores the block) is unaffected. The program is
/// rebuilt only when its packed parameters actually change, so a camera move does not
/// churn the pipeline cache.
fn apply_program_shadows(queue: &mut RenderQueue, footprints: &[ShadowFootprint]) {
    for packet in &mut queue.packets {
        let Some(program) = packet.state.program.as_mut() else {
            continue;
        };
        let mut parameters = *program.parameters();
        apply_shadows(&mut parameters, footprints.iter().copied());
        if parameters != *program.parameters() {
            *program = Arc::new(program.as_ref().clone().with_parameters(parameters));
        }
    }
}

/// Write the stage's world AABB into every program packet's parameters.
///
/// The axis overlay ends its badges at the part's extents, and only the host can measure
/// them. `None` clears the claim, so the shader falls back to its own placement (the
/// visible boundary) — the state a headless or browser build without a stage has.
fn apply_program_bounds(queue: &mut RenderQueue, bounds: Option<([f32; 3], [f32; 3])>) {
    for packet in &mut queue.packets {
        let Some(program) = packet.state.program.as_mut() else {
            continue;
        };
        let mut parameters = *program.parameters();
        if ferrocad_graphics::apply_bounds(&mut parameters, bounds) {
            *program = Arc::new(program.as_ref().clone().with_parameters(parameters));
        }
    }
}

/// The gpui chrome bar under the navigation cube: a projection toggle, Home and the
/// angle readout. Logical pixels; the palette matches the shell's panels.
const CHROME_HEIGHT: f32 = 26.0;
/// The gap between the cube's overlay rect and the pill, toward the viewport centre.
/// Tucked to zero so the pill and the cube read as one column.
const CHROME_GAP: f32 = 0.0;
/// The chrome pill's glass tint: the shared wheel-glass token (`ui::WHEEL_GLASS`).
const CHROME_BG: u32 = WHEEL_GLASS;
const CHROME_FONT: f32 = 11.0;

/// The chrome bar's logical rect `[left, top, right, bottom]` under `cube`.
///
/// The bar is **centred on the cube's painted rect** (WA6): the 248px pill shares the
/// cube's horizontal centre and sits `CHROME_GAP` beyond it, toward the viewport centre,
/// so the cube and its controls read as one column rather than a left-heavy card.
fn chrome_bar_rect(cube: &NaviCube) -> [f32; 4] {
    let [left, top, right, bottom] = cube.logical_rect();
    let x = (left + right) / 2.0 - CHROME_WIDTH / 2.0;
    let y = match cube.config().corner {
        Corner::TopLeft | Corner::TopRight => bottom + CHROME_GAP,
        Corner::BottomLeft | Corner::BottomRight => top - CHROME_GAP - CHROME_HEIGHT,
    };
    [x, y, x + CHROME_WIDTH, y + CHROME_HEIGHT]
}

/// The camera's **azimuth/elevation** in degrees, from the eye's bearing as seen from
/// the pivot (the world origin). The world is **Z-up**, so azimuth is measured in the
/// ground `XY` plane from `+X` (toward `+Y`) and elevation is above that plane. This is the
/// viewpoint angle, not the look direction. A degenerate (identity) view reports
/// `(0, 0)`. At a pole the eye has no bearing, so the screen-right direction supplies one.
pub fn camera_angles(camera: &Camera) -> (f64, f64) {
    let Some(inverse) = camera.view.inverse() else {
        return (0.0, 0.0);
    };
    let eye = inverse.transform(&Vector3::zero());
    let distance = eye.length();
    if distance <= 1e-9 {
        return (0.0, 0.0);
    }
    let axis = eye.scale(1.0 / distance);
    let elevation = axis.z.clamp(-1.0, 1.0).asin().to_degrees();
    // Azimuth is the eye's horizontal bearing. At a pole the eye has no bearing, so use
    // the screen-right direction instead: a top view then keeps a stable heading that
    // the yaw controls still turn, rather than freezing at 000°.
    let horizontal = (axis.x * axis.x + axis.y * axis.y).sqrt();
    let bearing = if horizontal > 1e-9 {
        axis
    } else {
        inverse.transform(&Vector3::new(1.0, 0.0, 0.0))
    };
    let azimuth = bearing.y.atan2(bearing.x).to_degrees().rem_euclid(360.0);
    // A hair below a full turn rounds to 360°; report it as 0°.
    let azimuth = if azimuth >= 360.0 - 1e-9 { 0.0 } else { azimuth };
    (azimuth, elevation)
}

/// A projection segment in the chrome bar. `orthographic` is the projection it selects;
/// the active segment is accented.
fn projection_button<V: InventorView + 'static>(
    id: &'static str,
    label: &'static str,
    active: bool,
    orthographic: bool,
    cx: &mut Context<InventorViewport<V>>,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(18.))
        .flex()
        .items_center()
        .px(px(4.))
        .rounded_sm()
        .text_size(px(CHROME_FONT))
        .text_color(rgb(if active { CHROME_ACTIVE } else { MUTED }))
        .when(active, |el| el.bg(rgba(CHROME_ACTIVE_BG)))
        .cursor_pointer()
        .hover(|style| style.text_color(rgb(FG)))
        .child(label)
        .on_click(cx.listener(move |this, _ev, _win, cx| {
            if this.set_orthographic(orthographic) {
                this.changed(cx);
            }
        }))
}

/// The face and compass labels as gpui text over the overlay image: one centred, fixed
/// box per label. The layer has no hitboxes, so it never steals pointer events.
fn navicube_labels(labels: &[NavicubeLabel]) -> impl IntoElement {
    let mut layer = div().absolute().left(px(0.)).top(px(0.)).w_full().h_full();
    for label in labels {
        let size = label.size;
        let box_size = size * 2.0;
        let alpha = (label.alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        layer = layer.child(
            div()
                .absolute()
                .left(px(label.position[0] - box_size / 2.0))
                .top(px(label.position[1] - box_size / 2.0))
                .w(px(box_size))
                .h(px(box_size))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size))
                .line_height(px(size * 1.15))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgba(0xd8dbe000 | alpha))
                .child(label.text.to_string()),
        );
    }
    layer
}

/// A compact chrome control that yaws the view a quarter turn.
fn yaw_button<V: InventorView + 'static>(
    id: &'static str,
    label: &'static str,
    direction: YawDirection,
    cx: &mut Context<InventorViewport<V>>,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(18.))
        .flex()
        .items_center()
        .px(px(3.))
        .rounded_sm()
        .text_size(px(CHROME_FONT))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|style| style.text_color(rgb(FG)))
        .child(label)
        .on_click(cx.listener(move |this, _ev, _win, cx| {
            if this.yaw(direction) {
                this.changed(cx);
            }
        }))
}

/// The gpui chrome bar: `[PERSP | ORTHO] · Home · 063° · 24°` in one compact row.
/// `rect` is its element-local logical rect as computed by [`chrome_bar_rect`], so
/// painting and pointer reservation cannot disagree.
fn navicube_chrome<V: InventorView + 'static>(
    rect: [f32; 4],
    orthographic: bool,
    angles: (f64, f64),
    cx: &mut Context<InventorViewport<V>>,
) -> impl IntoElement {
    let yaws = div()
        .flex()
        .flex_row()
        .items_center()
        .child(yaw_button(
            "ferrocad-yaw-ccw",
            "◀",
            YawDirection::CounterClockwise,
            cx,
        ))
        .child(yaw_button(
            "ferrocad-yaw-cw",
            "▶",
            YawDirection::Clockwise,
            cx,
        ));

    let projections = div()
        .flex()
        .flex_row()
        .items_center()
        .child(projection_button(
            "ferrocad-projection-persp",
            "PERSP",
            !orthographic,
            false,
            cx,
        ))
        .child(projection_button(
            "ferrocad-projection-ortho",
            "ORTHO",
            orthographic,
            true,
            cx,
        ));

    let divider = div().w(px(1.)).h(px(12.)).bg(rgba(CHROME_LINE));

    let home = div()
        .id("ferrocad-navicube-home")
        .h(px(18.))
        .flex()
        .items_center()
        .px(px(3.))
        .rounded_sm()
        .text_size(px(CHROME_FONT))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|style| style.text_color(rgb(FG)))
        .child("Home")
        .on_click(cx.listener(|this, _ev, _win, cx| {
            if this.go_home() {
                this.changed(cx);
            }
        }));

    // `Fit` is a view verb, so it belongs with the other view controls beside the
    // navicube rather than over the canvas with the environment toggles. It frames the
    // same stage the `App_Fit` command does, without a trip through the registry.
    let fit = div()
        .id("ferrocad-navicube-fit")
        .h(px(18.))
        .flex()
        .items_center()
        .px(px(3.))
        .rounded_sm()
        .text_size(px(CHROME_FONT))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|style| style.text_color(rgb(FG)))
        .child("Fit")
        .on_click(cx.listener(|this, _ev, _win, cx| {
            if this.frame_stage() {
                this.changed(cx);
            }
        }));

    let readout = div()
        .flex_1()
        .min_w_0()
        .flex()
        .justify_end()
        .items_center()
        .text_size(px(CHROME_FONT))
        .text_color(rgb(MUTED))
        .child(format!("{:03.0}° {:02.0}°", angles.0, angles.1));

    div()
        .absolute()
        .left(px(rect[0]))
        .top(px(rect[1]))
        .w(px(CHROME_WIDTH))
        .h(px(CHROME_HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .px(px(4.))
        .rounded_sm()
        .bg(rgba(CHROME_BG))
        .border_1()
        .border_color(rgba(CHROME_LINE))
        .overflow_hidden()
        .occlude()
        .child(yaws)
        .child(projections)
        .child(divider)
        .child(home)
        .child(fit)
        .child(readout)
}

/// The navigation cube's minimum drag distance, in **logical** pixels — upstream's
/// `max(3, round(3·dpr))` device pixels converted back to logical; a shorter movement
/// is a click (a snap on release), not an orbit.
fn navicube_drag_threshold(dpr: f32) -> f32 {
    (3.0 * dpr).round().max(3.0) / dpr
}

/// Wrap an angle difference into `[−π, π)`.
fn shortest_angle(angle: f64) -> f64 {
    (angle + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
}

/// Map a gpui mouse button to Coin's 1-based button number.
fn mouse_button(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        _ => 0,
    }
}

/// Map Coin's 1-based button number to a stage mouse button.
fn stage_button(button: u8) -> Option<StageButton> {
    match button {
        1 => Some(StageButton::Left),
        2 => Some(StageButton::Middle),
        3 => Some(StageButton::Right),
        _ => None,
    }
}

/// Map gpui's modifiers to the gizmo's solver flags. `Ctrl` (or the platform's
/// secondary modifier on macOS) frees the rotation detents; `Shift` turns an axis drag
/// into a plane drag.
fn gizmo_modifiers(modifiers: gpui::Modifiers) -> GizmoModifiers {
    GizmoModifiers {
        shift: modifiers.shift,
        ctrl: modifiers.secondary(),
    }
}

/// The gizmo's or scrubber's projected numeric tag. A plain text layer: no id or
/// hitbox, so it never steals pointer events from the viewport or the chrome.
/// The triad's axis tags: 10 px monospace at the stem tips, in the axis hues.
fn axis_labels(labels: &[AxisLabel]) -> impl IntoElement {
    let mut layer = div().absolute().left(px(0.)).top(px(0.)).w_full().h_full();
    for label in labels {
        let alpha = u32::from(label.alpha);
        layer = layer.child(
            div()
                .absolute()
                .left(px(label.position[0] - 5.0))
                .top(px(label.position[1] - 6.0))
                .w(px(10.0))
                .h(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .line_height(px(11.5))
                .font_family("monospace")
                .text_color(rgba(label.color << 8 | alpha))
                .child(label.text.to_string()),
        );
    }
    layer
}

/// The human name of a snap kind, for the pivot readout.
fn snap_name(kind: SnapKind) -> &'static str {
    match kind {
        SnapKind::Point => "surface",
        SnapKind::Grid => "grid",
        SnapKind::Vertex => "vertex",
        SnapKind::EdgeMid => "edge mid",
        SnapKind::Centre => "face centre",
        SnapKind::Origin => "origin",
        SnapKind::Plane => "workplane",
    }
}

/// A snap's dimension pill: `ΔU` over `ΔV`, in the readout tokens.
fn snap_pill(local: [f64; 2], anchor: [f32; 2]) -> impl IntoElement {
    div()
        .absolute()
        .left(px(anchor[0] + 12.0))
        .top(px(anchor[1] - 40.0))
        .flex()
        .flex_col()
        .px(px(6.))
        .py(px(2.))
        .rounded_sm()
        .bg(rgba(WHEEL_GLASS))
        .border_1()
        .border_color(rgba(CHROME_LINE))
        .text_size(px(11.))
        .font_family("monospace")
        .text_color(rgb(CHROME_ACTIVE))
        .child(format!("ΔU: {:.2} mm", local[0]))
        .child(format!("ΔV: {:.2} mm", local[1]))
}

fn readout_pill(text: String, anchor: [f32; 2]) -> impl IntoElement {
    div()
        .absolute()
        .left(px(anchor[0] + 12.0))
        .top(px(anchor[1] - 28.0))
        .px(px(6.))
        .py(px(2.))
        .rounded_sm()
        .bg(rgba(WHEEL_GLASS))
        .border_1()
        .border_color(rgba(CHROME_LINE))
        .text_size(px(11.))
        .font_family("monospace")
        .text_color(rgb(CHROME_ACTIVE))
        .child(text)
}

/// The shortest projected leg that still gets a ruler tag, in logical pixels.
///
/// Below it the chip would cover the ghost disc or the corner vertex, and the 3-field
/// HUD still names the exact number, so there is nothing to lose by hiding it.
pub const RULER_MIN_PIXELS: f32 = 32.0;

/// A measurement sitting on one leg of the session's stair-step tape.
#[derive(Clone, Debug, PartialEq)]
struct RulerTag {
    /// `0..=2`: X, Y or Z. Also the Δ field a click would focus.
    axis: usize,
    /// The leg's cumulative length, formatted tabularly (`10.0 mm`).
    text: String,
    /// The leg's 3-D midpoint, projected to logical pixels.
    anchor: [f32; 2],
    /// The leg the current drag moves, tinted with the live accent.
    active: bool,
}

/// One tag per non-zero leg, at the leg's **3-D midpoint** projected to the screen.
///
/// The path mirrors [`ferrocad_stage::measure_tape::build`]: start at the datum and
/// walk the non-zero components in X/Y/Z order, so a tag sits exactly on the dashed
/// leg it measures. Values are the session's cumulative deltas — the same numbers the
/// 3-field HUD edits — never a single stroke's travel.
fn ruler_tags(tape: &TransformTape, camera: &Camera, active_axis: Option<usize>) -> Vec<RulerTag> {
    let mut tags = Vec::new();
    if !tape.is_visible() {
        return tags;
    }
    let project = |point: Vector3| -> Option<[f32; 2]> {
        let device = project_device(camera, point)?;
        Some(
            camera
                .viewport
                .to_logical([device[0].round() as i32, device[1].round() as i32]),
        )
    };
    let mut current = tape.datum();
    for axis in 0..3 {
        let amount = tape.axis_delta(axis);
        if amount.abs() <= 1e-9 {
            continue;
        }
        let direction = tape.axis(axis);
        let next = current.add(&direction.scale(amount));
        if let (Some(start), Some(end)) = (project(current), project(next)) {
            let length =
                ((end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2)).sqrt();
            if length >= RULER_MIN_PIXELS {
                tags.push(RulerTag {
                    axis,
                    text: format!("{amount:.1} mm"),
                    anchor: [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5],
                    active: active_axis == Some(axis),
                });
            }
        }
        current = next;
    }
    tags
}

/// The axis ink for a ruler tag: the same tokens the floating HUD uses for `ΔX/Y/Z`.
fn ruler_ink(axis: usize) -> u32 {
    match axis {
        0 => ferrocad_theme::ui::AXIS_X,
        1 => ferrocad_theme::ui::AXIS_Y,
        _ => ferrocad_theme::ui::AXIS_Z,
    }
}

/// The world-axis index (`0..=2`) a ring normal names: its dominant component.
fn world_axis_index(axis: Vector3) -> usize {
    let absolute = [axis.x.abs(), axis.y.abs(), axis.z.abs()];
    absolute
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(index, _)| index)
        .unwrap_or(2)
}

/// A ruler tag, as a glass chip beside the leg's midpoint.
///
/// It carries no Δ prefix: the dashed leg is already tinted with the axis, so the
/// number alone keeps the chip small enough to sit on the measurement.
fn ruler_tag(tag: &RulerTag) -> gpui::Div {
    let ink = if tag.active {
        ferrocad_theme::ui::ACTIVE_ACCENT
    } else {
        ruler_ink(tag.axis)
    };
    div()
        .absolute()
        .left(px(tag.anchor[0] + 6.0))
        .top(px(tag.anchor[1] - 8.0))
        .px(px(5.))
        .py(px(1.))
        .rounded_sm()
        .bg(rgba(ferrocad_theme::ui::WHEEL_GLASS))
        .border_1()
        .border_color(rgba(CHROME_LINE))
        .text_size(px(11.))
        .font_family("monospace")
        .text_color(rgb(ink))
        .child(tag.text.clone())
}

/// Wrap readback pixels as a gpui [`RenderImage`].
///
/// gpui's `RenderImage` holds **BGRA** (see its docs). A backend whose target is
/// `Bgra8UnormSrgb` reports [`ImageData::bgra`], so the bytes are handed over as-is;
/// an RGBA readback (the snapshot/headless writers, a fallback target) is swapped here.
/// The image is not flipped: the wgpu readback is already top-left origin, matching gpui.
pub fn render_image(image: ImageData) -> RenderImage {
    let started = Instant::now();
    let ImageData {
        width,
        height,
        mut rgba,
        bgra,
    } = image;
    if !bgra {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2); // R <-> B
        }
    }
    let swizzled = started.elapsed();
    let buffer: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, rgba)
        .expect("ImageData length must equal width * height * 4");
    let image = RenderImage::new([Frame::new(buffer)]);
    if trace_enabled() {
        eprintln!(
            "ferrocad trace: image {width}x{height}: {} {:.2} ms, wrap {:.2} ms",
            if bgra { "bgra (native)" } else { "rgba->bgra swap" },
            swizzled.as_secs_f64() * 1000.0,
            (started.elapsed() - swizzled).as_secs_f64() * 1000.0
        );
    }
    image
}

/// Whether `FERROCAD_TRACE` is on (the same truthiness as the renderer's trace).
///
/// This crate deliberately does not depend on `ferrocad_wgpu`, so the one gate it
/// needs is repeated here. It is resolved once, and the per-frame cost is an atomic
/// load.
fn trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("FERROCAD_TRACE").is_some_and(|value| {
            let value = value.to_string_lossy();
            let value = value.trim();
            !(value.is_empty()
                || value == "0"
                || value.eq_ignore_ascii_case("false")
                || value.eq_ignore_ascii_case("off"))
        })
    })
}

/// Whether a press on `target` is refused because a pending rotation owns `locked`.
///
/// The re-pivot disc is refused too: moving the pivot while a step is pending would
/// change what `✗`/`✓` mean, so the finish pair comes first.
fn ring_press_is_locked(locked: ferrocad_stage::GizmoAxis, target: GizmoTarget) -> bool {
    match target {
        GizmoTarget::Origin => true,
        GizmoTarget::Handle(handle) => {
            handle.kind() == ferrocad_stage::HandleKind::Ring
                && handle.axis_label().is_some_and(|axis| axis != locked)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_graphics::{Projection, ShadowFootprint, Topology, Viewport};
    use ferrocad_inventor::{Node, NodeKind, compile_with_base};
    use ferrocad_stage::{DrawMode, GizmoHandle, ShapeItem};
    use ferrocad_types::{Placement, Rotation, Vector3};
    use gpui::{Bounds, point, px, size};

    /// A view that returns fixed pixels, so the gpui side needs no GPU.
    struct FakeView {
        pixels: ImageData,
        resize_calls: u32,
        last_resize: Option<[u32; 2]>,
        image_calls: u32,
    }

    impl InventorView for FakeView {
        type Surface = ();
        type Error = std::io::Error;

        fn size(&self) -> [u32; 2] {
            [self.pixels.width, self.pixels.height]
        }
        fn resize(&mut self, size: [u32; 2]) {
            self.resize_calls += 1;
            self.last_resize = Some(size);
        }
        fn draw(&mut self, _queue: &RenderQueue, _camera: &Camera) -> Result<(), Self::Error> {
            Ok(())
        }
        fn borrow_surface(&self) -> Option<&()> {
            None
        }
        fn image(&mut self) -> Result<ImageData, Self::Error> {
            self.image_calls += 1;
            Ok(self.pixels.clone())
        }
    }

    fn fake(pixels: ImageData) -> FakeView {
        FakeView {
            pixels,
            resize_calls: 0,
            last_resize: None,
            image_calls: 0,
        }
    }

    /// A view that records the queue lengths of every `draw_frame`, so a test can
    /// see exactly which queues the viewport chose to draw.
    struct RecordingView {
        frames: Rc<RefCell<Vec<Vec<usize>>>>,
    }

    impl InventorView for RecordingView {
        type Surface = ();
        type Error = std::io::Error;

        fn size(&self) -> [u32; 2] {
            [100, 100]
        }
        fn draw(
            &mut self,
            _queue: &RenderQueue,
            _camera: &Camera,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
        fn borrow_surface(&self) -> Option<&()> {
            None
        }
        fn image(&mut self) -> Result<ImageData, Self::Error> {
            Ok(ImageData::default())
        }
        fn draw_frame(&mut self, views: &[ViewSpec<'_>]) -> Result<(), Self::Error> {
            self.frames
                .borrow_mut()
                .push(views.iter().map(|view| view.queue.len()).collect());
            Ok(())
        }
    }

    #[test]
    fn render_image_keeps_size_and_swizzles_to_bgra() {
        let rendered = render_image(ImageData {
            width: 1,
            height: 1,
            rgba: vec![10, 20, 30, 255],
            bgra: false,
        });
        assert_eq!(rendered.size(0).width.0, 1);
        assert_eq!(rendered.as_bytes(0).unwrap(), &[30, 20, 10, 255]);
    }

    /// A BGRA readback is already in gpui's order: the wrapper must hand the bytes over
    /// unchanged (no per-frame CPU swap).
    #[test]
    fn render_image_uses_bgra_bytes_without_swizzling() {
        let rendered = render_image(ImageData {
            width: 1,
            height: 1,
            rgba: vec![30, 20, 10, 255],
            bgra: true,
        });
        assert_eq!(rendered.as_bytes(0).unwrap(), &[30, 20, 10, 255]);
    }

    /// P6.2 measurement: the RGBA→BGRA swap and the wrapper at the full 2336×1388 frame.
    /// Run with `FERROCAD_TRACE=1 cargo test -p ferrocad_viewport --lib
    /// measure_the_image_wrap -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement: 2336x1388 image wrap, run explicitly with FERROCAD_TRACE=1"]
    fn measure_the_image_wrap_at_full_size() {
        const WIDTH: u32 = 2336;
        const HEIGHT: u32 = 1388;
        let bytes = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
        for bgra in [false, true] {
            let _ = render_image(ImageData {
                width: WIDTH,
                height: HEIGHT,
                rgba: bytes.clone(),
                bgra,
            });
        }
    }

    /// A triangle at the origin of an identity camera (device == logical at 1x).
    fn triangle_scene() -> Scene {
        Scene {
            root: Node {
                kind: NodeKind::Separator,
                children: vec![
                    Node {
                        kind: NodeKind::Material(vec![[1.0, 1.0, 1.0, 1.0]]),
                        children: vec![],
                    },
                    Node {
                        kind: NodeKind::Coordinate3(vec![
                            [-0.5, -0.5, 0.5],
                            [0.5, -0.5, 0.5],
                            [0.0, 0.5, 0.5],
                        ]),
                        children: vec![],
                    },
                    Node {
                        kind: NodeKind::Mesh {
                            indices: vec![0, 1, 2],
                            normal_indices: vec![],
                            topology: Topology::Triangles,
                        },
                        children: vec![],
                    },
                ],
            },
        }
    }

    /// A listener that records whether the pointer was over an object.
    #[derive(Default)]
    struct HoverProbe {
        hovered: bool,
    }

    impl EventListener for HoverProbe {
        fn on_event(
            &mut self,
            _event: &Event,
            hit: Option<&Hit>,
            _scene: &mut Scene,
            _directives: &Directives,
        ) -> bool {
            let next = hit.is_some();
            let changed = next != self.hovered;
            self.hovered = next;
            changed
        }
    }

    /// Records the pick id delivered with a button event.
    #[derive(Default)]
    struct ButtonHitProbe(Rc<std::cell::Cell<Option<u32>>>);

    impl EventListener for ButtonHitProbe {
        fn on_event(
            &mut self,
            event: &Event,
            hit: Option<&Hit>,
            _scene: &mut Scene,
            _directives: &Directives,
        ) -> bool {
            if matches!(event, Event::MouseButton { .. }) {
                self.0.set(hit.map(|hit| hit.id.0));
            }
            false
        }
    }

    #[test]
    fn pointer_events_drive_picking_and_the_listener() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_listener(Box::new(HoverProbe::default()));

        // Centre hits the triangle; a corner misses.
        assert!(viewport.handle_pointer([50.0, 50.0]));
        assert_eq!(viewport.hovered(), Some(PickId(0)));
        assert!(viewport.handle_pointer([5.0, 5.0]));
        assert_eq!(viewport.hovered(), None);
        // Leaving is a no-op once nothing is hovered.
        assert!(!viewport.handle_pointer_leave());
    }

    /// A two-face slab at `z = 0.5` (the identity camera looks along +Z), tagged
    /// `Face1`/`Face2` the way a kernel tessellation lays one out: vertices duplicated
    /// per face, every primitive carrying its part id, names in `parts`.
    fn named_slab() -> ferrocad_stage::ShapeItem {
        named_slab_for(7)
    }

    /// [`named_slab`] carrying a chosen pick id, for tests with more than one item.
    fn named_slab_for(entity: u32) -> ferrocad_stage::ShapeItem {
        use ferrocad_geom::Tessellation;
        use ferrocad_stage::ShapeItem;

        let mesh = Tessellation {
            positions: vec![
                [-0.5, -0.5, 0.5],
                [0.0, -0.5, 0.5],
                [0.0, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [0.0, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.0, 0.5, 0.5],
            ],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
            triangle_parts: vec![0, 0, 1, 1],
            edges: vec![0, 1, 1, 2, 2, 3, 3, 0, 4, 5, 5, 6, 6, 7, 7, 4],
            segment_parts: vec![0, 0, 0, 0, 1, 1, 1, 1],
            vertices: vec![0, 1, 2, 3, 4, 5, 6, 7],
            vertex_parts: Vec::new(),
            parts: vec!["Face1".to_owned(), "Face2".to_owned()],
        };
        ShapeItem::from_tessellation(entity, &mesh)
    }

    /// A single face at `z = 0.5` with four **separately positioned** edge segments, so
    /// each edge carries its own part name (`Edge1`…`Edge4`). Kernel tessellations
    /// duplicate vertices per primitive; a shared-vertex mesh would overwrite the face
    /// parts with the edge parts.
    fn edged_slab() -> ferrocad_stage::ShapeItem {
        use ferrocad_geom::Tessellation;
        use ferrocad_stage::ShapeItem;

        let mesh = Tessellation {
            positions: vec![
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
            normals: Vec::new(),
            triangles: vec![0, 1, 2, 0, 2, 3],
            triangle_parts: vec![0, 0],
            edges: vec![4, 5, 6, 7, 8, 9, 10, 11],
            segment_parts: vec![1, 2, 3, 4],
            vertices: Vec::new(),
            vertex_parts: Vec::new(),
            parts: vec![
                "Face1".to_owned(),
                "Edge1".to_owned(),
                "Edge2".to_owned(),
                "Edge3".to_owned(),
                "Edge4".to_owned(),
            ],
        };
        ShapeItem::from_tessellation(7, &mesh)
    }

    /// The identity camera at 1x, where device and world coordinates coincide in XY.
    fn identity_viewport(scene: Scene) -> InventorViewport<FakeView> {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        InventorViewport::new(fake(ImageData::default()), camera, scene)
    }

    /// The sample triangle carrying a pick id, so a scene object is identifiable.
    fn triangle_scene_with_id(id: u32) -> Scene {
        let mut scene = triangle_scene();
        scene.root.children.insert(
            0,
            Node {
                kind: NodeKind::PickId(id),
                children: vec![],
            },
        );
        scene
    }

    #[test]
    fn a_click_selects_the_named_sub_element_under_the_pointer() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab()));
        view.refresh();

        // A click is a press and release without movement: left half → Face1. The press
        // itself resolves what the pointer is over (the host's highlight is drawn from
        // that), but the selection is the release's.
        view.handle_button([30.0, 50.0], 1, true);
        assert!(
            view.handle_button([30.0, 50.0], 1, false),
            "the selection update repaints"
        );
        let event = view.take_selection().expect("a selection");
        let SelectionEvent::Picked {
            reference,
            anchor,
            click_count,
        } = event
        else {
            panic!("not a pick: {event:?}");
        };
        assert_eq!(reference, SelectionRef::element(7, "Face1"));
        assert_eq!(click_count, 1, "a plain click reports one click");
        let anchor = anchor.expect("the click carries a world anchor");
        assert!(
            (anchor.point.z - 0.5).abs() < 1e-6,
            "the anchor sits on the clicked face: {anchor:?}"
        );
        assert!(anchor.normal.z > 0.9, "the normal points at the camera");
        // Taking the update consumes it.
        assert_eq!(view.take_selection(), None);

        view.handle_button([70.0, 50.0], 1, true);
        view.handle_button([70.0, 50.0], 1, false);
        let event = view.take_selection().expect("a selection");
        let SelectionEvent::Picked { reference, .. } = event else {
            panic!("not a pick: {event:?}");
        };
        assert_eq!(reference, SelectionRef::element(7, "Face2"));
    }

    /// An Inspect highlight for an edge paints that edge's part only, never the face
    /// whose boundary it is.
    #[test]
    fn the_inspect_highlight_paints_an_edge_not_a_face() {
        use ferrocad_geom::SelectionRef;

        let mut view = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            perspective_camera([100, 100]),
            triangle_scene(),
        );
        let mut stage = Stage::new();
        stage.add_item(edged_slab());
        view.set_stage(stage);

        assert!(view.set_inspect_highlight(&[SelectionRef::element(7, "Edge2")]));
        assert_eq!(
            view.stage().item(7).unwrap().highlight().to_vec(),
            vec![2],
            "the edge's own part id, not the face behind it"
        );
    }

    /// The Edge pick scope snaps a click and hover to the nearest projected edge of the
    /// hit body, at any distance: an explicit edge mode never reports the face.
    #[test]
    fn the_edge_scope_snaps_to_the_nearest_edge() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(edged_slab()));
        view.refresh();
        view.set_pick_scope(PickScope::Edge);

        // Near the right boundary (device x = 75) but still over the face interior.
        assert!(view.handle_pointer([72.0, 50.0]));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge2")),
            "the hover previews the edge the click would select"
        );
        view.handle_button([72.0, 50.0], 1, true);
        view.handle_button([72.0, 50.0], 1, false);
        let Some(SelectionEvent::Picked { reference, .. }) = view.take_selection() else {
            panic!("a boundary click selects the edge");
        };
        assert_eq!(reference, SelectionRef::element(7, "Edge2"));

        // The face centre is far from every edge, but Edge mode is explicit: it reports
        // the nearest edge rather than the face under the pointer. The four edges tie at
        // 25 px here, so the first drawn one wins deterministically.
        assert!(view.handle_pointer([50.0, 50.0]));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge1")),
            "the nearest edge wins even from the face interior"
        );
        view.handle_button([50.0, 50.0], 1, true);
        view.handle_button([50.0, 50.0], 1, false);
        let Some(SelectionEvent::Picked { reference, .. }) = view.take_selection() else {
            panic!("the interior still picks");
        };
        assert_eq!(reference, SelectionRef::element(7, "Edge1"));

        // The raw scope does not snap: the same boundary click is the face again.
        view.set_pick_scope(PickScope::Raw);
        view.handle_button([72.0, 50.0], 1, true);
        view.handle_button([72.0, 50.0], 1, false);
        let Some(SelectionEvent::Picked { reference, .. }) = view.take_selection() else {
            panic!("raw scope picks the face");
        };
        assert_eq!(reference, SelectionRef::element(7, "Face1"));
    }

    /// A wireframe item draws no surface, so a pointer just beside a line hits nothing.
    /// The Edge scope still means the edge it is beside: the hover previews it and the
    /// click selects it instead of clearing the selection.
    #[test]
    fn the_edge_scope_snaps_from_empty_space() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        let item = edged_slab().with_draw_mode(DrawMode::Wireframe);
        view.set_stage(Stage::new().with_item(item));
        view.refresh();
        view.set_pick_scope(PickScope::Edge);

        // Three pixels outside the right boundary (device x = 75): the CPU line pick
        // misses, and the edge resolver is what keeps the pointer on the wire.
        assert!(
            view.handle_pointer([78.0, 50.0]),
            "a new edge target is a repaint"
        );
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge2")),
            "the wire draws no surface, but the edge is still under the pointer"
        );
        view.handle_button([78.0, 50.0], 1, true);
        view.handle_button([78.0, 50.0], 1, false);
        let Some(SelectionEvent::Picked { reference, .. }) = view.take_selection() else {
            panic!("a click beside the line selects the edge");
        };
        assert_eq!(reference, SelectionRef::element(7, "Edge2"));

        // Far from any line the miss stays a clear.
        view.handle_pointer([50.0, 50.0]);
        assert_eq!(
            view.hover_report().target,
            None,
            "the centre is empty space"
        );
    }

    /// The viewport-level ghost gate suppresses the document's occluded (`Greater`) wire
    /// pass without touching the per-packet opt-in.
    #[test]
    fn the_ghost_gate_controls_the_document_wire_pass() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        let item = edged_slab()
            .with_draw_mode(DrawMode::ShadedWithEdges)
            .with_ghost_edges();
        view.set_stage(Stage::new().with_item(item));
        view.refresh();
        let ghosts = |view: &InventorViewport<FakeView>| {
            view.queue
                .packets
                .iter()
                .filter(|packet| packet.state.depth.compare == DepthCompare::Greater)
                .count()
        };
        assert_eq!(ghosts(&view), 0, "hidden edges are off by default");

        assert!(
            view.set_scene_style(SceneStyle {
                ghost_edges: true,
                ..SceneStyle::default()
            }),
            "turning hidden edges on is a change"
        );
        assert!(ghosts(&view) > 0, "the document opt-in is reachable");

        assert!(view.set_scene_style(SceneStyle::default()));
        assert_eq!(ghosts(&view), 0, "off again: one clean exterior silhouette");
        assert!(!view.set_scene_style(SceneStyle::default()), "no-op when equal");
    }

    /// The scene style is session state with a shipped default: the void gradient, the
    /// camera-locked rig, Matte finish and hidden edges off.
    #[test]
    fn the_scene_style_defaults_to_the_shipped_look() {
        let view = identity_viewport(Scene::default());
        let style = view.scene_style();
        assert_eq!(style, SceneStyle::default());
        assert_eq!(style.preset, ferrocad_theme::ScenePresetId::VoidGradient);
        assert!(!style.ghost_edges, "hidden edges are off by default");
        assert_eq!(style.finish, ferrocad_inventor::SurfaceFinish::Matte);
    }

    /// Moving within one face keeps the raw pick, but the **edge** under the pointer can
    /// change; the viewport must report that as a change so the host's highlight follows.
    #[test]
    fn the_edge_scope_reports_a_new_edge_on_the_same_face() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(edged_slab()));
        view.refresh();
        view.set_pick_scope(PickScope::Edge);

        assert!(view.handle_pointer([72.0, 50.0]));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge2"))
        );
        assert_eq!(
            view.hovered_part(),
            Some(0),
            "the raw pick is still the face"
        );

        // The other side of the same face: same `(entity, part)` as before, a different
        // edge. The old raw-only comparison called this "no change" and the host's
        // Inspect highlight stayed on the first edge.
        assert!(
            view.handle_pointer([28.0, 50.0]),
            "crossing the face to another edge is a change"
        );
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge4"))
        );
        assert_eq!(view.hovered_part(), Some(0));
    }

    /// Switching the scope while the pointer is parked re-resolves the live report, so
    /// the host's highlight changes with the pill instead of waiting for a mouse move.
    #[test]
    fn a_scope_change_re_resolves_a_parked_pointer() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(edged_slab()));
        view.refresh();

        assert!(view.handle_pointer([72.0, 50.0]));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Face1"))
        );
        assert!(view.set_pick_scope(PickScope::Edge));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Edge2")),
            "the parked pointer is re-resolved into the new scope"
        );
    }

    /// The viewport reports gpui's click count alongside the raw sub-element pick. A
    /// host uses the count to upgrade a double click to the whole body; the viewport
    /// never guesses a double click from timing or distance.
    #[test]
    fn a_click_reports_the_press_click_count() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab()));
        view.refresh();

        let modifiers = GizmoModifiers::default();
        view.handle_button_with_modifiers_and_click_count([30.0, 50.0], 1, true, modifiers, 1);
        view.handle_button_with_modifiers([30.0, 50.0], 1, false, modifiers);
        let event = view.take_selection().expect("a selection");
        let SelectionEvent::Picked {
            reference,
            click_count,
            ..
        } = event
        else {
            panic!("not a pick: {event:?}");
        };
        assert_eq!(reference, SelectionRef::element(7, "Face1"));
        assert_eq!(click_count, 1, "a single click reports one");

        // The second press of a double click stores its count; the release reports it
        // with the same element reference, which is what the host upgrades.
        view.handle_button_with_modifiers_and_click_count([30.0, 50.0], 1, true, modifiers, 2);
        view.handle_button_with_modifiers([30.0, 50.0], 1, false, modifiers);
        let event = view.take_selection().expect("a selection");
        let SelectionEvent::Picked {
            reference,
            click_count,
            ..
        } = event
        else {
            panic!("not a pick: {event:?}");
        };
        assert_eq!(
            reference,
            SelectionRef::element(7, "Face1"),
            "the viewport still reports what it hit"
        );
        assert_eq!(click_count, 2, "the host upgrades on the count");
    }

    #[test]
    fn hover_mirrors_the_selection_without_consuming_it() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab()));
        view.refresh();

        view.handle_pointer([70.0, 50.0]);
        assert_eq!(view.hovered(), Some(PickId(7)));
        assert_eq!(view.hovered_part(), Some(1));
        assert_eq!(
            view.hovered_selection(),
            Some(SelectionRef::element(7, "Face2"))
        );
        assert_eq!(view.take_selection(), None, "hover is not a click");

        view.handle_pointer([98.0, 2.0]);
        assert_eq!(view.hovered(), None);
        assert_eq!(view.hovered_part(), None);
        assert_eq!(view.hovered_selection(), None);
    }

    #[test]
    fn an_untagged_mesh_selects_the_whole_object() {
        let mut view = identity_viewport(triangle_scene_with_id(9));
        view.handle_button([50.0, 50.0], 1, true);
        view.handle_button([50.0, 50.0], 1, false);
        let event = view.take_selection().expect("a selection");
        let SelectionEvent::Picked { reference, anchor, .. } = event else {
            panic!("not a pick: {event:?}");
        };
        assert_eq!(reference, SelectionRef::whole(9));
        assert!(anchor.is_some(), "the click carries its world point");
    }

    #[test]
    fn clicking_empty_space_clears_the_selection() {
        let mut view = identity_viewport(triangle_scene_with_id(9));
        view.handle_button([5.0, 5.0], 1, true);
        assert!(view.handle_button([5.0, 5.0], 1, false));
        assert_eq!(view.take_selection(), Some(SelectionEvent::Cleared));
    }

    #[test]
    fn an_orbit_drag_is_not_a_selection() {
        let mut view = identity_viewport(triangle_scene_with_id(9));
        view.handle_button([50.0, 50.0], 1, true);
        assert!(view.drag_move([70.0, 50.0]));
        view.handle_button([70.0, 50.0], 1, false);
        assert_eq!(view.take_selection(), None, "an orbit selects nothing");
    }

    #[test]
    fn a_non_selectable_item_is_not_selected() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab().with_selectable(false)));
        view.refresh();

        view.handle_button([30.0, 50.0], 1, true);
        view.handle_button([30.0, 50.0], 1, false);
        assert_eq!(view.take_selection(), Some(SelectionEvent::Cleared));
    }

    #[test]
    fn to_local_subtracts_the_element_window_origin() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());

        // gpui reports window-relative positions; with the element at window (80, 40) a
        // report of (100, 60) is element-local (20, 20).
        viewport.last_bounds = Some(Bounds::new(
            point(px(80.0), px(40.0)),
            size(px(640.0), px(480.0)),
        ));
        assert_eq!(viewport.to_local(point(px(100.0), px(60.0))), [20.0, 20.0]);

        // Before the first prepaint there is no origin; pass the point through.
        viewport.last_bounds = None;
        assert_eq!(viewport.to_local(point(px(100.0), px(60.0))), [100.0, 60.0]);
    }

    /// A contextual trigger supplies **window** coordinates; the viewport resolves
    /// them against its element origin and runs the same pick a click uses.
    #[test]
    fn a_window_position_repicks_through_the_element_origin() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab()));
        view.refresh();
        view.last_bounds = Some(Bounds::new(
            point(px(80.0), px(40.0)),
            size(px(640.0), px(480.0)),
        ));

        // Window (110, 90) is element-local (30, 50): the slab's left face.
        assert!(view.handle_pointer_at(point(px(110.0), px(90.0))));
        assert_eq!(
            view.hover_report().target,
            Some(SelectionRef::element(7, "Face1"))
        );

        // Window (10, 10) is outside the element: empty space, not a stale target.
        view.handle_pointer_at(point(px(10.0), px(10.0)));
        assert_eq!(view.hover_report().target, None);
    }

    /// A typed delta previews as a temporary transform on exactly the named items; it
    /// never rewrites the placement, and clearing drops the ghost.
    #[test]
    fn a_typed_translation_previews_only_the_named_entities() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(
            Stage::new()
                .with_item(named_slab_for(7))
                .with_item(named_slab_for(8)),
        );
        view.refresh();

        assert!(view.preview_transform(&[7], Some(Matrix4::translation(5.0, 2.0, 0.0))));
        let preview = view
            .stage
            .item(7)
            .and_then(|item| item.temporary_transform())
            .expect("the target previews");
        assert_eq!(
            preview.transform(&Vector3::zero()),
            Vector3::new(5.0, 2.0, 0.0)
        );
        assert!(
            view.stage
                .item(8)
                .and_then(|item| item.temporary_transform())
                .is_none(),
            "an unlisted item is untouched"
        );

        // Clearing is the cancel path: no temp transform survives.
        assert!(view.preview_transform(&[], None));
        assert!(
            view.stage
                .item(7)
                .and_then(|item| item.temporary_transform())
                .is_none()
        );
    }

    /// The matrix input carries rotation, not just an offset: the whole matrix lands on
    /// the item, and an empty selection (with a matrix supplied) is still a cancel.
    #[test]
    fn a_matrix_preview_lands_with_its_rotation() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(
            Stage::new()
                .with_item(named_slab_for(7))
                .with_item(named_slab_for(8)),
        );
        view.refresh();

        // A quarter turn about Z plus an offset: a translation-only implementation
        // would drop the off-diagonal entries.
        let turn = Rotation::from_axis_angle(
            &Vector3::new(0.0, 0.0, 1.0),
            std::f64::consts::FRAC_PI_2,
        )
        .to_matrix();
        let transform = Matrix4::translation(2.0, 3.0, 0.0).mul(&turn);
        assert_ne!(turn.m[1], 0.0, "the fixture really rotates");

        assert!(view.preview_transform(&[7], Some(transform)));
        let preview = view
            .stage
            .item(7)
            .and_then(|item| item.temporary_transform())
            .expect("the target previews");
        assert_eq!(preview, transform, "the whole matrix reaches the item");
        assert_ne!(
            preview.m[1], 0.0,
            "the rotation entries survive, not just the offset"
        );
        assert_eq!((preview.m[3], preview.m[7], preview.m[11]), (2.0, 3.0, 0.0));
        assert!(
            view.stage
                .item(8)
                .and_then(|item| item.temporary_transform())
                .is_none(),
            "an unlisted item is untouched"
        );

        // `None` clears, and so does an empty selection: both are the cancel path.
        assert!(view.preview_transform(&[7], None));
        assert!(
            view.stage
                .item(7)
                .and_then(|item| item.temporary_transform())
                .is_none()
        );
        assert!(view.preview_transform(&[7], Some(transform)));
        assert!(view.preview_transform(&[], Some(transform)));
        assert!(
            view.stage
                .item(7)
                .and_then(|item| item.temporary_transform())
                .is_none(),
            "an empty selection cancels even with a matrix"
        );
    }

    /// A drag tick moves the packet's world matrix; it must not queue a re-emit of the
    /// stage. The re-emit is a vertex-count rebuild (the reason a drag stuttered on a large
    /// document), while `ShapeItem::emit` already carries the transform in the packet state.
    #[test]
    fn a_preview_tick_patches_the_packet_transform_without_re_emitting() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab_for(7)));
        view.refresh();
        let drawn = view.queue.len();
        assert!(drawn > 0, "the stage emitted something to patch");
        let before = view.queue.packets[0].state.world_transform;

        assert!(view.preview_transform(&[7], Some(Matrix4::translation(5.0, 0.0, 0.0))));

        assert!(!view.stage_dirty, "a preview must not queue a re-emit");
        assert_eq!(view.queue.len(), drawn, "the same packets are drawn");
        for packet in &view.queue.packets {
            assert_eq!(
                packet.state.world_transform.transform(&Vector3::zero()),
                Vector3::new(5.0, 0.0, 0.0),
                "every packet of the item carries the preview"
            );
        }

        // Clearing is the same path, and it restores every item.
        assert!(view.preview_transform(&[7], None));
        assert!(!view.stage_dirty);
        assert_eq!(view.queue.packets[0].state.world_transform, before);
    }

    /// A commit hands the viewport a rebuilt stage. When the only difference is where an
    /// item is, the queue must be patched rather than rebuilt: replacing the stage
    /// re-emits every vertex *and* allocates fresh mesh ids, which miss the renderer's
    /// `(mesh_id, generation)` upload cache — so a rigid commit paid a CPU re-emit and a
    /// GPU re-upload for a body that had not changed.
    #[test]
    fn a_commit_that_only_moved_patches_instead_of_re_emitting() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        // One item, kept across the commit: a sync that leaves the geometry alone hands
        // over the geometry it already drew (that is what makes the patch possible).
        let resting = named_slab_for(7);
        view.set_stage(Stage::new().with_item(resting.clone()));
        view.refresh();
        let drawn = view.queue.len();
        assert!(drawn > 0, "the stage emitted something to patch");
        assert!(!view.stage_dirty);

        // The stage a commit syncs back: the same item, moved. The origin comes from the
        // placement's base point, so it moves too — and it is the gizmo's anchor, so it
        // has to be adopted rather than compared.
        let moved = resting
            .with_placement(Placement::new(
                Vector3::new(5.0, 0.0, 0.0),
                Rotation::identity(),
            ))
            .with_origin(Some([5.0, 0.0, 0.0]));
        view.set_stage(Stage::new().with_item(moved));

        assert!(!view.stage_dirty, "a move must not queue a re-emit");
        assert_eq!(view.queue.len(), drawn, "the same packets are drawn");
        assert_eq!(
            view.stage().item(7).and_then(|item| item.origin()),
            Some([5.0, 0.0, 0.0]),
            "the kept item carries the committed origin"
        );
        for packet in &view.queue.packets {
            assert_eq!(
                packet.state.world_transform.transform(&Vector3::zero()),
                Vector3::new(5.0, 0.0, 0.0),
                "every packet carries the committed placement"
            );
        }
    }

    /// The patch path is only for a move: anything else the packets encode must still
    /// rebuild, or the change would never reach the screen.
    #[test]
    fn a_commit_that_changed_a_body_still_re_emits() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab_for(7)));
        view.refresh();
        assert!(!view.stage_dirty);

        // A surface colour is baked into the packets, not into a world matrix.
        let mut recoloured = named_slab_for(7);
        recoloured.set_surface_color([1.0, 0.0, 0.0, 1.0]);
        view.set_stage(Stage::new().with_item(recoloured));
        assert!(view.stage_dirty, "a colour change is not a move");

        // So is a different set of items.
        view.refresh();
        view.set_stage(Stage::new());
        assert!(view.stage_dirty, "an empty stage is not a move");
    }

    /// Clearing a preview sweeps the whole stage, so a transform another path wrote
    /// cannot survive a cancel and strand a ghost.
    #[test]
    fn clearing_a_preview_drops_a_transform_another_path_left_behind() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(
            Stage::new()
                .with_item(named_slab_for(7))
                .with_item(named_slab_for(8)),
        );
        view.refresh();

        // Path A: a typed preview on 7.
        assert!(view.preview_transform(&[7], Some(Matrix4::translation(5.0, 0.0, 0.0))));
        // Path B: something else (a stale HUD, a cancelled drag) wrote item 8.
        view.stage
            .items_mut()
            .iter_mut()
            .find(|item| item.entity_id() == 8)
            .expect("item 8")
            .set_temporary_transform(Some(Matrix4::translation(9.0, 9.0, 9.0)));

        // Cancelling the preview must drop 8's transform too, not just 7's.
        assert!(view.preview_transform(&[], None));
        for entity in [7, 8] {
            assert!(
                view.stage
                    .item(entity)
                    .and_then(|item| item.temporary_transform())
                    .is_none(),
                "entity {entity} must not keep a ghost transform"
            );
        }
    }

    #[test]
    fn the_element_size_drives_the_camera_viewport_and_the_backend() {
        let camera = Camera {
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_navicube(NaviCube::new(Viewport::new([640, 480], 1.0)));
        let cube_before = viewport.navicube.as_ref().unwrap().rect();

        // An 800x600 logical element at 2x is 1600x1200 device pixels.
        assert!(viewport.apply_element_size([800.0, 600.0], 2.0));
        assert_eq!(viewport.camera.viewport.device_size(), [1600, 1200]);
        assert_eq!(viewport.camera.viewport.device_pixel_ratio(), 2.0);
        assert_eq!(viewport.view().last_resize, Some([1600, 1200]));
        assert_eq!(viewport.view().resize_calls, 1);
        assert_ne!(
            viewport.navicube.as_ref().unwrap().rect(),
            cube_before,
            "the navigation cube follows the resize"
        );
        // The overlay works in device pixels: a 100-logical cube gives a 147.79-logical
        // box, i.e. 296 device px at 2x, centred in a 248-logical (496-device) chrome
        // column inset by the 8-logical (16-device) margin, mapping back to 148 logical.
        let cube = viewport.navicube.as_ref().unwrap();
        assert_eq!(cube.rect().width, 296, "physical size is logical × dpr");
        assert_eq!(cube.rect().x, 1600 - 16 - 496 + (496 - 296) / 2);
        let [left, _, right, _] = cube.logical_rect();
        assert!(
            (right - left - 148.0).abs() < 1e-6,
            "the logical extent is unchanged"
        );

        // A redundant report does not touch the backend again.
        assert!(!viewport.apply_element_size([800.0, 600.0], 2.0));
        assert_eq!(viewport.view().resize_calls, 1, "an unchanged size is a no-op");
    }

    /// A presenter with a fixed status, recording how often `draw` ran and returning
    /// `pick` (when set) as its G-buffer hit.
    struct TestPresenter {
        status: PresenterStatus,
        draws: Rc<std::cell::Cell<u32>>,
        size: [u32; 2],
        pick: Option<u32>,
        /// Whether the presenter defers a drawn frame to the next paint, like the dma-buf
        /// ring.
        defers: bool,
    }

    impl Presenter for TestPresenter {
        fn status(&self) -> PresenterStatus {
            self.status
        }
        fn set_size(&mut self, size: [u32; 2]) {
            self.size = size;
        }
        fn prepare(&mut self, _gpu: &mut gpui::GpuCanvasContext) {}
        fn draw(&mut self, _views: &[ViewSpec<'_>]) -> bool {
            self.draws.set(self.draws.get() + 1);
            true
        }
        fn present(&mut self, _gpu: &mut gpui::GpuCanvasContext) {}
        fn defers_presentation(&self) -> bool {
            self.defers
        }
        fn pick_at(
            &mut self,
            _queue: &RenderQueue,
            _camera: &Camera,
            device: [i32; 2],
        ) -> Option<Hit> {
            self.pick.map(|id| Hit {
                id: PickId(id),
                point: [device[0] as f32, device[1] as f32, 0.0],
                normal: [0.0, 0.0, 1.0],
                part: 0,
                element: Some(0),
                topology: Topology::Triangles,
                distance: 1.0,
            })
        }
        fn supports_pick(&self) -> bool {
            self.pick.is_some()
        }
    }

    #[test]
    fn a_ready_presenter_replaces_the_readback_path() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let draws = Rc::new(std::cell::Cell::new(0));
        let presenter = TestPresenter {
            status: PresenterStatus::Ready,
            draws: draws.clone(),
            size: [0, 0],
            pick: None,
            defers: false,
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_presenter(Box::new(presenter));

        assert_eq!(viewport.presenter_status(), Some(PresenterStatus::Ready));
        viewport.apply_element_size([100.0, 100.0], 1.0);
        viewport.refresh();

        assert_eq!(draws.get(), 1, "the presenter draws the frame");
        assert_eq!(
            viewport.view().image_calls, 0,
            "a ready presenter must not trigger a readback"
        );
    }

    /// A paint asked for only so the presenter can hand over the frame it already drew
    /// must not submit another one.
    ///
    /// The dma-buf ring presents only a frame whose GPU work has completed, and that is
    /// never the frame the same paint submitted: a paint shows the previous frame. `render`
    /// therefore asks for one extra paint after a discrete update, and that paint has to be
    /// present-only — a paint that drew would leave a frame it could not present, and the
    /// request would repeat forever.
    #[test]
    fn a_present_only_paint_does_not_draw() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let draws = Rc::new(std::cell::Cell::new(0));
        let presenter = TestPresenter {
            status: PresenterStatus::Ready,
            draws: draws.clone(),
            size: [0, 0],
            pick: None,
            defers: false,
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_presenter(Box::new(presenter));
        viewport.apply_element_size([100.0, 100.0], 1.0);

        viewport.refresh_with(true);
        assert_eq!(draws.get(), 1, "a changed scene draws");

        viewport.refresh_with(false);
        assert_eq!(draws.get(), 1, "a present-only paint submits no frame");
        assert_eq!(
            viewport.view().image_calls, 0,
            "and it does not fall back to a readback either"
        );

        viewport.refresh_with(true);
        assert_eq!(draws.get(), 2, "the next change draws again");
    }

    /// Only a paint that gave the presenter a frame schedules the paint that shows it.
    ///
    /// `present` runs after `render` in the same paint, so a signal from there would
    /// arrive too late to schedule anything; `render` therefore decides from what
    /// `refresh_with` just did. A present-only paint must report that it drew nothing, or
    /// it would ask for another one and the viewport would never stop painting.
    #[test]
    fn only_a_drawing_paint_defers_a_frame() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let presenter = TestPresenter {
            status: PresenterStatus::Ready,
            draws: Rc::new(std::cell::Cell::new(0)),
            size: [0, 0],
            pick: None,
            defers: false,
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_presenter(Box::new(presenter));

        viewport.refresh_with(true);
        assert!(viewport.presenter_drew, "the presenter took a frame");

        viewport.refresh_with(false);
        assert!(!viewport.presenter_drew, "a present-only paint took none");
    }

    #[test]
    fn a_pending_presenter_keeps_the_image_fallback() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let draws = Rc::new(std::cell::Cell::new(0));
        let presenter = TestPresenter {
            status: PresenterStatus::Pending,
            draws: draws.clone(),
            size: [0, 0],
            pick: None,
            defers: false,
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_presenter(Box::new(presenter));

        viewport.apply_element_size([100.0, 100.0], 1.0);
        viewport.refresh();

        assert_eq!(draws.get(), 0, "an uninitialized presenter is not drawn");
        assert_eq!(viewport.view().image_calls, 1, "the image path is still used");
    }

    /// A presenter whose hover pick answers one call late, like the GPU readback: the
    /// position is remembered, so a repeat hover at the same pixel only collects it.
    struct DeferredPresenter {
        /// The pixel a submitted pick asked about.
        point: Option<[i32; 2]>,
        pending: bool,
        /// The resolved answer and the pixel it describes.
        answer: Option<([i32; 2], Option<Hit>)>,
    }

    fn a_hit_on(id: u32, device: [i32; 2]) -> Hit {
        Hit {
            id: PickId(id),
            point: [device[0] as f32, device[1] as f32, 0.0],
            normal: [0.0, 0.0, 1.0],
            part: 0,
            element: Some(0),
            topology: Topology::Triangles,
            distance: 1.0,
        }
    }

    impl Presenter for DeferredPresenter {
        fn status(&self) -> PresenterStatus {
            PresenterStatus::Ready
        }
        fn set_size(&mut self, _size: [u32; 2]) {}
        fn prepare(&mut self, _gpu: &mut gpui::GpuCanvasContext) {}
        fn draw(&mut self, _views: &[ViewSpec<'_>]) -> bool {
            true
        }
        fn present(&mut self, _gpu: &mut gpui::GpuCanvasContext) {}
        fn pick_at(
            &mut self,
            _queue: &RenderQueue,
            _camera: &Camera,
            device: [i32; 2],
        ) -> Option<Hit> {
            Some(a_hit_on(7, device))
        }
        fn hover_pick_at(
            &mut self,
            _queue: &RenderQueue,
            _camera: &Camera,
            device: [i32; 2],
        ) -> Option<Option<Hit>> {
            if self.pending {
                let point = self.point.expect("a pending pick has a position");
                self.pending = false;
                self.answer = Some((point, Some(a_hit_on(7, point))));
            }
            if !self.pending && self.point != Some(device) {
                self.point = Some(device);
                self.pending = true;
            }
            match &self.answer {
                Some((point, hit)) if *point == device => Some(*hit),
                _ => None,
            }
        }
        fn hover_pick_pending(&self) -> bool {
            self.pending
        }
        fn supports_pick(&self) -> bool {
            true
        }
    }

    /// The deferred pick is one move behind, so a pointer that comes to rest would never
    /// show its highlight. `render` re-dispatches the stored hover for exactly that
    /// reason; this is the same sequence, without a window.
    #[test]
    fn a_deferred_pick_is_re_dispatched_without_another_move() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
                .with_presenter(Box::new(DeferredPresenter {
                    point: None,
                    pending: false,
                    answer: None,
                }));

        // The first move only asks for a pick; nothing is under the pointer yet.
        assert!(!viewport.handle_pointer([50.0, 50.0]));
        assert_eq!(viewport.hovered(), None);
        assert!(viewport.hover_pick_outstanding());

        // What `render` does while the answer is outstanding: the same hover again.
        let (logical, modifiers) = viewport.last_hover.expect("the hover is remembered");
        assert!(viewport.handle_pointer_with_modifiers(logical, modifiers));
        assert_eq!(viewport.hovered(), Some(PickId(7)));
        assert!(
            !viewport.hover_pick_outstanding(),
            "the answered pick is not re-submitted for the same pixel"
        );

        // A click there reuses the answer: no second pass, and the same target.
        assert_eq!(
            viewport.resolved_hover(viewport.camera.viewport.to_device([50.0, 50.0])),
            Some(Some(a_hit_on(
                7,
                viewport.camera.viewport.to_device([50.0, 50.0]),
            )))
        );
    }

    #[test]
    fn a_short_navicube_drag_is_a_click_not_an_orbit() {
        let camera = Camera {
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));

        let rect = view.navicube.as_ref().unwrap().rect();
        let centre = [
            rect.x + rect.width as i32 / 2,
            rect.y + rect.height as i32 / 2,
        ];
        let start = viewport_size.to_logical(centre);
        let before = view.camera.view.m;

        // The press begins the gesture; a click would snap on release. The cube owns
        // the gesture, not the scene.
        assert!(!view.handle_button(start, 1, true));
        assert!(view.navicube_drag.is_some());
        assert!(view.orbit_drag.is_none());

        // Movement under the min-drag threshold is still a click: no orbit.
        assert!(!view.drag_move(start));
        assert!(!view.drag_move([start[0] + 1.0, start[1]]));
        assert_eq!(view.camera.view.m, before, "a short drag must not orbit");

        // Past the threshold the drag orbits the camera.
        assert!(view.drag_move([start[0] + 20.0, start[1]]));
        assert_ne!(view.camera.view.m, before, "a long drag orbits");
    }

    #[test]
    fn navicube_negative_space_reaches_the_scene() {
        let camera = Camera {
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));

        let rect = view.navicube.as_ref().unwrap().rect();
        // Inside the gizmo rect but clear of every piece and of the Home button: the
        // top-left of the rect, above the cube. Device coordinates are bottom-left.
        let device = [rect.x + 2, rect.y + rect.height as i32 - 2];
        assert_eq!(
            view.navicube.as_ref().unwrap().hit(device),
            None,
            "the probe point must be negative space"
        );
        let empty = viewport_size.to_logical(device);

        // The neutral hover report names the overlay the click passes through.
        view.handle_pointer(empty);
        let report = view.hover_report().clone();
        assert_eq!(report.through, Some("navicube"));
        assert!(report.target.is_none(), "the probe point is empty space");

        // The press belongs to the scene: the camera orbit starts, the cube does not
        // capture a drag.
        assert!(!view.handle_button(empty, 1, true));
        assert!(view.navicube_drag.is_none());
        assert!(view.orbit_drag.is_some());
        let before = view.camera.view.m;
        assert!(view.drag_move([empty[0] + 30.0, empty[1]]));
        assert_ne!(view.camera.view.m, before, "the scene drag orbits the view");
    }

    #[test]
    fn camera_angles_report_the_viewpoint() {
        let direction = Vector3::new(1.0, 0.9, 1.0).normalize();
        let camera = Camera {
            view: Placement::new(
                Vector3::new(0.0, 0.0, -4.0),
                Rotation::from_vectors(direction, Vector3::new(0.0, 0.0, 1.0)),
            )
            .to_matrix(),
            ..Camera::identity()
        };
        let (azimuth, elevation) = camera_angles(&camera);
        // Z-up: (1, 0.9, 1) is atan2(0.9, 1) ≈ 42° in the XY plane and
        // asin(1/√2.81) ≈ 36.6° above it.
        assert!((azimuth - 42.0).abs() < 0.2, "azimuth {azimuth}");
        assert!((elevation - 36.6).abs() < 0.2, "elevation {elevation}");
    }

    #[test]
    fn camera_angles_keep_a_heading_at_the_pole() {
        use crate::navicube::{Piece, snap_view, yaw_view};

        // A Top snap puts the eye exactly on +Z. The eye has no bearing there, so the
        // screen-right direction supplies one: the canonical top view has +X right and
        // reads 0°, and a yaw turns it instead of freezing at 000°.
        let top = Camera {
            view: snap_view(Piece::TOP, &Camera::identity()),
            ..Camera::identity()
        };
        let (azimuth, elevation) = camera_angles(&top);
        assert!((elevation - 90.0).abs() < 1e-6, "elevation {elevation}");
        assert!(azimuth.abs() < 1e-6, "azimuth {azimuth}");

        let yawed = Camera {
            view: yaw_view(&top, std::f64::consts::FRAC_PI_2),
            ..top
        };
        let (turned, elevation) = camera_angles(&yawed);
        assert!((elevation - 90.0).abs() < 1e-6, "elevation {elevation}");
        let delta = (turned - azimuth + 180.0).rem_euclid(360.0) - 180.0;
        assert!(
            (delta.abs() - 90.0).abs() < 1e-6,
            "azimuth {azimuth} -> {turned}"
        );
    }

    #[test]
    fn the_chrome_sits_beside_the_cube_in_every_corner() {
        use crate::navicube::{Corner, NaviCubeConfig};

        let viewport = Viewport::new([640, 480], 1.0);
        let config = |corner| NaviCubeConfig {
            corner,
            cube_size: 132.0,
            margin: 8.0,
        };
        let rect = |corner| chrome_bar_rect(&NaviCube::new(viewport).with_config(config(corner)));
        // A 132px cube needs a 195px overlay box for the turntable; the bar is centred on
        // that box, so its outer edge keeps the margin.
        assert_eq!(rect(Corner::TopRight), [383.5, 203.0, 631.5, 229.0]);
        assert_eq!(rect(Corner::TopLeft), [7.5, 203.0, 255.5, 229.0]);
        assert_eq!(rect(Corner::BottomLeft), [7.5, 251.0, 255.5, 277.0]);
        assert_eq!(rect(Corner::BottomRight), [383.5, 251.0, 631.5, 277.0]);
    }

    #[test]
    fn the_chrome_pill_is_centred_on_the_cube_in_every_corner() {
        use crate::navicube::{Corner, NaviCubeConfig};

        let viewport = Viewport::new([640, 480], 1.0);
        for corner in [
            Corner::TopLeft,
            Corner::TopRight,
            Corner::BottomLeft,
            Corner::BottomRight,
        ] {
            let cube = NaviCube::new(viewport).with_config(NaviCubeConfig {
                corner,
                cube_size: 132.0,
                margin: 8.0,
            });
            // `logical_rect` is the overlay box; the cube body is drawn centred in it, so
            // its horizontal centre is the painted centre.
            let [left, _, right, _] = cube.logical_rect();
            let bar = chrome_bar_rect(&cube);
            let cube_centre = (left + right) / 2.0;
            let bar_centre = (bar[0] + bar[2]) / 2.0;
            assert!(
                (bar_centre - cube_centre).abs() < 1e-4,
                "{corner:?}: pill centre {bar_centre} != cube centre {cube_centre}"
            );
        }
    }

    #[test]
    fn the_chrome_pill_sits_one_gap_beyond_the_cube() {
        use crate::navicube::{Corner, NaviCubeConfig};

        let viewport = Viewport::new([640, 480], 1.0);
        let cube = |corner| {
            NaviCube::new(viewport).with_config(NaviCubeConfig {
                corner,
                cube_size: 132.0,
                margin: 8.0,
            })
        };
        // A top corner hangs the pill below the cube's logical rect.
        for corner in [Corner::TopLeft, Corner::TopRight] {
            let cube = cube(corner);
            let [_, _, _, bottom] = cube.logical_rect();
            let bar = chrome_bar_rect(&cube);
            assert_eq!(bar[1], bottom + CHROME_GAP, "{corner:?}: pill top");
            assert_eq!(bar[3], bar[1] + CHROME_HEIGHT, "{corner:?}: pill bottom");
        }
        // A bottom corner puts the pill above it.
        for corner in [Corner::BottomLeft, Corner::BottomRight] {
            let cube = cube(corner);
            let [_, top, _, _] = cube.logical_rect();
            let bar = chrome_bar_rect(&cube);
            assert_eq!(bar[3], top - CHROME_GAP, "{corner:?}: pill bottom");
            assert_eq!(
                bar[1],
                top - CHROME_GAP - CHROME_HEIGHT,
                "{corner:?}: pill top"
            );
        }
        assert_eq!(CHROME_GAP, 0.0, "the cube is tucked against the pill");
    }

    #[test]
    fn the_chrome_tracks_the_cubes_device_rounded_rect() {
        // 704×528 device at 1.1× = 640×480 logical. The cube's 100px logical size gives a
        // 147.79px box, which rounds to 163 device pixels; the margin rounds to 9 and the
        // chrome column to 273. The chrome bar must follow the painted rect, exactly as it
        // does at whole ratios.
        let cube = NaviCube::new(Viewport::new([704, 528], 1.1));
        let [left, top, right, bottom] = cube.logical_rect();
        assert!((right - left - 163.0 / 1.1).abs() < 1e-4);
        assert!((left - 477.0 / 1.1).abs() < 1e-4);
        assert!((top - 9.0 / 1.1).abs() < 1e-4);

        let bar = chrome_bar_rect(&cube);
        let centre = (left + right) / 2.0;
        assert!(
            (bar[0] - (centre - CHROME_WIDTH / 2.0)).abs() < 1e-4,
            "the bar is centred on the painted cube"
        );
        assert!((bar[2] - (centre + CHROME_WIDTH / 2.0)).abs() < 1e-4);
        assert_eq!(
            bar[1],
            bottom + CHROME_GAP,
            "the bar sits one gap below the cube"
        );
        assert_eq!(bar[3], bar[1] + CHROME_HEIGHT);
    }

    #[test]
    fn a_press_on_the_chrome_is_reserved_at_two_x() {
        let camera = Camera {
            viewport: Viewport::new([1280, 960], 2.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));

        // 640×480 logical at 2×: the 296px overlay box (a 100px cube plus its turntable) is
        // centred in a 248-logical column inset 8 logical pixels from the corner, and the
        // bar fills that column below it.
        let [left, top, right, bottom] = view.chrome_rect().expect("the cube is placed");
        assert_eq!([left, top, right, bottom], [384.0, 156.0, 632.0, 182.0]);

        let in_bar = [left + 2.0, top + 2.0];
        assert!(view.chrome_contains(in_bar));
        assert!(!view.handle_button(in_bar, 1, true));
        assert!(view.orbit_drag.is_none(), "the chrome owns the press");

        let in_scene = [left + 2.0, bottom + 2.0];
        assert!(!view.chrome_contains(in_scene));
        assert!(!view.handle_button(in_scene, 1, true));
        assert!(view.orbit_drag.is_some(), "below the bar the scene orbits");
    }

    #[test]
    fn the_chrome_does_not_start_a_scene_orbit() {
        let camera = Camera {
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));

        let [x, y, _, _] = view.chrome_rect().expect("the cube is placed");
        let in_bar = [x + 4.0, y + 4.0];
        assert!(view.chrome_contains(in_bar));
        assert!(!view.handle_button(in_bar, 1, true));
        assert!(view.orbit_drag.is_none(), "the chrome owns the press");
        assert!(!view.handle_pointer(in_bar));

        // Outside the bar the scene takes the press as usual.
        let scene = [x + 4.0, y + CHROME_HEIGHT + 4.0];
        assert!(!view.chrome_contains(scene));
        assert!(!view.handle_button(scene, 1, true));
        assert!(view.orbit_drag.is_some());
    }

    #[test]
    fn the_chrome_toggles_projection_without_jumping_the_framing() {
        let camera = Camera {
            view: Placement::new(
                Vector3::new(0.0, 0.0, -4.0),
                Rotation::identity(),
            )
            .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0_f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([640, 480], 1.0),
        };
        let before = camera.projection;
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());

        assert!(!view.is_orthographic());
        assert!(view.set_orthographic(true));
        assert!(view.is_orthographic());
        assert!(!view.set_orthographic(true), "no-op when already orthographic");
        assert!(view.set_orthographic(false));
        assert_eq!(
            view.camera().projection,
            before,
            "toggling back restores the same field of view"
        );
    }

    #[test]
    fn the_chrome_home_starts_a_snap() {
        let camera = Camera {
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        assert!(view.go_home());
        assert!(view.snap.is_some(), "Home animates rather than jumping");
    }

    /// A camera tilted so the ground-plane ring is a proper ellipse (not edge-on).
    fn tilted_camera() -> Camera {
        Camera {
            view: Placement::new(
                Vector3::new(0.0, 0.0, -4.0),
                crate::navicube::view_rotation(std::f64::consts::FRAC_PI_2, 0.5),
            )
            .to_matrix(),
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        }
    }

    #[test]
    fn the_ring_scrubs_yaw_without_rolling() {
        let camera = tilted_camera();
        let viewport_size = camera.viewport;
        let (initial_azimuth, initial_elevation) = camera_angles(&camera);
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        let camera = view.camera().clone();
        view.navicube.as_mut().unwrap().sync(&camera);
        let start = view
            .navicube
            .as_ref()
            .unwrap()
            .ring_point(std::f64::consts::FRAC_PI_2);
        let end = view.navicube.as_ref().unwrap().ring_point(0.0);

        // The press belongs to the projected ring, not the scene.
        assert!(!view.handle_button(start, 1, true));
        assert!(view.ring_drag.is_some());
        assert!(view.orbit_drag.is_none());

        // A quarter turn clockwise around the plane (S -> E) moves the azimuth by −90°.
        assert!(view.drag_move(end));
        let (azimuth, elevation) = camera_angles(view.camera());
        assert!(
            (azimuth - (initial_azimuth - 90.0)).abs() < 2.5,
            "azimuth {azimuth}"
        );
        assert!(
            (elevation - initial_elevation).abs() < 1e-9,
            "elevation {elevation}"
        );

        // Releasing settles on the nearest detent (the pixel-rounded scrub lands ~1° off
        // the exact heading); either way the gesture is over and no scene orbit starts.
        view.handle_button(end, 1, false);
        assert!(view.ring_drag.is_none());
        assert!(view.orbit_drag.is_none());
    }

    #[test]
    fn a_multi_step_ring_scrub_returns_to_its_start() {
        let camera = tilted_camera();
        let viewport_size = camera.viewport;
        let (initial_azimuth, _) = camera_angles(&camera);
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        let camera = view.camera().clone();
        view.navicube.as_mut().unwrap().sync(&camera);

        // The pointer follows the ring **as drawn at press time**: the scrub projects the
        // pointer with the frozen press orientation, so a fixed screen path must return to
        // the same azimuth when the pointer walks back.
        let quarter = std::f64::consts::FRAC_PI_2;
        let path: Vec<[f32; 2]> = (0..=20)
            .map(|i| {
                let angle = quarter * (1.0 - i as f64 / 20.0);
                view.navicube.as_ref().unwrap().ring_point(angle)
            })
            .collect();

        assert!(!view.handle_button(path[0], 1, true));
        for point in &path[1..] {
            assert!(view.drag_move(*point));
            // The render loop re-syncs the cube after every frame; the scrub must not
            // measure its next angle against that rotated ring.
            let camera = view.camera().clone();
            view.navicube.as_mut().unwrap().sync(&camera);
        }
        let (mid, _) = camera_angles(view.camera());
        assert!(
            (mid - (initial_azimuth - 90.0)).abs() < 3.0,
            "quarter turn went to {mid}"
        );

        for point in path.iter().rev().skip(1) {
            assert!(view.drag_move(*point));
            let camera = view.camera().clone();
            view.navicube.as_mut().unwrap().sync(&camera);
        }
        let (end, _) = camera_angles(view.camera());
        assert!(
            (end - initial_azimuth).abs() < 3.0,
            "the scrub did not return to its start ({end} vs {initial_azimuth})"
        );
    }

    #[test]
    fn rapid_opposite_yaws_compose_to_the_start() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity()).to_matrix(),
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        let before = Rotation::from_matrix(&view.camera.view).to_matrix();

        assert!(view.yaw(YawDirection::CounterClockwise));
        let turned = view.snap.as_ref().unwrap().target().to_matrix();
        assert_ne!(turned.m, before.m, "the first yaw changes the pose");

        // The second click happens before the animation finishes; it must compose from
        // the pending target, not from the half-turned camera.
        assert!(view.yaw(YawDirection::Clockwise));
        let target = view.snap.as_ref().unwrap().target().to_matrix();
        for (a, b) in target.m.iter().zip(before.m.iter()) {
            assert!((a - b).abs() < 1e-9, "rapid opposite yaws did not cancel");
        }
    }

    #[test]
    fn a_ring_release_near_a_detent_snaps() {
        let camera = tilted_camera();
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        let camera = view.camera().clone();
        view.navicube.as_mut().unwrap().sync(&camera);
        let start = view
            .navicube
            .as_ref()
            .unwrap()
            .ring_point(std::f64::consts::FRAC_PI_2);
        // Five degrees past the 90° detent, in the ring plane.
        let near = view
            .navicube
            .as_ref()
            .unwrap()
            .ring_point(85.0_f64.to_radians());

        assert!(!view.handle_button(start, 1, true));
        assert!(view.drag_move(near));
        let (azimuth, _) = camera_angles(view.camera());
        assert!((azimuth - 85.0).abs() < 3.0, "azimuth {azimuth}");
        assert!(view.handle_button(near, 1, false), "the detent captures");
        assert!(view.snap.is_some());
    }

    #[test]
    fn a_chrome_yaw_starts_a_quarter_turn() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity()).to_matrix(),
            viewport: Viewport::new([640, 480], 1.0),
            ..Camera::identity()
        };
        let viewport_size = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, triangle_scene())
            .with_navicube(NaviCube::new(viewport_size));
        let before = view.camera.view;
        let (azimuth_before, elevation_before) = camera_angles(view.camera());

        assert!(view.yaw(YawDirection::Clockwise));
        assert_eq!(view.camera.view, before, "the yaw is animated, not instant");
        assert!(view.ring_drag.is_none());
        assert!(view.navicube_drag.is_none());
        assert!(view.orbit_drag.is_none());

        let snap = view.snap.as_ref().expect("a yaw animation");
        let mut end = view.camera().clone();
        end.view = snap.view_at(Duration::from_millis(220));
        let (azimuth, elevation) = camera_angles(&end);
        // Clockwise turns the eye clockwise: the azimuth drops by 90°, elevation is kept.
        let delta = (azimuth - (azimuth_before - 90.0) + 180.0).rem_euclid(360.0) - 180.0;
        assert!(delta.abs() < 1e-6, "azimuth {azimuth_before} -> {azimuth}");
        assert!((elevation - elevation_before).abs() < 1e-9);
    }

    #[test]
    fn a_released_orbit_glides_and_damps() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        view.orbit_velocity = [600.0, 0.0];
        view.last_drag_time = Some(Instant::now());
        view.start_inertia();
        assert!(view.inertia.is_some(), "a fast release glides");

        let before = view.camera.view.m;
        assert!(view.step_inertia_by(Duration::from_millis(16)));
        assert_ne!(view.camera.view.m, before, "the glide orbits the camera");

        let mut steps = 1;
        while view.step_inertia_by(Duration::from_millis(16)) {
            steps += 1;
            assert!(steps < 1000, "the glide must decay to a stop");
        }
        assert!(view.inertia.is_none());
    }

    #[test]
    fn releasing_after_a_pause_does_not_glide() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        view.orbit_velocity = [600.0, 0.0];
        view.last_drag_time = Some(Instant::now() - Duration::from_millis(400));
        view.start_inertia();
        assert!(view.inertia.is_none(), "a paused pointer releases without a fling");
    }

    #[test]
    fn a_press_stops_an_inertial_glide() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        view.inertia = Some(Inertia {
            velocity: [600.0, 0.0],
            last: Instant::now(),
        });
        assert!(!view.handle_button([20.0, 20.0], 1, true));
        assert!(view.inertia.is_none(), "grabbing the view stops the glide");
        assert!(view.orbit_drag.is_some());
    }

    #[test]
    fn a_scene_drag_orbits_the_camera() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        let before = view.camera.view.m;

        // A press on the scene starts a possible orbit; the threshold keeps a click a
        // click, and the next move past it rotates the camera.
        assert!(!view.handle_button([5.0, 5.0], 1, true));
        assert!(!view.drag_move([5.0, 5.0]));
        assert!(view.drag_move([35.0, 5.0]));
        assert_ne!(view.camera.view.m, before, "a scene drag rotates the view");
        view.handle_button([35.0, 5.0], 1, false);
    }

    /// An armed creation tool never locks the camera: a press is decided on the release.
    ///
    /// Held and dragged, the left button orbits the view — even with the pointer over the
    /// plane the tool would place on, which covers every pixel below the horizon. Released
    /// back in place, it is a click, and the tool places its point **at the press**.
    #[test]
    fn an_armed_tool_leaves_the_camera_the_drag() {
        let armed = |eye: f64| {
            let camera = Camera {
                view: Placement::new(Vector3::new(0.0, 0.0, eye), Rotation::identity())
                    .to_matrix(),
                projection: Projection::Perspective {
                    fov_y: 0.8,
                    near: 0.1,
                    far: 100.0,
                },
                viewport: Viewport::new([100, 100], 1.0),
            };
            let mut view =
                InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
            // A grid on the plane, so a hover away from the origin resolves a point (the
            // plane's own origin is the only candidate otherwise).
            view.set_snap_grid(Some(0.25));
            view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
            view
        };

        // A click over the plane: the press is held for the camera, the release in place
        // hands it to the tool, which places a point where the ghost is.
        let mut view = armed(-4.0);
        assert!(
            !view.handle_button([50.0, 50.0], 1, true),
            "the press is held back until the release decides"
        );
        assert!(view.orbit_drag.is_some(), "the press arms the camera");
        // It is still a possible click, not a drag: the tool keeps its ghost under the
        // pointer, which is where the point lands when the button comes up.
        assert!(
            view.handle_pointer([70.0, 40.0]),
            "the ghost still follows while the press is held"
        );
        assert!(!view.transient.is_empty(), "a held press draws the ghost");
        let ghost = view
            .tool()
            .expect("armed")
            .items()
            .last()
            .expect("the marker")
            .positions()
            .to_vec();
        assert!(
            view.handle_button([70.0, 40.0], 1, false),
            "the release in place delivers the click"
        );
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "a click places the point"
        );
        assert_eq!(
            view.tool()
                .expect("armed")
                .items()
                .last()
                .expect("the marker")
                .positions()
                .to_vec(),
            ghost,
            "the point lands where the ghost was, not back at the press"
        );

        // The same press, dragged: the view orbits and the tool keeps its one point.
        // The press is taken away from the placed vertex, so it is not the tool's own
        // vertex drag.
        let before = view.camera.view.m;
        assert!(!view.handle_button([30.0, 30.0], 1, true));
        assert!(view.drag_move([60.0, 30.0]), "the drag orbits the camera");
        assert_ne!(view.camera.view.m, before, "the view actually rotated");
        assert!(view.handle_button([60.0, 30.0], 1, false));
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "a drag places nothing"
        );
    }

    #[test]
    fn scrolling_zooms_the_camera() {
        let camera = Camera {
            view: Placement::new(
                Vector3::new(0.0, 0.0, -4.0),
                Rotation::identity(),
            )
            .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        let distance = |m: &[f64; 16]| (m[3] * m[3] + m[7] * m[7] + m[11] * m[11]).sqrt();
        let before = distance(&view.camera.view.m);

        // A wheel-up notch moves the eye towards the scene; wheel-down restores it.
        assert!(view.handle_scroll(1.0));
        let zoomed = distance(&view.camera.view.m);
        assert!(zoomed < before, "scroll up zooms in: {zoomed} < {before}");
        assert!(view.handle_scroll(-1.0));
        assert!((distance(&view.camera.view.m) - before).abs() < 1e-9);
    }

    /// The queue is world space, so no camera gesture needs to re-emit it.
    ///
    /// `recompile` re-emits every stage item — ~0.9 s on the 900a assembly, and it
    /// grows with the document — and the wheel was the one camera gesture that still
    /// paid it, on every notch. A recompile clears `hover_answer`; a camera move keeps
    /// it, so that is the observable difference.
    #[test]
    fn a_camera_gesture_does_not_re_emit_the_stage() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        // Fit needs something to frame.
        view.set_stage(Stage::new().with_item(named_slab()));

        // A hover answer is cleared by a recompile and kept by a camera move.
        view.hover_answer = Some(HoverAnswer {
            device: [0, 0],
            camera: view.camera.clone(),
            hit: None,
        });
        assert!(view.handle_scroll(1.0), "the wheel zoomed");
        assert!(
            view.hover_answer.is_some(),
            "a wheel notch re-emitted the queue instead of moving the camera"
        );

        view.hover_answer = Some(HoverAnswer {
            device: [0, 0],
            camera: view.camera.clone(),
            hit: None,
        });
        assert!(view.frame_stage(), "the stage frames");
        assert!(view.hover_answer.is_some(), "Fit re-emitted the queue");

        view.hover_answer = Some(HoverAnswer {
            device: [0, 0],
            camera: view.camera.clone(),
            hit: None,
        });
        assert!(view.toggle_projection(), "the projection toggled");
        assert!(
            view.hover_answer.is_some(),
            "a projection switch re-emitted the queue"
        );

        // The assertion has teeth: a real scene change still recompiles.
        view.hover_answer = Some(HoverAnswer {
            device: [0, 0],
            camera: view.camera.clone(),
            hit: None,
        });
        assert!(view.set_grid(true), "the grid switched on");
        assert!(
            view.hover_answer.is_none(),
            "a scene change must still recompile"
        );
    }

    /// A view with a hardware pick path: it reports id `42` wherever there is a queue to
    /// pick, ignoring the scene, so a test can tell it apart from the CPU ray cast (which
    /// would report `PickId(0)` at the centre).
    struct HardwarePickView;

    impl InventorView for HardwarePickView {
        type Surface = ();
        type Error = std::io::Error;

        fn size(&self) -> [u32; 2] {
            [100, 100]
        }
        fn draw(&mut self, _queue: &RenderQueue, _camera: &Camera) -> Result<(), Self::Error> {
            Ok(())
        }
        fn borrow_surface(&self) -> Option<&()> {
            None
        }
        fn image(&mut self) -> Result<ImageData, Self::Error> {
            Ok(ImageData::default())
        }
        fn supports_pick(&self) -> bool {
            true
        }
        fn pick_at(
            &mut self,
            queue: &RenderQueue,
            _camera: &Camera,
            device: [i32; 2],
        ) -> Option<Hit> {
            (!queue.is_empty()).then_some(Hit {
                id: PickId(42),
                point: [device[0] as f32, device[1] as f32, 0.0],
                normal: [0.0, 0.0, 1.0],
                part: 0,
                element: Some(0),
                topology: Topology::Triangles,
                distance: 1.0,
            })
        }
    }

    #[test]
    fn the_viewport_prefers_a_hardware_pick_when_the_backend_has_one() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(HardwarePickView, camera, triangle_scene())
            .with_listener(Box::new(HoverProbe::default()));

        // The CPU path would report `PickId(0)` over the triangle; the backend's hardware
        // pick reports 42, so seeing 42 proves it was preferred.
        assert!(viewport.handle_pointer([50.0, 50.0]));
        assert_eq!(viewport.hovered(), Some(PickId(42)));
    }

    #[test]
    fn a_ready_presenters_g_buffer_pick_is_preferred() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let presenter = TestPresenter {
            status: PresenterStatus::Ready,
            draws: Rc::new(std::cell::Cell::new(0)),
            size: [0, 0],
            pick: Some(99),
            defers: false,
        };
        // `HardwarePickView` would report 42; the presenter's window-device G-buffer
        // reports 99 and must win, for hover and for button events alike.
        let button_hit = Rc::new(std::cell::Cell::new(None));
        let mut viewport = InventorViewport::new(HardwarePickView, camera, triangle_scene())
            .with_presenter(Box::new(presenter))
            .with_listener(Box::new(HoverProbe::default()))
            .with_listener(Box::new(ButtonHitProbe(button_hit.clone())));

        assert!(viewport.handle_pointer([50.0, 50.0]));
        assert_eq!(viewport.hovered(), Some(PickId(99)));

        viewport.handle_button([50.0, 50.0], 1, true);
        assert_eq!(
            button_hit.get(),
            Some(99),
            "the button event used the presenter's G-buffer pick"
        );
    }

    #[test]
    fn viewport_compiles_the_scene_it_is_given() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let scene = triangle_scene();
        let expected = compile_with_base(&scene, &camera.viewport, None)
            .expect("the triangle scene compiles")
            .0
            .len();
        let viewport = InventorViewport::new(fake(ImageData::default()), camera, scene);
        assert_eq!(viewport.queue.len(), expected);
        assert_eq!(viewport.scene().root.children.len(), 3);
    }

    #[test]
    fn a_navicube_directive_hosts_an_overlay() {
        use ferrocad_graphics::Rect;

        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let directive = NaviCubeDirective {
            rect: Rect::new(60, 60, 40, 40),
            orientation: None,
            hilite: None,
            orthographic: true,
        };
        let mut scene = triangle_scene();
        scene.root.children.push(Node {
            kind: NodeKind::NaviCube(directive),
            children: vec![],
        });

        let mut viewport = InventorViewport::new(fake(ImageData::default()), camera, scene);

        // The directive hosts exactly one overlay at its rect, with geometry of its own,
        // while the main queue still holds only the triangle.
        assert_eq!(viewport.directive_cubes.len(), 1);
        assert_eq!(viewport.directive_cubes[0].1.rect(), Rect::new(60, 60, 40, 40));
        assert!(!viewport.directive_cubes[0].1.view().queue.is_empty());
        assert_eq!(viewport.queue.len(), 1);

        // Drawing routes the overlay through the fake view without panicking.
        viewport.refresh();
    }

    #[test]
    fn a_stage_item_is_merged_into_the_viewport_queue() {
        use ferrocad_stage::{DrawMode, ShapeItem, Stage};

        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            camera,
            triangle_scene(),
        );
        let base = viewport.queue.len();
        assert!(base >= 1, "the inventor scene compiles to at least one packet");

        // An item added through the stage accessor is merged on the next draw (refresh
        // rebuilds the queue, then renders it).
        viewport.stage_mut().add_item(
            ShapeItem::new(5)
                .with_draw_mode(DrawMode::Shaded)
                .with_shape(
                    vec![[0.0, 0.0, 0.5], [1.0, 0.0, 0.5], [0.0, 1.0, 0.5]],
                    vec![],
                    vec![0, 1, 2],
                    vec![],
                ),
        );
        viewport.refresh();
        assert_eq!(viewport.queue.len(), base + 1);
        assert!(viewport.queue.packets.iter().any(|p| p.state.id == PickId(5)));

        // Replacing the stage drops the item again.
        viewport.set_stage(Stage::new());
        viewport.refresh();
        assert_eq!(viewport.queue.len(), base);
    }

    #[test]
    fn a_tool_receives_pointer_events_and_its_items_are_drawn() {
        use ferrocad_graphics::Topology;
        use ferrocad_stage::PolylineTool;

        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            camera,
            triangle_scene(),
        )
        .with_tool(Box::new(PolylineTool::new()));

        // Nothing transient is drawn until the tool sees an event.
        assert!(viewport.transient.is_empty());

        // A left **press** is held back for the camera (see
        // `an_armed_tool_leaves_the_camera_the_drag`), so it draws nothing yet;
        // the release back in place delivers the click, and the tool emits a band and a
        // marker (wireframe) for the overlay.
        assert!(!viewport.handle_button([50.0, 50.0], 1, true));
        assert!(viewport.handle_button([50.0, 50.0], 1, false));
        assert!(
            !viewport.transient.is_empty(),
            "the tool should emit transient visuals"
        );
        assert!(
            viewport
                .transient
                .packets
                .iter()
                .all(|packet| packet.topology == Topology::Lines),
            "transient visuals are wireframe"
        );

        // The draw path (scene + transient overlay) runs cleanly on the fake view.
        viewport.refresh();
    }

    /// The Inspect hand paints its filtered target on the stage: the whole body for a
    /// whole reference, the named part for `Face2`, and nothing when the target leaves.
    #[test]
    fn the_inspect_highlight_paints_the_filtered_scope() {
        use ferrocad_geom::SelectionRef;

        let mut view = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            perspective_camera([100, 100]),
            triangle_scene(),
        );
        let mut stage = Stage::new();
        stage.add_item(named_slab());
        view.set_stage(stage);

        assert!(
            view.stage().item(7).unwrap().highlight().is_empty(),
            "nothing is painted at rest"
        );

        assert!(view.set_inspect_highlight(&[SelectionRef::element(7, "Face2")]));
        assert_eq!(view.stage().item(7).unwrap().highlight().to_vec(), vec![1]);
        assert!(
            !view.set_inspect_highlight(&[SelectionRef::element(7, "Face2")]),
            "the same scope does not repaint"
        );

        assert!(view.set_inspect_highlight(&[SelectionRef::whole(7)]));
        assert_eq!(
            view.stage().item(7).unwrap().highlight().to_vec(),
            vec![0, 1],
            "a whole body is every part the slab carries"
        );

        assert!(view.set_inspect_highlight(&[]));
        assert!(view.stage().item(7).unwrap().highlight().is_empty());
    }

    /// A 45° perspective camera at `(0, 0, 5)` looking toward the origin.
    fn perspective_camera(size: [u32; 2]) -> Camera {
        use ferrocad_types::{Placement, Rotation, Vector3};
        Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -5.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: ferrocad_graphics::Viewport::new(size, 1.0),
        }
    }

    /// A three-quarter camera for the gizmo tests. An axis-aligned view fades the axis
    /// and the two planes that collapse to a line, so the handle-count and packet-count
    /// tests need every handle live.
    fn gizmo_camera(size: [u32; 2]) -> Camera {
        use ferrocad_types::{Placement, Rotation, Vector3};
        let rotation =
            Rotation::from_axis_angle(&Vector3::new(1.0, 0.0, 0.0), (-35.0_f64).to_radians())
                .multiply(&Rotation::from_axis_angle(
                    &Vector3::new(0.0, 0.0, 1.0),
                    35.0_f64.to_radians(),
                ));
        Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -5.0), rotation).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: ferrocad_graphics::Viewport::new(size, 1.0),
        }
    }

    /// A 100×100 viewport with a triangle at the origin and one gizmo target.
    fn gizmo_view(
        gizmo: TransformGizmo,
    ) -> (InventorViewport<FakeView>, ferrocad_graphics::Viewport) {
        use ferrocad_stage::ShapeItem;

        let camera = gizmo_camera([100, 100]);
        let viewport = camera.viewport;
        let mut stage = Stage::new();
        stage.add_item(ShapeItem::new(42).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        ));
        let mut view = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            camera,
            triangle_scene(),
        );
        view.set_stage(stage);
        view.set_gizmo(Some(gizmo));
        view.refresh();
        (view, viewport)
    }

    fn preview(view: &InventorViewport<FakeView>) -> Option<ferrocad_types::Matrix4> {
        view.stage()
            .items()
            .iter()
            .find(|item| item.entity_id() == 42)
            .and_then(|item| item.temporary_transform())
    }

    /// A mode change is a handle-set change: the compiled overlay must be rebuilt,
    /// not just the stage object, or the old handles stay pickable.
    #[test]
    fn changing_the_gizmo_mode_rebuilds_the_handle_overlay() {
        use ferrocad_stage::GizmoMode;

        let (mut view, _viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let (rotate, _viewport) =
            gizmo_view(TransformGizmo::new(42, Vector3::zero(), GizmoMode::Rotate));
        assert_ne!(
            view.gizmo_queue.len(),
            rotate.gizmo_queue.len(),
            "the two modes compile different overlays"
        );

        assert!(view.set_gizmo_mode(GizmoMode::Rotate));
        assert_eq!(view.gizmo().expect("a gizmo").mode(), GizmoMode::Rotate);
        assert_eq!(
            view.gizmo_queue.len(),
            rotate.gizmo_queue.len(),
            "the compiled overlay matches the ring-only gizmo"
        );
        assert!(
            !view.set_gizmo_mode(GizmoMode::Rotate),
            "setting the same mode is a no-op"
        );
    }

    /// The viewport hosts the registry **set**: the session narrows which kind is
    /// offered, and changing the verb re-narrows in place instead of replacing the one
    /// gizmo, so no registered kind is lost.
    #[test]
    fn hosting_a_set_re_narrows_without_dropping_the_other_kinds() {
        use ferrocad_stage::{GizmoKind, GizmoSet, TransformGizmo};

        let camera = gizmo_camera([100, 100]);
        let mut stage = Stage::new();
        stage.add_item(ShapeItem::new(42).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        ));
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        view.set_stage(stage);
        view.set_gizmos(GizmoSet::new(vec![
            TransformGizmo::translate(42, Vector3::zero()),
            TransformGizmo::rotate(42, Vector3::zero()),
            TransformGizmo::universal(42, Vector3::zero()),
        ]));
        view.refresh();

        assert_eq!(view.gizmos().len(), 3, "the registry's whole set is hosted");
        assert_eq!(
            view.gizmos().offered().len(),
            1,
            "one control is offered at the shared origin"
        );
        assert_eq!(
            view.gizmo().expect("a gizmo").kind(),
            GizmoKind::Translate,
            "the session defaults to the registry's specific translate entry"
        );
        let translate_packets = view.gizmo_queue.len();

        assert!(view.set_gizmo_mode(GizmoKind::Rotate));
        assert_eq!(view.gizmos().len(), 3, "re-narrowing keeps every entry");
        assert_eq!(view.gizmo().expect("a gizmo").kind(), GizmoKind::Rotate);
        let rotate_packets = view.gizmo_queue.len();
        assert_ne!(translate_packets, rotate_packets, "the overlay was rebuilt");

        assert!(view.set_gizmo_mode(GizmoKind::Universal));
        assert_eq!(view.gizmo().expect("a gizmo").kind(), GizmoKind::Universal);
        assert!(
            view.gizmo_queue.len() > rotate_packets,
            "universal draws both handle sets"
        );
        assert!(
            !view.set_gizmo_mode(GizmoKind::Universal),
            "the same session is a no-op"
        );
    }

    /// A press is dispatched to the entry the set's priority named, and only that entry
    /// drags. An earlier gizmo's stem shadows a later gizmo's origin handle at the same
    /// pixel.
    #[test]
    fn the_highest_priority_gizmo_takes_the_press() {
        use ferrocad_stage::{GizmoHandle, GizmoSet, GizmoTarget, TransformGizmo};

        let camera = gizmo_camera([100, 100]);
        let viewport = camera.viewport;
        let mut view =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());

        // Put the second entry's origin on the first entry's X stem, so both claim the
        // same pixel: the earlier entry must win.
        let mut first = TransformGizmo::translate(42, Vector3::zero());
        first.update(&view.camera);
        let shared = Vector3::new(first.scale() * 0.6, 0.0, 0.0);
        view.set_gizmos(GizmoSet::new(vec![
            first,
            TransformGizmo::translate(42, shared),
        ]));
        view.refresh();

        let grab = project_device(&view.camera, shared).expect("the shared point projects");
        let grab = [grab[0].round() as i32, grab[1].round() as i32];
        assert_eq!(
            view.gizmos().gizmos()[0].hit(&view.camera, grab),
            Some(GizmoTarget::Handle(GizmoHandle::AxisX)),
            "the first entry's stem claims the shared pixel"
        );
        assert_eq!(
            view.gizmo_target_at(grab),
            Some(GizmoTarget::Handle(GizmoHandle::AxisX)),
            "the set answered with the priority entry's target"
        );
        assert_eq!(
            view.gizmos().gizmos()[1].hit(&view.camera, grab),
            Some(GizmoTarget::Origin),
            "the second entry is also a candidate"
        );

        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(
            view.gizmos().gizmos()[0].is_dragging(),
            "the press went to the priority entry"
        );
        assert!(
            !view.gizmos().gizmos()[1].is_dragging(),
            "the shadowed entry did not also start a drag"
        );
    }

    #[test]
    fn a_gizmo_drag_previews_a_transform_on_the_target_item() {
        use ferrocad_stage::{
            GizmoHandle, GizmoMode, GizmoTarget, ShapeItem, Stage, TransformGizmo,
        };
        use ferrocad_types::Vector3;

        let size = [100u32, 100u32];
        let camera = perspective_camera(size);
        let viewport = camera.viewport;

        let mut stage = Stage::new();
        stage.add_item(ShapeItem::new(42).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        ));

        let mut view = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            camera,
            triangle_scene(),
        );
        view.set_stage(stage);
        view.set_gizmo(Some(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        view.refresh();

        // Find a device position that hits the X axis handle through the analytic
        // screen-space test the viewport now uses.
        let mut grab = None;
        for x in 0..100i32 {
            for y in 0..100i32 {
                if view.gizmo().expect("gizmo").hit(&view.camera, [x, y])
                    == Some(GizmoTarget::Handle(GizmoHandle::AxisX))
                {
                    grab = Some([x, y]);
                }
            }
        }
        let grab = grab.expect("the X axis handle should be pickable");

        let preview = |view: &InventorViewport<FakeView>| {
            view.stage()
                .items()
                .iter()
                .find(|item| item.entity_id() == 42)
                .and_then(|item| item.temporary_transform())
        };

        // Press on the handle, then drag right: the viewport reports a live transform
        // (the host writes the item preview).
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(view.gizmo().expect("gizmo").is_dragging());
        assert!(view.handle_pointer(viewport.to_logical([grab[0] + 12, grab[1]])));
        let update = view.take_transform_preview().expect("an update");
        assert_eq!(update.phase, PreviewPhase::Update);
        assert!(
            preview(&view).is_none(),
            "the viewport no longer owns the item preview"
        );

        // The host mirrors the tick; then the target shows a live preview.
        assert!(view.preview_transform(&[42], Some(update.total_transform)));
        assert!(preview(&view).is_some(), "the host's preview lands");

        // Release reports the end of the drag and leaves the host's preview in place.
        assert!(view.handle_button(viewport.to_logical([grab[0] + 12, grab[1]]), 1, false));
        let end = view.take_transform_preview().expect("an end");
        assert_eq!(end.phase, PreviewPhase::End);
        assert!(preview(&view).is_some(), "the host keeps the preview");
        assert_eq!(
            view.take_selection(),
            None,
            "a gizmo drag is not a click selection"
        );
    }

    /// A large single-face triangle at `z = 0.5`, tagged `Face1`, for the pivot-snap
    /// tests. Its vertices, edge midpoints and face centre are well separated in device
    /// pixels under the identity camera.
    fn snap_triangle() -> ferrocad_stage::ShapeItem {
        use ferrocad_geom::Tessellation;
        use ferrocad_stage::ShapeItem;

        let mesh = Tessellation {
            positions: vec![[-0.6, -0.6, 0.5], [0.6, -0.6, 0.5], [0.0, 0.6, 0.5]],
            normals: Vec::new(),
            triangles: vec![0, 1, 2],
            triangle_parts: vec![0],
            edges: vec![0, 1, 1, 2, 2, 0],
            segment_parts: vec![0, 0, 0],
            vertices: vec![0, 1, 2],
            vertex_parts: Vec::new(),
            parts: vec!["Face1".to_owned()],
        };
        ShapeItem::from_tessellation(7, &mesh)
    }

    #[test]
    fn the_origin_snap_prefers_a_feature_then_the_workplane_grid() {
        use ferrocad_stage::Stage;

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(snap_triangle()));
        view.set_snap_grid(Some(0.25));
        let hit = Hit {
            id: PickId(7),
            point: [0.0, 0.0, 0.5],
            normal: [0.0, 0.0, 1.0],
            part: 0,
            element: None,
            topology: Topology::Triangles,
            distance: 1.0,
        };
        let kind = |device| {
            view.gizmo_origin_snap(device, Some(&hit))
                .map(|(_, kind)| kind)
        };

        // The triangle's vertex at (-0.6, -0.6) projects to (20, 20).
        assert_eq!(kind([22, 22]), Some(SnapKind::Vertex));
        // The base edge midpoint projects to (50, 20).
        assert_eq!(kind([50, 22]), Some(SnapKind::EdgeMid));
        // Its area-weighted centroid is (0, -0.2) → (50, 40).
        assert_eq!(kind([50, 40]), Some(SnapKind::Centre));
        // The workplane origin is (50, 50), also inside the face.
        assert_eq!(kind([50, 50]), Some(SnapKind::Origin));

        // With nothing under the pointer the workplane grid takes over; the point is on
        // the z = 0 plane, and no second snap set is invented.
        view.set_stage(Stage::new());
        let (point, grid) = view
            .gizmo_origin_snap([60, 60], None)
            .expect("the grid fallback applies");
        assert_eq!(grid, SnapKind::Grid);
        assert!(point.z.abs() < 1e-9, "the grid point lies on the workplane");
    }

    #[test]
    fn the_origin_handle_moves_the_real_frame_and_reports_the_snap() {
        use ferrocad_stage::{GizmoMode, GizmoTarget, TransformGizmo};

        let camera = gizmo_camera([100, 100]);
        let viewport = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_snap_grid(Some(0.25));
        view.set_gizmo(Some(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        view.refresh();
        let home = view.gizmo().expect("a gizmo").origin();

        // The centre is the re-pivot handle, not a transform handle.
        assert_eq!(view.gizmo_target_at([50, 50]), Some(GizmoTarget::Origin));
        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(view.gizmo_origin_drag.is_some());
        assert!(
            view.take_gizmo_origin().is_none(),
            "nothing yet on the press"
        );

        // A move drags the **real** frame (no draw-only offset): the pivot has no solver.
        assert!(view.handle_pointer(viewport.to_logical([62, 58])));
        assert_ne!(view.gizmo().expect("a gizmo").origin(), home);
        assert!(view.gizmo().expect("a gizmo").display_offset().is_none());
        let text = view.readout_text().expect("the pivot readout is live");
        assert!(text.contains("pivot"), "readout: {text}");
        assert!(text.contains("grid"), "the readout names the snap: {text}");

        // Release reports the pivot, not a transform commit.
        assert!(view.handle_button(viewport.to_logical([62, 58]), 1, false));
        let (point, kind) = view.take_gizmo_origin().expect("a pivot event");
        assert_eq!(kind, SnapKind::Grid);
        assert_eq!(view.gizmo().expect("a gizmo").origin(), point);
        assert!(view.take_gizmo_origin().is_none(), "the pivot was already taken");
        assert!(view.take_selection().is_none(), "not a click selection");
    }

    #[test]
    fn escape_restores_the_pre_drag_pivot_origin() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let camera = gizmo_camera([100, 100]);
        let viewport = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_snap_grid(Some(0.25));
        view.set_gizmo(Some(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        view.refresh();
        let home = view.gizmo().expect("a gizmo").origin();

        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(view.handle_pointer(viewport.to_logical([62, 58])));
        assert_ne!(view.gizmo().expect("a gizmo").origin(), home);

        assert!(view.handle_key(&escape_key()));
        assert_eq!(view.gizmo().expect("a gizmo").origin(), home);
        assert!(view.gizmo_origin_drag.is_none());
        assert!(view.take_gizmo_origin().is_none(), "Esc emits no pivot");
    }

    #[test]
    fn the_host_can_disable_the_origin_handle() {
        let (mut view, _viewport) = translate_gizmo_view();
        let origin = GizmoTarget::ALL
            .iter()
            .position(|target| *target == GizmoTarget::Origin)
            .expect("the origin target");
        assert_eq!(view.gizmo_target_at([50, 50]), Some(GizmoTarget::Origin));

        view.set_gizmo_origin_enabled(false);
        assert_eq!(
            view.gizmo_target_at([50, 50]),
            None,
            "no pivot while the HUD is open"
        );
        assert!(
            view.gizmo().expect("a gizmo").items()[origin]
                .positions()
                .is_empty(),
            "the disabled origin is not drawn"
        );

        view.set_gizmo_origin_enabled(true);
        assert_eq!(view.gizmo_target_at([50, 50]), Some(GizmoTarget::Origin));
        assert!(
            !view.gizmo().expect("a gizmo").items()[origin]
                .positions()
                .is_empty(),
            "closing the form restores the handle"
        );
    }

    #[test]
    fn the_gizmo_interior_falls_through_to_the_scene() {
        use ferrocad_stage::{GizmoMode, GizmoTarget, ShapeItem, Stage, TransformGizmo};
        use ferrocad_types::Vector3;

        let size = [100u32, 100u32];
        let camera = perspective_camera(size);
        let viewport = camera.viewport;
        let mut stage = Stage::new();
        stage.add_item(ShapeItem::new(42).with_shape(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![],
            vec![0, 1, 2],
            vec![],
        ));
        let mut view = InventorViewport::new(
            fake(ImageData {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                bgra: false,
            }),
            camera,
            triangle_scene(),
        );
        view.set_stage(stage);
        view.set_gizmo(Some(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Universal,
        )));
        view.refresh();

        assert_eq!(
            view.gizmo().expect("gizmo").hit(&view.camera, [50, 50]),
            Some(GizmoTarget::Origin),
            "the centre is the re-pivot handle now"
        );
        // The 10 px disc does not swallow the empty interior around it. A press there
        // leaves the gizmo alone and starts a scene orbit.
        assert_eq!(
            view.gizmo().expect("gizmo").hit(&view.camera, [60, 60]),
            None
        );
        view.handle_button(viewport.to_logical([60, 60]), 1, true);
        assert!(!view.gizmo().expect("gizmo").is_dragging());
        assert!(
            view.orbit_drag.is_some(),
            "the empty interior orbits the scene"
        );
    }

    /// A minimal workbench manipulator: a grab disc at the origin's projection; a
    /// horizontal drag adds one unit per 20 device pixels, and the commit reports the
    /// value. It exists to prove the viewport routes **any** manipulator without naming
    /// one — the Part workbench's arc is not linked here.
    struct FakeManipulator {
        value: f64,
        press: Option<(f64, f64)>,
        /// Whether a released value is held for the host's decision.
        pending: bool,
        hovered: bool,
        view: Option<Matrix4>,
        item: ShapeItem,
        /// A trivial pending-property ghost, so the viewport's preview queue has geometry.
        preview: ShapeItem,
        /// The world anchor a preview offsets (a stand-in for a real grip).
        anchor: Option<Vector3>,
        /// The last workspace style the viewport handed it, shared with the test so it
        /// can observe the recorded value without downcasting.
        style: Rc<RefCell<Option<GizmoStyle>>>,
    }

    impl FakeManipulator {
        fn new() -> Self {
            Self::recording().0
        }

        /// The same manipulator, reporting a released value the host is holding.
        fn with_pending(mut self) -> Self {
            self.pending = true;
            self
        }

        /// The manipulator and a handle to the style it records.
        fn recording() -> (Self, Rc<RefCell<Option<GizmoStyle>>>) {
            let style = Rc::new(RefCell::new(None));
            (
                Self {
                    value: 1.0,
                    press: None,
                    pending: false,
                    hovered: false,
                    view: None,
                    item: ShapeItem::new(777)
                        .with_draw_mode(DrawMode::Wireframe)
                        .with_selectable(false),
                    preview: {
                        let mut preview = ShapeItem::new(778)
                            .with_draw_mode(DrawMode::Wireframe)
                            .with_selectable(false);
                        preview.set_shape(
                            vec![[0.0, 0.0, 0.0], [0.5, 0.0, 0.0]],
                            Vec::new(),
                            Vec::new(),
                            vec![0, 1],
                        );
                        preview
                    },
                    anchor: Some(Vector3::zero()),
                    style: style.clone(),
                },
                style,
            )
        }
    }

    impl Manipulator for FakeManipulator {
        fn id(&self) -> &str {
            "fake"
        }

        fn anchor(&self) -> Option<Vector3> {
            self.anchor
        }

        fn set_anchor(&mut self, anchor: Vector3) -> bool {
            if self.anchor == Some(anchor) {
                return false;
            }
            self.anchor = Some(anchor);
            true
        }

        fn items(&self) -> &[ShapeItem] {
            std::slice::from_ref(&self.item)
        }

        fn preview_items(&self) -> &[ShapeItem] {
            std::slice::from_ref(&self.preview)
        }

        fn hit(&self, camera: &Camera, device: [i32; 2]) -> bool {
            let Some(point) = ferrocad_stage::screen::project_device(camera, Vector3::zero())
            else {
                return false;
            };
            let centre = [point[0].round() as i32, point[1].round() as i32];
            (device[0] - centre[0]).abs() <= 20 && (device[1] - centre[1]).abs() <= 20
        }

        fn drag_begin(&mut self, camera: &Camera, device: [i32; 2]) -> bool {
            if !self.hit(camera, device) {
                return false;
            }
            self.press = Some((f64::from(device[0]), self.value));
            true
        }

        fn drag_update(&mut self, _camera: &Camera, device: [i32; 2]) -> bool {
            let Some((press_x, press_value)) = self.press else {
                return false;
            };
            let value = press_value + (f64::from(device[0]) - press_x) / 20.0;
            if (value - self.value).abs() <= 1e-12 {
                return false;
            }
            self.value = value;
            true
        }

        fn drag_end(&mut self) -> Option<InteractionCommit> {
            self.press.take()?;
            Some(
                InteractionCommit::new("fake", 7, "set")
                    .with_values([self.value])
                    .with_readout(format!("{:.2}", self.value)),
            )
        }

        fn drag_cancel(&mut self) -> bool {
            let Some((_, value)) = self.press.take() else {
                return false;
            };
            self.value = value;
            true
        }

        fn is_dragging(&self) -> bool {
            self.press.is_some()
        }

        fn is_pending(&self) -> bool {
            self.pending
        }

        fn numeric_fields(&self) -> Vec<NumericField> {
            vec![NumericField::millimetres("D", self.value)]
        }

        fn set_values(&mut self, values: &[f64]) -> bool {
            let Some(value) = values.first().copied() else {
                return false;
            };
            if (value - self.value).abs() <= 1e-12 {
                return false;
            }
            self.value = value;
            true
        }

        fn pending_commit(&self) -> Option<InteractionCommit> {
            Some(InteractionCommit::new("fake", 7, "set").with_values([self.value]))
        }

        fn set_hovered(&mut self, hovered: bool) -> bool {
            if self.hovered == hovered {
                return false;
            }
            self.hovered = hovered;
            true
        }

        fn refresh(&mut self, camera: &Camera) -> bool {
            if self.view == Some(camera.view) {
                return false;
            }
            self.view = Some(camera.view);
            self.item.set_shape(
                vec![[0.0, 0.0, 0.0], [0.5, 0.0, 0.0]],
                Vec::new(),
                Vec::new(),
                vec![0, 1],
            );
            true
        }

        fn readout(&self) -> Option<String> {
            Some(format!("{:.2}", self.value))
        }

        fn anchors(&self) -> Vec<(String, Vector3)> {
            // The fake stands in for a cage-like set: one named grab target at its
            // origin, drawn together with the item above.
            vec![("origin".to_string(), Vector3::zero())]
        }

        fn readout_anchor(&self, camera: &Camera) -> Option<[f64; 2]> {
            ferrocad_stage::screen::project_device(camera, Vector3::zero())
        }

        fn set_style(&mut self, style: &GizmoStyle) -> bool {
            let mut recorded = self.style.borrow_mut();
            let changed = recorded.as_ref() != Some(style);
            *recorded = Some(style.clone());
            changed
        }
    }

    /// A viewport with the fake manipulator at the origin (device `[50, 50]`).
    fn manipulator_view() -> (InventorViewport<FakeView>, Viewport) {
        let camera = perspective_camera([100, 100]);
        let viewport = camera.viewport;
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default())
            .with_manipulator(Box::new(FakeManipulator::new()));
        view.refresh();
        (view, viewport)
    }

    /// A released value the host is holding keeps its preview: the ghost **is** the value
    /// under decision, so it must not vanish when the pointer leaves the handle.
    #[test]
    fn a_held_manipulator_keeps_its_preview() {
        let camera = perspective_camera([100, 100]);
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default())
            .with_manipulator(Box::new(FakeManipulator::new().with_pending()));
        view.refresh();

        let manipulator = view.manipulator("fake").expect("a manipulator");
        assert!(!manipulator.is_dragging(), "no gesture is live");
        assert!(manipulator.is_pending(), "the value is held for ✓/✗");
        assert!(
            !view.manipulator_preview_queue.is_empty(),
            "the held value keeps its ghost"
        );
    }

    /// A typed value reaches the manipulator and its commit: this is the viewport half of
    /// the docked numeric row.
    #[test]
    fn a_typed_value_reaches_the_manipulator_and_its_commit() {
        let (mut view, _viewport) = manipulator_view();

        let (id, fields) = view.numeric_manipulator().expect("a numeric twin");
        assert_eq!(id, "fake");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].label, "D");
        assert!((fields[0].value - 1.0).abs() < 1e-12, "the fake starts at 1");

        assert!(view.set_manipulator_values("fake", &[3.5]));
        assert!(
            !view.set_manipulator_values("fake", &[3.5]),
            "an unchanged value is not a change"
        );
        assert_eq!(
            view.manipulator("fake")
                .expect("a manipulator")
                .readout()
                .as_deref(),
            Some("3.50")
        );
        let commit = view.manipulator_commit("fake").expect("a commit");
        assert_eq!(commit.manipulator, "fake");
        assert_eq!(commit.values, vec![3.5]);

        // An unknown id is refused rather than applied to the first handle.
        assert!(!view.set_manipulator_values("nope", &[1.0]));
        assert!(view.manipulator_commit("nope").is_none());
    }

    #[test]
    fn a_manipulator_preview_is_drawn_only_while_dragging() {
        let (mut view, viewport) = manipulator_view();
        assert!(
            view.manipulator_preview_queue.is_empty(),
            "no pending property at rest"
        );

        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(
            !view.manipulator_preview_queue.is_empty(),
            "the drag draws the pending property"
        );
        assert!(view.handle_button(viewport.to_logical([70, 50]), 1, false));
        assert!(
            view.manipulator_preview_queue.is_empty(),
            "the release drops the ghost"
        );
        assert!(
            view.take_interaction_commit().is_some(),
            "the release commits the value"
        );

        // Esc is the rollback: it must drop the ghost too.
        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(view.handle_pointer(viewport.to_logical([70, 50])));
        assert!(view.handle_key(&escape_key()));
        assert!(
            view.manipulator_preview_queue.is_empty(),
            "Esc drops the ghost without a commit"
        );
        assert!(view.last_interaction_commit().is_none(), "nothing committed");
    }

    #[test]
    fn a_manipulator_drag_commits_neutral_data() {
        let (mut view, viewport) = manipulator_view();
        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(
            view.manipulator("fake")
                .expect("a manipulator")
                .is_dragging()
        );
        assert!(view.handle_pointer(viewport.to_logical([70, 50])));
        assert!(view.handle_button(viewport.to_logical([70, 50]), 1, false));

        let commit = view.last_interaction_commit().expect("a commit");
        assert_eq!(commit.manipulator, "fake");
        assert_eq!(commit.target, 7);
        assert_eq!(commit.action, "set");
        assert!(commit.values[0] > 1.0, "the drag grew the value");
        assert!(
            !view
                .manipulator("fake")
                .expect("a manipulator")
                .is_dragging()
        );
        assert!(view.take_interaction_commit().is_some());
        assert!(
            view.last_interaction_commit().is_none(),
            "taking consumes it"
        );
    }

    #[test]
    fn a_click_away_from_a_manipulator_falls_through_to_the_scene() {
        let (mut view, viewport) = manipulator_view();
        // A corner far from the grab disc.
        assert!(!view.handle_button(viewport.to_logical([5, 5]), 1, true));
        assert!(
            !view
                .manipulator("fake")
                .expect("a manipulator")
                .is_dragging()
        );
        assert!(view.orbit_drag.is_some(), "the scene gesture still starts");
        view.handle_button(viewport.to_logical([5, 5]), 1, false);
        assert!(view.last_interaction_commit().is_none());
    }

    #[test]
    fn the_manipulator_overlay_is_drawn_and_hovers() {
        let (mut view, viewport) = manipulator_view();
        assert!(!view.manipulator_queue.is_empty(), "the overlay is drawn");
        assert!(view.handle_pointer(viewport.to_logical([50, 50])));
        assert!(
            !view.handle_pointer(viewport.to_logical([50, 50])),
            "an unchanged hover is a no-op"
        );
        assert!(
            view.handle_pointer(viewport.to_logical([5, 5])),
            "moving away clears the hover"
        );
    }

    #[test]
    fn a_manipulator_publishes_its_grab_targets_to_the_inspector() {
        let (view, viewport) = manipulator_view();
        let anchors = view.inspect_anchors();

        // The overlay's own item is still reported as a whole…
        assert!(
            anchors
                .iter()
                .any(|anchor| anchor.id == "manipulator:fake:0"),
            "the item anchor stays"
        );
        // …and each grab target it names gets an exact, zero-size point, so a capture
        // can press a marker instead of the group's bounding-box centre.
        let target = anchors
            .iter()
            .find(|anchor| anchor.id == "manipulator:fake:origin")
            .expect("the grab target is reported");
        let rect = target.rect.expect("a projected point");
        assert_eq!([rect[0], rect[1]], viewport.to_logical([50, 50]));
        assert_eq!([rect[2], rect[3]], [0.0, 0.0]);
    }

    #[test]
    fn cancelling_a_manipulator_drag_ends_it_without_a_commit() {
        let (mut view, viewport) = manipulator_view();
        assert!(view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(view.handle_pointer(viewport.to_logical([70, 50])));
        assert!(view.cancel_manipulator_drag());
        assert!(
            !view
                .manipulator("fake")
                .expect("a manipulator")
                .is_dragging()
        );
        assert!(view.last_interaction_commit().is_none());
    }

    #[test]
    fn a_manipulator_takes_priority_over_the_gizmo() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, viewport) = manipulator_view();
        view.set_gizmo(Some(TransformGizmo::new(
            7,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        view.refresh();

        // 15 px from the origin: inside the fake's grab disc, and on the gizmo's X stem.
        assert!(view.handle_button(viewport.to_logical([65, 50]), 1, true));
        assert!(
            view.manipulator("fake")
                .expect("a manipulator")
                .is_dragging(),
            "the manipulator owns the press"
        );
        assert!(!view.gizmo().expect("gizmo").is_dragging());
    }

    #[test]
    fn the_skin_also_re_materialises_hosted_manipulators() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        view.add_manipulator(Box::new(FakeManipulator::recording().0));
        assert!(
            view.manipulator_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.is_none()),
            "the native manipulator carries no program"
        );

        // Supplying the skin re-materialises the manipulators immediately; no backend
        // switch is needed.
        assert!(view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())));
        let program = Arc::clone(view.gizmo_skin().expect("a skin program"));
        assert!(!view.manipulator_queue.packets.is_empty());
        assert!(
            view.manipulator_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.as_ref() == Some(&program)),
            "a workspace skin covers the manipulators too"
        );

        // Clearing the skin restores their native material.
        assert!(view.set_gizmo_skin(None));
        assert!(
            view.manipulator_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.is_none())
        );
    }

    #[test]
    fn set_gizmo_style_reaches_a_hosted_manipulator_and_gizmo() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let (fake, recorded) = FakeManipulator::recording();
        view.add_manipulator(Box::new(fake));

        let mut style = GizmoStyle::default();
        style.active = [0.1, 0.2, 0.3, 1.0];
        style.size = 88.0;
        assert_ne!(style, *view.gizmo_style());
        assert!(view.set_gizmo_style(style.clone()));

        assert_eq!(view.gizmo_style(), &style);
        assert_eq!(
            recorded.borrow().as_ref(),
            Some(&style),
            "the hosted manipulator received the style"
        );
        assert_eq!(
            view.gizmo().expect("gizmo").style(),
            &style,
            "the hosted transform gizmo received the style"
        );
    }

    #[test]
    fn setting_the_same_gizmo_style_is_a_no_op() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        view.add_manipulator(Box::new(FakeManipulator::new()));

        let mut style = view.gizmo_style().clone();
        style.opacity = 0.5;
        assert!(view.set_gizmo_style(style.clone()), "a real change reports true");
        assert!(
            !view.set_gizmo_style(style),
            "setting the stored style again changes nothing"
        );
    }

    #[test]
    fn a_gizmo_or_manipulator_created_after_a_style_change_adopts_it() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let mut style = GizmoStyle::default();
        style.inactive = [0.2, 0.4, 0.6, 1.0];
        style.size = 64.0;
        assert!(view.set_gizmo_style(style.clone()));

        let (fake, recorded) = FakeManipulator::recording();
        view.add_manipulator(Box::new(fake));
        assert_eq!(
            recorded.borrow().as_ref(),
            Some(&style),
            "a manipulator created later adopts the stored style"
        );

        view.set_gizmo(Some(TransformGizmo::new(
            43,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        assert_eq!(
            view.gizmo().expect("gizmo").style(),
            &style,
            "a gizmo created later adopts the stored style"
        );
    }

    /// A tiny WGSL source for the skin tests. The viewport never compiles it (it only
    /// packages the source into a program); the renderer is the sole compiler.
    const TEST_SKIN_WGSL: &str =
        "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }";

    fn translate_gizmo_view() -> (InventorViewport<FakeView>, ferrocad_graphics::Viewport) {
        use ferrocad_stage::{GizmoMode, TransformGizmo};
        gizmo_view(TransformGizmo::new(42, Vector3::zero(), GizmoMode::Translate))
    }

    fn set_gizmo_backend(view: &mut InventorViewport<FakeView>, backend: &str) {
        let mut style = view.gizmo_style().clone();
        style.backend = backend.to_string();
        assert!(view.set_gizmo_style(style), "a backend change is a real change");
    }

    /// The first device position whose analytic hit test lands on the X axis.
    fn axis_x_grab(view: &InventorViewport<FakeView>) -> [i32; 2] {
        use ferrocad_stage::{GizmoHandle, GizmoTarget};
        let gizmo = view.gizmo().expect("a gizmo");
        for x in 0..100 {
            for y in 0..100 {
                if gizmo.hit(&view.camera, [x, y]) == Some(GizmoTarget::Handle(GizmoHandle::AxisX))
                {
                    return [x, y];
                }
            }
        }
        panic!("the X axis handle should be pickable");
    }

    /// The first device position whose analytic hit test lands on `handle`.
    fn ring_grab(view: &InventorViewport<FakeView>, handle: GizmoHandle) -> [i32; 2] {
        use ferrocad_stage::GizmoTarget;
        let gizmo = view.gizmo().expect("a gizmo");
        for x in 0..100 {
            for y in 0..100 {
                if gizmo.hit(&view.camera, [x, y]) == Some(GizmoTarget::Handle(handle)) {
                    return [x, y];
                }
            }
        }
        panic!("the {handle:?} ring should be pickable");
    }

    /// A preview moves **every** hosted kind, not only the offered ones: the set keeps
    /// the other kinds for a later verb, and a stale one used to surface as a second
    /// triad at the old origin after a re-narrow.
    #[test]
    fn a_preview_moves_every_hosted_kind() {
        use ferrocad_stage::{GizmoMode, GizmoSet, TransformGizmo};

        let (mut view, _viewport) = translate_gizmo_view();
        let origin = Vector3::zero();
        view.set_gizmos(GizmoSet::new(vec![
            TransformGizmo::new(42, origin, GizmoMode::Translate),
            TransformGizmo::new(42, origin, GizmoMode::Rotate),
            TransformGizmo::new(42, origin, GizmoMode::Universal),
        ]));
        assert_eq!(view.gizmos().len(), 3, "three hosted kinds");

        let delta = Matrix4::translation(1.0, 0.0, 0.0);
        assert!(view.preview_transform_settled(&[42], Some(delta)));
        for (index, gizmo) in view.gizmos().gizmos().iter().enumerate() {
            assert_eq!(
                gizmo.origin(),
                Vector3::new(1.0, 0.0, 0.0),
                "hosted kind {index} follows the preview"
            );
        }
        assert!(view.preview_transform(&[], None));
        for gizmo in view.gizmos().gizmos() {
            assert_eq!(
                gizmo.origin(),
                Vector3::zero(),
                "restoring puts every kind back"
            );
        }
    }

    /// A settled release takes the real frame even while the viewport still reports the
    /// drag as active (the release event and the viewport's drag state can differ by a
    /// tick). That is what stops the triad snapping back when the draw offset clears.
    #[test]
    fn a_settled_preview_overrides_a_still_active_drag() {
        let (mut view, viewport) = translate_gizmo_view();
        let grab = axis_x_grab(&view);
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert_eq!(
            view.take_transform_preview().expect("a begin").phase,
            PreviewPhase::Begin
        );

        let delta = Matrix4::translation(1.0, 0.0, 0.0);
        assert!(view.preview_transform_settled(&[42], Some(delta)));
        let gizmo = view.gizmo().expect("a gizmo");
        assert!(
            gizmo.display_offset().is_none(),
            "the settle clears the draw-only offset"
        );
        assert_eq!(
            gizmo.origin(),
            Vector3::new(1.0, 0.0, 0.0),
            "the real frame takes the pending pose"
        );

        view.handle_button(viewport.to_logical(grab), 1, false);
        view.take_transform_preview();
        assert!(view.preview_transform(&[], None));
    }

    /// A drag reports its `Begin`/`Update`/`End` and never commits, so a host HUD can
    /// mirror the delta and own the commit.
    #[test]
    fn a_drag_reports_previews_and_never_commits() {
        let (mut view, viewport) = translate_gizmo_view();
        let grab = axis_x_grab(&view);
        let release = [grab[0] + 12, grab[1]];

        view.handle_button(viewport.to_logical(grab), 1, true);
        let begin = view.take_transform_preview().expect("a begin");
        assert_eq!(begin.phase, PreviewPhase::Begin);
        assert_eq!(begin.total_transform, Matrix4::identity());

        view.handle_pointer(viewport.to_logical(release));
        let update = view.take_transform_preview().expect("an update");
        assert_eq!(update.phase, PreviewPhase::Update);
        assert!(
            update.total_transform.m[3].abs() > 1e-9,
            "the drag moved along X: {update:?}"
        );
        assert_eq!(
            view.gizmo().expect("a gizmo").origin(),
            Vector3::zero(),
            "the interaction frame stays at the grab point"
        );
        // The viewport no longer writes the item or the draw-only offset: the host does,
        // from the tick it was just handed.
        assert!(
            view.gizmo().expect("a gizmo").display_offset().is_none(),
            "the host has not previewed yet"
        );
        let drag = [
            update.total_transform.m[3],
            update.total_transform.m[7],
            update.total_transform.m[11],
        ];
        assert!(view.preview_transform(
            &[42],
            Some(Matrix4::translation(drag[0], drag[1], drag[2]))
        ));
        assert!(
            view.gizmo().expect("a gizmo").display_offset().is_some(),
            "the drawn triad is glued to the moved surface"
        );
        let drawn = view
            .gizmo()
            .expect("a gizmo")
            .items()
            .iter()
            .filter_map(|item| item.temporary_transform())
            .map(|matrix| (matrix.m[3], matrix.m[7], matrix.m[11]))
            .find(|offset| {
                offset.0.abs() > 1e-9 || offset.1.abs() > 1e-9 || offset.2.abs() > 1e-9
            });
        assert!(
            drawn.is_some(),
            "the drawn handles are offset with the previewed object"
        );

        view.handle_button(viewport.to_logical(release), 1, false);
        let end = view.take_transform_preview().expect("an end");
        assert_eq!(end.phase, PreviewPhase::End);
        assert_eq!(end.total_transform, update.total_transform);

        // The host applies its accumulated delta: the frozen frame moves to the new
        // surface and the draw-only offset goes away.
        let delta = [
            end.total_transform.m[3],
            end.total_transform.m[7],
            end.total_transform.m[11],
        ];
        let drawn_before = view.gizmo().expect("a gizmo").items()[0].positions()[0];
        assert!(view.preview_transform(
            &[42],
            Some(Matrix4::translation(delta[0], delta[1], delta[2]))
        ));
        assert!(view.gizmo().expect("a gizmo").display_offset().is_none());
        assert_eq!(
            view.gizmo().expect("a gizmo").origin(),
            Vector3::new(delta[0], delta[1], delta[2])
        );
        // A real frame move must rebuild the handle geometry, not only the frame: a
        // typed HUD edit used to leave the drawn triad at its old pose while the object
        // (and the HUD anchor) moved.
        let drawn_after = view.gizmo().expect("a gizmo").items()[0].positions()[0];
        assert!(
            // The handle is screen-invariant, so a move along one axis also rescales the
            // orthogonal extents; the previewed axis is what must translate with it.
            (f64::from(drawn_after[0]) - f64::from(drawn_before[0]) - delta[0]).abs() < 1e-6,
            "the drawn triad follows the typed preview: {drawn_before:?} -> {drawn_after:?} (delta {delta:?})"
        );

        // A second drag on the same pending move: the host sends the accumulated delta
        // back as the new baseline, so the frame must not drift by it again. The draw
        // offset is measured from where the frame already is, not from `delta`.
        let grab2 = axis_x_grab(&view);
        view.handle_button(viewport.to_logical(grab2), 1, true);
        let begin2 = view.take_transform_preview().expect("a second begin");
        assert_eq!(begin2.phase, PreviewPhase::Begin);
        assert!(view.preview_transform(
            &[42],
            Some(Matrix4::translation(delta[0], delta[1], delta[2]))
        ));
        assert_eq!(
            view.gizmo().expect("a gizmo").origin(),
            Vector3::new(delta[0], delta[1], delta[2]),
            "the frame stays where the first drag left it"
        );
        let offset = view
            .gizmo()
            .expect("a gizmo")
            .display_offset()
            .expect("a draw offset");
        assert!(
            offset.length() < 1e-9,
            "the accumulated baseline is not applied twice: {offset:?}"
        );
        view.handle_button(viewport.to_logical(grab2), 1, false);
        let end2 = view.take_transform_preview().expect("a second end");
        assert_eq!(end2.phase, PreviewPhase::End);
        assert!(view.preview_transform(&[], None));
    }

    #[test]
    fn a_rotation_drag_is_preview_only() {
        use ferrocad_stage::{GizmoHandle, GizmoMode, TransformGizmo};

        let (mut view, viewport) =
            gizmo_view(TransformGizmo::new(42, Vector3::zero(), GizmoMode::Rotate));
        let grab = ring_grab(&view, GizmoHandle::RotateZ);
        // A sweep large enough to survive the 15° detent: a tiny drag can round to 0°.
        let release = [grab[0] - 40, grab[1] - 40];

        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        let begin = view.take_transform_preview().expect("a rotate drag begins");
        assert_eq!(begin.phase, PreviewPhase::Begin);
        assert!(
            matches!(view.gizmo_value(), Some(GizmoValue::Angular { .. })),
            "the press publishes the ring kind before the first tick"
        );
        assert!(view.handle_pointer(viewport.to_logical(release)));
        let update = view.take_transform_preview().expect("a rotate drag ticks");
        assert_eq!(update.phase, PreviewPhase::Update);
        assert!(
            matches!(update.value, GizmoValue::Angular { applied_deg, .. } if applied_deg != 0.0),
            "the tick names a non-zero ring sweep: {:?}",
            update.value
        );
        let sweep = update.ring.expect("a ring sweep for the protractor");
        assert!(sweep.degrees.abs() > 0.0);
        assert!(
            sweep.start.sub(&sweep.current).length() > 1e-6,
            "the press and live spokes differ"
        );
        assert!(
            (update.total_transform.m[3].abs()
                + update.total_transform.m[7].abs()
                + update.total_transform.m[11].abs())
                < 1e-9,
            "a ring has no translation: {:?}",
            update.total_transform
        );
        // The host applies the queued matrix; the viewport never writes a drag itself.
        assert!(view.preview_transform(&[42], Some(update.total_transform)));
        assert!(
            view.stage()
                .item(42)
                .and_then(|item| item.temporary_transform())
                .is_some(),
            "the host's preview is applied to the stage"
        );
        assert!(matches!(
            view.gizmo_value(),
            Some(GizmoValue::Angular { .. })
        ));

        assert!(view.handle_button(viewport.to_logical(release), 1, false));
        let end = view.take_transform_preview().expect("a rotate drag ends");
        assert_eq!(end.phase, PreviewPhase::End);
        assert!(
            matches!(end.value, GizmoValue::Angular { .. }),
            "the release carries the ring value: {:?}",
            end.value
        );
        assert!(
            end.ring.is_some(),
            "the release carries the wedge for the finish pill"
        );
        let turned = end.total_transform.transform(&Vector3::new(1.0, 0.0, 0.0));
        assert!(
            turned.sub(&Vector3::new(1.0, 0.0, 0.0)).length() > 1e-6,
            "the release carries the rotation: {turned:?}"
        );
        assert!(
            view.stage()
                .item(42)
                .and_then(|item| item.temporary_transform())
                .is_some(),
            "the host owns the commit; the preview stays until it spends it"
        );
    }

    /// A rotation preview turns the item but leaves the pivot handle where it is: the
    /// overlays are put through the same matrix as the item, not offset by its
    /// translation components (which a rotation about a datum has, and which would make
    /// the triad orbit the world origin).
    #[test]
    fn a_rotation_preview_keeps_the_pivot_in_place() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) = translate_gizmo_view();
        let pivot = Vector3::new(5.0, 0.0, 0.0);
        view.set_gizmo(Some(TransformGizmo::new(42, pivot, GizmoMode::Rotate)));
        let rotation = Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), 90f64.to_radians())
            .to_matrix();
        let about_pivot = Matrix4::translation(5.0, 0.0, 0.0)
            .mul(&rotation)
            .mul(&Matrix4::translation(-5.0, 0.0, 0.0));
        assert!(view.preview_transform_settled(&[42], Some(about_pivot)));
        assert_eq!(
            view.gizmo().expect("a gizmo").origin(),
            pivot,
            "the pivot does not orbit the world origin"
        );
    }

    #[test]
    fn a_second_ring_drag_emits_its_own_begin() {
        use ferrocad_stage::{GizmoHandle, GizmoMode, TransformGizmo};

        let (mut view, viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Rotate,
        ));
        let grab = ring_grab(&view, GizmoHandle::RotateZ);
        let moved = [grab[0] - 40, grab[1] - 40];
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert_eq!(
            view.take_transform_preview().expect("a begin").phase,
            PreviewPhase::Begin
        );
        assert!(view.handle_pointer(viewport.to_logical(moved)));
        assert_eq!(
            view.take_transform_preview().expect("an update").phase,
            PreviewPhase::Update
        );
        assert!(view.handle_button(viewport.to_logical(moved), 1, false));
        assert_eq!(
            view.take_transform_preview().expect("an end").phase,
            PreviewPhase::End
        );

        // The release left the session pending in the shell; the next press on the ring
        // must start a **new** drag so the host can compose it onto the pending value.
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        let begin = view.take_transform_preview().expect("a second begin");
        assert_eq!(begin.phase, PreviewPhase::Begin);
        assert!(begin.ring.is_some(), "the press carries a fresh ring sweep");
    }

    #[test]
    fn a_locked_ring_consumes_the_press_and_reports_the_lock() {
        use ferrocad_stage::{GizmoAxis, GizmoHandle, GizmoMode, TransformGizmo};

        let (mut view, viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Rotate,
        ));
        let sibling = ring_grab(&view, GizmoHandle::RotateX);
        assert!(view.set_locked_ring(Some(2)), "Z owns the pending step");

        // The press is consumed: no drag, no preview, and a notice for the host. It must
        // not fall through to the scene and deselect or orbit.
        assert!(view.handle_button(viewport.to_logical(sibling), 1, true));
        assert!(view.gizmos().dragging().is_none());
        assert!(view.take_transform_preview().is_none());
        assert_eq!(view.take_locked_ring(), Some(GizmoAxis::Z));

        // The locked ring itself is still the control.
        let own = ring_grab(&view, GizmoHandle::RotateZ);
        assert!(view.handle_button(viewport.to_logical(own), 1, true));
        assert!(view.gizmos().dragging().is_some());
        assert!(view.take_transform_preview().is_some());
    }

    #[test]
    fn hovering_a_locked_sibling_reports_the_lock_once_per_entry() {
        use ferrocad_stage::{GizmoAxis, GizmoHandle, GizmoMode, TransformGizmo};

        let (mut view, viewport) =
            gizmo_view(TransformGizmo::new(42, Vector3::zero(), GizmoMode::Rotate));
        let sibling = ring_grab(&view, GizmoHandle::RotateX);
        let own = ring_grab(&view, GizmoHandle::RotateZ);
        assert!(view.set_locked_ring(Some(2)), "Z owns the pending step");

        // Entering the locked sibling explains the lock exactly once. The pointer handler
        // reports tool/hover changes rather than lock notices, so the notice is read from
        // `take_locked_ring`.
        view.handle_pointer(viewport.to_logical(sibling));
        assert_eq!(view.take_locked_ring(), Some(GizmoAxis::Z));

        // Staying on it is not a new entry, so the status line is not re-emitted on
        // every pointer move.
        view.handle_pointer(viewport.to_logical(sibling));
        assert!(view.take_locked_ring().is_none());

        // Leaving for the owning ring clears the entry, so coming back explains again.
        view.handle_pointer(viewport.to_logical(own));
        assert!(view.take_locked_ring().is_none());
        view.handle_pointer(viewport.to_logical(sibling));
        assert_eq!(view.take_locked_ring(), Some(GizmoAxis::Z));
    }

    #[test]
    fn rotation_tags_persist_while_pending_and_name_the_axis() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        let (mut view, _viewport) =
            gizmo_view(TransformGizmo::new(42, Vector3::zero(), GizmoMode::Rotate));
        let radius = view.gizmo().expect("a gizmo").scale();
        let axis = Vector3::new(0.0, 0.0, 1.0);
        let start = Vector3::new(1.0, 0.0, 0.0);
        let current = Rotation::from_axis_angle(&axis, 45f64.to_radians())
            .to_matrix()
            .transform(&start);
        let sweep = RingSweep {
            origin: Vector3::zero(),
            axis,
            start,
            current,
            radius,
            degrees: 45.0,
            detent_deg: 15.0,
        };
        assert!(view.set_protractor(Some(vec![sweep])));
        // Not dragging: the tag is the pending readout, as the ruler tags are for Move.
        let tags = view.rotation_tags();
        assert_eq!(tags.len(), 1, "one chip per pending arc");
        assert_eq!(tags[0].axis, 2, "the Z field is the click target");
        assert_eq!(tags[0].text, "+45.0°");
        assert!(!tags[0].active, "nothing is dragged after the release");
    }

    #[test]
    fn a_transform_tape_draws_lines_and_is_never_pickable() {
        let (mut view, _viewport) = translate_gizmo_view();
        let tape = TransformTape::new(Vector3::zero(), Vector3::new(5.0, 2.0, 0.0));

        assert!(view.set_transform_tape(Some(tape)));
        assert_eq!(view.transform_tape(), Some(tape));
        assert_eq!(view.tape_queue.packets.len(), 3, "ring, legs and ticks");
        for packet in &view.tape_queue.packets {
            assert_eq!(packet.topology, Topology::Lines);
            assert!(!packet.state.pickable, "the tape is never picked");
            assert_eq!(packet.state.id, PickId(0));
            assert_eq!(packet.state.depth, OVERLAY_DEPTH);
        }
        assert!(
            !view.set_transform_tape(Some(tape)),
            "the same snapshot is a no-op"
        );

        // A clean snapshot draws nothing, and `None` clears the stored snapshot.
        let clean = TransformTape::new(Vector3::zero(), Vector3::zero());
        assert!(view.set_transform_tape(Some(clean)));
        assert!(view.tape_queue.is_empty());
        assert_eq!(view.transform_tape(), None);
        assert!(view.set_transform_tape(None), "clears the stored snapshot");
        assert!(!view.set_transform_tape(None), "already empty");
    }

    #[test]
    fn a_protractor_draws_a_fan_spokes_and_ticks_that_are_never_picked() {
        let (mut view, _viewport) = translate_gizmo_view();
        let axis = Vector3::new(0.0, 0.0, 1.0);
        let start = Vector3::new(1.0, 0.0, 0.0);
        let current = Rotation::from_axis_angle(&axis, 45f64.to_radians())
            .to_matrix()
            .transform(&start);
        let sweep = RingSweep {
            origin: Vector3::zero(),
            axis,
            start,
            current,
            radius: 5.0,
            degrees: 45.0,
            detent_deg: 15.0,
        };

        assert!(view.set_protractor(Some(vec![sweep])));
        assert_eq!(
            view.protractor_queue.packets.len(),
            3,
            "fan, spokes and detent ticks"
        );
        assert_eq!(
            view.protractor_queue.packets[0].topology,
            Topology::Triangles,
            "the glass sector is a triangle packet"
        );
        for packet in &view.protractor_queue.packets {
            assert!(!packet.state.pickable, "the protractor is never picked");
            assert_eq!(packet.state.id, PickId(0));
            assert_eq!(packet.state.depth, OVERLAY_DEPTH);
        }
        assert!(
            !view.set_protractor(Some(vec![sweep])),
            "the same sweeps are a no-op"
        );
        assert_eq!(view.protractor(), &[sweep]);

        assert!(view.set_protractor(None), "clears the stored sweeps");
        assert!(view.protractor_queue.is_empty());
    }

    #[test]
    fn a_translation_drag_reads_on_the_ruler_not_a_tip_pill() {
        let (mut view, viewport) = translate_gizmo_view();
        let grab = axis_x_grab(&view);
        // A long enough stroke that its projected leg clears the tag threshold.
        let release = [grab[0] + 60, grab[1]];
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(view.handle_pointer(viewport.to_logical(release)));
        assert!(view.gizmo_value().is_some(), "the drag has a value");
        assert!(
            view.gizmo_readout().is_none(),
            "a translation is measured on the tape, not by a pill at the arrow tip"
        );

        // The tape the host mirrors gives the drag its tags, one per non-zero leg.
        let drag = view.take_transform_preview().expect("an update");
        let delta = Vector3::new(
            drag.total_transform.m[3],
            drag.total_transform.m[7],
            drag.total_transform.m[11],
        );
        view.set_transform_tape(Some(TransformTape::new(Vector3::zero(), delta)));
        let tape = view.transform_tape().expect("a visible tape");
        let tags = ruler_tags(&tape, &view.camera, Some(0));
        assert_eq!(tags.len(), 1, "one leg has a tag: {tags:?} (drag {delta:?})");
        assert_eq!(tags[0].axis, 0);
        assert!(tags[0].active, "the dragged leg takes the live accent");
        assert_eq!(tags[0].text, format!("{:.1} mm", delta.x));
    }

    #[test]
    fn a_frame_tape_tags_the_frame_axis_not_the_world_axes() {
        let (view, _viewport) = translate_gizmo_view();
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let basis = [
            Vector3::new(half, half, 0.0),
            Vector3::new(-half, half, 0.0),
            Vector3::new(0.0, 0.0, 1.0),
        ];
        // Ten along the frame's X. The world decomposition would produce two 7.1 mm legs
        // instead of one 10 mm leg.
        let delta = Vector3::new(10.0 * half, 10.0 * half, 0.0);
        let tape = TransformTape::in_frame(Vector3::zero(), delta, basis);
        let tags = ruler_tags(&tape, &view.camera, Some(0));
        assert_eq!(tags.len(), 1, "one leg in the frame: {tags:?}");
        assert_eq!(tags[0].axis, 0, "the frame's X, not world X/Y");
        assert_eq!(tags[0].text, "10.0 mm");
        assert!(tags[0].active);
    }

    #[test]
    fn a_ruler_tag_sits_on_each_leg_and_collapses_when_the_leg_is_short() {
        let (mut view, _viewport) = translate_gizmo_view();
        let camera = view.camera.clone();

        // Every non-zero leg gets a tag, in X/Y/Z order, with the cumulative value.
        let tape = TransformTape::new(Vector3::zero(), Vector3::new(200.0, 100.0, -50.0));
        let tags = ruler_tags(&tape, &camera, None);
        assert_eq!(tags.len(), 3);
        assert_eq!(
            tags.iter().map(|tag| tag.axis).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(
            tags.iter().map(|tag| tag.text.as_str()).collect::<Vec<_>>(),
            ["200.0 mm", "100.0 mm", "-50.0 mm"]
        );
        assert!(tags.iter().all(|tag| !tag.active));

        // A leg shorter than the collapse threshold still reaches the form, but gets no
        // chip: it would cover the ghost disc and the corner tick.
        let tiny = TransformTape::new(Vector3::zero(), Vector3::new(0.001, 0.0, 0.0));
        assert!(ruler_tags(&tiny, &camera, None).is_empty());

        // A clean tape has nothing to measure.
        let clean = TransformTape::new(Vector3::zero(), Vector3::zero());
        assert!(ruler_tags(&clean, &camera, None).is_empty());

        // The tag's anchor is the midpoint of the projected leg, so it sits on the
        // dashed line rather than beside it.
        view.set_transform_tape(Some(tape));
        let endpoint = |point: Vector3| {
            let device = project_device(&view.camera, point).expect("the point projects");
            view.camera
                .viewport
                .to_logical([device[0].round() as i32, device[1].round() as i32])
        };
        let start = endpoint(Vector3::zero());
        let end = endpoint(Vector3::new(200.0, 0.0, 0.0));
        let expected = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5];
        let tags = ruler_tags(&view.transform_tape().unwrap(), &view.camera, None);
        assert_eq!(tags[0].anchor, expected);
    }

    /// The host reads the triad's screen-space stem directions (for an in-context
    /// control's repulsion) and any world point from the same camera it draws with.
    #[test]
    fn the_gizmo_stems_project_to_screen_directions() {
        let (view, _viewport) = translate_gizmo_view();
        let stems = view.gizmo_stem_directions().expect("the triad projects");
        for stem in stems {
            let length = (stem[0] * stem[0] + stem[1] * stem[1]).sqrt();
            assert!((length - 1.0).abs() < 1e-3, "a unit direction: {stem:?}");
        }
        assert!(
            (stems[1][0] - stems[2][0]).abs() > 1e-3 || (stems[1][1] - stems[2][1]).abs() > 1e-3,
            "the projected stems are distinct: {stems:?}"
        );

        // A world point projects to the same window position the camera reports.
        let world = Vector3::new(10.0, 20.0, 5.0);
        let device = project_device(&view.camera, world).expect("the point projects");
        let logical = view
            .camera
            .viewport
            .to_logical([device[0].round() as i32, device[1].round() as i32]);
        assert_eq!(
            view.world_anchor(world),
            Some(point(px(logical[0]), px(logical[1]))),
            "the host reads the same window point the camera does"
        );
    }

    #[test]
    fn ruler_tags_only_take_a_click_when_the_host_allows_it() {
        let (mut view, _viewport) = translate_gizmo_view();
        assert!(!view.tape_labels_clickable(), "off by default");
        assert!(view.set_tape_labels_clickable(true));
        assert!(view.tape_labels_clickable());
        assert!(
            !view.set_tape_labels_clickable(true),
            "an unchanged flag is a no-op"
        );
        assert!(view.set_tape_labels_clickable(false));
        assert!(!view.tape_labels_clickable());
    }

    #[test]
    fn a_typed_preview_moves_the_gizmo_and_the_grips() {
        let (mut view, _viewport) = translate_gizmo_view();
        view.add_manipulator(Box::new(FakeManipulator::new()));
        view.refresh();
        let gizmo_before = view.gizmo().expect("a gizmo").origin();
        let grip_before = view
            .manipulator("fake")
            .expect("the grip")
            .anchor()
            .expect("an anchor");
        let delta = Vector3::new(5.0, 2.0, 0.0);

        assert!(view.preview_transform(
            &[42],
            Some(Matrix4::translation(delta.x, delta.y, delta.z))
        ));
        assert_eq!(
            view.gizmo().expect("a gizmo").origin(),
            gizmo_before.add(&delta)
        );
        assert_eq!(
            view.manipulator("fake").expect("the grip").anchor(),
            Some(grip_before.add(&delta)),
            "the grip follows the previewed body"
        );

        // Cancelling restores both to the document pose.
        assert!(view.preview_transform(&[], None));
        assert_eq!(view.gizmo().expect("a gizmo").origin(), gizmo_before);
        assert_eq!(
            view.manipulator("fake").expect("the grip").anchor(),
            Some(grip_before)
        );
    }

    #[test]
    fn a_supplied_skin_re_materialises_the_gizmo_packets() {
        use ferrocad_stage::SKIN_BACKEND;

        let (mut view, _viewport) = translate_gizmo_view();
        // The shell names the provider the skin came from, but the viewport keys
        // skinning on the supplied program alone.
        set_gizmo_backend(&mut view, SKIN_BACKEND);
        let handles = view.gizmo().expect("a gizmo").items().len();
        let native_packets = view.gizmo_queue.len();
        assert!(
            native_packets >= handles,
            "the native queue covers the handle set ({native_packets} packets, {handles} handles)"
        );
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.is_none()),
            "a viewport with no skin draws the native packets"
        );

        // Supplying a skin re-materialises every handle packet immediately, without
        // losing one and without a backend switch.
        assert!(view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())));
        let program = Arc::clone(view.gizmo_skin().expect("a skin program"));
        assert_eq!(
            view.gizmo_queue.len(),
            native_packets,
            "the skin keeps the native packet count"
        );
        let skinned = view
            .gizmo_queue
            .packets
            .iter()
            .filter(|packet| packet.state.id != PickId(0))
            .collect::<Vec<_>>();
        assert!(!skinned.is_empty(), "there are handle packets to skin");
        assert!(
            skinned
                .iter()
                .all(|packet| packet.state.program.as_ref() == Some(&program)),
            "every handle packet carries the skin"
        );
        // The outline pass is the contrast aid, so a skin must not be able to remove it.
        let halos = view
            .gizmo_queue
            .packets
            .iter()
            .filter(|packet| packet.state.id == PickId(0))
            .collect::<Vec<_>>();
        assert!(!halos.is_empty(), "the halo pass is drawn");
        assert!(
            halos.iter().all(|packet| packet.state.program.is_none()),
            "the halo stays native under a skin"
        );

        // Clearing the skin restores the native packets.
        assert!(view.set_gizmo_skin(None));
        assert_eq!(view.gizmo_queue.len(), native_packets);
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.is_none()),
            "the native look is restored"
        );
    }

    #[test]
    fn the_gizmo_halo_draws_behind_the_handles() {
        let (view, _viewport) = translate_gizmo_view();
        let halo = view
            .gizmo_queue
            .packets
            .iter()
            .position(|packet| packet.state.id == PickId(0))
            .expect("the halo pass is drawn");
        let handle = view
            .gizmo_queue
            .packets
            .iter()
            .position(|packet| packet.state.id != PickId(0))
            .expect("the handles are drawn");
        assert!(
            halo < handle,
            "the halo is a background pass and must precede the full-width handles"
        );
    }

    #[test]
    fn setting_the_same_gizmo_skin_is_a_no_op() {
        let (mut view, _viewport) = translate_gizmo_view();
        assert!(view.gizmo_skin().is_none());

        assert!(view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())));
        assert!(
            !view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())),
            "the same source is the same program"
        );
        assert!(
            view.set_gizmo_skin(Some("@vertex fn vs_main() {}".into())),
            "a different source is a new program"
        );
        assert!(view.set_gizmo_skin(None), "clearing a stored program is a change");
        assert!(!view.set_gizmo_skin(None), "clearing again changes nothing");
        assert!(view.gizmo_skin().is_none());
    }

    #[test]
    fn the_skin_falls_back_when_it_is_missing_or_disabled() {
        let (mut view, _viewport) = translate_gizmo_view();
        assert!(!view.gizmo_queue.is_empty(), "the handles still draw");
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .all(|packet| packet.state.program.is_none()),
            "no supplied program means the native packets"
        );

        assert!(view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())));
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .filter(|packet| packet.state.id != PickId(0))
                .all(|packet| packet.state.program.is_some()),
            "the skin is drawn once it exists"
        );
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .filter(|packet| packet.state.id == PickId(0))
                .all(|packet| packet.state.program.is_none()),
            "the halo stays native"
        );

        let mut style = view.gizmo_style().clone();
        style.enabled = false;
        assert!(view.set_gizmo_style(style));
        assert!(view.gizmo_queue.is_empty(), "a disabled style draws nothing");

        let mut style = view.gizmo_style().clone();
        style.enabled = true;
        assert!(view.set_gizmo_style(style));
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .filter(|packet| packet.state.id != PickId(0))
                .all(|packet| packet.state.program.is_some()),
            "the stored skin resumes with the style"
        );
    }

    #[test]
    fn a_skinned_gizmo_still_hits_and_previews_through_the_native_gizmo() {
        use ferrocad_stage::{GizmoHandle, GizmoTarget};

        let (mut view, viewport) = translate_gizmo_view();
        assert!(view.set_gizmo_skin(Some(TEST_SKIN_WGSL.into())));
        assert!(
            view.gizmo_queue
                .packets
                .iter()
                .filter(|packet| packet.state.id != PickId(0))
                .all(|packet| packet.state.program.is_some()),
            "the drag runs against a skinned queue"
        );

        // The analytic hit test is unchanged by the skin.
        let grab = axis_x_grab(&view);
        assert_eq!(
            view.gizmo_target_at(grab),
            Some(GizmoTarget::Handle(GizmoHandle::AxisX)),
            "the native gizmo still owns picking"
        );

        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(view.gizmo().expect("gizmo").is_dragging());
        assert!(view.handle_pointer(viewport.to_logical([grab[0] + 12, grab[1]])));
        let update = view.take_transform_preview().expect("an update");
        assert_eq!(update.phase, PreviewPhase::Update);
        assert!(view.gizmo_value().is_some(), "the readout still tracks the drag");
        assert!(
            preview(&view).is_none(),
            "the host owns the item preview"
        );

        assert!(view.handle_button(viewport.to_logical([grab[0] + 12, grab[1]]), 1, false));
        let end = view.take_transform_preview().expect("an end");
        assert_eq!(end.phase, PreviewPhase::End);
    }

    #[test]
    fn a_disabled_style_hides_and_unpicks_the_overlays() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};

        // An empty scene, so any hover report can only come from an overlay.
        let (mut view, viewport) = manipulator_view();
        view.set_gizmo(Some(TransformGizmo::new(
            7,
            Vector3::zero(),
            GizmoMode::Translate,
        )));
        view.refresh();
        assert!(!view.manipulator_queue.is_empty());
        assert!(!view.gizmo_queue.is_empty());

        let mut style = view.gizmo_style().clone();
        style.enabled = false;
        assert!(view.set_gizmo_style(style.clone()));

        assert!(view.manipulator_queue.is_empty(), "no overlay is drawn");
        assert!(view.gizmo_queue.is_empty(), "no gizmo is drawn");
        assert_eq!(view.manipulators().len(), 1, "the manipulator stays hosted");
        assert!(view.gizmo().is_some(), "the gizmo stays hosted");

        // A hover over the hosted grab disc falls through to the (empty) scene.
        view.handle_pointer(viewport.to_logical([50, 50]));
        assert_eq!(view.hover_report(), &HoverReport::default());
        assert!(view.hovered().is_none());

        // A press over it likewise falls through: neither overlay starts a drag.
        assert!(!view.handle_button(viewport.to_logical([50, 50]), 1, true));
        assert!(
            !view
                .manipulator("fake")
                .expect("a manipulator")
                .is_dragging()
        );
        assert!(!view.gizmo().expect("gizmo").is_dragging());
        assert!(view.orbit_drag.is_some(), "the press reached the scene");

        // Re-enabling restores the overlays without re-arming the selection.
        style.enabled = true;
        assert!(view.set_gizmo_style(style));
        assert!(!view.manipulator_queue.is_empty());
        assert!(!view.gizmo_queue.is_empty());
        assert_eq!(view.manipulators().len(), 1);
    }

    #[test]
    fn hiding_the_readout_suppresses_the_pill_text() {
        let (mut view, _viewport) = manipulator_view();
        assert_eq!(view.readout_text().as_deref(), Some("1.00"));

        let mut style = view.gizmo_style().clone();
        style.show_readout = false;
        assert!(view.set_gizmo_style(style));
        assert_eq!(
            view.readout_text(),
            None,
            "the readout helper yields no pill text"
        );
        assert_eq!(
            view.manipulator("fake")
                .expect("a manipulator")
                .readout()
                .as_deref(),
            Some("1.00"),
            "the hosted manipulator still reports its value"
        );
    }

    #[test]
    fn the_escape_key_cancels_a_gizmo_drag() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};
        use ferrocad_types::Vector3;

        let (mut view, viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let grab = axis_x_grab(&view);
        let release = [grab[0] + 12, grab[1]];
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(view.handle_pointer(viewport.to_logical(release)));
        // The host mirrors the tick into its preview; Esc must clear it as well.
        let update = view.take_transform_preview().expect("an update");
        assert!(view.preview_transform(&[42], Some(update.total_transform)));
        assert!(preview(&view).is_some(), "the host's preview is live");
        assert!(view.gizmo_value().is_some());

        let escape = KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: "escape".to_string(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        };
        let other = KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: "a".to_string(),
                ..Default::default()
            },
            ..escape.clone()
        };
        assert!(!view.handle_key(&other), "only Escape cancels");
        assert!(view.handle_key(&escape));
        assert!(!view.gizmo().expect("gizmo").is_dragging());
        assert!(preview(&view).is_none(), "the preview is restored");
        assert!(view.gizmo_value().is_none());
    }

    #[test]
    fn the_gizmo_readout_tracks_the_drag_and_clears_on_release() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};
        use ferrocad_types::Vector3;

        let (mut view, viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let grab = axis_x_grab(&view);
        let release = [grab[0] + 12, grab[1]];
        assert!(view.handle_button(viewport.to_logical(grab), 1, true));
        assert!(view.handle_pointer(viewport.to_logical(release)));
        let value = view.gizmo_value().expect("a readout value");
        assert!(matches!(value, GizmoValue::Linear { .. }));
        assert!(value.readout().contains("ΔX"), "{}", value.readout());

        assert!(view.handle_button(viewport.to_logical(release), 1, false));
        assert!(view.gizmo_value().is_none(), "the tag clears on release");

        // The release is the end of the host's drag, not a commit.
        let end = view.take_transform_preview().expect("an end");
        assert_eq!(end.phase, PreviewPhase::End);
        assert!(
            end.total_transform.m[3].abs() > 1e-9,
            "the end carries the drag: {end:?}"
        );
    }

    #[test]
    fn shift_reaches_the_gizmo_as_a_planar_drag() {
        use ferrocad_stage::{GizmoMode, TransformGizmo};
        use ferrocad_types::Vector3;

        let (mut view, viewport) = gizmo_view(TransformGizmo::new(
            42,
            Vector3::zero(),
            GizmoMode::Translate,
        ));
        let shift = GizmoModifiers {
            shift: true,
            ..Default::default()
        };
        let grab = axis_x_grab(&view);
        assert!(view.handle_button_with_modifiers(viewport.to_logical(grab), 1, true, shift));
        assert!(view.handle_pointer_with_modifiers(
            viewport.to_logical([grab[0], grab[1] + 15]),
            GizmoModifiers::default()
        ));
        assert!(
            matches!(view.gizmo_value(), Some(GizmoValue::Planar { .. })),
            "Shift on an axis starts a plane drag"
        );
    }

    #[test]
    fn gpui_modifiers_map_to_the_gizmo_flags() {
        let shift = gizmo_modifiers(gpui::Modifiers {
            shift: true,
            ..Default::default()
        });
        assert!(shift.shift && !shift.ctrl);

        let mut secondary = gpui::Modifiers::default();
        #[cfg(target_os = "macos")]
        {
            secondary.platform = true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            secondary.control = true;
        }
        assert!(gizmo_modifiers(secondary).ctrl);
    }

    /// An empty inventor scene, for a viewport that draws nothing but the grid.
    fn empty_scene() -> Scene {
        Scene {
            root: Node {
                kind: NodeKind::Separator,
                children: vec![],
            },
        }
    }

    /// An identity-camera viewport with the reference grid on.
    fn grid_view() -> InventorViewport<FakeView> {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(fake(ImageData::default()), camera, empty_scene());
        assert!(viewport.set_grid(true));
        viewport
    }

    #[test]
    fn the_grid_draws_but_is_never_picked() {
        let mut viewport = grid_view();

        // Five packets: the dot sprites, the major lines, the triad ribbons, the occluded
        // triad ghost, and the origin node. The dots are sprites and the hairlines are
        // `LineList`s: the grid is a screen-space mark set, so nothing about it follows the
        // camera.
        let topologies: Vec<Topology> = viewport
            .grid_queue
            .packets
            .iter()
            .map(|packet| packet.topology)
            .collect();
        assert_eq!(
            topologies,
            vec![
                Topology::Triangles,
                Topology::Lines,
                Topology::Triangles,
                Topology::Triangles,
                Topology::Lines
            ]
        );
        assert!(
            viewport.grid_queue.packets[0].state.sprite,
            "the dot field is a screen-space sprite"
        );

        // The grid is scaffolding, not geometry: it lives outside the scene queue and
        // carries the untagged id, so no pick path can reach it.
        assert!(viewport.queue.is_empty());
        assert!(
            viewport
                .grid_queue
                .packets
                .iter()
                .all(|packet| packet.state.id == PickId(0))
        );

        // The origin is a dot under the pointer, and a click there resolves to nothing.
        assert!(viewport.pick([50, 50]).is_none());
    }

    /// The native grid dims with the same edge-on law as the Coin shader: a plane seen
    /// along its own surface stops drawing instead of becoming a wall of lines.
    #[test]
    fn the_native_grid_dims_when_the_plane_is_edge_on() {
        let mut view = slab_view();
        view.camera = perspective_camera([100, 100]);
        view.refresh();
        assert!(
            max_alpha(&view.grid_queue.packets[0]) > 0.0,
            "the face-on grid is drawn"
        );

        // Keep the camera's projection and viewport; only turn it to look along `−X`,
        // which lies in the world `XY` plane.
        let mut camera = view.camera;
        camera.view = ferrocad_types::Matrix4 {
            m: [
                0.0, 1.0, 0.0, 0.0, // right = +Y
                0.0, 0.0, 1.0, 0.0, // up    = +Z
                1.0, 0.0, 0.0, 0.0, // back  = +X
                0.0, 0.0, 0.0, 1.0,
            ],
        };
        view.camera = camera;
        view.refresh();
        assert_eq!(
            max_alpha(&view.grid_queue.packets[0]),
            0.0,
            "a grid seen along its own plane is not drawn"
        );
    }

    #[test]
    fn set_grid_overlay_hides_the_native_ground_but_keeps_the_axis_cross() {
        let mut viewport = grid_view();
        assert!(!viewport.grid_overlay(), "the native grid is authoritative");
        assert_eq!(viewport.grid_queue.len(), 5);

        assert!(viewport.set_grid_overlay(true));
        assert!(viewport.grid_overlay());
        assert_eq!(
            viewport.grid_queue.len(),
            3,
            "the world ground is hidden; the triad, its ghost and the origin node remain"
        );
        assert!(!viewport.set_grid_overlay(true), "enabling twice is a no-op");

        assert!(viewport.set_grid_overlay(false));
        assert_eq!(viewport.grid_queue.len(), 5);
    }

    /// The authored grid replaces the native ground on a **bound** plane too, not only on
    /// the world one. Missing this drew the Coin grid and the built-in face patch on top
    /// of each other whenever a workplane was active.
    #[test]
    fn the_overlay_flag_hides_a_bound_plane_grid_too() {
        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane(), "a face plane is active");
        view.refresh();
        let native = view.grid_queue.len();
        assert!(native > 0, "the bound plane draws its grid");

        assert!(view.set_grid_overlay(true));
        let under_overlay = view.grid_queue.len();
        assert!(
            under_overlay < native,
            "the bound plane's ground steps aside: {under_overlay} of {native}"
        );
        assert!(
            under_overlay > 0,
            "the triad and the origin node stay under the overlay"
        );
    }

    /// A scene whose only draw is a program packet (the program binds to the quad that
    /// follows it, but the renderer draws the placeholder instead).
    fn program_scene() -> Scene {
        use ferrocad_inventor::{ShaderStage, ShaderStageKind};
        let leaf = |kind| Node {
            kind,
            children: Vec::new(),
        };
        Scene {
            root: Node {
                kind: NodeKind::Separator,
                children: vec![
                    leaf(NodeKind::Coordinate3(vec![
                        [-1.0, -1.0, 0.0],
                        [1.0, -1.0, 0.0],
                        [1.0, 1.0, 0.0],
                        [-1.0, 1.0, 0.0],
                    ])),
                    Node {
                        kind: NodeKind::ShaderProgram,
                        children: vec![
                            leaf(NodeKind::ShaderStage(ShaderStage {
                                kind: ShaderStageKind::Vertex,
                                source: Some(
                                    "@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }"
                                        .to_owned(),
                                ),
                                source_program: None,
                            })),
                            leaf(NodeKind::ShaderStage(ShaderStage {
                                kind: ShaderStageKind::Fragment,
                                source: Some(String::new()),
                                source_program: None,
                            })),
                        ],
                    },
                    leaf(NodeKind::Mesh {
                        indices: vec![0, 1, 2, 0, 2, 3],
                        normal_indices: Vec::new(),
                        topology: Topology::Triangles,
                    }),
                ],
            },
        }
    }

    /// G5's visibility policy: registering an overlay is enough to draw it. The
    /// `grid_overlay` flag only hides the native ground, so a program packet is drawn
    /// even when the flag is off (the state a freshly booted overlay starts in).
    #[test]
    fn a_registered_program_overlay_draws_without_the_grid_overlay_flag() {
        let frames = Rc::new(RefCell::new(Vec::new()));
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(
            RecordingView {
                frames: frames.clone(),
            },
            camera,
            empty_scene(),
        );
        viewport.set_overlays(vec![program_scene()]);
        assert!(!viewport.grid_overlay(), "the flag is off by default");

        viewport.refresh();
        let first = frames.borrow().last().cloned().expect("a frame");
        assert_eq!(
            first,
            vec![0, 3, 1],
            "the overlay draws beside the empty scene and the axis cross (front + ghost), flag off"
        );

        // The flag stays meaningful: the native ground is independent of the overlay.
        viewport.set_grid(true);
        viewport.refresh();
        let second = frames.borrow().last().cloned().expect("a frame");
        assert_eq!(
            second,
            vec![0, 5, 1],
            "the native ground draws with the flag off; the overlay is still there"
        );

        // ...and it hides the ground (triad and origin remain), never the overlay.
        assert!(viewport.set_grid_overlay(true));
        viewport.refresh();
        let third = frames.borrow().last().cloned().expect("a frame");
        assert_eq!(
            third,
            vec![0, 3, 1],
            "the world ground is hidden (triad + ghost remain); the registered overlay still draws"
        );
    }

    #[test]
    fn a_program_packet_is_kept_out_of_the_scene_queue_and_the_pick() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, program_scene());

        // The program draws a placeholder, not its authored geometry: it must not sit in
        // the scene queue (which the pick path reads) or be pickable.
        assert!(viewport.queue.is_empty());
        assert_eq!(viewport.program_queue.len(), 1);
        assert!(viewport.program_queue.packets[0].state.program.is_some());
        assert!(!viewport.program_queue.packets[0].state.pickable);
        assert!(viewport.pick([50, 50]).is_none());

        // The flag does not partition the queues: it only hides the native ground.
        assert!(viewport.set_grid_overlay(true));
        assert_eq!(viewport.program_queue.len(), 1);
        assert!(viewport.queue.is_empty());
    }

    /// G5: an overlay scene registered through the bridge is merged beside the base
    /// scene. Its program packet lands in `program_queue`; the base scene keeps its
    /// own packet (and is not mutated by the merge).
    #[test]
    fn overlays_merge_beside_the_base_scene_without_replacing_it() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        assert_eq!(viewport.queue.len(), 1, "the base triangle draws");
        assert!(viewport.program_queue.is_empty());

        viewport.set_overlays(vec![program_scene()]);
        assert_eq!(viewport.queue.len(), 1, "the base scene survives the merge");
        assert_eq!(
            viewport.program_queue.len(),
            1,
            "the overlay's program packet is held aside for the overlay pass"
        );
        assert!(viewport.program_queue.packets[0].state.program.is_some());
        assert_eq!(
            viewport.scene().root.children.len(),
            3,
            "the base scene is untouched"
        );
        assert_eq!(viewport.overlays().len(), 1);

        viewport.set_overlays(Vec::new());
        assert_eq!(viewport.queue.len(), 1);
        assert!(viewport.program_queue.is_empty(), "removing drops the overlay");
        assert!(viewport.overlays().is_empty());
    }

    /// The host measures the stage and hands the AABB to every program packet, so the
    /// axis overlay's badges mark the part's extents rather than the window.
    #[test]
    fn the_stage_bounds_reach_the_program_parameters() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        viewport.set_stage(Stage::new().with_item(named_slab()));
        viewport.set_overlays(vec![program_scene()]);

        let bounds = viewport
            .stage_bounds
            .expect("the slab has placed vertices");
        assert!(bounds.0[0] <= bounds.1[0], "min precedes max");
        let parameters = viewport.program_queue.packets[0]
            .state
            .program
            .as_ref()
            .expect("the overlay is a program")
            .parameters();
        assert_eq!(parameters.bounds_min[3], 1.0, "the host claim is set");
        assert_eq!(parameters.bounds_max[3], 1.0);
        assert_eq!(parameters.bounds_max[0], bounds.1[0]);
        assert_eq!(parameters.bounds_min[2], bounds.0[2]);

        // An empty stage clears the claim, so the shader falls back to the window.
        viewport.set_stage(Stage::new());
        viewport.recompile();
        let parameters = viewport.program_queue.packets[0]
            .state
            .program
            .as_ref()
            .expect("the overlay is still a program")
            .parameters();
        assert_eq!(parameters.bounds_max[3], 0.0);
    }

    /// The incremental measure equals the full one, whatever the moving set does.
    ///
    /// The fast path re-unions only the items a patch moved onto the cached union of the
    /// rest. That cache is exact as long as the moving set is the same, so a drag of one
    /// part is O(1) per event; here it is checked against a full measure after each move.
    #[test]
    fn the_incremental_bounds_match_the_full_measure() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport =
            InventorViewport::new(fake(ImageData::default()), camera, triangle_scene());
        viewport.set_overlays(vec![program_scene()]);
        // The three items are kept across the whole sequence: a sync that leaves a body
        // alone hands over its geometry, so a move is the only difference the stage sees.
        let base = Stage::new()
            .with_item(named_slab_for(1))
            .with_item(named_slab_for(2))
            .with_item(named_slab_for(3));
        let slab = |index: usize, x: f64| {
            base.items()[index].clone().with_placement(Placement::new(
                Vector3::new(x, 0.0, 0.0),
                Rotation::identity(),
            ))
        };
        let stage = |a: f64, b: f64, c: f64| {
            Stage::new()
                .with_item(slab(0, a))
                .with_item(slab(1, b))
                .with_item(slab(2, c))
        };
        viewport.set_stage(stage(0.0, 10.0, 20.0));
        viewport.recompile();

        let check = |viewport: &mut InventorViewport<_>, moving: &str| {
            let incremental = viewport.stage_bounds;
            let expected = viewport.measure_stage_bounds();
            assert_eq!(incremental, expected, "moving set {moving}");
        };

        // One part dragged around: the same moving set, so the cached rest is reused. The
        // last position also stops being the extreme, which the cache must notice.
        for x in [1.0, 2.0, 3.0, 40.0, -5.0, 12.0] {
            viewport.set_stage(stage(x, 10.0, 20.0));
            check(&mut viewport, "part 1");
        }
        // A different part moves: a new moving set, so the full measure runs.
        viewport.set_stage(stage(12.0, 50.0, 20.0));
        check(&mut viewport, "part 2");
        // Two parts in one patch.
        viewport.set_stage(stage(-3.0, 50.0, 60.0));
        check(&mut viewport, "parts 1 and 3");
    }

    /// The AABB is the stage's **world** box: a part's placement is part of it, so the
    /// badges mark where the part actually is rather than its unplaced geometry.
    #[test]
    fn the_stage_bounds_are_world_space() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(
            fake(ImageData::default()),
            camera,
            triangle_scene(),
        );
        // The slab spans `-0.5 .. 0.5`; the placement moves it to `3.5 .. 4.5`.
        viewport.set_stage(Stage::new().with_item(named_slab().with_placement(
            Placement::new(Vector3::new(4.0, 0.0, 0.0), Rotation::identity()),
        )));
        viewport.set_overlays(vec![program_scene()]);
        viewport.recompile();

        let (min, max) = viewport.stage_bounds.expect("the slab has placed vertices");
        assert!((min[0] - 3.5).abs() < 1e-5, "min x includes the placement: {min:?}");
        assert!((max[0] - 4.5).abs() < 1e-5, "max x includes the placement: {max:?}");
        let parameters = viewport.program_queue.packets[0]
            .state
            .program
            .as_ref()
            .expect("the overlay is a program")
            .parameters();
        assert!(
            (parameters.bounds_max[0] - 4.5).abs() < 1e-5,
            "the program carries the placed box: {:?}",
            parameters.bounds_max
        );
    }

    /// A part that only **moved** moves its badges with it.
    ///
    /// A transform-only change takes `set_stage`'s fast path, which patches the packet
    /// matrices and the shadow footprints in place. The stage AABB is a program input
    /// too — the axis overlay places its badges from it — so it has to be re-measured
    /// there, or a moved part leaves its badges marking where it used to be.
    #[test]
    fn a_moved_stage_moves_the_program_bounds() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(
            fake(ImageData::default()),
            camera,
            triangle_scene(),
        );
        viewport.set_overlays(vec![program_scene()]);
        let resting = named_slab();
        viewport.set_stage(Stage::new().with_item(resting.clone()));
        viewport.recompile();
        let bounds = |viewport: &InventorViewport<_>| {
            viewport.program_queue.packets[0]
                .state
                .program
                .as_ref()
                .expect("the overlay is a program")
                .parameters()
                .bounds_max
        };
        let before = bounds(&viewport);

        // Only the placement differs, so `set_stage` patches instead of rebuilding.
        viewport.set_stage(Stage::new().with_item(resting.with_placement(
            Placement::new(Vector3::new(4.0, 0.0, 0.0), Rotation::identity()),
        )));
        assert!(
            !viewport.stage_dirty,
            "the transform-only path handled the move"
        );
        let after = bounds(&viewport);
        assert!(
            (after[0] - before[0] - 4.0).abs() < 1e-5,
            "the +x face followed the part: {before:?} -> {after:?}"
        );
        assert_eq!(
            after[1], before[1],
            "the other faces did not move"
        );
    }

    /// The footprints follow the active plane. A world-`(x, y)` footprint projected onto
    /// `XZ` used to land beside the slab; now the producer measures the item in the
    /// plane's own `(u, v)`.
    #[test]
    fn a_bound_workplane_casts_a_footprint_in_its_own_frame() {
        let mut view = slab_view();
        let ground = view.shadow_footprints();
        assert!(!ground.is_empty(), "the world ground casts the slab's shadow");

        assert!(view.set_standard_plane(ferrocad_stage::StandardPlane::Front));
        assert!(
            !view.shadow_footprints().is_empty(),
            "a vertical plane casts its own footprint"
        );
    }

    #[test]
    fn the_stage_supplies_the_program_shadow_block() {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut viewport = InventorViewport::new(fake(ImageData::default()), camera, empty_scene());
        viewport.set_overlays(vec![program_scene()]);

        let program_parameters = |viewport: &InventorViewport<FakeView>| {
            *viewport.program_queue.packets[0]
                .state
                .program
                .as_ref()
                .expect("the overlay's program")
                .parameters()
        };

        // No stage geometry: the block is clear, so the shader's loop does not run.
        let parameters = program_parameters(&viewport);
        assert_eq!(parameters.shadow_count, 0.0);
        assert!(parameters.shadow_data.iter().flatten().all(|value| *value == 0.0));

        let box_at = |entity: u32, x: f32| {
            ShapeItem::new(entity).with_shape(
                vec![
                    [x, 0.0, 0.0],
                    [x + 2.0, 0.0, 0.0],
                    [x + 2.0, 2.0, 0.0],
                    [x, 2.0, 0.0],
                ],
                vec![],
                vec![],
                vec![],
            )
        };
        viewport.set_stage(Stage::new().with_item(box_at(1, -5.0)).with_item(box_at(2, 3.0)));
        // `set_stage` marks the stage dirty; the next paint recompiles.
        viewport.refresh();

        // Two separated boxes -> two populated slots, in world XY, in stage order.
        let parameters = program_parameters(&viewport);
        assert_eq!(parameters.shadow_count, 2.0, "the shader reads counts.x");
        assert_eq!(parameters.shadow_data[0], [-4.0, 1.0, 1.0, 1.0]);
        assert_eq!(parameters.shadow_data[1][0], 0.25, "slot 0's blur");
        assert_eq!(&parameters.shadow_data[1][1..3], &[4.0, 1.0], "slot 1 centre");
        assert_eq!(parameters.shadow_data[1][3], 1.0, "slot 1 half x");
        assert_eq!(parameters.shadow_data[2][0], 1.0, "slot 1 half y");
        assert_eq!(parameters.shadow_data[2][1], 0.25, "slot 1 blur");

        // A host that owns the document bounds can replace the derived list (the
        // legacy inventor path has no `Stage`).
        assert!(viewport.set_shadow_footprints(vec![ShadowFootprint::from_bounds(
            [0.0, 0.0],
            [4.0, 4.0],
            1.0
        )]));
        let parameters = program_parameters(&viewport);
        assert_eq!(parameters.shadow_count, 1.0);
        assert_eq!(parameters.shadow_data[0], [2.0, 2.0, 2.0, 2.0]);
        assert_eq!(parameters.shadow_data[1][0], 1.0);
        assert!(!viewport.set_shadow_footprints(vec![ShadowFootprint::from_bounds(
            [0.0, 0.0],
            [4.0, 4.0],
            1.0
        )]), "an identical override is a no-op");

        // Clearing returns to the live stage bounds.
        assert!(viewport.clear_shadow_footprints());
        assert_eq!(program_parameters(&viewport).shadow_count, 2.0);
        assert!(!viewport.clear_shadow_footprints(), "already stage-derived");
    }

    #[test]
    fn set_grid_toggles_the_grid_queue() {
        let mut viewport = grid_view();
        assert!(viewport.grid_enabled());
        assert_eq!(
            viewport.grid_queue.len(),
            5,
            "the ground (dots, lines), the triad (front + ghost) and the origin node"
        );

        assert!(!viewport.set_grid(true), "enabling twice is a no-op");

        // The axis cross is separate: hiding the grid leaves the triad and its node.
        assert!(viewport.set_grid(false));
        assert!(!viewport.grid_enabled());
        assert_eq!(viewport.grid_queue.len(), 3);
        assert!(viewport.set_axis_cross(false));
        assert!(viewport.grid_queue.is_empty());
    }

    #[test]
    fn zooming_keeps_the_pivot_inside_the_clip_window() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0_f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, empty_scene());
        view.set_grid(true);
        let clip = |view: &InventorViewport<FakeView>| {
            let Projection::Perspective { near, far, .. } = view.camera().projection else {
                panic!("a perspective camera")
            };
            (view.camera().eye_distance(), near, far)
        };

        // Zoom right in: the near plane follows instead of clipping at its old value.
        for _ in 0..20 {
            view.handle_scroll(3.0);
        }
        let (distance, near, far) = clip(&view);
        assert!(near < distance, "near {near} vs distance {distance}");
        assert!(far > distance, "far {far} vs distance {distance}");

        // And right out: the far plane follows instead of clipping the scene away.
        for _ in 0..60 {
            view.handle_scroll(-3.0);
        }
        let (distance, near, far) = clip(&view);
        assert!(near < distance && far > distance, "{near}..{far} at {distance}");
    }

    #[test]
    fn framing_a_large_stage_pulls_the_camera_back() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0_f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, empty_scene());

        // The toy's slab: 40 x 40 x 20, base at z = 0.
        let mut stage = ferrocad_stage::Stage::new();
        stage.add_item(ferrocad_stage::ShapeItem::new(1).with_shape(
            vec![
                [-20.0, -20.0, 0.0],
                [20.0, -20.0, 0.0],
                [20.0, 20.0, 0.0],
                [-20.0, 20.0, 0.0],
                [-20.0, -20.0, 20.0],
                [20.0, -20.0, 20.0],
                [20.0, 20.0, 20.0],
                [-20.0, 20.0, 20.0],
            ],
            Vec::new(),
            vec![0, 1, 2, 0, 2, 3],
            Vec::new(),
        ));
        view.set_stage(stage);

        assert!(view.frame_stage());
        let distance = view.camera().eye_distance();
        assert!(distance > 34.0, "outside the bounding sphere: {distance}");
        let Projection::Perspective { near, far, .. } = view.camera().projection else {
            panic!("a perspective camera")
        };
        assert!(near < distance && far > distance, "{near}..{far}");
    }

    #[test]
    fn the_axis_cross_is_independent_of_the_grid() {
        let mut viewport = grid_view();
        assert!(viewport.axis_cross(), "on by default, as upstream's is");

        // Cross alone: the triad, its ghost, then the origin node (drawn last).
        assert!(viewport.set_grid(false));
        let topologies: Vec<Topology> = viewport
            .grid_queue
            .packets
            .iter()
            .map(|packet| packet.topology)
            .collect();
        assert_eq!(
            topologies,
            vec![
                Topology::Triangles,
                Topology::Triangles,
                Topology::Lines
            ]
        );
        assert_eq!(
            viewport.axis_labels().len(),
            3,
            "the axis tags belong to the cross"
        );

        // Neither: nothing at all.
        assert!(viewport.set_axis_cross(false));
        assert!(viewport.grid_queue.is_empty());
        assert!(viewport.axis_labels().is_empty());

        // Grid alone: no triad and no tags.
        assert!(viewport.set_grid(true));
        assert_eq!(viewport.grid_queue.len(), 2, "dots and major lines");
        assert!(viewport.axis_labels().is_empty());
    }

    #[test]
    fn an_axis_overlay_hides_the_native_triad_origin_and_labels() {
        let mut viewport = grid_view();
        // Cross alone: the lit triad, its ghost, then the origin node (drawn last).
        assert!(viewport.set_grid(false));
        assert_eq!(viewport.grid_queue.len(), 3);
        assert_eq!(viewport.axis_labels().len(), 3);

        // A `view.axis.overlay` claim is a visibility flag, not geometry: the style is
        // otherwise unchanged and the user's `enabled` switch stays on.
        let mut style = viewport.axis_style().clone();
        style.overlay = true;
        assert!(viewport.set_axis_style(style.clone()));
        assert!(viewport.axis_cross(), "the switch is untouched");
        assert!(
            viewport.grid_queue.is_empty(),
            "no native triad, ghost or origin node"
        );
        assert!(viewport.axis_labels().is_empty(), "no native axis tags");

        // Clearing the claim restores the native drawing.
        style.overlay = false;
        assert!(viewport.set_axis_style(style));
        let topologies: Vec<Topology> = viewport
            .grid_queue
            .packets
            .iter()
            .map(|packet| packet.topology)
            .collect();
        assert_eq!(
            topologies,
            vec![
                Topology::Triangles,
                Topology::Triangles,
                Topology::Lines
            ]
        );
        assert_eq!(viewport.axis_labels().len(), 3);
    }

    #[test]
    fn a_custom_axis_style_reaches_the_triad_the_ghost_and_the_labels() {
        let mut viewport = grid_view();
        // Cross alone: the triad, its ghost, then the origin node.
        assert!(viewport.set_grid(false));
        let mut style = viewport.axis_style().clone();
        style.colors[0] = [0.1, 0.2, 0.3, 1.0];
        style.opacity = 0.4;
        style.length = 40.0;
        style.width = 3.0;
        style.ghost_alpha = 0.25;
        assert!(viewport.set_axis_style(style.clone()));
        assert_eq!(
            viewport.grid_queue.packets[0].topology,
            Topology::Triangles,
            "the lit triad"
        );
        let lit = viewport.grid_queue.packets[0]
            .geometry
            .as_ref()
            .expect("fresh geometry");
        assert!((lit.vertices[0].color[0] - 0.1).abs() < 1e-6);
        assert!((lit.vertices[0].color[1] - 0.2).abs() < 1e-6);
        assert!((lit.vertices[0].color[2] - 0.3).abs() < 1e-6);
        assert!((max_alpha(&viewport.grid_queue.packets[0]) - 0.4).abs() < 1e-6);
        // The occluded pass uses the style's ghost alpha, not the old token.
        assert!((max_alpha(&viewport.grid_queue.packets[1]) - 0.1).abs() < 1e-6);

        let labels = viewport.axis_labels();
        assert_eq!(labels[0].color, packed_srgb(style.colors[0]));
        assert_eq!(labels[0].alpha, 102, "0.4 as an 8-bit alpha");

        // The style's visibility flags own the origin node and the tags.
        style.origin = false;
        style.labels = false;
        assert!(viewport.set_axis_style(style));
        assert!(viewport.axis_labels().is_empty());
        assert!(
            viewport
                .grid_queue
                .packets
                .iter()
                .all(|packet| packet.topology != Topology::Lines),
            "no origin node"
        );
    }

    /// A camera move rebuilds nothing that a camera cannot change.
    ///
    /// The lattice is the spec's and the marks are screen-space (points and hairlines), so the
    /// ground key is camera-independent: an orbit — or a zoom — must not re-tessellate the
    /// grid, which is what made dragging a grid-heavy scene stutter. Only the screen-facing
    /// triad follows the camera.
    #[test]
    fn a_camera_move_rebuilds_the_triad_but_not_the_ground() {
        let mut viewport = grid_view();
        // A fixed extent, so the disc (which follows the camera's eye distance) cannot be
        // what changes the ground.
        assert!(viewport.set_grid_radius(Some(500.0)));
        let generations = |viewport: &InventorViewport<FakeView>| {
            let packets = &viewport.grid_queue.packets;
            (
                packets[0].generation,
                packets[1].generation,
                packets[2].generation,
            )
        };
        let (ground, lines, triad) = generations(&viewport);

        viewport.camera.view =
            Placement::new(Vector3::new(0.0, 0.0, -5.0), Rotation::identity()).to_matrix();
        viewport.recompile();

        let (ground_after, lines_after, triad_after) = generations(&viewport);
        assert_eq!(
            ground, ground_after,
            "the dot field is screen-space: a camera move cannot rebuild it"
        );
        assert_eq!(lines, lines_after, "the lattice is world-space too");
        assert_ne!(
            triad, triad_after,
            "the screen-facing triad follows the camera"
        );
    }

    /// A dot is a **screen-space sprite**: the renderer expands it to a fixed pixel size,
    /// so the host sends no world width for it at all.
    ///
    /// A world-space dot would be geometry: bigger near the camera, smaller far from it, and
    /// — through the style key — a full lattice rebuild on every orbiting frame. The Coin
    /// frame takes `0` too and draws its own disc from the fragment's pixel scale.
    #[test]
    fn a_dot_has_no_world_width() {
        let mut view = slab_view();
        assert!(view.set_axis_cross(false));
        let frame = |view: &InventorViewport<FakeView>| {
            view.active_workplane()
                .view_workplane(&view.camera, view.grid_policy(), view.grid_radius)
        };
        assert_eq!(frame(&view).minor_width, 0.0, "dots are sprites, not quads");
        assert!(view.set_grid_stroke(grid::MinorStyle::Lines, 2.0, 3.0));
        assert!(
            frame(&view).minor_width > 0.0,
            "the lattice keeps its stroke width"
        );
    }

    /// A camera move does not recompile the scene or its program overlays.
    ///
    /// `refresh_with` recompiles only when the *stage* is dirty; a camera or pointer event
    /// goes through [`camera_moved`](InventorViewport::camera_moved), which is `sync_grid`
    /// alone. The check is the queue's own allocations: a recompile builds new `Arc`s, so
    /// pointer-equal geometry across a camera move proves nothing was rebuilt.
    #[test]
    fn a_camera_move_does_not_recompile_the_scene_or_its_programs() {
        let draws = Rc::new(RefCell::new(Vec::new()));
        let mut view = program_plane_view(draws);
        let before: Vec<_> = view
            .program_queue
            .packets
            .iter()
            .filter_map(|packet| packet.geometry.clone())
            .collect();
        assert!(!before.is_empty(), "the overlay compiled a program packet");

        view.camera.view =
            Placement::new(Vector3::new(0.0, 0.0, -40.0), Rotation::identity()).to_matrix();
        view.refresh();

        let after: Vec<_> = view
            .program_queue
            .packets
            .iter()
            .filter_map(|packet| packet.geometry.clone())
            .collect();
        assert_eq!(before.len(), after.len());
        for (before, after) in before.iter().zip(&after) {
            assert!(
                std::sync::Arc::ptr_eq(before, after),
                "a camera move recompiled the scene"
            );
        }
    }

    /// The identity camera with the named slab (`Face1`/`Face2` at `z = 0.5`) and the
    /// grid on.
    fn slab_view() -> InventorViewport<FakeView> {
        let mut view = identity_viewport(Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.set_grid(true);
        view.refresh();
        view
    }

    /// The strongest alpha in a packet's vertices.
    fn max_alpha(packet: &DrawPacket) -> f32 {
        packet
            .geometry
            .as_ref()
            .expect("fresh geometry")
            .vertices
            .iter()
            .map(|vertex| vertex.color[3])
            .fold(0.0, f32::max)
    }

    /// How many packets the **local** grid layers emit (a bound plane or a hover
    /// preview). They are the only depth-biased producers, so this is the invariant a
    /// grid-count assertion should use: a hidden minor level emits no dot packet, and
    /// the adaptive step changes how many levels survive the cull.
    fn local_packets(view: &InventorViewport<FakeView>) -> usize {
        view.grid_queue
            .packets
            .iter()
            .filter(|packet| packet.state.depth_bias > 0.0)
            .count()
    }

    /// The geometry a bound (or previewed) plane contributes to the grid, in draw order.
    ///
    /// The workplane origin node is the axis cross's, not the grid's: it is depth-biased
    /// as soon as a *local* plane is active, so filtering on the bias alone would compare
    /// the preview's lattice against the bound lattice **plus** a marker.
    fn local_geometry(view: &InventorViewport<FakeView>) -> Vec<(Topology, Vec<Vertex>)> {
        view.grid_queue
            .packets
            .iter()
            .filter(|packet| packet.mesh_id != view.grid.origin.mesh)
            .filter(|packet| packet.state.depth_bias > 0.0)
            .filter_map(|packet| {
                let geometry = packet.geometry.as_ref()?;
                Some((packet.topology, geometry.vertices.clone()))
            })
            .collect()
    }

    fn escape_key() -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: "escape".to_string(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn hovering_a_face_resolves_its_workplane_and_blooms_a_grid() {
        use ferrocad_stage::WorkplaneKind;

        // The bloom is the Tier 1 preview, so it needs an open creation tool.
        let mut view = tool_view();
        assert!(view.handle_pointer([30.0, 50.0]), "the hover changed");

        // The frame is resolved from the tessellation: centroid, normal, and the part
        // name it came from.
        let face = view.hover_face.as_ref().expect("Face1 under the pointer");
        assert_eq!(face.entity, 7);
        assert_eq!(
            face.frame.plane.kind,
            WorkplaneKind::Face {
                entity: 7,
                element: "Face1".into()
            }
        );
        assert_eq!(face.frame.plane.n, Vector3::new(0.0, 0.0, 1.0));
        assert!((face.frame.plane.origin.x + 0.25).abs() < 1e-6);
        assert!((face.frame.plane.origin.z - 0.5).abs() < 1e-6);

        // Before the dwell only the world layer is drawn — no depth-biased local
        // layer — at full strength. (Pin the dwell start: under a loaded test runner a
        // scheduling pause longer than the dwell would bloom it before the assert.)
        view.hover_face.as_mut().unwrap().since = Instant::now();
        view.sync_grid();
        assert_eq!(local_packets(&view), 0, "no face grid before the dwell");
        let world_alpha = max_alpha(&view.grid_queue.packets[0]);

        // Past the dwell the local layer previews the face: coplanar with it, depth-biased,
        // and at the plane's stronger ink. It is drawn **in addition**: a hover is a hint
        // about what a click would bind, so it must not take the grid the user is already
        // working on off the screen (that flickered as the pointer crossed a face).
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        assert!(
            local_packets(&view) > 0,
            "the local layer adds the face's own grid"
        );
        for packet in view
            .grid_queue
            .packets
            .iter()
            .filter(|packet| packet.state.depth_bias > 0.0)
        {
            assert!(packet.state.depth_bias > 0.0, "a face grid is coplanar");
            for vertex in &packet.geometry.as_ref().unwrap().vertices {
                assert!(
                    (vertex.position[2] - 0.5).abs() < 1e-4,
                    "the local grid lies on the face: {vertex:?}"
                );
            }
        }
        // The ambient ground is still there, at exactly the ink it had before the pointer
        // moved: a preview is not a lock, so it neither hides the ground nor dims it.
        let ground = |view: &InventorViewport<FakeView>| {
            let world = &view.grid.world;
            view.grid_queue
                .packets
                .iter()
                .filter(|packet| {
                    packet.mesh_id == world.dots_mesh
                        || packet.mesh_id == world.minor_mesh
                        || packet.mesh_id == world.lines_mesh
                })
                .count()
        };
        assert!(
            ground(&view) > 0,
            "the world ground stays while a face is previewed"
        );
        assert!(
            (max_alpha(&view.grid_queue.packets[0]) - world_alpha).abs() < 1e-6,
            "the preview does not change the ground's ink"
        );
        let preview = view
            .grid_queue
            .packets
            .iter()
            .filter(|packet| packet.state.depth_bias > 0.0)
            .map(max_alpha)
            .fold(0.0, f32::max);
        assert!(
            preview > world_alpha,
            "the preview patch out-inks the ground: {preview} vs {world_alpha}"
        );
    }

    /// The face a creation tool is about to bind is its **snap** plane.
    ///
    /// The first press binds the planar face under it and the face's grid blooms before
    /// the click, so the point must already snap to that grid: otherwise the ghost and the
    /// point follow the world grid under a grid the press is about to bind over.
    #[test]
    fn the_face_under_the_pointer_is_the_snap_plane() {
        use ferrocad_stage::{SnapKind, WorkplaneKind};

        let mut view = tool_view();
        let _ = view.take_tool_state();
        // Inside Face1, away from its vertices, edge midpoints and centre (a feature snap
        // within 10 device pixels wins over the grid, as it should).
        view.handle_pointer([32.0, 37.0]);

        let device = view.camera.viewport.to_device([32.0, 37.0]);
        let hit = view.pick(device);
        let (context, grid_wins) = view.placement_context(hit.as_ref());
        assert!(grid_wins, "the face's grid is the placement");
        assert!(
            matches!(context.workplane.kind, WorkplaneKind::Face { .. }),
            "the snap plane is the face, not the world: {:?}",
            context.workplane.kind
        );
        assert_eq!(
            view.snap_kind(),
            Some(SnapKind::Grid),
            "the pick names the plane, the grid names the point"
        );

        // The point is a node of the face's grid, on the face.
        let feedback = view.snap_feedback.as_ref().expect("a snap");
        let point = feedback.snap.point;
        assert!(
            (f64::from(point[2]) - 0.5).abs() < 1e-6,
            "on the face plane: {point:?}"
        );
        let local = context.workplane.project(Vector3::new(
            f64::from(point[0]),
            f64::from(point[1]),
            f64::from(point[2]),
        ));
        for coordinate in local {
            let nodes = coordinate / context.minor;
            assert!(
                (nodes - nodes.round()).abs() < 1e-6,
                "a node of the face grid {local:?} (step {})",
                context.minor
            );
        }

        // The session is bound to that face by the click, and a later hover on another
        // face of the body still snaps on the bound plane's grid.
        click(&mut view, [32.0, 37.0]);
        assert!(!view.active_workplane().is_default(), "the click bound the face");
        view.handle_pointer([68.0, 37.0]);
        assert_eq!(view.snap_kind(), Some(SnapKind::Grid));
        let point = view
            .snap_feedback
            .as_ref()
            .expect("a snap")
            .snap
            .point;
        assert!(
            (f64::from(point[2]) - 0.5).abs() < 1e-6,
            "the bound plane, not the neighbouring face: {point:?}"
        );
    }

    #[test]
    fn a_drawing_tool_anchors_on_the_face_under_the_pointer() {
        use ferrocad_stage::{RectangleTool, Stage};

        let mut view = identity_viewport(Scene::default());
        view.set_stage(Stage::new().with_item(named_slab()));
        view.set_tool(Some(Box::new(RectangleTool::new())));
        view.refresh();

        // Over Face1 (the negative-`x` half of the slab) with nothing placed: the ghost
        // slot holds the anchor cue, and the cue lies in the face's plane.
        assert!(view.handle_pointer([30.0, 50.0]));
        let cue = view
            .tool
            .as_ref()
            .expect("the tool is armed")
            .items()[2]
            .positions()
            .to_vec();
        assert_eq!(cue.len(), 4, "the marker's four corners");
        for point in &cue {
            assert!((point[2] - 0.5).abs() < 1e-5, "on the face: {point:?}");
        }

        // The first click binds Face1 as the session's host; the second completes the
        // box, and the commit carries the face to the workbench.
        assert!(!view.handle_button([30.0, 50.0], 1, true), "a press is held back");
        assert!(view.handle_button([30.0, 50.0], 1, false));
        assert!(!view.handle_button([45.0, 62.0], 1, true), "a press is held back");
        assert!(view.handle_button([45.0, 62.0], 1, false));
        let commit = view.take_interaction_commit().expect("a commit");
        assert!(commit.creates);
        let host = commit.host.as_ref().expect("the face rides on the commit");
        assert_eq!(host.entity, 7);
        assert_eq!(host.element_name(), Some("Face1"));
    }

    #[test]
    fn a_face_workplane_emits_uv_without_normal_stem() {
        use ferrocad_stage::{AxisStyle, GridSpec, GridStyle, WorkplaneKind};

        // The layer's own emitter decides the stem count from the plane's provenance, so
        // the same frame drawn as a face and as a floating datum differs by exactly one
        // stem (four vertices, six indices). A three-quarter camera keeps every stem
        // visible: an axis-aligned view drops the view-parallel one.
        let camera = gizmo_camera([100, 100]);
        let frame = |kind| {
            Workplane::new(
                Vector3::new(0.0, 0.0, 0.5),
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                kind,
            )
            .expect("a frame")
        };
        let spec = |kind| GridSpec {
            workplane: frame(kind),
            minor: 1.0,
            major: 10.0,
            radius: 10.0,
        };
        let style = GridStyle::default();
        let axis = AxisStyle::default();

        let mut face = GridLayer::new(0.0);
        face.sync(
            &camera,
            &spec(WorkplaneKind::Face {
                entity: 7,
                element: "Face1".into(),
            }),
            &style,
            &axis,
        );
        let mut floating = GridLayer::new(0.0);
        floating.sync(&camera, &spec(WorkplaneKind::Datum("Sheet".into())), &style, &axis);

        assert_eq!(
            face.triad.as_ref().map_or(0, |level| level.geometry.vertices.len()) + 4,
            floating.triad.as_ref().map_or(0, |level| level.geometry.vertices.len()),
            "no `+N` stem on a face"
        );
        assert_eq!(
            face.triad.as_ref().map_or(0, |level| level.geometry.indices.len()) + 6,
            floating
                .triad
                .as_ref()
                .map_or(0, |level| level.geometry.indices.len())
        );
        assert!(face.triad.is_some(), "the `U`/`V` bracket is still there");
    }

    #[test]
    fn a_face_workplane_clamps_grid_radius_to_face_extent() {
        // A realistic camera and pinned steps: the identity camera's degenerate
        // projection escalates the effective major step, which would mask the patch.
        let mut view = identity_viewport(Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.camera = perspective_camera([100, 100]);
        view.set_grid(true);
        view.set_grid_steps(1.0, 10.0);
        view.refresh();
        assert!(view.set_workplane_from_element(7, Some("Face1")));

        let extent = view.active_workplane().extent.expect("a face has an extent");
        assert!(extent > 0.0 && extent < 1.0, "the slab's half-face radius: {extent}");

        // The plane's step comes from its extent, not from the pinned world steps: about
        // ten major cells across the patch, on the 1-2-5 ladder. Keeping the world's
        // 100 mm major here is what made a 20 mm face carry a 200 mm patch.
        let plane = view.active_workplane().plane.clone();
        let (minor, major) = plane_steps(
            Some(extent),
            ground_radius(&view.camera, view.grid_radius),
            GridPolicy {
                minor: 1.0,
                major: 10.0,
                ..GridPolicy::default()
            },
        );
        assert_eq!(
            (minor, major),
            patch_steps(extent),
            "a bound plane ignores the configured world steps"
        );
        let (_, effective_major) = grid::effective_steps(&view.camera, &plane, minor, major);

        // The patch is `max(3 × extent, 2 × major)` on the plane's own effective step, and
        // it deliberately ignores the world ground's `RADIUS_RANGE` floor.
        let patch = active_radius(&view.camera, Some(extent), effective_major);
        assert!(
            (patch - (3.0 * extent).max(2.0 * effective_major)).abs() < 1e-9,
            "the patch is `max(3 × face, 2 × major)`: {patch}"
        );
        // A face patch is its own size: it ignores the world disc, which at this camera
        // is a different radius entirely.
        assert!(
            patch < active_radius(&view.camera, None, major),
            "a face patch is smaller than the world ground: {patch}"
        );
        assert!(patch < 10.0 * extent, "the patch is a face, not a wall: {patch}");
        assert!(
            (active_radius(&view.camera, None, major) - GridSpec::radius_for(&view.camera)).abs()
                < 1e-9
        );

        // The snap uses the plane's step, so it lands on a line the plane draws — or the
        // coarser level the layer promoted it to when the patch is sub-pixel on screen.
        let (patch_minor, patch_major) = patch_steps(extent);
        let context = view.snap_context();
        assert!(
            context.minor >= patch_minor,
            "never finer than the patch: {} vs {patch_minor}",
            context.minor
        );
        let ratio = context.minor / patch_minor;
        assert!(
            (ratio - ratio.round()).abs() < 1e-9,
            "a promoted level of the patch step, not a re-spacing: {ratio}"
        );
        assert_eq!(context.major, patch_major);

        // Every vertex of the bound plane's **ground** lies inside that patch. The
        // triad is not part of it: its stems are screen-sized and longer than a small
        // patch, so they are excluded by taking the largest line packet (the ground).
        let origin = plane.origin;
        let ground = view
            .grid_queue
            .packets
            .iter()
            .filter(|packet| {
                packet.topology == Topology::Lines && packet.state.depth_bias > 0.0
            })
            .max_by_key(|packet| packet.geometry.as_ref().map_or(0, |geometry| geometry.vertices.len()))
            .expect("the bound plane's ground");
        for vertex in &ground.geometry.as_ref().unwrap().vertices {
            let point = Vector3::new(
                f64::from(vertex.position[0]),
                f64::from(vertex.position[1]),
                f64::from(vertex.position[2]),
            );
            let local = plane.project(point);
            assert!(
                local[0].hypot(local[1]) <= patch + 1e-6,
                "the grid stays inside the patch: {local:?} > {patch}"
            );
            assert!((point.z - origin.z).abs() < 1e-4, "it lies on the face");
        }
    }

    /// The 20 mm box from the report: a face patch is `3 × extent` with a 5 mm step, not
    /// 200 mm of 100 mm cells. The ladder steps up with the face instead of adding cells.
    #[test]
    fn a_face_patch_scales_with_its_extent() {
        let extent = 15.6;
        let adaptive = GridPolicy {
            minor: grid::MINOR_STEP,
            major: grid::MAJOR_STEP,
            ..GridPolicy::default()
        };
        let (minor, major) = plane_steps(Some(extent), 1000.0, adaptive);
        assert!((major - 5.0).abs() < 1e-9, "the ladder picks 5 mm: {major}");
        assert!((minor - 0.5).abs() < 1e-9, "a decade of minor cells: {minor}");
        let patch = patch_radius(Some(extent), major).expect("a bound plane");
        assert!((patch - 46.8).abs() < 1e-9, "3 × extent: {patch}");

        assert_eq!(
            nice_step(0.3 * 500.0),
            200.0,
            "a large face steps up rather than drawing 500 sub-millimetre cells"
        );
    }

    /// The **adaptive** setting is one rule for every layer: the step fits the extent that
    /// layer covers; turning it off uses the configured pair on every plane.
    #[test]
    fn adaptive_spacing_follows_the_extent_and_off_uses_the_configured_pair() {
        let adaptive = GridPolicy {
            minor: 10.0,
            major: 100.0,
            ..GridPolicy::default()
        };
        let configured = GridPolicy {
            adaptive: false,
            ..adaptive
        };

        // Adaptive: a face patch is sized from the face, the ground from its disc.
        assert_eq!(plane_steps(Some(15.6), 500.0, adaptive), patch_steps(15.6));
        assert_eq!(plane_steps(Some(86.6), 500.0, adaptive), patch_steps(86.6));
        let (minor, major) = plane_steps(None, 500.0, adaptive);
        assert_eq!(
            major,
            ground_steps(500.0).1,
            "the ground's lines are the disc's ladder"
        );
        assert!(
            minor >= ground_steps(500.0).0,
            "the dot level is only coarsened, never refined"
        );
        assert!(
            500.0 / minor <= DOT_COLUMNS + 1e-9,
            "the dot field stays inside the point budget: {minor}"
        );

        // Not adaptive: one pair, everywhere, exactly. That is the point of the switch —
        // the configured 10/100 is what the ground *and* a face draw, at any zoom. A step
        // too fine for the disc is clipped in extent by `grid::ground`, never coarsened.
        assert_eq!(plane_steps(Some(15.6), 500.0, configured), (10.0, 100.0));
        assert_eq!(plane_steps(Some(86.6), 500.0, configured), (10.0, 100.0));
        assert_eq!(plane_steps(None, 500.0, configured), (10.0, 100.0));

        let fine = GridPolicy {
            minor: 1.0,
            major: 10.0,
            adaptive: false,
            ..GridPolicy::default()
        };
        assert_eq!(
            plane_steps(None, 2_500.0, fine),
            (1.0, 10.0),
            "a fine pair is honoured on a large disc: the level clips, the pitch stays"
        );

        // The default is adaptive: the extent rule is the shipped look.
        assert!(GridPolicy::default().adaptive);
    }

    /// The ground's step is sized from the disc it is drawn over — the only extent it
    /// covers — so it stays legible at every zoom and its geometry stays bounded. A step
    /// taken from a tiny model instead asked for ~800k vertices on a 500 mm ground.
    #[test]
    fn the_ground_step_follows_its_disc_and_stays_bounded() {
        for radius in [500.0, 2500.0, 5000.0] {
            let (minor, major) = ground_steps(radius);
            let cells = radius / major;
            assert!(
                (12.0..=25.5).contains(&cells),
                "about ten visible cells at {radius}: {cells}"
            );
            assert!(
                minor >= major / 10.0,
                "the dot level is a decade below at most"
            );
            // [`ground`](grid::ground) subdivides each line at the minor step, so the
            // vertex count is ~`160 · cells²`; keep it in the same range as the
            // configured grid's.
            assert!(
                160.0 * cells * cells <= 100_000.0,
                "bounded geometry: {cells}"
            );
        }

        // Zooming changes the ladder (adaptive), tilting does not (the radius follows the
        // eye distance only).
        assert_ne!(
            ground_steps(500.0),
            ground_steps(5000.0),
            "a nearer ground gets a finer lattice"
        );
        assert_eq!(ground_steps(2500.0), (10.0, 100.0), "the default zoom's steps");
    }

    /// Adaptive spacing is viewport policy: the drawn ground uses the disc ladder, and
    /// switching it off restores the configured pair without touching the scene.
    #[test]
    fn the_viewport_applies_the_adaptive_switch() {
        let mut view = slab_view();
        assert!(view.grid_adaptive(), "the default is adaptive");
        let radius = ground_radius(&view.camera, view.grid_radius);
        let (minor, major) = plane_steps(None, radius, view.grid_policy());
        assert_eq!(major, ground_steps(radius).1);
        assert!(minor >= ground_steps(radius).0);
        assert!(
            !view
                .grid_queue
                .packets
                .first()
                .expect("the dots")
                .geometry
                .as_ref()
                .expect("fresh dot geometry")
                .vertices
                .is_empty(),
            "the adaptive ground still draws its dots"
        );

        assert!(view.set_grid_adaptive(false));
        assert_eq!(
            plane_steps(None, radius, view.grid_policy()),
            view.grid_steps(),
            "off draws the configured pair"
        );
        assert!(!view.set_grid_adaptive(false), "a no-op reports no change");
    }

    /// A bound plane keeps a **drawable** minor level, so `minor_style = lines` really
    /// draws a lattice. The minor level is a level of detail: it coarsens up the 1-2-5
    /// ladder when its step is too small to read, and collapses onto the major only when
    /// nothing below the major draws. Collapsing immediately (the older rule) left the
    /// lattice with no rows at all — every row at the major step *is* a major row — so the
    /// setting looked inert on any face at a normal zoom.
    #[test]
    fn a_bound_plane_draws_its_minor_lattice() {
        let mut view = slab_view();
        assert!(view.set_workplane_from_element(7, Some("Face1")));
        assert!(view.set_grid_stroke(grid::MinorStyle::Lines, 1.0, 1.0));

        let active = view.active_workplane();
        let (spec, style) = active_grid(
            &view.camera,
            &active.plane,
            view.grid_policy(),
            [1.0; 4],
            1.0,
            active.extent,
            ground_radius(&view.camera, view.grid_radius),
        );
        assert_eq!(style.minor_style, grid::MinorStyle::Lines);
        assert!(
            spec.minor < spec.major,
            "the minor level survives the cull: {} vs {}",
            spec.minor,
            spec.major
        );

        let ground = grid::ground(&spec, &style);
        assert!(
            !ground.minor_lines.is_empty(),
            "the lattice has rows that are not major rows"
        );
        assert!(
            view.grid_queue.packets.iter().any(|packet| {
                packet.topology == Topology::Lines
                    && packet
                        .geometry
                        .as_ref()
                        .is_some_and(|geometry| {
                            geometry.vertices.len() == ground.minor_lines.len()
                        })
            }),
            "the minor lattice reaches the queue"
        );
    }

    /// The hover preview and the bound grid are the same grid — **including its ink** — so
    /// binding a face cannot change how strong either level draws. They share
    /// [`level_style`], which is also what the Coin frame reads.
    #[test]
    fn a_face_preview_is_the_grid_it_will_bind() {
        let camera = perspective_camera([100, 100]);
        let frame = FaceFrame {
            plane: Workplane::world(),
            radius: 15.6,
        };
        let policy = GridPolicy::default();
        let (preview, preview_style) = local_grid(&camera, &frame, policy);
        let (bound, bound_style) = active_grid(
            &camera,
            &frame.plane,
            policy,
            [1.0; 4],
            1.0,
            Some(frame.radius),
            0.0,
        );
        assert_eq!(preview.minor, bound.minor, "the preview's step is the bound step");
        assert_eq!(preview.major, bound.major, "the preview's step is the bound step");
        assert_eq!(
            preview.radius, bound.radius,
            "the preview's patch is the bound patch"
        );
        assert!(
            preview.radius < 100.0,
            "a face-sized patch, not a wall: {}",
            preview.radius
        );
        assert_eq!(
            preview_style.minor_alpha, bound_style.minor_alpha,
            "binding keeps the minor ink"
        );
        assert_eq!(
            preview_style.major_alpha, bound_style.major_alpha,
            "binding keeps the major ink"
        );
        // A bound plane keeps the workplane's 1:2 ratio; the ground's levels are equal.
        assert!(
            (bound_style.major_alpha - 2.0 * bound_style.minor_alpha).abs() < 1e-6,
            "the workplane ratio: {} / {}",
            bound_style.major_alpha,
            bound_style.minor_alpha
        );
        let (_, ground_style) = active_grid(&camera, &frame.plane, policy, [1.0; 4], 1.0, None, 500.0);
        assert!(
            (ground_style.major_alpha - ground_style.minor_alpha).abs() < 1e-6,
            "the world's levels are equal"
        );
    }

    /// A fixed "Grid extent" bounds the program grid too, exactly as it bounds the
    /// native ground: without this the Coin grid ignored the setting entirely.
    #[test]
    fn a_fixed_grid_radius_reaches_the_program_frame() {
        let mut view = slab_view();
        view.set_grid_radius(Some(800.0));
        let radius = view.active_workplane().program_patch_radius(
            &view.camera,
            GridPolicy {
                minor: 10.0,
                major: 100.0,
                ..GridPolicy::default()
            },
            Some(800.0),
        );
        assert!(
            (f64::from(radius) - 800.0).abs() < 1e-6,
            "the user's extent: {radius}"
        );
    }

    /// The stroke setting reaches the drawn layer **and** the Coin frame: the minor level
    /// switches form, and a width above the hairline becomes ribbon triangles.
    #[test]
    fn the_grid_stroke_reaches_the_layer_and_the_program_frame() {
        let mut view = slab_view();
        // The cross off, so the only triangles in the queue are a wide ground stroke.
        assert!(view.set_axis_cross(false));
        assert_eq!(
            view.grid_stroke(),
            (grid::MinorStyle::Dots, 1.0, 1.0),
            "the default is dots at the hairline"
        );
        // A hairline ground is one sprite packet plus hairlines: the dots are screen-space
        // sprites, so a camera move cannot rebuild them and nothing here is a world-sized
        // quad.
        assert!(
            view.grid_queue
                .packets
                .iter()
                .all(|packet| packet.state.sprite || packet.topology != Topology::Triangles),
            "a hairline ground is sprites and lines, not quads"
        );
        assert!(
            view.grid_queue
                .packets
                .iter()
                .any(|packet| packet.state.sprite),
            "the dot field is a sprite per intersection"
        );

        assert!(view.set_grid_stroke(grid::MinorStyle::Lines, 3.0, 2.0));
        let packets = &view.grid_queue.packets;
        assert!(
            packets
                .iter()
                .filter(|packet| packet.topology == Topology::Triangles)
                .count()
                >= 2,
            "both levels are strokes"
        );
        assert!(
            packets.iter().all(|packet| !packet.state.ribbon),
            "a grid stroke is plain geometry, not a feathered ribbon"
        );
        // ...and it must **blend**: the opaque scene pipeline is `REPLACE`, so a triangle
        // drawn through it ignores the per-vertex alpha that carries the opacity, the
        // radial fade and the edge-on fade. `BLENDED_DEPTH` selects the blended variant.
        assert!(
            packets
                .iter()
                .filter(|packet| packet.topology == Topology::Triangles)
                .all(|packet| packet.state.depth == BLENDED_DEPTH),
            "a wide grid stroke blends its ink"
        );

        // The same stroke reaches the Coin frame, in the plane's units.
        let frame = view.active_workplane().view_workplane(
            &view.camera,
            view.grid_policy(),
            view.grid_radius,
        );
        assert!(frame.minor_lines);
        assert!(frame.major_width > frame.minor_width, "3 px vs 2 px");
        assert!(frame.minor_width > 0.0);

        assert!(
            !view.set_grid_stroke(grid::MinorStyle::Lines, 3.0, 2.0),
            "a no-op reports no change"
        );
    }

    /// A wide stroke really is the requested width **on screen**: the host converts pixels
    /// to the plane's units at the origin, so the ribbon projects to that many device
    /// pixels where the plane meets its origin.
    #[test]
    fn a_wide_stroke_is_the_requested_pixel_width() {
        let mut view = identity_viewport(Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.camera = perspective_camera([100, 100]);
        view.set_grid(true);
        assert!(view.set_axis_cross(false));
        assert!(view.set_grid_stroke(grid::MinorStyle::Dots, 6.0, 1.0));
        view.refresh();

        // The world axis line (`v = 0`) is the one at the origin's depth, so its quad's
        // lateral corners are exactly 6 px apart. The major lattice is emitted last: the
        // dots come first and are triangles too.
        let packet = view
            .grid_queue
            .packets
            .iter()
            .filter(|packet| packet.topology == Topology::Triangles)
            .last()
            .expect("the major stroke");
        let vertices = &packet.geometry.as_ref().unwrap().vertices;
        let at = |v: &Vertex| {
            project_device(
                &view.camera,
                Vector3::new(
                    f64::from(v.position[0]),
                    f64::from(v.position[1]),
                    f64::from(v.position[2]),
                ),
            )
            .expect("a quad corner projects")
        };
        // Corners 0 and 3 are the two sides of the first segment.
        let (a, b) = (at(&vertices[0]), at(&vertices[3]));
        let width = (a[0] - b[0]).hypot(a[1] - b[1]);
        assert!(
            (width - 6.0).abs() < 0.5,
            "6 px requested, {width} px drawn"
        );
    }

    /// A stroke is measured in **device** pixels at any display scale: `scale_for` uses
    /// the render target's device height, and the Coin shader's `fwidth` is per device
    /// pixel too, so a device-pixel-ratio change cannot make the two backends disagree.
    /// (It does mean the number is physical: on a 2× display "4 px" is 2 logical pixels,
    /// in both backends.)
    #[test]
    fn a_stroke_is_measured_in_device_pixels_at_any_scale() {
        use ferrocad_graphics::Viewport;

        let camera = |device: [u32; 2], ratio: f32| Camera {
            viewport: Viewport::new(device, ratio),
            ..perspective_camera(device)
        };
        // The same 4-device-pixel stroke on a 1× and a 2× target: the 2× target doubles
        // the device height, so the world width that projects to 4 device pixels halves.
        let one = stroke_width(&camera([100, 100], 1.0), &Workplane::world(), 4.0);
        let two = stroke_width(&camera([200, 200], 2.0), &Workplane::world(), 4.0);
        assert!(one > 0.0 && two > 0.0);
        assert!(
            (one * 0.5 - two).abs() < 1e-9,
            "4 device px is half the world width at 2×: {one} vs {two}"
        );

        // The hairline is the device-space hairline at every scale: one logical pixel on
        // a 2× display is still drawn by the shader as one *device* pixel.
        assert_eq!(stroke_width(&camera([100, 100], 1.0), &Workplane::world(), 1.0), 0.0);
        assert_eq!(stroke_width(&camera([200, 200], 2.0), &Workplane::world(), 1.0), 0.0);
    }

    /// The Coin frame carries the **same ink** the native generator draws. A shader with
    /// a strength of its own (the mod's 0.65) drew a 1 px line 4× heavier than the native
    /// 0.15, which reads as a thicker line at the same width.
    #[test]
    fn the_coin_frame_carries_the_native_ink() {
        let mut view = slab_view();
        let ink = |view: &InventorViewport<FakeView>| {
            let frame = view.active_workplane().view_workplane(
                &view.camera,
                view.grid_policy(),
                view.grid_radius,
            );
            (frame.minor_alpha, frame.major_alpha)
        };

        // The world ground draws both levels at the token alpha.
        let (minor, major) = ink(&view);
        assert!((minor - grid::GRID_ALPHA).abs() < 1e-6, "{minor}");
        assert!((major - grid::GRID_ALPHA).abs() < 1e-6, "{major}");

        // A bound face keeps the workplane's `1:2` minor:major ratio, at the stronger
        // finite-surface ink (the plane sits on a lit facet, not the void).
        assert!(view.set_workplane_from_element(7, Some("Face1")));
        let (minor, major) = ink(&view);
        assert!((minor - grid::WORKPLANE_MINOR_ALPHA).abs() < 1e-6);
        assert!((major - grid::WORKPLANE_MAJOR_ALPHA).abs() < 1e-6, "{major}");

        // The user's opacity multiplies both, in the shader as in the generator.
        assert!(view.set_grid_alpha(0.5));
        let (minor, major) = ink(&view);
        assert!((minor - 0.5 * grid::WORKPLANE_MINOR_ALPHA).abs() < 1e-6, "{minor}");
        assert!((major - 0.5 * grid::WORKPLANE_MAJOR_ALPHA).abs() < 1e-6, "{major}");
    }

    /// A finite-surface plane is drawn over a lit facet, not the void, so its ink has to
    /// clear `GLASS_TOP`; the ground's alpha does not (and does not need to). This pins
    /// the luminance step the workplane's alphas buy, using the same composite the
    /// renderer's alpha blending produces.
    #[test]
    fn the_workplane_ink_clears_the_lit_glass_facet() {
        use ferrocad_theme::draw::GLASS_TOP;

        let luminance = |color: [f32; 4]| {
            0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]
        };
        let over_glass = |ink: [f32; 4], alpha: f32| {
            alpha * luminance(ink) + (1.0 - alpha) * luminance(GLASS_TOP)
        };
        // WCAG relative contrast against the facet the plane is drawn on.
        let contrast = |value: f32| (value + 0.05) / (luminance(GLASS_TOP) + 0.05);

        let ground = contrast(over_glass(grid::GRID_COLOR, grid::GRID_ALPHA));
        let plane = contrast(over_glass(grid::GRID_COLOR, grid::WORKPLANE_MAJOR_ALPHA));
        assert!(
            plane >= 1.9,
            "the workplane's major level clears the lit facet: {plane:.2}:1"
        );
        assert!(
            plane > ground * 1.25,
            "and clearly out-inks the ground it replaces: {plane:.2} vs {ground:.2}"
        );
    }

    /// The program (Coin) grid's patch radius is the native grid's rule, and `0` for a
    /// plane with no surface behind it: the host writes that one scalar into
    /// `Frame.workplane_origin.w`, so the mod grid and the native layer agree.
    #[test]
    fn the_program_grid_patch_radius_matches_the_native_grid() {
        let mut view = identity_viewport(Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.camera = perspective_camera([100, 100]);
        view.set_grid(true);
        view.set_grid_steps(1.0, 10.0);
        view.refresh();

        // The world plane has no finite surface, so it gets the native ground's extent:
        // the camera-following radius, never `0` (an unbounded plane is cut only by the
        // shader's per-pixel horizon fade, which draws a band through the model).
        assert_eq!(
            view.active_workplane()
                .program_patch_radius(&view.camera, view.grid_policy(), None),
            GridSpec::radius_for(&view.camera) as f32
        );

        // A face binds a finite surface. The value is the native layer's patch, computed
        // on the same effective major step.
        assert!(view.set_workplane_from_element(7, Some("Face1")));
        let active = view.active_workplane().clone();
        let (minor, major) = plane_steps(
            active.extent,
            ground_radius(&view.camera, view.grid_radius),
            view.grid_policy(),
        );
        let (_, major) = grid::effective_steps(&view.camera, &active.plane, minor, major);
        let expected = (3.0 * active.extent.expect("a face has an extent")).max(2.0 * major) as f32;
        let radius = active.program_patch_radius(&view.camera, view.grid_policy(), None);
        assert!(
            (radius - expected).abs() < 1e-6,
            "the program patch is the native patch: {radius} vs {expected}"
        );
        assert!(radius > 0.0);

        // A world-standard plane carries no surface, so it returns to the ground extent.
        assert!(view.set_standard_plane(ferrocad_stage::StandardPlane::Top));
        assert_eq!(
            view.active_workplane()
                .program_patch_radius(&view.camera, view.grid_policy(), None),
            GridSpec::radius_for(&view.camera) as f32
        );
    }

    /// A view that records the workplane carried by the frame's program view.
    struct WorkplaneRecordingView {
        frames: Rc<RefCell<Vec<Option<WorkplaneFrame>>>>,
    }

    impl InventorView for WorkplaneRecordingView {
        type Surface = ();
        type Error = std::io::Error;

        fn size(&self) -> [u32; 2] {
            [100, 100]
        }
        fn draw(&mut self, _queue: &RenderQueue, _camera: &Camera) -> Result<(), Self::Error> {
            Ok(())
        }
        fn borrow_surface(&self) -> Option<&()> {
            None
        }
        fn image(&mut self) -> Result<ImageData, Self::Error> {
            Ok(ImageData::default())
        }
        fn draw_frame(&mut self, views: &[ViewSpec<'_>]) -> Result<(), Self::Error> {
            let program = views.iter().find(|view| {
                view.queue
                    .packets
                    .iter()
                    .any(|packet| packet.state.program.is_some())
            });
            self.frames
                .borrow_mut()
                .push(program.and_then(|view| view.workplane));
            Ok(())
        }
    }

    /// W4: the Coin grid reads the active workplane from the frame, not world `XY`. The
    /// viewport hands the program view the plane **and the native grid's extent**, so the
    /// shader draws the same patch the native layer would (an unbounded plane has no
    /// extent to fade against, and its horizon shows as a band).
    #[test]
    fn coin_grid_mod_tracks_the_active_workplane_frame() {
        let frames = Rc::new(RefCell::new(Vec::new()));
        let camera = perspective_camera([100, 100]);
        let mut viewport = InventorViewport::new(
            WorkplaneRecordingView {
                frames: frames.clone(),
            },
            camera,
            empty_scene(),
        );
        viewport.set_overlays(vec![program_scene()]);
        viewport.set_grid_steps(1.0, 10.0);

        viewport.refresh();
        let world = frames.borrow().last().cloned().expect("a program view");
        let world = world.expect("the program view carries a plane");
        assert_eq!(world.origin, [0.0, 0.0, 0.0]);
        assert_eq!(world.u, [1.0, 0.0, 0.0]);
        assert_eq!(world.v, [0.0, 1.0, 0.0]);
        assert_eq!(world.n, [0.0, 0.0, 1.0]);
        assert_eq!(
            world.radius,
            GridSpec::radius_for(&viewport.camera) as f32,
            "the world plane carries the native ground's extent"
        );

        let frame = FaceFrame {
            plane: Workplane::new(
                Vector3::new(10.0, 20.0, 30.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                ferrocad_stage::WorkplaneKind::Face {
                    entity: 7,
                    element: "Face1".to_owned(),
                },
            )
            .expect("a right-handed face frame"),
            radius: 15.0,
        };
        assert!(viewport.set_active_workplane(ActiveWorkplane::of(&frame)));
        viewport.refresh();

        let bound = frames.borrow().last().cloned().expect("a program view");
        let bound = bound.expect("the program view carries a plane");
        assert_eq!(bound.origin, [10.0, 20.0, 30.0]);
        assert_eq!(bound.u, [0.0, 1.0, 0.0]);
        assert_eq!(bound.v, [0.0, 0.0, 1.0]);
        assert_eq!(bound.n, [1.0, 0.0, 0.0]);

        let (minor, major) = {
            let (minor, major) = plane_steps(Some(frame.radius), 0.0, viewport.grid_policy());
            grid::effective_steps(&viewport.camera, &frame.plane, minor, major)
        };
        assert_eq!(bound.minor, minor as f32, "the host's minor step");
        assert_eq!(bound.major, major as f32, "the host's major step");
        let expected = (3.0 * frame.radius).max(2.0 * major) as f32;
        assert!(
            (bound.radius - expected).abs() < 1e-6,
            "the face patch is the native rule: {} vs {expected}",
            bound.radius
        );
        assert!(bound.radius > 0.0);
    }

    /// A view that records every program-carrying view of a frame: its plane and how many
    /// packets it draws.
    struct ProgramPlaneView {
        draws: Rc<RefCell<Vec<Vec<(Option<WorkplaneFrame>, usize)>>>>,
    }

    impl InventorView for ProgramPlaneView {
        type Surface = ();
        type Error = std::io::Error;

        fn size(&self) -> [u32; 2] {
            [100, 100]
        }
        fn draw(&mut self, _queue: &RenderQueue, _camera: &Camera) -> Result<(), Self::Error> {
            Ok(())
        }
        fn borrow_surface(&self) -> Option<&()> {
            None
        }
        fn image(&mut self) -> Result<ImageData, Self::Error> {
            Ok(ImageData::default())
        }
        fn draw_frame(&mut self, views: &[ViewSpec<'_>]) -> Result<(), Self::Error> {
            self.draws.borrow_mut().push(
                views
                    .iter()
                    .filter(|view| {
                        view.queue
                            .packets
                            .iter()
                            .any(|packet| packet.state.program.is_some())
                    })
                    .map(|view| (view.workplane, view.queue.len()))
                    .collect(),
            );
            Ok(())
        }
    }

    /// The identity camera and the named slab, a tool armed, and a recording view. Two
    /// overlays are registered: an unowned one (a stand-in for a HUD) and the grid
    /// provider's.
    fn program_plane_view(
        draws: Rc<RefCell<Vec<Vec<(Option<WorkplaneFrame>, usize)>>>>,
    ) -> InventorViewport<ProgramPlaneView> {
        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let mut view = InventorViewport::new(ProgramPlaneView { draws }, camera, Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.set_grid(true);
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.set_overlays_tagged(vec![
            // A non-grid overlay: drawn on the active plane, never on the candidate.
            OverlayScene {
                role: None,
                scene: program_scene(),
            },
            OverlayScene {
                role: Some(GRID_OVERLAY_ROLE.to_owned()),
                scene: program_scene(),
            },
        ]);
        view.set_grid_overlay(true);
        view.refresh();
        view
    }

    /// The promise the native preview makes — a click does not move the grid it was
    /// previewing — holds for a **provider** too, and the provider's grid is drawn on the
    /// **locked** plane throughout: while the pointer rests on a face a click would bind,
    /// the candidate is drawn on top as well, in its own pass.
    #[test]
    fn a_grid_provider_previews_the_plane_the_click_binds() {
        let draws = Rc::new(RefCell::new(Vec::new()));
        let mut view = program_plane_view(draws.clone());

        assert!(view.handle_pointer([32.0, 37.0]));
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.refresh();

        let frame = draws.borrow().last().cloned().expect("a draw");
        assert_eq!(
            frame.len(),
            3,
            "the locked plane's grid, the preview's grid, the other overlays"
        );
        assert_eq!(frame[0].1, 1, "the locked grid is one program packet");
        assert_eq!(frame[1].1, 1, "so is the preview");
        assert_eq!(frame[2].1, 1, "the overlay pass carries no grid");
        let locked = frame[0]
            .0
            .expect("the locked grid carries its plane");
        let candidate = frame[1].0.expect("the preview carries the candidate plane");
        let active = frame[2]
            .0
            .expect("the overlay pass draws on the active plane");
        assert_eq!(locked.origin, active.origin, "the locked grid is the active plane");
        assert_ne!(candidate.origin, locked.origin, "the preview is a second plane");

        assert!(view.activate_hovered_workplane(), "the click binds the face");
        view.refresh();
        let frame = draws.borrow().last().cloned().expect("a draw");
        assert_eq!(
            frame.len(),
            2,
            "after the click there is no preview to draw"
        );
        assert_eq!(
            frame[0].0.expect("the bound plane"),
            candidate,
            "the bound plane is drawn on exactly the frame the preview showed"
        );
        assert_eq!(
            frame[1].0.expect("the active plane"),
            candidate,
            "the overlay pass follows the active plane, which is now the face"
        );
    }

    #[test]
    fn hovering_a_face_while_idle_does_not_bloom_a_grid() {
        let mut view = slab_view();
        assert!(view.handle_pointer([30.0, 50.0]));
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();

        // Hovering with no tool would bind nothing, so it must not add a second grid —
        // but the face is still resolved, so `Set WP` and the hover report keep working.
        assert_eq!(local_packets(&view), 0, "idle hover adds no second grid");
        assert!(view.hover_face.is_some(), "the face is still resolved");
        assert!(view.active_workplane().is_default());
    }

    #[test]
    fn hovering_a_face_with_an_active_tool_blooms_only_at_world_default() {
        let mut view = tool_view();
        view.handle_pointer([30.0, 50.0]);
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        assert!(
            local_packets(&view) > 0,
            "the default plane previews the bind"
        );

        // Bind the face (the click the bloom is previewing), then hover the other face:
        // a bound plane does not preview a different one.
        assert!(view.activate_hovered_workplane());
        let bound = view.grid_queue.len();
        assert!(view.handle_pointer([70.0, 50.0]));
        view.sync_grid();
        assert_eq!(
            view.grid_queue.len(),
            bound,
            "a bound plane never previews another face"
        );
    }

    /// Hovering a face never takes the grid away from the plane in force.
    ///
    /// A preview is a hint about what a click would bind, and a hint is not a state: the
    /// grid the user is working on has to look the same whether or not the pointer happens
    /// to rest on a face. Making the preview *replace* the ambient ground (as the locked
    /// case replaces it) meant that placing a shape on the world grid and then resting the
    /// pointer on the shape blanked the grid that shape was placed on — the flicker this
    /// pins. The bound case is the same rule from the other side: hovering elsewhere
    /// cannot move a locked plane either.
    #[test]
    fn a_hover_never_takes_the_grid_away() {
        let ground = |view: &InventorViewport<FakeView>| {
            let world = &view.grid.world;
            view.grid_queue
                .packets
                .iter()
                .filter(|packet| {
                    packet.mesh_id == world.dots_mesh
                        || packet.mesh_id == world.minor_mesh
                        || packet.mesh_id == world.lines_mesh
                })
                .count()
        };

        // The ambient ground is drawn before the pointer rests, during the preview, and
        // after the pointer leaves — at the same ink.
        let mut view = tool_view();
        view.sync_grid();
        let before = ground(&view);
        let ink = max_alpha(&view.grid_queue.packets[0]);
        assert!(before > 0, "the world ground draws");
        let cross = |view: &InventorViewport<FakeView>| {
            view.grid_queue
                .packets
                .iter()
                .find(|packet| packet.mesh_id == view.grid.world.triad_mesh)
                .map(max_alpha)
                .unwrap_or(0.0)
        };
        let cross_full = cross(&view);
        assert!(cross_full > 0.0, "the world cross draws");

        view.handle_pointer([30.0, 50.0]);
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        assert!(local_packets(&view) > 0, "the face preview is up");
        assert_eq!(ground(&view), before, "the ground stays under the preview");
        assert!(
            (max_alpha(&view.grid_queue.packets[0]) - ink).abs() < 1e-6,
            "and at its own ink"
        );
        // The world **cross** does recede: the plane's own cross has to be the only
        // full-strength one, and a dimmed cross still locates the world origin.
        assert!(
            (cross(&view) - cross_full * ferrocad_stage::grid::WORLD_TRIAD_DIM).abs() < 1e-6,
            "the world cross recedes to the triad dim: {} of {cross_full}",
            cross(&view)
        );

        assert!(view.handle_pointer([99.0, 99.0]));
        view.sync_grid();
        assert_eq!(local_packets(&view), 0, "the preview is gone");
        assert_eq!(ground(&view), before, "the ground never moved");

        // A **locked** plane: hovering another face cannot touch its grid either.
        let mut view = tool_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane(), "the plane is locked");
        view.sync_grid();
        let locked = local_geometry(&view);
        assert!(!locked.is_empty());
        assert!(view.handle_pointer([70.0, 50.0]));
        view.sync_grid();
        assert_eq!(
            local_geometry(&view),
            locked,
            "a hover elsewhere leaves the locked plane's grid exactly as it was"
        );
    }

    /// The face grid a tool **previews** is the grid it gets once the face is bound.
    ///
    /// `local_grid` promises "the same steps and the same patch as the plane once it is
    /// active, so binding it does not jump the grid": both come from one place, so a click
    /// may not move a line of the lattice the pointer was showing.
    #[test]
    fn binding_a_face_does_not_change_its_grid() {
        let mut view = tool_view();
        assert!(view.handle_pointer([32.0, 37.0]));
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        let preview = local_geometry(&view);
        assert!(!preview.is_empty(), "the face previews its grid");

        assert!(view.activate_hovered_workplane(), "the click binds the face");
        view.sync_grid();
        assert_eq!(
            local_geometry(&view),
            preview,
            "the bound plane draws exactly the grid the preview showed"
        );
    }

    #[test]
    fn crossing_to_another_face_restarts_the_dwell() {
        // The bloom is the Tier 1 preview, so it needs an open creation tool.
        let mut view = tool_view();
        view.handle_pointer([30.0, 50.0]);
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        assert!(local_packets(&view) > 0, "Face1 bloomed");

        // Face2 is a different part, so its grid must wait out its own dwell. Pin the
        // dwell start so a scheduling pause longer than the dwell cannot bloom it.
        assert!(view.handle_pointer([70.0, 50.0]));
        view.hover_face.as_mut().unwrap().since = Instant::now();
        view.sync_grid();
        assert_eq!(view.hover_face.as_ref().unwrap().part, 1);
        assert_eq!(local_packets(&view), 0, "the new face has not rested yet");
    }

    #[test]
    fn a_second_bloom_reuses_the_local_mesh_ids() {
        // The bloom is the Tier 1 preview, so it needs an open creation tool.
        let mut view = tool_view();
        view.handle_pointer([30.0, 50.0]);
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        let local_meshes = |view: &InventorViewport<FakeView>| -> Vec<MeshId> {
            view.grid_queue
                .packets
                .iter()
                .filter(|packet| packet.state.depth_bias > 0.0)
                .map(|packet| packet.mesh_id)
                .collect()
        };
        let first = local_meshes(&view);
        assert!(!first.is_empty());

        // Away, then back onto the same face: a fresh dwell, the same meshes. The local
        // layers are allocated once, so a hover that comes and goes leaks nothing.
        assert!(view.handle_pointer([98.0, 2.0]));
        view.sync_grid();
        assert_eq!(local_packets(&view), 0);
        view.handle_pointer([30.0, 50.0]);
        view.hover_face.as_mut().unwrap().since -= FACE_DWELL;
        view.sync_grid();
        let second = local_meshes(&view);
        assert_eq!(first, second);
    }

    #[test]
    fn activating_the_face_makes_it_the_snap_plane_and_escape_clears_it() {
        use ferrocad_stage::WorkplaneKind;

        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());

        let active = view.active_workplane();
        assert_eq!(
            active.plane.kind,
            WorkplaneKind::Face {
                entity: 7,
                element: "Face1".into()
            }
        );
        let context = view.snap_context();
        assert_eq!(context.workplane.kind, active.plane.kind);
        // The bound plane snaps on the steps its own patch is drawn on — including the
        // coarser level the layer promotes it to when the patch is sub-pixel on screen — so
        // the grid and the snapping agree.
        let (patch_minor, patch_major) = patch_steps(active.extent.expect("a face has an extent"));
        assert!(
            context.minor >= patch_minor,
            "never finer than the patch: {} vs {patch_minor}",
            context.minor
        );
        let ratio = context.minor / patch_minor;
        assert!(
            (ratio - ratio.round()).abs() < 1e-9,
            "a promoted level of the patch step: {ratio}"
        );
        assert_eq!(context.major, patch_major);

        // The active plane is drawn without a dwell, and hovering it adds no second
        // layer. (The packet count is an implementation detail — a hidden minor level
        // emits no dot packet at all — what matters is that a second sync with the
        // pointer still on the face adds nothing.)
        let active_packets = view.grid_queue.len();
        assert!(
            local_packets(&view) > 0,
            "the bound plane adds a layer: {active_packets}"
        );
        view.sync_grid();
        assert_eq!(
            view.grid_queue.len(),
            active_packets,
            "no second grid accumulates"
        );
        // The world ground steps aside: one grid, at the bound plane, not two stacked.
        // A hidden minor level emits no dot packet, so the ground is identified by its
        // line packets: exactly one depth-biased ground (the triad's ghost is 8
        // vertices, the ground's line field is far larger).
        assert_eq!(
            view.grid_queue
                .packets
                .iter()
                .filter(|packet| {
                    packet.topology == Topology::Lines
                        && packet.state.depth_bias > 0.0
                        && packet.geometry.as_ref().is_some_and(|g| g.vertices.len() > 16)
                })
                .count(),
            1,
            "only the bound plane's grid is drawn"
        );
        view.handle_pointer([30.0, 50.0]);
        view.sync_grid();
        assert_eq!(
            view.grid_queue.len(),
            active_packets,
            "the active face is not previewed"
        );

        // Esc clears it: snapping returns to the world and its ground comes back.
        assert!(view.handle_key(&escape_key()));
        assert!(view.active_workplane().is_default());
        assert_eq!(
            view.snap_context().workplane,
            Workplane::world(),
            "the world plane is the snap plane again"
        );
        assert_eq!(local_packets(&view), 0, "the bound plane's layer is gone");
        assert!(
            view.grid_queue
                .packets
                .iter()
                .any(|packet| packet.topology == Topology::Lines),
            "the world ground is the only grid again"
        );
    }

    /// A slab viewport with a tool active, so pointer moves resolve a snap.
    fn tool_view() -> InventorViewport<FakeView> {
        let mut view = identity_viewport(Scene::default());
        view.set_stage(ferrocad_stage::Stage::new().with_item(named_slab()));
        view.set_grid(true);
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.refresh();
        view
    }

    /// A left click at `logical`: a press and a release in place.
    ///
    /// This is how a creation tool receives its input: the host holds the press until the
    /// release decides click-versus-orbit (see [`PendingPress`]), so a bare press places
    /// nothing.
    fn click(view: &mut InventorViewport<FakeView>, logical: [f32; 2]) {
        view.handle_button(logical, 1, true);
        view.handle_button(logical, 1, false);
    }

    /// A click names what it hit, and the host's Inspect highlight follows that.
    ///
    /// The highlight is drawn from `hover_report`, which is filled by the **deferred**
    /// hover pick: while a pick is in flight it reports the previous pixel, so a click that
    /// arrived before the answer landed left the report empty and the face unhighlighted
    /// until the next move. A button event resolves its own pick (it waits for it), so it is
    /// the freshest statement about what the pointer is over.
    #[test]
    fn a_click_refreshes_what_the_pointer_is_over() {
        let mut view = slab_view();
        // The state a deferred pick leaves behind: the pointer is over Face1, the report
        // still says nothing.
        view.hover_report = HoverReport::default();
        view.hover = None;
        view.hovered_part = None;

        click(&mut view, [30.0, 50.0]);
        assert_eq!(
            view.hovered(),
            Some(PickId(7)),
            "the click names the entity it hit"
        );
        let target = view.hover_report().target.clone().expect("a target");
        assert_eq!(
            target.elements.first().map(String::as_str),
            Some("Face1"),
            "and the sub-element, which is what the highlight outlines"
        );
    }

    /// A click anchors a box exactly where its ghost was previewing.
    ///
    /// The ghost and the press resolve the **same** snap — the placement frame's origin —
    /// so the box cannot jump between the preview and the click, which is what a user sees
    /// as "the ghost stays put and then moves on the next event". The shell harness cannot
    /// pin this: its canvas height settles asynchronously, so the same logical point maps
    /// through two cameras there.
    #[test]
    fn a_click_anchors_the_box_where_its_ghost_was() {
        let mut view = tool_view();
        view.set_tool(Some(Box::new(ferrocad_stage::BoxTool::new())));
        let corner = |view: &InventorViewport<FakeView>| -> [f32; 3] {
            view.tool()
                .expect("the box is armed")
                .items()
                .first()
                .expect("the ghost")
                .positions()
                .first()
                .copied()
                .expect("a corner")
        };

        // Over the slab's face, so the placement is the face's own grid: the hover and
        // the press bind the same plane.
        view.handle_pointer([30.0, 50.0]);
        let ghost = corner(&view);
        click(&mut view, [30.0, 50.0]);
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "the click placed the corner"
        );
        assert_eq!(corner(&view), ghost, "the click anchored where the ghost was");
    }

    /// A ghost never takes its **point** from a pick that belongs to another pixel.
    ///
    /// The presenter's pick answers one submission late, and until it does `hover_pick`
    /// reports the previous pixel's hit. `snap_to_geometry` turns a hit into its world
    /// point, so the ghost sat where the pointer used to be and only jumped on the next
    /// event — the "stays, then moves" report. The hit may still name the plane (the best
    /// answer there is until the pick lands), but never the point.
    #[test]
    fn a_deferred_pick_does_not_place_the_ghost_at_the_old_pixel() {
        let camera = Camera {
            viewport: Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        // A hit that names no face of the document: the placement falls back to the hit's
        // own point, which is exactly the value a stale pick must not supply.
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default())
            .with_presenter(Box::new(DeferredPresenter {
                point: None,
                pending: false,
                answer: None,
            }));
        view.set_tool(Some(Box::new(ferrocad_stage::BoxTool::new())));
        let corner = |view: &InventorViewport<FakeView>| -> [f32; 3] {
            view.tool()
                .expect("the box is armed")
                .items()
                .first()
                .expect("the ghost")
                .positions()
                .first()
                .copied()
                .expect("a corner")
        };

        // Over the body: the first move only asks for a pick, the second collects it.
        view.handle_pointer([50.0, 50.0]);
        view.handle_pointer([50.0, 50.0]);
        // Away from it: `hover_pick` now reports the *previous* pixel's hit, whose point
        // (`[50, 50]` as world coordinates) is the one the ghost must ignore.
        view.handle_pointer([10.0, 10.0]);
        assert!(view.hover_pick_is_stale([10, 10]), "the pick is one pixel behind");
        let ghost = corner(&view);
        assert!(
            ghost[0].abs() < 1.0 && ghost[1].abs() < 1.0,
            "the ghost follows the pointer, not the stale hit's point: {ghost:?}"
        );
    }


    /// A click marks the scene for a redraw, so the paint after it cannot be swallowed.
    ///
    /// The image path draws only when the scene is marked: a paint the deferred readback
    /// asked for must not draw again, or it starts another copy and spins. Inferring the
    /// mark from the paint lost the click whenever it coalesced with such a poll — the
    /// poll rule skipped the draw, the landed image ended the loop, and the click's frame
    /// showed up one *event* later (the next pointer move). The mark therefore belongs to
    /// the change, which is what this pins.
    #[test]
    fn a_click_marks_the_scene_for_a_redraw() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_tool(Some(Box::new(ferrocad_stage::BoxTool::new())));
        view.refresh();
        assert!(!view.scene_dirty(), "the draw just cleared it");
        view.handle_pointer([40.0, 45.0]);
        view.refresh();
        assert!(!view.scene_dirty(), "a drawn hover leaves nothing stale");

        // The press is held back (it may still become an orbit), so it changes nothing the
        // image shows; the click is delivered on the release and must mark the scene.
        assert!(!view.handle_button([40.0, 45.0], 1, true));
        assert!(!view.scene_dirty(), "a held-back press draws nothing new");
        assert!(view.handle_button([40.0, 45.0], 1, false));
        assert!(view.scene_dirty(), "the click asks for the next draw");
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "and it placed the point"
        );

        // A draw consumes the mark; the following idle paint therefore skips the draw.
        view.refresh();
        assert!(!view.scene_dirty());
    }

    /// C2: the strip's field write-back reaches the tool and its preview, and a refused
    /// value changes nothing.
    #[test]
    fn a_tool_field_edit_resizes_the_tools_preview() {
        let mut view = identity_viewport(Scene::default());
        view.set_tool(Some(Box::new(ferrocad_stage::BoxTool::new())));
        let status = view.tool_status().expect("the box is armed");
        assert_eq!(status.fields.first().map(|f| f.value.as_str()), Some("20.00"));
        let before = view
            .tool
            .as_ref()
            .expect("armed")
            .items()[0]
            .positions()
            .to_vec();

        assert!(view.set_tool_field("w", "35.5"), "the tool accepted 35.5");
        let status = view.take_tool_state().expect("the new status is queued");
        assert_eq!(status.fields[0].value, "35.50");
        let after = view
            .tool
            .as_ref()
            .expect("armed")
            .items()[0]
            .positions()
            .to_vec();
        assert_ne!(before, after, "the ghost resized with the field");

        // A refused value leaves the tool, its status and the queued state alone.
        assert!(!view.set_tool_field("w", "0"));
        assert!(!view.set_tool_field("l", "wide"));
        assert!(
            view.take_tool_state().is_none(),
            "a refusal queues nothing"
        );
        assert_eq!(
            view.tool_status().expect("armed").fields[0].value,
            "35.50",
            "the accepted value survives the refusals"
        );
    }

    /// The **logical** (top-left origin) position of a world XY point under the identity
    /// camera at 1x in a 100×100 viewport.
    fn identity_logical(world: [f64; 2]) -> [f32; 2] {
        [
            ((world[0] * 0.5 + 0.5) * 100.0) as f32,
            ((0.5 - world[1] * 0.5) * 100.0) as f32,
        ]
    }

    #[test]
    fn a_pointer_near_a_vertex_snaps_to_the_vertex_and_flashes() {
        use ferrocad_stage::SnapKind;

        let mut view = tool_view();
        assert!(
            view.handle_pointer(identity_logical([-0.48, -0.48])),
            "the hover changed"
        );

        assert_eq!(view.snap_kind(), Some(SnapKind::Vertex));
        let snap = view.snap_feedback.as_ref().expect("a snap").snap;
        assert!(
            (f64::from(snap.point[0]) + 0.5).abs() < 1e-6
                && (f64::from(snap.point[1]) + 0.5).abs() < 1e-6,
            "the exact vertex, not the pointer: {snap:?}"
        );

        // The aurora is live and starts at its flash alpha. A vertex snap gets no rays.
        assert!(view.feedback_flash_pending());
        assert_eq!(view.feedback_queue.len(), 1);
        assert_eq!(view.feedback_queue.packets[0].topology, Topology::Triangles);
        assert!((max_alpha(&view.feedback_queue.packets[0]) - 0.85).abs() < 1e-5);

        // Past the flash it settles.
        view.snap_feedback.as_mut().unwrap().since -= feedback::FLASH;
        view.rebuild_feedback();
        assert!(
            (max_alpha(&view.feedback_queue.packets[0]) - feedback::AURORA_REST_ALPHA).abs() < 1e-5
        );
    }

    #[test]
    fn a_grid_snap_emits_the_aurora_and_rays_to_both_axes() {
        use ferrocad_stage::SnapKind;

        let mut view = tool_view();
        // Empty space over the world grid; a 0.25 step makes the snap predictable.
        view.set_snap_grid(Some(0.25));
        assert!(view.handle_pointer(identity_logical([0.8, 0.8])));

        assert_eq!(view.snap_kind(), Some(SnapKind::Grid));
        let local = view.snap_local().expect("local coordinates");
        assert!((local[0] - 0.75).abs() < 1e-9, "{local:?}");
        assert!((local[1] - 0.75).abs() < 1e-9, "{local:?}");

        // Aurora + rays, both overlays and both untagged.
        assert_eq!(view.feedback_queue.len(), 2);
        assert_eq!(view.feedback_queue.packets[0].topology, Topology::Triangles);
        assert_eq!(view.feedback_queue.packets[1].topology, Topology::Lines);
        assert!(
            view.feedback_queue
                .packets
                .iter()
                .all(|packet| packet.state.id == PickId(0))
        );
        // The rays stay in the plane and reach for an axis.
        let rays = view.feedback_queue.packets[1]
            .geometry
            .as_ref()
            .expect("fresh geometry");
        assert!(!rays.vertices.is_empty());
        assert!(
            rays.vertices
                .iter()
                .all(|vertex| vertex.position[2].abs() < 1e-6)
        );
        assert!(
            rays.vertices
                .iter()
                .any(|vertex| vertex.position[0].abs() < 1e-6 || vertex.position[1].abs() < 1e-6),
            "a ray should reach an axis"
        );
    }

    #[test]
    fn the_origin_node_blooms_near_the_pointer() {
        let mut view = grid_view();
        // The identity camera maps the world origin to the viewport centre.
        view.handle_pointer([50.0, 50.0]);
        view.sync_grid();
        let marker = view.grid_queue.packets.last().expect("the origin node");
        assert_eq!(marker.topology, Topology::Lines);
        assert_eq!(max_alpha(marker), 1.0, "bloomed within 5 px");

        view.handle_pointer([95.0, 95.0]);
        view.sync_grid();
        let marker = view.grid_queue.packets.last().expect("the origin node");
        assert!(
            (max_alpha(marker) - feedback::ORIGIN_ALPHA).abs() < 1e-6,
            "rests when the pointer is away"
        );
    }

    #[test]
    fn ending_the_tool_clears_the_snap_feedback() {
        let mut view = tool_view();
        view.set_snap_grid(Some(0.25));
        view.handle_pointer(identity_logical([0.8, 0.8]));
        assert!(!view.feedback_queue.is_empty());

        view.set_tool(None);
        assert!(view.snap_feedback.is_none());
        assert!(view.feedback_queue.is_empty());
        assert_eq!(view.snap_kind(), None);
    }

    fn key(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: key.to_string(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    /// The tool status the host would receive: start, each placed point, and the end.
    #[test]
    fn the_tool_status_is_queued_on_start_add_finish_and_cancel() {
        let mut view = tool_view();
        let started = view.take_tool_state().expect("a start status");
        assert!(started.active);
        assert_eq!(started.id, ferrocad_stage::tool::POLYLINE_TOOL_ID);
        assert_eq!(started.label, "Polyline");
        assert_eq!(started.points, 0);
        assert!(started.hint.contains("Esc to cancel"), "{}", started.hint);

        // A click places a point, so the next status counts it and advertises Enter.
        click(&mut view, identity_logical([-0.25, -0.25]));
        let added = view.take_tool_state().expect("an add status");
        assert_eq!(added.points, 1);
        assert!(added.hint.contains("Enter to finish"), "{}", added.hint);

        // A second click adds another; a move does not change the status.
        click(&mut view, identity_logical([0.25, 0.25]));
        assert_eq!(view.take_tool_state().expect("an add status").points, 2);
        view.handle_pointer(identity_logical([0.1, 0.1]));
        assert!(view.take_tool_state().is_none(), "a cursor move is not a state change");

        // Enter finishes: the session is gone, the status is inactive, and the two
        // points are handed over as a *creating* commit.
        assert!(view.handle_key(&key("enter")));
        assert!(view.tool().is_none());
        let finished = view.take_tool_state().expect("a finish status");
        assert!(!finished.active);
        assert_eq!(finished.points, 0);
        let commit = view
            .take_interaction_commit()
            .expect("a finished polyline hands its points over");
        assert!(commit.creates, "the host creates the object, it does not edit one");
        assert_eq!(commit.manipulator, "polyline");
        assert_eq!(commit.action, "create");
        assert_eq!(commit.values.len(), 6, "two world-space points");

        // One point is not a polyline: finishing it writes nothing.
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        let _ = view.take_tool_state();
        click(&mut view, identity_logical([-0.25, -0.25]));
        assert!(view.handle_key(&key("enter")));
        assert!(
            view.take_interaction_commit().is_none(),
            "a single click commits nothing"
        );

        // Cancelling a fresh session reports an inactive status too.
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        let _ = view.take_tool_state();
        assert!(view.cancel_tool());
        assert!(!view.take_tool_state().expect("a cancel status").active);
        assert!(!view.cancel_tool(), "no session is left to cancel");
    }

    #[test]
    fn escape_cancels_the_tool_leaving_no_points_and_no_commit() {
        let mut view = tool_view();
        let _ = view.take_tool_state();
        click(&mut view, identity_logical([-0.25, -0.25]));
        view.handle_pointer(identity_logical([0.25, 0.25]));
        click(&mut view, identity_logical([0.25, 0.25]));

        let status = view.tool_status().expect("an active tool");
        assert!(status.active);
        assert_eq!(status.points, 2);
        assert!(!view.transient.is_empty(), "two points draw a band and a marker");

        assert!(view.handle_key(&escape_key()));
        assert!(view.tool().is_none(), "the session ended");
        assert!(view.transient.is_empty(), "no transient geometry survives");
        assert!(
            view.take_interaction_commit().is_none(),
            "cancelling never writes the document"
        );
        assert!(!view.take_tool_state().expect("the cancel status").active);

        // With no tool, Escape falls through to the old behaviour.
        assert!(!view.handle_key(&escape_key()));
    }

    /// A keystroke with the control modifier held.
    fn ctrl_key(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: key.to_string(),
                modifiers: gpui::Modifiers {
                    control: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn a_click_on_a_placed_vertex_selects_it_instead_of_appending() {
        let mut view = tool_view();
        let _ = view.take_tool_state();

        // One point, placed and released.
        view.handle_button(identity_logical([-0.25, -0.25]), 1, true);
        view.handle_button(identity_logical([-0.25, -0.25]), 1, false);
        assert_eq!(view.tool_status().expect("an active tool").points, 1);

        // The same click again lands on the placed vertex: the projection the host
        // attaches lets the tool hit-test its own point and select rather than append.
        view.handle_button(identity_logical([-0.25, -0.25]), 1, true);
        view.handle_button(identity_logical([-0.25, -0.25]), 1, false);
        let status = view.tool_status().expect("an active tool");
        assert_eq!(status.points, 1, "a click on a vertex never appends");
        assert!(
            status.hint.contains("Backspace to delete"),
            "the selected point is reported: {}",
            status.hint
        );
    }

    #[test]
    fn backspace_and_ctrl_z_reach_the_active_tool() {
        let mut view = tool_view();
        let _ = view.take_tool_state();
        click(&mut view, identity_logical([-0.25, -0.25]));
        click(&mut view, identity_logical([0.25, 0.25]));
        assert_eq!(view.tool_status().expect("an active tool").points, 2);

        assert!(view.handle_key(&key("backspace")), "the tool takes Backspace");
        assert_eq!(view.tool_status().expect("an active tool").points, 1);

        assert!(view.handle_key(&ctrl_key("z")), "the tool takes Ctrl+Z");
        assert_eq!(view.tool_status().expect("an active tool").points, 2);

        // With no tool installed the key is left to the host.
        view.set_tool(None);
        let _ = view.take_tool_state();
        assert!(!view.handle_key(&key("backspace")));
    }

    /// A viewport with the three-point workplane pick active. The snap grid is on (at a
    /// quarter unit) so presses over empty space still resolve a world point.
    fn plane_points_view() -> InventorViewport<FakeView> {
        let mut view = identity_viewport(Scene::default());
        view.set_snap_grid(Some(0.25));
        view.set_tool(Some(Box::new(ferrocad_stage::PlanePointsTool::new())));
        view.refresh();
        view
    }

    /// Press the three corners of an axis-aligned triangle in the world `XY` plane.
    fn pick_triangle(view: &mut InventorViewport<FakeView>) {
        for corner in [[-0.25, -0.25], [0.25, -0.25], [-0.25, 0.25]] {
            click(view, identity_logical(corner));
        }
    }

    #[test]
    fn picking_three_points_makes_a_custom_workplane_without_a_commit() {
        let mut view = plane_points_view();
        let _ = view.take_tool_state();
        pick_triangle(&mut view);
        assert_eq!(view.tool_status().expect("an active tool").points, 3);
        assert!(!view.transient.is_empty(), "the pick is drawn");

        // Enter ends the session and applies the frame it resolved.
        assert!(view.handle_key(&key("enter")));
        assert!(view.tool().is_none());
        assert!(
            view.take_interaction_commit().is_none(),
            "a plane pick writes no geometry"
        );

        let active = view.active_workplane();
        assert_eq!(active.label, "Custom");
        assert_eq!(active.plane.kind, ferrocad_stage::WorkplaneKind::Custom);
        assert!(
            (active.plane.n.x).abs() < 1e-6
                && (active.plane.n.y).abs() < 1e-6
                && (active.plane.n.z - 1.0).abs() < 1e-6,
            "the triangle lies in the world XY plane: {:?}",
            active.plane.n
        );
        assert!(!active.is_default(), "the pick replaced the world plane");
    }

    #[test]
    fn a_plane_pick_does_not_bind_the_face_it_starts_on() {
        let mut view = tool_view();
        view.set_tool(Some(Box::new(ferrocad_stage::PlanePointsTool::new())));
        let _ = view.take_tool_state();

        // The first pick lands on the slab's face, but a picking tool must not adopt it:
        // its points are the input, so the other two must not be flattened onto that
        // face's plane.
        view.handle_pointer([30.0, 50.0]);
        click(&mut view, [30.0, 50.0]);
        assert!(
            view.active_workplane().is_default(),
            "a plane pick leaves the session plane alone"
        );
        assert_eq!(view.tool_status().expect("an active tool").points, 1);
    }

    #[test]
    fn escaping_the_three_point_pick_keeps_the_world_plane_and_commits_nothing() {
        let mut view = plane_points_view();
        let _ = view.take_tool_state();
        pick_triangle(&mut view);

        assert!(view.handle_key(&escape_key()));
        assert!(view.tool().is_none());
        assert!(
            view.active_workplane().is_default(),
            "a cancelled pick leaves the world plane"
        );
        assert!(view.take_interaction_commit().is_none());
        assert!(view.transient.is_empty(), "no transient geometry survives");
    }

    #[test]
    fn escape_cancels_the_tool_before_clearing_the_workplane() {
        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));

        // The first Escape ends the tool and leaves the workplane.
        assert!(view.handle_key(&escape_key()));
        assert!(view.tool().is_none());
        assert!(
            !view.active_workplane().is_default(),
            "the tool was cancelled first"
        );

        // The second Escape reaches the fallback and resets the workplane.
        assert!(view.handle_key(&escape_key()));
        assert!(view.active_workplane().is_default());
    }

    #[test]
    fn the_grid_steps_are_a_preference() {
        let mut view = grid_view();
        // A fixed extent: the identity camera sits at the origin, so its disc is
        // degenerate. The configured pair is what this test is about anyway.
        assert!(view.set_grid_radius(Some(500.0)));
        // The configured pair is what this test is about, so turn adaptive spacing off:
        // otherwise the drawn ground is sized from its disc, not from these numbers.
        assert!(view.set_grid_adaptive(false));
        assert_eq!(
            view.grid_steps(),
            (
                ferrocad_stage::grid::MINOR_STEP,
                ferrocad_stage::grid::MAJOR_STEP
            )
        );
        assert!(view.set_grid_steps(20.0, 200.0));
        assert_eq!(view.grid_steps(), (20.0, 200.0));

        // Every dot sits on the new pitch (the major lines are 200).
        let dots = &view.grid_queue.packets[0]
            .geometry
            .as_ref()
            .expect("fresh geometry")
            .vertices;
        assert!(!dots.is_empty());
        assert!(dots.iter().all(|dot| {
            let x = f64::from(dot.position[0]) / 20.0;
            let y = f64::from(dot.position[1]) / 20.0;
            (x - x.round()).abs() < 1e-4 && (y - y.round()).abs() < 1e-4
        }));

        // An invalid pair leaves the preference alone.
        assert!(!view.set_grid_steps(0.0, 100.0));
        assert!(!view.set_grid_steps(100.0, 10.0));
        assert_eq!(view.grid_steps(), (20.0, 200.0));
    }

    /// The reported case: a Toy-sized model, `adaptive` off, a **1 mm minor under a 10 mm
    /// major**. The minor lattice has to appear at 1 mm. The ground's disc used to floor
    /// at 500 mm whatever the camera was, and the generator's density budget
    /// (`DOT_COLUMNS`) is counted on the disc — so a disc 5–12× larger than the view
    /// silently coarsened the minor step (1 mm was drawn at 5 mm).
    #[test]
    fn a_fine_configured_minor_draws_on_a_small_model() {
        use ferrocad_graphics::Projection;
        use ferrocad_types::{Placement, Rotation, Vector3};

        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -40.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 1_000.0,
            },
            viewport: ferrocad_graphics::Viewport::new([1000, 1000], 1.0),
        };
        let mut view = grid_view();
        view.camera = camera;
        assert!(view.set_grid_adaptive(false));
        assert!(view.set_grid_steps(1.0, 10.0));
        assert!(view.set_grid_stroke(grid::MinorStyle::Lines, 1.0, 1.0));
        assert!(view.set_axis_cross(false));

        let radius = ground_radius(&view.camera, view.grid_radius);
        assert!(
            (radius - 100.0).abs() < 1e-6,
            "2.5 × the eye distance, no 500 mm floor: {radius}"
        );
        let (minor, major) = plane_steps(None, radius, view.grid_policy());
        assert_eq!((minor, major), (1.0, 10.0), "the configured pair, uncoarsened");
        assert_eq!(
            drawn_steps(
                &view.camera,
                &Workplane::world(),
                minor,
                major,
                view.grid_policy()
            ),
            (1.0, 10.0),
            "a 1 mm step is ~30 px here, so the cull leaves it alone"
        );

        // The cross is off, so the first packet is the minor lattice.
        let lattice = view.grid_queue.packets[0]
            .geometry
            .as_ref()
            .expect("fresh geometry");
        assert!(!lattice.vertices.is_empty(), "the minor lattice draws");
        // Every vertex sits on a row or a column at an integer millimetre, and a row is
        // subdivided at the same pitch — so the set of integer coordinates *is* the set
        // of row offsets. A coarsened step (5 mm, say) would leave about a fifth as many.
        let mut offsets: Vec<i64> = Vec::new();
        for vertex in &lattice.vertices {
            for value in [
                f64::from(vertex.position[0]),
                f64::from(vertex.position[1]),
            ] {
                if (value - value.round()).abs() < 1e-6 {
                    offsets.push(value.round() as i64);
                }
            }
        }
        offsets.sort_unstable();
        offsets.dedup();
        assert!(
            offsets.len() > 120,
            "rows one millimetre apart across a 100 mm radius, not five: {}",
            offsets.len()
        );

        // Zooming out keeps the **pitch**: the disc grows with the eye distance, and the
        // minor level is clipped in *extent* by the generator instead of being coarsened.
        // This is the reported defect — the subdivisions used to change as the camera
        // pulled back.
        for eye in [100.0, 400.0, 1_000.0] {
            view.camera.view = Placement::new(Vector3::new(0.0, 0.0, -eye), Rotation::identity())
                .to_matrix();
            view.refresh();
            let radius = ground_radius(&view.camera, view.grid_radius);
            assert_eq!(
                plane_steps(None, radius, view.grid_policy()),
                (1.0, 10.0),
                "eye {eye}: the configured pair is not coarsened"
            );
            let lattice = view.grid_queue.packets[0]
                .geometry
                .as_ref()
                .expect("fresh geometry");
            assert!(
                !lattice.vertices.is_empty(),
                "eye {eye}: the minor level still draws (clipped, not dropped)"
            );
        }
    }

    /// With `adaptive` **off** the configured pair is the lattice at every distance: a
    /// level the view can no longer resolve **dissolves** instead of being promoted a
    /// decade. The promotion used to fire here as well, so a pinned 10/100 grid jumped to
    /// 100/1000 as the camera pulled back — the "still coarsens as I zoom out with adaptive
    /// off" report. The steps are the setting, so the ink has to be what gives.
    #[test]
    fn a_configured_pitch_dissolves_instead_of_re_spacing() {
        use ferrocad_graphics::Projection;
        use ferrocad_types::{Placement, Rotation, Vector3};

        let mut view = grid_view();
        view.camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -40.0), Rotation::identity()).to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 1_000_000.0,
            },
            viewport: ferrocad_graphics::Viewport::new([1000, 1000], 1.0),
        };
        assert!(view.set_grid_adaptive(false));
        assert!(
            view.set_grid_steps(20.0, 200.0),
            "the pair is not the default, so it must change"
        );
        assert!(view.set_axis_cross(false));

        // The major lattice's ink, as drawn: the widest `Lines` packet the layer emits.
        let ink = |view: &InventorViewport<FakeView>| {
            view.grid_queue
                .packets
                .iter()
                .filter(|packet| packet.topology == Topology::Lines)
                .filter_map(|packet| packet.geometry.as_ref())
                .flat_map(|geometry| geometry.vertices.iter())
                .map(|vertex| vertex.color[3])
                .fold(0.0f32, f32::max)
        };

        let mut drawn = Vec::new();
        for (eye, keeps_ink) in [(300.0, true), (3_000.0, true), (200_000.0, false)] {
            view.camera.view = Placement::new(Vector3::new(0.0, 0.0, -eye), Rotation::identity())
                .to_matrix();
            view.refresh();

            let policy = view.grid_policy();
            let radius = ground_radius(&view.camera, view.grid_radius);
            let (minor, major) = plane_steps(None, radius, policy);
            assert_eq!((minor, major), (20.0, 200.0), "eye {eye}: the setting");
            assert_eq!(
                drawn_steps(&view.camera, &Workplane::world(), minor, major, policy),
                (20.0, 200.0),
                "eye {eye}: the configured pair is drawn exactly"
            );

            let alpha = ink(&view);
            if keeps_ink {
                assert!(alpha > 0.0, "eye {eye}: the lattice draws");
            } else {
                assert_eq!(
                    alpha, 0.0,
                    "eye {eye}: an unresolvable lattice dissolves rather than re-spacing"
                );
            }
            drawn.push(alpha);
        }
        assert_eq!(
            drawn[0], drawn[1],
            "a resolvable lattice is drawn at full ink at any distance: {drawn:?}"
        );
        assert_eq!(drawn[2], 0.0, "and it is gone once the pitch is unreadable");
    }

    #[test]
    fn a_fixed_grid_radius_sets_the_extent() {
        let mut view = grid_view();
        assert_eq!(view.grid_radius(), None, "camera-derived by default");
        assert!(view.set_grid_radius(Some(1000.0)));
        assert_eq!(view.grid_radius(), Some(1000.0));

        let dots = &view.grid_queue.packets[0]
            .geometry
            .as_ref()
            .expect("fresh geometry")
            .vertices;
        let furthest = dots
            .iter()
            .map(|dot| {
                (f64::from(dot.position[0]).powi(2) + f64::from(dot.position[1]).powi(2)).sqrt()
            })
            .fold(0.0, f64::max);
        assert!(
            furthest > 500.0,
            "beyond the identity camera's default: {furthest}"
        );
        assert!(
            furthest <= 1000.0 + 1e-3,
            "inside the fixed radius: {furthest}"
        );

        assert!(view.set_grid_radius(None));
        assert_eq!(view.grid_radius(), None);
        assert!(
            !view.set_grid_radius(Some(-1.0)),
            "a negative radius is ignored"
        );
    }

    #[test]
    fn a_grid_ink_and_alpha_reach_the_ground_vertices() {
        let mut view = grid_view();
        assert_eq!(view.grid_color(), ferrocad_stage::grid::GRID_COLOR);
        assert_eq!(view.grid_alpha(), 1.0);
        assert!(!view.set_grid_color(ferrocad_stage::grid::GRID_COLOR));
        assert!(!view.set_grid_alpha(1.0));

        // The radial fade means the brightest dot sits below the token alpha, so the
        // baseline comes from the geometry rather than from the constant.
        let peak_at_full = {
            let dots = &view.grid_queue.packets[0]
                .geometry
                .as_ref()
                .expect("fresh geometry")
                .vertices;
            assert!(!dots.is_empty());
            let peak = dots.iter().map(|dot| dot.color[3]).fold(0.0, f32::max);
            assert!(peak > 0.0 && peak <= ferrocad_stage::grid::GRID_ALPHA);
            peak
        };

        assert!(view.set_grid_alpha(0.5));
        assert!(view.set_grid_color([1.0, 0.0, 0.0, 1.0]));
        let dots = &view.grid_queue.packets[0]
            .geometry
            .as_ref()
            .expect("fresh geometry")
            .vertices;
        assert!(!dots.is_empty());
        let peak = dots.iter().map(|dot| dot.color[3]).fold(0.0, f32::max);
        assert!(
            (peak - peak_at_full * 0.5).abs() < 1e-6,
            "the alpha is a multiplier over the token: {peak} vs {peak_at_full} * 0.5"
        );
        assert!(
            dots.iter()
                .all(|dot| dot.color[0] == 1.0 && dot.color[1] == 0.0),
            "the ink reaches every dot"
        );

        // Out-of-range values are ignored, like the neighbouring setters.
        assert!(!view.set_grid_alpha(1.5));
        assert!(!view.set_grid_alpha(f32::NAN));
        assert!(!view.set_grid_color([f32::NAN, 0.0, 0.0, 1.0]));
        assert!(!view.set_grid_color([1.0, 2.0, 0.0, 1.0]));
        assert_eq!(view.grid_alpha(), 0.5);
        assert_eq!(view.grid_color(), [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn view_workplane_looks_down_the_active_normal() {
        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());
        assert!(view.view_workplane());

        let target = view
            .snap
            .as_ref()
            .expect("a camera snap")
            .target()
            .to_matrix();
        let normal = view.active_workplane().plane.n;
        let in_view = target.transform(&normal);
        assert!(
            (in_view.z - 1.0).abs() < 1e-6 && in_view.x.abs() < 1e-6 && in_view.y.abs() < 1e-6,
            "the normal points at the eye: {in_view:?}"
        );
        // And the view is roll-free, so the navicube can represent it: world +Z has no
        // screen-x component in view space.
        let up = target.transform(&Vector3::new(0.0, 0.0, 1.0));
        assert!(up.x.abs() < 1e-9, "the horizon is level: {up:?}");
    }

    /// The standard planes are upstream's frames, right-handed, and the camera that
    /// looks down them is not mirrored.
    ///
    /// Cross-reference: FreeCAD's `WorkingPlane.PlaneBase.set_to_top` / `_front` /
    /// `_side` set `u`/`v`/`axis` to exactly these triples, and its right view (camera
    /// at `+X`) shows `+Y` to the right with `+Z` up. The `(Right)` label names the
    /// **viewpoint**, not the half of the canvas the plane is drawn on: the standard
    /// rows move the plane, not the camera, so a plane can sit anywhere on screen.
    #[test]
    fn the_standard_planes_match_upstream_and_stay_right_handed() {
        use ferrocad_stage::StandardPlane;

        let x = Vector3::new(1.0, 0.0, 0.0);
        let y = Vector3::new(0.0, 1.0, 0.0);
        let z = Vector3::new(0.0, 0.0, 1.0);
        let negative_y = y.scale(-1.0);

        // `screen_right` / `screen_up`: the world axis the snapped view must put on the
        // screen's right and top. `Top` looks down `+Z`, so its up is the plane's `+Y`.
        let cases = [
            (StandardPlane::Top, x, y, z, x, y),
            (StandardPlane::Front, x, z, negative_y, x, z),
            (StandardPlane::Right, y, z, x, y, z),
        ];

        for (spec, u, v, n, screen_right, screen_up) in cases {
            let mut view = identity_viewport(Scene::default());
            view.set_standard_plane(spec);
            let plane = view.active_workplane().plane.clone();
            assert!((plane.u.sub(&u)).length() < 1e-9, "{spec:?} u: {:?}", plane.u);
            assert!((plane.v.sub(&v)).length() < 1e-9, "{spec:?} v: {:?}", plane.v);
            assert!((plane.n.sub(&n)).length() < 1e-9, "{spec:?} n: {:?}", plane.n);
            // Right-handed, exactly as upstream's `u`, `v`, `axis`.
            assert!(
                (plane.u.cross(&plane.v).sub(&n)).length() < 1e-9,
                "{spec:?} must be right-handed"
            );

            assert!(view.view_workplane());
            let target = view
                .snap
                .as_ref()
                .expect("a camera snap")
                .target()
                .to_matrix();
            let right = target.transform(&screen_right);
            assert!(
                (right.x - 1.0).abs() < 1e-6 && right.y.abs() < 1e-6 && right.z.abs() < 1e-6,
                "{spec:?} mirrors: {screen_right:?} should be screen-right, got {right:?}"
            );
            let up = target.transform(&screen_up);
            assert!(
                (up.y - 1.0).abs() < 1e-6 && up.x.abs() < 1e-6 && up.z.abs() < 1e-6,
                "{spec:?} should keep {screen_up:?} up, got {up:?}"
            );
        }
    }

    #[test]
    fn a_local_workplane_never_re_labels_the_compass() {
        use ferrocad_stage::WorkplaneKind;

        let camera = Camera {
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
            ..Camera::identity()
        };
        let cube = NaviCube::new(camera.viewport);
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default())
            .with_navicube(cube);
        let before: Vec<(char, [f32; 2])> = view
            .navicube
            .as_ref()
            .expect("a navicube")
            .labels()
            .into_iter()
            .map(|label| (label.text, label.position))
            .collect();

        // A frame whose `U` points along world +Y must not turn the letters: the cube is
        // the world compass (FreeCAD has no local compass either).
        let plane = Workplane::new(
            Vector3::new(0.0, 0.0, 0.5),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::new(-1.0, 0.0, 0.0),
            WorkplaneKind::Datum("Rotated".into()),
        )
        .expect("a frame");
        view.set_active_workplane(ActiveWorkplane::of(&FaceFrame { plane, radius: 5.0 }));
        view.refresh();

        let after: Vec<(char, [f32; 2])> = view
            .navicube
            .as_ref()
            .expect("a navicube")
            .labels()
            .into_iter()
            .map(|label| (label.text, label.position))
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn the_triad_tips_carry_axis_tags() {
        use ferrocad_stage::WorkplaneKind;

        let mut view = grid_view();
        let texts: Vec<char> = view.axis_labels().iter().map(|label| label.text).collect();
        assert_eq!(texts, vec!['X', 'Y', 'Z']);

        let plane = Workplane::new(
            Vector3::new(0.0, 0.0, 0.5),
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
            WorkplaneKind::Datum("Local".into()),
        )
        .expect("a frame");
        view.set_active_workplane(ActiveWorkplane::of(&FaceFrame { plane, radius: 5.0 }));
        let texts: Vec<char> = view.axis_labels().iter().map(|label| label.text).collect();
        assert_eq!(texts, vec!['U', 'V', 'N']);
    }

    #[test]
    fn the_default_workplane_is_the_world_xy_plane() {
        let mut view = slab_view();
        let active = view.active_workplane();
        assert!(active.is_default(), "the world XY plane is the default");
        assert_eq!(active.label, "XY");
        assert_eq!(active.plane.origin, Vector3::zero());
        assert_eq!(active.plane.n, Vector3::new(0.0, 0.0, 1.0));

        // Looking down the default plane is the top view, not a failure.
        assert!(view.view_workplane());
        assert!(view.active_workplane().is_default());
    }

    #[test]
    fn a_bound_face_is_labelled_by_its_element_name() {
        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());
        let active = view.active_workplane();
        assert!(!active.is_default(), "a bound face is not the default plane");
        assert_eq!(active.label, "Face1", "the slab's element name");
    }

    #[test]
    fn the_standard_planes_are_named_placed_and_reset() {
        use ferrocad_stage::StandardPlane;

        let mut view = slab_view();
        assert!(view.set_standard_plane(StandardPlane::Front));
        let active = view.active_workplane();
        assert_eq!(active.label, "XZ");
        assert_eq!(active.plane.origin, Vector3::zero());
        assert_eq!(active.plane.u, Vector3::new(1.0, 0.0, 0.0));
        assert_eq!(active.plane.v, Vector3::new(0.0, 0.0, 1.0));
        assert_eq!(active.plane.n, Vector3::new(0.0, -1.0, 0.0));
        assert!(!active.is_default(), "XZ is a standard, not the default");

        assert!(view.set_standard_plane(StandardPlane::Right));
        let active = view.active_workplane();
        assert_eq!(active.label, "YZ");
        assert_eq!(active.plane.n, Vector3::new(1.0, 0.0, 0.0));

        // `Top` is the world `XY` plane, so it is the default even via this path.
        assert!(view.set_standard_plane(StandardPlane::Top));
        assert!(view.active_workplane().is_default());
        assert!(!view.set_standard_plane(StandardPlane::Top), "already there");
    }

    #[test]
    fn an_explicit_frame_is_labelled_custom_and_a_degenerate_one_is_refused() {
        let mut view = slab_view();
        assert!(view.set_workplane_frame(
            Vector3::new(1.0, 2.0, 3.0),
            Vector3::new(0.0, 1.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
        ));
        let active = view.active_workplane();
        assert_eq!(active.label, "Custom");
        assert_eq!(active.plane.origin, Vector3::new(1.0, 2.0, 3.0));
        // `u × v = Y × X = -Z`, so the frame is right-handed as given.
        assert_eq!(active.plane.n, Vector3::new(0.0, 0.0, -1.0));
        assert!(!active.is_default());

        // The axes are normalized; a zero or parallel pair is not a plane.
        let bound = view.active_workplane().clone();
        assert!(!view.set_workplane_frame(
            Vector3::zero(),
            Vector3::zero(),
            Vector3::new(0.0, 1.0, 0.0),
        ));
        assert!(!view.set_workplane_frame(
            Vector3::zero(),
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
        ));
        assert_eq!(view.active_workplane(), &bound, "a refusal changes nothing");
    }

    #[test]
    fn moving_the_plane_moves_the_only_grid() {
        use ferrocad_stage::StandardPlane;

        let mut view = slab_view();
        // A three-quarter view: the top view is edge-on to `XZ`, where the grid now
        // (correctly) fades out.
        view.camera = gizmo_camera([100, 100]);
        view.refresh();
        // The cross off: the grid alone draws its own levels (which ones survive the
        // screen-space cull depends on the adaptive step, so count the layer, not the
        // packets).
        assert!(view.set_axis_cross(false));
        let world = view.grid_queue.len();
        assert!(world >= 1, "the world ground");
        assert!(
            view.grid_queue
                .packets
                .iter()
                .any(|packet| packet.topology == Topology::Lines),
            "the world ground's major lines"
        );

        // The plane moving must not stack a second, dimmer grid underneath it: the
        // active plane *is* the one grid, so the packet count stays the same.
        assert!(view.set_standard_plane(StandardPlane::Front));
        assert_eq!(
            view.grid_queue.len(),
            world,
            "one grid, moved — not the world ground plus a local one"
        );
    }

    #[test]
    fn the_view_plane_follows_the_camera() {
        use ferrocad_types::{Placement, Rotation, Vector3};

        // A camera at `+Y` looking toward the origin: its screen-right is `+X`,
        // screen-up is `-Z`, so the plane's normal points back at the viewer (`+Y`).
        let camera = Camera {
            view: Placement::new(
                Vector3::new(0.0, 0.0, -5.0),
                Rotation::from_axis_angle(&Vector3::new(1.0, 0.0, 0.0), 90.0_f64.to_radians()),
            )
            .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 45.0f64.to_radians(),
                near: 0.1,
                far: 100.0,
            },
            viewport: ferrocad_graphics::Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());

        assert!(view.set_view_plane());
        let active = view.active_workplane();
        assert_eq!(active.label, "View");
        assert_eq!(active.plane.origin, Vector3::zero(), "the camera looks at the origin");
        assert!(active.plane.u.is_equal(&Vector3::new(1.0, 0.0, 0.0), 1e-9));
        assert!(active.plane.v.is_equal(&Vector3::new(0.0, 0.0, -1.0), 1e-9));
        assert!(active.plane.n.is_equal(&Vector3::new(0.0, 1.0, 0.0), 1e-9));
        assert!(!active.is_default());
        assert_eq!(active.plane.kind, ferrocad_stage::WorkplaneKind::Custom);
    }

    #[test]
    fn a_selected_face_becomes_the_workplane() {
        let mut view = slab_view();
        assert!(view.set_workplane_from_element(7, Some("Face2")));
        let active = view.active_workplane();
        assert_eq!(active.label, "Face2");
        // The slab's right half sits at `x = 0.25` on the `z = 0.5` top.
        assert!((active.plane.origin.x - 0.25).abs() < 1e-9);
        assert!((active.plane.origin.z - 0.5).abs() < 1e-9);

        // An edge is not a plane, and an unselected body has no single plane.
        assert!(!view.set_workplane_from_element(7, Some("Edge1")));
        assert!(!view.set_workplane_from_element(7, None));
        assert!(!view.set_workplane_from_element(99, Some("Face1")));
        assert_eq!(view.active_workplane().label, "Face2", "a failure changes nothing");
    }

    #[test]
    fn resetting_the_default_plane_is_a_no_op() {
        let mut view = slab_view();
        assert!(!view.clear_workplane(), "already at World XY");
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());
        assert!(view.clear_workplane(), "a bound plane resets");
        assert!(view.active_workplane().is_default());

        // A reset is a binding to the world plane, not the removal of the plane: the
        // state has no absence, so "no workplane" is not expressible and every consumer
        // can read a plane without an unwrap.
        let active = view.active_workplane();
        assert_eq!(active.label, "XY");
        assert_eq!(active.plane.kind, ferrocad_stage::WorkplaneKind::World);
        assert_eq!(active.plane.origin, Vector3::zero());
        assert!(active.extent.is_none(), "the world plane has no finite surface");
        assert!(
            !view.set_active_workplane(ActiveWorkplane::world()),
            "re-setting the default changes nothing"
        );

        // `is_default` tests the frame, not the name: a frame that merely *reads* `XY` is a
        // bound plane, so the pill highlights it and a creation tool binds to it.
        let shifted = ActiveWorkplane {
            plane: ferrocad_stage::Workplane {
                origin: Vector3::new(0.0, 0.0, 5.0),
                ..ferrocad_stage::Workplane::world()
            },
            label: "XY".to_string(),
            offset: 0.0,
            extent: None,
        };
        assert!(!shifted.is_default(), "a shifted frame is not the world plane");
    }

    #[test]
    fn a_tool_binds_the_face_it_starts_on_and_restores_it_afterwards() {
        let mut view = tool_view();
        let _ = view.take_tool_state();

        // The first click lands on the slab's left face (z = 0.5): the face becomes the
        // session's plane, with no explicit activation step.
        view.handle_pointer([30.0, 50.0]);
        view.handle_button([30.0, 50.0], 1, true);
        view.handle_button([30.0, 50.0], 1, false);
        let active = view.active_workplane();
        assert!(!active.is_default(), "the click bound the face");
        assert_eq!(active.label, "Face1");
        assert!((active.plane.origin.z - 0.5).abs() < 1e-6);

        // A click in empty space still projects onto that plane, so both committed
        // points keep the face's z.
        view.handle_pointer([10.0, 10.0]);
        click(&mut view, [10.0, 10.0]);
        assert_eq!(view.tool_status().expect("an active tool").points, 2);

        assert!(view.handle_key(&key("enter")));
        let commit = view.take_interaction_commit().expect("a commit");
        assert_eq!(commit.values.len(), 6, "two points");
        for z in [commit.values[2], commit.values[5]] {
            assert!(
                (z - 0.5).abs() < 1e-6,
                "both points lie on the face plane: {z}"
            );
        }

        // Finishing restores the plane the session started from.
        assert!(view.active_workplane().is_default());
    }

    #[test]
    fn offsetting_the_plane_moves_its_origin_and_says_so() {
        use ferrocad_stage::StandardPlane;

        let mut view = slab_view();
        assert!(!view.offset_workplane(0.0), "zero moves nothing");
        assert!(!view.offset_workplane(f64::NAN), "a NaN is refused");

        assert!(view.offset_workplane(25.0));
        let active = view.active_workplane();
        assert_eq!(active.plane.origin, Vector3::new(0.0, 0.0, 25.0));
        assert_eq!(active.label, "XY", "the datum keeps its name");
        assert_eq!(active.display_label(), "XY +25");
        assert!(!active.is_default(), "a shifted plane is not the default");

        // Offsetting back to zero restores the default state exactly.
        assert!(view.offset_workplane(-25.0));
        assert!(view.active_workplane().is_default());
        assert_eq!(view.active_workplane().display_label(), "XY");

        // A standard plane offsets along **its own** normal (`XZ` looks along `+Y`, so
        // its normal is `-Y`).
        assert!(view.set_standard_plane(StandardPlane::Front));
        assert!(view.offset_workplane(4.0));
        assert_eq!(
            view.active_workplane().plane.origin,
            Vector3::new(0.0, -4.0, 0.0)
        );
        assert_eq!(view.active_workplane().display_label(), "XZ +4");
    }

    #[test]
    fn a_later_click_does_not_move_the_session_plane() {
        let mut view = tool_view();
        let _ = view.take_tool_state();

        // The session starts on Face1…
        view.handle_pointer([30.0, 50.0]);
        click(&mut view, [30.0, 50.0]);
        assert_eq!(view.active_workplane().label, "Face1");

        // …and a click on the neighbouring face mid-session must not rebind: the points
        // already placed belong to the first plane.
        view.handle_pointer([70.0, 50.0]);
        click(&mut view, [70.0, 50.0]);
        assert_eq!(view.active_workplane().label, "Face1");
        assert_eq!(view.tool_status().expect("an active tool").points, 2);
    }

    #[test]
    fn a_tool_started_in_empty_space_never_binds_a_face() {
        let mut view = tool_view();
        let _ = view.take_tool_state();
        // The click off geometry still lands on the workplane (that is where a creation
        // tool places when nothing is under it), so the session has begun.
        view.handle_pointer([10.0, 10.0]);
        click(&mut view, [10.0, 10.0]);
        assert_eq!(view.tool_status().expect("an active tool").points, 1);
        assert!(
            view.active_workplane().is_default(),
            "the first click was empty, so the session stays on World XY"
        );

        view.handle_pointer([30.0, 50.0]);
        click(&mut view, [30.0, 50.0]);
        assert!(
            view.active_workplane().is_default(),
            "the first point settles the session's plane"
        );
    }

    /// A creation tool places on the **active workplane** itself, not only on geometry.
    ///
    /// The plane is always a placement surface: grid snapping is an opt-in extra, so a
    /// hover over bare plane still follows with the ghost and a click still lands a point
    /// there. Without it a creation tool could only place on a body or within a few pixels
    /// of the plane's origin, which is not what "create on the workplane" means.
    #[test]
    fn a_creation_tool_places_on_the_bare_workplane() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.refresh();

        // No grid step and nothing to hit: the hover still resolves the plane point.
        assert_eq!(view.snap_context().minor, 0.0, "the grid snapping is off");
        assert!(view.handle_pointer([40.0, 45.0]), "the hover is dispatched");
        assert_eq!(
            view.snap_kind(),
            None,
            "a plane point is a placement, not a snap"
        );
        let marker = view
            .tool()
            .expect("the tool is armed")
            .items()
            .last()
            .expect("the marker slot")
            .positions()
            .to_vec();
        assert!(!marker.is_empty(), "the ghost follows the pointer");
        // The marker is a small 3-D cross; its centre is the point on the plane.
        let centre_z = marker.iter().map(|point| point[2]).sum::<f32>() / marker.len() as f32;
        assert!(
            centre_z.abs() < 1e-6,
            "the ghost sits on the world XY plane: {marker:?}"
        );

        // And a click lands the point on that same plane.
        click(&mut view, [40.0, 45.0]);
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "the click places a point"
        );
    }

    /// With the grid drawn, the plane snaps to the lines it shows — and the aurora is the
    /// cyan point that says so.
    ///
    /// The step is the layer's own (adaptive: it follows the camera), so a snap lands on a
    /// line the user can see. A plane point is *not* a snap, so it gets no aurora; a grid
    /// node does.
    #[test]
    fn the_visible_grid_is_the_snap_grid() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_grid(true);
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.refresh();

        let context = view.snap_context();
        assert!(context.minor > 0.0, "the ground grid has a step");
        assert!(
            context.major >= context.minor,
            "the major lines are never finer than the minor ones"
        );

        // Away from the plane's origin (a feature snap in its own right).
        view.handle_pointer([40.0, 45.0]);
        let kind = view.snap_kind().expect("a grid snap");
        assert_eq!(kind, SnapKind::Grid, "the hover snapped to the grid");
        assert!(
            !view.feedback_queue.is_empty(),
            "the snap draws its cyan marker"
        );
        let positions = view
            .tool()
            .expect("armed")
            .items()
            .last()
            .expect("marker")
            .positions()
            .to_vec();
        // The marker is a small cross; its centre is the snapped point.
        let count = positions.len() as f32;
        let centre = [0, 1, 2].map(|axis| {
            positions.iter().map(|point| point[axis]).sum::<f32>() / count
        });
        let local = view.active_workplane().plane.project(Vector3::new(
            f64::from(centre[0]),
            f64::from(centre[1]),
            f64::from(centre[2]),
        ));
        for coordinate in local {
            let nodes = coordinate / context.minor;
            assert!(
                (nodes - nodes.round()).abs() < 1e-6,
                "the point sits on a drawn line: {local:?} (step {})",
                context.minor
            );
        }
    }

    /// Hiding the grid leaves nothing to snap to, and placement still works.
    #[test]
    fn a_hidden_grid_leaves_the_plane_unsnapped() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_grid(false);
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.refresh();

        assert_eq!(view.snap_context().minor, 0.0, "no grid to snap to");
        view.handle_pointer([40.0, 45.0]);
        assert_eq!(view.snap_kind(), None, "the plane point is not a snap");
        click(&mut view, [40.0, 45.0]);
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "the click still places on the plane"
        );
    }

    /// A **parameter** tool (the box) anchors on the bare workplane too.
    ///
    /// Its preview is driven by the placement frame rather than a clicked point, so it is
    /// the case a plane-only placement can silently miss.
    #[test]
    fn a_parameter_tool_anchors_on_the_bare_workplane() {
        let camera = Camera {
            view: Placement::new(Vector3::new(0.0, 0.0, -4.0), Rotation::identity())
                .to_matrix(),
            projection: Projection::Perspective {
                fov_y: 0.8,
                near: 0.1,
                far: 100.0,
            },
            viewport: Viewport::new([100, 100], 1.0),
        };
        let mut view = InventorViewport::new(fake(ImageData::default()), camera, Scene::default());
        view.set_tool(Some(Box::new(ferrocad_stage::BoxTool::new())));
        view.refresh();

        view.handle_pointer([40.0, 45.0]);
        let preview = view
            .tool()
            .expect("the tool is armed")
            .items()
            .first()
            .expect("the box")
            .positions()
            .first()
            .copied()
            .expect("a corner");
        assert!(
            preview[2].abs() < 1e-6,
            "the preview sits on the world XY plane: {preview:?}"
        );

        click(&mut view, [40.0, 45.0]);
        assert_eq!(
            view.tool_status().expect("an active tool").points,
            1,
            "the click anchors the box"
        );
        let anchored = view
            .tool()
            .expect("the tool is armed")
            .items()
            .first()
            .expect("the box")
            .positions()
            .first()
            .copied()
            .expect("a corner");
        assert!(
            (anchored[0] - preview[0]).abs() < 1e-3 && (anchored[1] - preview[1]).abs() < 1e-3,
            "it anchored where the ghost was: {anchored:?} vs {preview:?}"
        );
    }

    #[test]
    fn an_explicit_plane_survives_a_tool_session() {
        let mut view = slab_view();
        view.handle_pointer([30.0, 50.0]);
        assert!(view.activate_hovered_workplane());
        let explicit = view.active_workplane().clone();

        // A tool started while a plane is bound does not re-bind, and finishing leaves
        // the explicit plane alone.
        view.set_tool(Some(Box::new(ferrocad_stage::PolylineTool::new())));
        view.handle_pointer([70.0, 50.0]);
        click(&mut view, [70.0, 50.0]);
        assert_eq!(
            view.active_workplane(),
            &explicit,
            "an explicit plane is sticky"
        );
        assert!(view.handle_key(&key("enter")));
        assert_eq!(view.active_workplane(), &explicit);
    }

}
