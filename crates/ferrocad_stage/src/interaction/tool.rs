//! Interactive tools: the replacement for `SoEventCallback`.
//!
//! A [`Tool`] reacts to [`PointerEvent`]s and produces **transient** visuals — a rubber
//! band, a snap marker, a preview — that the host draws alongside the document geometry
//! without touching it. Transient items are rebuilt as events arrive, so a tool never
//! mutates the scene graph (there is none) and never allocates a document object.

use crate::input::{MouseButton, PointerEvent, PointerKind};
use crate::interaction::InteractionCommit;
use crate::scene::shape::GHOST_SURFACE_ALPHA;
use crate::shape::{DrawMode, ShapeItem};
use crate::snap::Snap;
use crate::workplane::Workplane;
use ferrocad_graphics::theme;

/// A tool's additive/subtractive mode.
///
/// A solid primitive placed on an existing **face** can either add material (`Add`, a
/// fuse) or remove it (`Cut`, a pocket). A primitive placed on the workplane has no host
/// to boolean against, so it stays `Add`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolMode {
    /// Fuse the primitive into the host (the default).
    #[default]
    Add,
    /// Cut the primitive out of the host.
    Cut,
}

impl ToolMode {
    /// The strip's word (`Add`, `Cut`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Cut => "Cut",
        }
    }

    /// The one-character operation sign (`⊕`, `⊖`).
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Add => "⊕",
            Self::Cut => "⊖",
        }
    }

    /// The wire/action name (`add`, `cut`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Cut => "cut",
        }
    }
}

/// A tool's live status, for the host's tool strip.
///
/// A tool reports this while a session is active: the label and id name it, `points`
/// counts the placed vertices, and `hint` says what the next actions are. When
/// `active` is `false` the host hides the strip; a tool with no session state (the
/// default implementation) reports exactly that.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolStatus {
    /// The tool's own id (the registry id lives in the host, e.g. `toy_polyline`).
    pub id: String,
    /// The human label (`Polyline`).
    pub label: String,
    /// Whether a tool session is active and the strip should be shown.
    pub active: bool,
    /// How many vertices/points the session has placed so far.
    pub points: usize,
    /// One-line hint for the next actions.
    pub hint: String,
    /// The numeric (or short string) fields the docked strip shows and edits.
    ///
    /// Empty for a tool whose only input is the pointer. A tool that has parameters
    /// (`Box`: W/L/H) lists them here; the host renders them as one tabular-monospace
    /// row and writes an edit back through [`Tool::set_field`].
    pub fields: Vec<ToolField>,
    /// The additive/subtractive mode, when the tool has one.
    ///
    /// `None` for a tool without the concept; `BoxTool` reports `Some` once it has
    /// anchored, and [`mode_switchable`](Self::mode_switchable) says whether the user can
    /// change it (only a face-hosted anchor has a body to boolean against).
    pub mode: Option<ToolMode>,
    /// Whether [`mode`](Self::mode) can be switched right now.
    ///
    /// This is what draws the strip's `⊕ Add` / `⊖ Cut` segment: a workplane-anchored
    /// primitive has no host, so offering `Cut` would be a lie.
    pub mode_switchable: bool,
}

/// One field the tool strip shows: a label, a tabular-monospace value and a unit.
///
/// The value is **text**, not a number: the user is typing into it, and a half-typed
/// `2.` or `-` is a legitimate intermediate state. A tool parses it in
/// [`Tool::set_field`] and refuses what it cannot use.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolField {
    /// The key [`Tool::set_field`] receives (`"w"`).
    pub id: String,
    /// The strip's one-to-three character label (`W`).
    pub label: String,
    /// The value as shown and edited (`20.00`).
    pub value: String,
    /// The unit shown after the value (`mm`), empty for none.
    pub unit: String,
    /// The step a scrub or an arrow key would use, in the unit's space.
    pub step: f64,
    /// The smallest acceptable value, when the field is bounded.
    pub min: Option<f64>,
    /// The largest acceptable value, when the field is bounded.
    pub max: Option<f64>,
}

impl ToolField {
    /// A numeric field, formatted to two decimals.
    pub fn number(
        id: impl Into<String>,
        label: impl Into<String>,
        value: f64,
        unit: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: format!("{value:.2}"),
            unit: unit.into(),
            step: 1.0,
            min: None,
            max: None,
        }
    }

    /// A short string field (`A` for an angle name, a text tool's content).
    pub fn text(
        id: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
        unit: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            unit: unit.into(),
            step: 1.0,
            min: None,
            max: None,
        }
    }

    /// The value as a number, when it parses.
    pub fn number_value(&self) -> Option<f64> {
        self.value.trim().parse::<f64>().ok()
    }
}

impl ToolStatus {
    /// A status with no session: the host draws no strip.
    pub fn inactive() -> Self {
        Self::default()
    }

    /// An active status.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        points: usize,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active: true,
            points,
            hint: hint.into(),
            fields: Vec::new(),
            mode: None,
            mode_switchable: false,
        }
    }

    /// The same status with the docked strip's fields.
    pub fn with_fields(mut self, fields: Vec<ToolField>) -> Self {
        self.fields = fields;
        self
    }

    /// The same status with an additive/subtractive mode.
    pub fn with_mode(mut self, mode: ToolMode, switchable: bool) -> Self {
        self.mode = Some(mode);
        self.mode_switchable = switchable;
        self
    }

    /// Whether a session is active.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The same tool marked inactive: the session finished or was cancelled. The id
    /// and label survive so the host can name it in a message.
    pub fn ended(mut self) -> Self {
        self.active = false;
        self.points = 0;
        self.hint.clear();
        self.fields.clear();
        self.mode = None;
        self.mode_switchable = false;
        self
    }
}

/// An interactive tool.
///
/// `on_event` is called for every pointer event; [`items`](Self::items) returns the
/// transient visuals to draw this frame. The items reuse stable mesh identities across
/// events (only their geometry changes), so a renderer's upload cache is not flooded.
///
/// A tool also owns its **lifecycle**: [`status`](Self::status) is the surface the
/// host draws (label, point count, hint) and [`cancel`](Self::cancel) drops every
/// transient visual without touching the document. The defaults describe a tool with
/// no session state: it is inactive and cancels nothing.
pub trait Tool {
    /// React to a pointer event. `snap` is the resolved snap (geometry or grid), if any.
    fn on_event(&mut self, event: &PointerEvent, snap: Option<Snap>);

    /// The current transient visuals, in draw order.
    fn items(&self) -> &[ShapeItem];

    /// React to an **editing key** the host did not consume itself. `key` is the host's
    /// key name (`"backspace"`, `"delete"`, `"z"`, …) and `ctrl` reports the control
    /// modifier. Returns whether the tool consumed the key; the default leaves every
    /// key to the host.
    ///
    /// This is deliberately narrow: it is the channel a tool-local edit (deleting a
    /// placed vertex, undoing that removal) needs, not a general keymap.
    fn on_key(&mut self, _key: &str, _ctrl: bool) -> bool {
        false
    }

    /// Whether a **left press** at this event is the tool's own gesture — dragging a
    /// vertex it placed, say — rather than a click to place the next point.
    ///
    /// The host holds every other left press back until the release: released in place
    /// it is a click and the tool receives it then, but dragged it is the **camera's**, so
    /// an armed tool never locks the view. A tool that drags its own geometry reports it
    /// here, and the press reaches it immediately (no orbit can start from it).
    fn owns_press(&self, _event: &PointerEvent) -> bool {
        false
    }

    /// The tool's live status for the host's tool strip. A tool with no state reports
    /// [`ToolStatus::inactive`].
    fn status(&self) -> ToolStatus {
        ToolStatus::inactive()
    }

    /// Cancel the session: clear every transient visual (points, rubber band, marker,
    /// …) and leave the document untouched. Returns whether anything was cancelled.
    fn cancel(&mut self) -> bool {
        false
    }

    /// Switch the tool's additive/subtractive mode.
    ///
    /// Returns whether the tool accepted it. A tool without the concept keeps the default
    /// (no). `BoxTool` accepts `Cut` only while it is anchored on a face, because a
    /// workplane placement has no body to boolean against.
    fn set_mode(&mut self, _mode: ToolMode) -> bool {
        false
    }

    /// Finish the session, returning the geometry to commit (if any).
    ///
    /// The host calls this on `Enter` and on the active-action surface's **Finish**
    /// button. The default ends the session without writing anything; a tool that
    /// produces an object returns a commit marked
    /// [`creating`](InteractionCommit::creating), so the host routes it to the workbench
    /// without resolving an entity first.
    fn finish(&mut self) -> Option<InteractionCommit> {
        None
    }

    /// A workplane this tool resolved, if it resolved one instead of geometry. The host
    /// applies it when the session ends; `finish` still runs and typically returns
    /// nothing.
    fn workplane(&self) -> Option<Workplane> {
        None
    }

    /// Whether this tool **picks** a workplane rather than drawing on one.
    ///
    /// A creation tool that starts on a planar face binds that face for its session
    /// (the ephemeral workplane). A picking tool must not: its points are the input, so
    /// every point must land where the pointer hit, not be flattened onto the first
    /// face's plane.
    fn picks_workplane(&self) -> bool {
        false
    }

    /// Whether the session needs no more input, so the host should finish it now.
    ///
    /// A two-click rectangle is complete on the second press; a polyline never is (its
    /// length is the user's call). The host finishes such a tool immediately after the
    /// event that completed it, exactly as `Enter` would, so the commit reaches the
    /// workbench through the same path. The default is `false`: a host-driven `Enter`
    /// stays the only way to end a session.
    fn completed(&self) -> bool {
        false
    }

    /// The host under the pointer, while this tool is armed and has placed no point.
    ///
    /// A creation tool that draws a ghost can place it on the hovered plane before the
    /// first press: the frame is the face's (or the edge's, or the active workplane's),
    /// resolved from the same pick the press will bind. `None` when the pointer left the
    /// scene. The default ignores it — a polyline anchors on its own clicks and needs no
    /// placement frame — so a tool that does not care costs nothing.
    fn hover(&mut self, _target: Option<&crate::interaction::HoverTarget>) {}

    /// The world anchor this session works at, when it has one.
    ///
    /// A creation tool that previews geometry knows where its fixed end is — the corner a
    /// box grows from, the centre a circle grows around, the last point of a polyline. The
    /// host projects it to put the session's `✗`/`✓` pair **beside the work**, so the
    /// control never sits under the pointer where the next click lands (the same contract
    /// [`Manipulator::anchor`](crate::interaction::Manipulator::anchor) has for its
    /// handle). `None` (the default) is a tool with nothing to anchor to; the host then
    /// places the pair at the canvas instead.
    fn anchor(&self) -> Option<ferrocad_types::Vector3> {
        None
    }

    /// Write one of the strip's fields back into the tool.
    ///
    /// `text` is what the user typed (the raw field text, not a parsed number): a
    /// half-typed value is legal input, and the tool decides what to do with it.
    /// Returns whether the tool accepted the edit — a refusal leaves the tool (and the
    /// strip) as it was, so a stray key cannot resize a shape to a nonsense value.
    fn set_field(&mut self, _id: &str, _text: &str) -> bool {
        false
    }
}

/// The polyline tool's id in its status (the host's registry id is separate).
pub const POLYLINE_TOOL_ID: &str = "polyline";
/// The manipulator id a finished polyline commits under; the edition's `interaction`
/// hook creates the object for it.
pub const POLYLINE_MANIPULATOR_ID: &str = "polyline";
/// The label the tool strip shows.
pub const POLYLINE_TOOL_LABEL: &str = "Polyline";
/// The status hint before the first vertex is placed.
pub const POLYLINE_HINT_START: &str = "click to add a point · Esc to cancel";
/// The status hint once the polyline has a vertex.
pub const POLYLINE_HINT: &str =
    "click to add · drag a point to adjust · Enter to finish · Esc to cancel";
/// The status hint while the pointer is over a placed vertex.
pub const POLYLINE_HINT_HOVER: &str =
    "drag to adjust · click to select · Enter to finish · Esc to cancel";
/// The status hint while a placed vertex is being dragged.
pub const POLYLINE_HINT_DRAG: &str = "release to place the point · Esc to cancel";
/// The status hint while a placed vertex is the tool's active point.
pub const POLYLINE_HINT_ACTIVE: &str =
    "Backspace to delete · drag to adjust · Enter to finish · Esc to cancel";

/// The screen-space grab radius for one of the tool's own placed vertices, in device
/// pixels.
pub const VERTEX_PIXELS: f64 = 8.0;

/// The press-to-drag travel threshold, in device pixels: a press that releases inside
/// it is a click (select), not a drag (adjust).
pub const DRAG_THRESHOLD_PIXELS: f64 = 5.0;

/// The default colour of the committed polyline (and of a plotted point).
pub(crate) const COMMITTED_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// The default colour of the in-progress band, marker and preview: the theme's
/// [`PREVIEW_INK`](ferrocad_theme::draw::PREVIEW_INK).
///
/// This used to be a raw magenta literal. It is a token now, and the same one the
/// modify ghosts draw their perimeter in, so every "not geometry yet" ink is one
/// themable colour rather than one per tool family.
pub(crate) const CURSOR_COLOR: [f32; 4] = theme::PREVIEW_INK;

/// The half-width, in millimetres, of the anchor cue a creation tool shows on hover.
///
/// The cue is a small square in the placement plane, so its size is fixed in world
/// space (a zoom-independent screen size would need the camera, which a tool does not
/// have). Two millimetres reads on a hand-sized part and is small enough to sit inside
/// a face's outline on a larger one.
pub(crate) const HOVER_MARKER_HALF: f32 = 2.0;

/// A left press on a placed vertex, remembered until the release that ends the gesture.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
    /// The grabbed vertex.
    index: usize,
    /// Where the press landed, in device pixels (the drag threshold's origin).
    position: [i32; 2],
    /// Whether the pointer has travelled past [`DRAG_THRESHOLD_PIXELS`].
    dragging: bool,
}

/// A polyline tool (the `DraftWireTool` analogue): left-click to place vertices, with a
/// rubber band and a snap marker following the cursor.
///
/// Placed vertices stay editable while the session is open: press and drag one to slide
/// it in plane (the adjacent segments follow from the shared point list), or click it to
/// make it the **active point** — [`active`](Self::active) — which `Backspace`/`Delete`
/// removes. This is a tool sub-state, not a document edit: nothing leaves the tool until
/// the host finishes the session, so the document, the selection and the `Move` form are
/// untouched.
#[derive(Clone, Debug)]
pub struct PolylineTool {
    points: Vec<[f32; 3]>,
    cursor: Option<[f32; 3]>,
    /// The placed vertex under the pointer (the hover row), if any.
    hover: Option<usize>,
    /// The placed vertex a click selected (the tool's active point), if any.
    active: Option<usize>,
    /// A left press on a placed vertex, in flight.
    press: Option<Press>,
    /// Vertices removed by `Backspace`/`Delete`, most recent last, for the tool-local
    /// undo. Cleared by an append and by [`cancel`](Tool::cancel).
    removed: Vec<(usize, [f32; 3])>,
    committed_color: [f32; 4],
    cursor_color: [f32; 4],
    /// Three fixed slots — `[committed, band, marker]` — whose mesh identities are
    /// stable; only their geometry is rewritten. An empty slot emits nothing.
    items: Vec<ShapeItem>,
}

impl Default for PolylineTool {
    fn default() -> Self {
        Self::new()
    }
}

impl PolylineTool {
    /// A new tool with the default colours.
    pub fn new() -> Self {
        Self {
            points: Vec::new(),
            cursor: None,
            hover: None,
            active: None,
            press: None,
            removed: Vec::new(),
            committed_color: COMMITTED_COLOR,
            cursor_color: CURSOR_COLOR,
            items: vec![
                wire_item(COMMITTED_COLOR),
                wire_item(CURSOR_COLOR),
                wire_item(CURSOR_COLOR),
            ],
        }
    }

    /// Set the committed-polyline and cursor colours.
    pub fn with_colors(mut self, committed: [f32; 4], cursor: [f32; 4]) -> Self {
        self.committed_color = committed;
        self.cursor_color = cursor;
        self.items = vec![
            wire_item(committed),
            wire_item(cursor),
            wire_item(cursor),
        ];
        self
    }

    /// The committed vertices, in placement order.
    pub fn points(&self) -> &[[f32; 3]] {
        &self.points
    }

    /// The placed vertex the pointer is over, if any (the hole the hover row fills).
    pub fn hover(&self) -> Option<usize> {
        self.hover
    }

    /// The placed vertex a click selected (the tool-local active point), if any.
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// The placed vertex being dragged, if a drag is live.
    pub fn dragging(&self) -> Option<usize> {
        self.press.filter(|press| press.dragging).map(|press| press.index)
    }

    /// Reset: drop every committed vertex, the band, the marker and the editing state.
    pub fn clear(&mut self) {
        self.points.clear();
        self.cursor = None;
        self.hover = None;
        self.active = None;
        self.press = None;
        self.removed.clear();
        self.rebuild();
    }

    /// The placed vertex within [`VERTEX_PIXELS`] of `event.position`, nearest first.
    ///
    /// This is a **screen-space** test through the event's projection, so it stays
    /// correct at every zoom. Without a projection (a headless event) nothing is hit.
    fn vertex_at(&self, event: &PointerEvent) -> Option<usize> {
        let projection = event.projection?;
        let mut best: Option<(f64, usize)> = None;
        for (index, point) in self.points.iter().enumerate() {
            let Some(distance) = projection.pixels_to(*point, event.position) else {
                continue;
            };
            if distance > VERTEX_PIXELS {
                continue;
            }
            // Strictly closer only, so the earlier vertex breaks a tie.
            if best.is_none_or(|(closest, _)| distance < closest) {
                best = Some((distance, index));
            }
        }
        best.map(|(_, index)| index)
    }

    /// Remove the active vertex, or the last one when nothing is active. The removal is
    /// remembered for [`PolylineTool::undo_removal`]. Returns whether a point was removed.
    fn remove_point(&mut self) -> bool {
        let index = self
            .active
            .filter(|index| *index < self.points.len())
            .or_else(|| self.points.len().checked_sub(1));
        let Some(index) = index else {
            return false;
        };
        let point = self.points.remove(index);
        self.removed.push((index, point));
        self.active = None;
        self.hover = None;
        self.press = None;
        self.rebuild();
        true
    }

    /// Restore the most recently removed vertex (the tool-local undo). Returns whether a
    /// point was restored.
    fn undo_removal(&mut self) -> bool {
        let Some((index, point)) = self.removed.pop() else {
            return false;
        };
        let index = index.min(self.points.len());
        self.points.insert(index, point);
        self.active = Some(index);
        self.hover = None;
        self.rebuild();
        true
    }

    /// Rewrite the three slots from the current points and cursor.
    fn rebuild(&mut self) {
        // Committed polyline (two or more placed vertices).
        let committed = if self.points.len() >= 2 {
            self.points.clone()
        } else {
            Vec::new()
        };
        set_polyline(&mut self.items[0], &committed);

        // A live drag owns the pointer, so the next-point band would read as an extra
        // edge; hide it until the release. Otherwise band from the last vertex to the
        // cursor.
        let band = if self.press.is_some_and(|press| press.dragging) {
            Vec::new()
        } else {
            match (self.points.last(), self.cursor) {
                (Some(&last), Some(cursor)) => vec![last, cursor],
                _ => Vec::new(),
            }
        };
        set_polyline(&mut self.items[1], &band);

        // Snap marker: on the dragged vertex while dragging, else at the cursor.
        let marker = match self.dragging() {
            Some(index) => self.points.get(index).copied(),
            None => self.cursor,
        };
        set_marker(&mut self.items[2], marker);
    }
}

impl PolylineTool {
    /// The hint for the current editing state.
    fn hint(&self) -> String {
        if let Some(index) = self.dragging() {
            return format!("adjusting point {} · {POLYLINE_HINT_DRAG}", index + 1);
        }
        if let Some(index) = self.active {
            return format!("point {} selected · {POLYLINE_HINT_ACTIVE}", index + 1);
        }
        if let Some(index) = self.hover {
            return format!("point {} · {POLYLINE_HINT_HOVER}", index + 1);
        }
        if self.points.is_empty() {
            POLYLINE_HINT_START.to_string()
        } else {
            POLYLINE_HINT.to_string()
        }
    }
}

impl Tool for PolylineTool {
    fn on_event(&mut self, event: &PointerEvent, snap: Option<Snap>) {
        // Prefer the snap, then the raw hit point.
        let target = snap.map(|snap| snap.point).or_else(|| event.world());
        match event.kind {
            PointerKind::Move => {
                self.cursor = target;
                self.hover = self.vertex_at(event);
                if let Some(mut press) = self.press {
                    if !press.dragging
                        && pixels_between(press.position, event.position) >= DRAG_THRESHOLD_PIXELS
                    {
                        press.dragging = true;
                        self.press = Some(press);
                    }
                    if press.dragging {
                        if let Some(point) = target {
                            self.set_point(press.index, point);
                        }
                    }
                }
            }
            PointerKind::Down if event.button == Some(MouseButton::Left) => {
                self.hover = self.vertex_at(event);
                self.active = None;
                match self.hover {
                    // A press on a placed vertex is never an append: it becomes a drag,
                    // or a plain click that selects the vertex on release.
                    Some(index) => {
                        self.press = Some(Press {
                            index,
                            position: event.position,
                            dragging: false,
                        });
                        self.cursor = target;
                    }
                    None => {
                        self.press = None;
                        if let Some(point) = target {
                            self.points.push(point);
                            self.removed.clear();
                        }
                        self.cursor = target;
                    }
                }
            }
            PointerKind::Up if event.button == Some(MouseButton::Left) => {
                if let Some(mut press) = self.press.take() {
                    // A release that travelled is a drag even when no Move arrived.
                    let travelled = pixels_between(press.position, event.position)
                        >= DRAG_THRESHOLD_PIXELS;
                    if press.dragging || travelled {
                        press.dragging = true;
                        if let Some(point) = target {
                            self.set_point(press.index, point);
                        }
                    }
                    // Click or drag, the vertex the user touched becomes the active
                    // point (so Delete removes exactly the one they meant).
                    self.active = Some(press.index);
                    self.hover = self.vertex_at(event);
                    self.cursor = target;
                }
            }
            PointerKind::Down | PointerKind::Up => {}
        }
        self.rebuild();
    }

    fn items(&self) -> &[ShapeItem] {
        &self.items
    }

    fn status(&self) -> ToolStatus {
        ToolStatus::new(
            POLYLINE_TOOL_ID,
            POLYLINE_TOOL_LABEL,
            self.points.len(),
            self.hint(),
        )
    }

    fn anchor(&self) -> Option<ferrocad_types::Vector3> {
        // The frontier: the vertex the next click would extend from, so the finish pair
        // sits at the end of the stroke being drawn.
        self.points.last().copied().map(crate::frame::vector)
    }

    fn on_key(&mut self, key: &str, ctrl: bool) -> bool {
        match key {
            "backspace" | "delete" => self.remove_point(),
            "z" if ctrl => self.undo_removal(),
            _ => false,
        }
    }

    /// A press on a placed vertex starts the vertex **drag**, so it is the tool's press
    /// and never the camera's; a press anywhere else is a click to place another point.
    fn owns_press(&self, event: &PointerEvent) -> bool {
        event.kind == PointerKind::Down
            && event.button == Some(MouseButton::Left)
            && self.vertex_at(event).is_some()
    }

    fn cancel(&mut self) -> bool {
        let cancelled = !self.points.is_empty()
            || self.cursor.is_some()
            || self.hover.is_some()
            || self.active.is_some()
            || self.press.is_some()
            || !self.removed.is_empty();
        self.clear();
        cancelled
    }

    fn finish(&mut self) -> Option<InteractionCommit> {
        // Two points are the minimum that draws anything; a single click is not a
        // polyline and must not create an object.
        if self.points.len() < 2 {
            return None;
        }
        let values = self
            .points
            .iter()
            .flat_map(|point| {
                [
                    f64::from(point[0]),
                    f64::from(point[1]),
                    f64::from(point[2]),
                ]
            })
            .collect::<Vec<_>>();
        let commit = InteractionCommit::new(POLYLINE_MANIPULATOR_ID, 0, "create")
            .with_values(values)
            .with_readout(format!("{} points", self.points.len()))
            .creating();
        // The commit now owns the geometry: a second finish must not create a twin.
        self.clear();
        Some(commit)
    }
}

impl PolylineTool {
    /// Move one placed vertex, ignoring an index that no longer exists.
    fn set_point(&mut self, index: usize, point: [f32; 3]) {
        if let Some(vertex) = self.points.get_mut(index) {
            *vertex = point;
        }
    }
}

/// The polyline tool under a workbench-specific manipulator id.
///
/// [`PolylineTool`] is generic: it collects snapped points and commits them as
/// `polyline`/`create`. The edition decides what that drawing *means* — `Part_Polyline`
/// makes a wire, `Sketch_Polyline` makes a constrained sketch — and the commit is where
/// that intent has to travel, because the tool itself knows nothing about documents.
///
/// The tool is shared rather than copied so the two editions that draw wires cannot
/// drift: `ferrocad_parametric` registers it twice (once per id) and the SimpleCAD
/// edition registers the same pair.
#[derive(Clone, Debug)]
pub struct TaggedPolyline {
    inner: PolylineTool,
    tag: &'static str,
}

impl TaggedPolyline {
    /// The polyline tool, committing under `tag`.
    pub fn new(tag: &'static str) -> Self {
        Self {
            inner: PolylineTool::new(),
            tag,
        }
    }

    /// The manipulator id its commit carries.
    pub fn tag(&self) -> &'static str {
        self.tag
    }
}

impl Tool for TaggedPolyline {
    fn on_event(&mut self, event: &PointerEvent, snap: Option<Snap>) {
        self.inner.on_event(event, snap);
    }

    fn items(&self) -> &[ShapeItem] {
        self.inner.items()
    }

    fn on_key(&mut self, key: &str, ctrl: bool) -> bool {
        self.inner.on_key(key, ctrl)
    }

    fn owns_press(&self, event: &PointerEvent) -> bool {
        self.inner.owns_press(event)
    }

    fn status(&self) -> ToolStatus {
        self.inner.status()
    }

    fn anchor(&self) -> Option<ferrocad_types::Vector3> {
        self.inner.anchor()
    }

    fn cancel(&mut self) -> bool {
        self.inner.cancel()
    }

    fn finish(&mut self) -> Option<InteractionCommit> {
        let mut commit = self.inner.finish()?;
        commit.manipulator = self.tag.to_string();
        Some(commit)
    }
}

/// The distance between two device-pixel positions.
fn pixels_between(a: [i32; 2], b: [i32; 2]) -> f64 {
    (f64::from(a[0]) - f64::from(b[0])).hypot(f64::from(a[1]) - f64::from(b[1]))
}

/// A non-selectable wireframe item (a transient visual never takes part in picking).
pub(crate) fn wire_item(color: [f32; 4]) -> ShapeItem {
    ShapeItem::new(0)
        .with_draw_mode(DrawMode::Wireframe)
        .with_edge_color(color)
        .with_selectable(false)
}

/// A non-selectable **ghost surface** item: dielectric glass, with the tool's ink on the
/// perimeter.
///
/// The fill is the surface glass at [`GHOST_SURFACE_ALPHA`], **not** the cursor colour.
/// A 35 % wash of a saturated accent sits in the same luminance band as a lit facet, so
/// it turns the body pink and compresses the step of the grid drawn on it; the glass
/// tokens darken the facet instead and leave the lattice its contrast. The cursor colour
/// stays on the outline — the cue that this is a preview rather than geometry — which is
/// the `3-D ghost preview` row of
/// [`creation-loadout.md`](../../docs/developer/interaction/creation-loadout.md).
pub(crate) fn ghost_item(color: [f32; 4]) -> ShapeItem {
    let wash = |ink: [f32; 4]| [ink[0], ink[1], ink[2], GHOST_SURFACE_ALPHA];
    ShapeItem::new(0)
        .with_draw_mode(DrawMode::ShadedWithEdges)
        // Two-tone like the body it previews: an upward facet gets the glass top, the
        // rest the shade. The alpha is the surface's; the shade's is only the two-tone
        // flag.
        .with_surface_color(wash(theme::GLASS_TOP))
        .with_shade_color(wash(theme::GLASS_SHADE))
        .with_edge_color(color)
        .with_blended_surface()
        .with_selectable(false)
}

/// Rewrite `item` as the filled ghost of closed loop `points`, plus its outline.
///
/// A loop repeats its first point; the repeated one is dropped from the fill so the fan
/// does not carry a degenerate triangle, and a loop too short to enclose area falls back
/// to a plain polyline (the fill is skipped, the outline is not).
pub(crate) fn set_ghost_loop(item: &mut ShapeItem, points: &[[f32; 3]]) {
    let mut loop_points = points.to_vec();
    if loop_points.len() > 3
        && loop_points
            .first()
            .zip(loop_points.last())
            .is_some_and(|(first, last)| first == last)
    {
        loop_points.pop();
    }
    if loop_points.len() < 3 {
        set_polyline(item, points);
        return;
    }
    let count = loop_points.len() as u32;
    let mut triangles = Vec::with_capacity(3 * (count as usize - 2));
    for index in 1..count - 1 {
        triangles.extend_from_slice(&[0, index, index + 1]);
    }
    let mut edges = Vec::with_capacity(2 * count as usize);
    for index in 0..count {
        edges.extend_from_slice(&[index, (index + 1) % count]);
    }
    item.set_shape(loop_points, Vec::new(), triangles, edges);
}

/// Rewrite `item` as polyline `points` (`edges = [0,1,1,2,…]`). Fewer than two points
/// clears it.
pub(crate) fn set_polyline(item: &mut ShapeItem, points: &[[f32; 3]]) {
    let mut edges = Vec::new();
    for i in 0..points.len().saturating_sub(1) {
        edges.push(i as u32);
        edges.push(i as u32 + 1);
    }
    item.set_shape(points.to_vec(), Vec::new(), Vec::new(), edges);
}

/// Rewrite `item` as a small three-axis cross at `at` (or clear it when `None`).
fn set_marker(item: &mut ShapeItem, at: Option<[f32; 3]>) {
    const HALF: f32 = 0.05;
    let (positions, edges) = match at {
        Some(p) => (
            vec![
                [p[0] - HALF, p[1], p[2]],
                [p[0] + HALF, p[1], p[2]],
                [p[0], p[1] - HALF, p[2]],
                [p[0], p[1] + HALF, p[2]],
                [p[0], p[1], p[2] - HALF],
                [p[0], p[1], p[2] + HALF],
            ],
            vec![0, 1, 2, 3, 4, 5],
        ),
        None => (Vec::new(), Vec::new()),
    };
    item.set_shape(positions, Vec::new(), Vec::new(), edges);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::shape::BLENDED_DEPTH;
    use crate::snap::SnapKind;
    use ferrocad_graphics::{Hit, PickId, RenderQueue, Topology};

    fn event(kind: PointerKind, button: Option<MouseButton>, world: Option<[f32; 3]>) -> PointerEvent {
        PointerEvent {
            kind,
            position: [0, 0],
            button,
            hit: world.map(|point| Hit {
                id: PickId(1),
                point,
                normal: [0.0, 0.0, 1.0],
                part: 0,
                element: Some(0),
                topology: Topology::Triangles,
                distance: 1.0,
            }),
            projection: None,
        }
    }

    /// A pointer event at `position`, carrying a projection that maps a world point to
    /// `(x * 0.5 + 0.5, y * 0.5 + 0.5)` × 1000 device pixels (identity view-projection).
    fn event_at(
        kind: PointerKind,
        button: Option<MouseButton>,
        world: Option<[f32; 3]>,
        position: [i32; 2],
    ) -> PointerEvent {
        PointerEvent {
            kind,
            position,
            button,
            hit: world.map(|point| Hit {
                id: PickId(1),
                point,
                normal: [0.0, 0.0, 1.0],
                part: 0,
                element: Some(0),
                topology: Topology::Triangles,
                distance: 1.0,
            }),
            projection: Some(crate::input::ViewProjection::new(
                ferrocad_types::Matrix4::identity(),
                [1000, 1000],
            )),
        }
    }

    /// The identity projection's device pixel for a world `(x, y)`.
    fn pixel(world: [f32; 2]) -> [i32; 2] {
        [
            ((world[0] * 0.5 + 0.5) * 1000.0).round() as i32,
            ((world[1] * 0.5 + 0.5) * 1000.0).round() as i32,
        ]
    }

    fn snap(point: [f32; 3]) -> Option<Snap> {
        Some(Snap {
            point,
            kind: SnapKind::Point,
            local: None,
            major: false,
        })
    }

    /// The tool's transient visuals compiled to draw packets.
    fn emit(tool: &dyn Tool) -> RenderQueue {
        let mut queue = RenderQueue::default();
        for item in tool.items() {
            item.emit(&mut queue);
        }
        queue
    }

    /// A ghost's fill is dielectric glass, and the tool's ink stays on its perimeter.
    ///
    /// A 35 % wash of the cursor colour shares a lit facet's luminance band, so it turns
    /// the body pink and compresses the step of the grid drawn on it — which is why the
    /// fill is the body's own glass tokens and the accent is the outline.
    #[test]
    fn a_ghost_is_glass_with_the_cursor_ink_on_its_perimeter() {
        // An arbitrary ink: `ghost_item` must put whatever the tool passes on the
        // perimeter, so the test cannot pass by matching the default.
        let edge_ink = [0.2, 0.9, 0.4, 1.0];
        let mut ghost = ghost_item(edge_ink);
        set_ghost_loop(
            &mut ghost,
            &[
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 10.0, 0.0],
                [0.0, 10.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
        );

        let glass_top = |ink: [f32; 4]| [ink[0], ink[1], ink[2], GHOST_SURFACE_ALPHA];
        assert_eq!(ghost.surface_color(), glass_top(theme::GLASS_TOP));
        assert_eq!(
            ghost.edge_color(),
            edge_ink,
            "the cue that this is a preview stays on the perimeter"
        );

        let mut queue = RenderQueue::default();
        ghost.emit(&mut queue);
        let fill = queue
            .packets
            .iter()
            .find(|packet| packet.topology == Topology::Triangles)
            .expect("the ghost has a fill");
        assert_eq!(fill.state.color, glass_top(theme::GLASS_TOP));
        assert_eq!(
            fill.state.shade,
            glass_top(theme::GLASS_SHADE),
            "the two-tone material, like the body it previews"
        );
        assert_eq!(fill.state.depth, BLENDED_DEPTH);
    }

    fn line_packets(queue: &RenderQueue) -> usize {
        queue
            .packets
            .iter()
            .filter(|p| p.topology == Topology::Lines)
            .count()
    }

    #[test]
    fn a_fresh_tool_emits_nothing() {
        assert!(emit(&PolylineTool::new()).is_empty());
    }

    #[test]
    fn clicks_accumulate_points_and_a_band_follows_the_cursor() {
        let mut tool = PolylineTool::new();

        // First click places a vertex; the marker appears at the cursor.
        tool.on_event(&event(PointerKind::Down, Some(MouseButton::Left), Some([0.0, 0.0, 0.0])), snap([0.0, 0.0, 0.0]));
        tool.on_event(&event(PointerKind::Move, None, Some([1.0, 0.0, 0.0])), snap([1.0, 0.0, 0.0]));
        assert_eq!(tool.points(), &[[0.0, 0.0, 0.0]]);
        // Only one committed point: a band (2 verts) + a marker. No committed polyline.
        assert_eq!(line_packets(&emit(&tool)), 2);

        // Second click commits a two-vertex polyline; the band starts afresh.
        tool.on_event(&event(PointerKind::Down, Some(MouseButton::Left), Some([1.0, 0.0, 0.0])), snap([1.0, 0.0, 0.0]));
        assert_eq!(tool.points().len(), 2);
        let queue = emit(&tool);
        // committed + band + marker = three line packets.
        assert_eq!(line_packets(&queue), 3);
        // The committed polyline is the first packet, with its two vertices.
        assert_eq!(queue.packets[0].state.id, PickId(0), "transient items are not pickable");

        // Clearing drops everything.
        tool.clear();
        assert!(emit(&tool).is_empty());
    }

    #[test]
    fn a_snap_is_preferred_over_the_raw_hit() {
        let mut tool = PolylineTool::new();
        let hit = [5.0, 5.0, 5.0];
        let snapped = [0.5, 0.0, 0.0];
        tool.on_event(
            &event(PointerKind::Down, Some(MouseButton::Left), Some(hit)),
            snap(snapped),
        );
        assert_eq!(tool.points(), &[snapped]);
    }

    #[test]
    fn a_non_left_button_does_not_place_a_point() {
        let mut tool = PolylineTool::new();
        tool.on_event(&event(PointerKind::Down, Some(MouseButton::Right), Some([0.0, 0.0, 0.0])), None);
        assert!(tool.points().is_empty());
    }

    #[test]
    fn the_status_names_the_tool_counts_the_points_and_hints_the_actions() {
        let mut tool = PolylineTool::new();
        let status = tool.status();
        assert!(status.active);
        assert_eq!(status.id, POLYLINE_TOOL_ID);
        assert_eq!(status.label, POLYLINE_TOOL_LABEL);
        assert_eq!(status.points, 0);
        assert!(status.hint.contains("Esc to cancel"), "{}", status.hint);

        tool.on_event(
            &event(PointerKind::Down, Some(MouseButton::Left), Some([1.0, 2.0, 0.0])),
            snap([1.0, 2.0, 0.0]),
        );
        let status = tool.status();
        assert_eq!(status.points, 1);
        assert!(status.hint.contains("Enter to finish"), "{}", status.hint);
        assert!(status.hint.contains("Esc to cancel"));
    }

    #[test]
    fn a_stateless_tool_is_inactive_and_cancels_nothing() {
        struct Nothing;
        impl Tool for Nothing {
            fn on_event(&mut self, _event: &PointerEvent, _snap: Option<Snap>) {}
            fn items(&self) -> &[ShapeItem] {
                &[]
            }
        }
        let mut tool = Nothing;
        let status = tool.status();
        assert!(!status.active);
        assert_eq!(status.points, 0);
        assert!(!tool.cancel());
    }

    #[test]
    fn cancelling_clears_every_transient_visual_and_reports_it() {
        let mut tool = PolylineTool::new();
        tool.on_event(
            &event(PointerKind::Down, Some(MouseButton::Left), Some([0.0, 0.0, 0.0])),
            snap([0.0, 0.0, 0.0]),
        );
        tool.on_event(
            &event(PointerKind::Move, None, Some([1.0, 0.0, 0.0])),
            snap([1.0, 0.0, 0.0]),
        );
        assert!(!tool.items()[1].positions().is_empty(), "a rubber band");

        assert!(tool.cancel(), "the session had geometry to drop");
        assert!(tool.points().is_empty());
        assert!(emit(&tool).is_empty(), "no transient visual survives");
        assert!(!tool.cancel(), "a second cancel has nothing to do");
    }

    /// Place one point at `world` through a left press at its projected pixel.
    fn place(tool: &mut PolylineTool, world: [f32; 3]) {
        let position = pixel([world[0], world[1]]);
        tool.on_event(
            &event_at(PointerKind::Down, Some(MouseButton::Left), Some(world), position),
            None,
        );
        tool.on_event(
            &event_at(PointerKind::Up, Some(MouseButton::Left), Some(world), position),
            None,
        );
    }

    #[test]
    fn hovering_a_placed_vertex_is_reported_in_the_tool_state() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [1.0, 0.0, 0.0]);

        // A move onto the first vertex reports it; a move off it clears the hover.
        tool.on_event(
            &event_at(PointerKind::Move, None, Some([0.0, 0.0, 0.0]), pixel([0.0, 0.0])),
            None,
        );
        assert_eq!(tool.hover(), Some(0));
        assert_eq!(tool.active(), None);
        assert!(tool.status().hint.contains("point 1"), "{}", tool.status().hint);

        tool.on_event(
            &event_at(PointerKind::Move, None, Some([0.0, 0.0, 0.0]), pixel([0.0, 0.5])),
            None,
        );
        assert_eq!(tool.hover(), None);
    }

    #[test]
    fn clicking_a_placed_vertex_selects_it_without_appending() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [1.0, 0.0, 0.0]);
        assert_eq!(tool.points().len(), 2);

        // A press inside the hit radius holds the gesture (nothing is appended)…
        let at = pixel([0.0, 0.0]);
        tool.on_event(
            &event_at(PointerKind::Down, Some(MouseButton::Left), Some([0.0, 0.0, 0.0]), at),
            None,
        );
        assert_eq!(tool.points().len(), 2, "a press on a vertex never appends");
        assert_eq!(tool.active(), None, "selection happens on release");

        // …and a release inside the drag threshold selects it instead.
        tool.on_event(
            &event_at(
                PointerKind::Up,
                Some(MouseButton::Left),
                Some([0.0, 0.0, 0.0]),
                [at[0] + 2, at[1] + 2],
            ),
            None,
        );
        assert_eq!(tool.points().len(), 2, "a click never appends");
        assert_eq!(tool.active(), Some(0), "the touched vertex becomes active");
        assert!(tool.status().hint.contains("Backspace to delete"), "{}", tool.status().hint);
    }

    #[test]
    fn dragging_a_placed_vertex_slides_it_and_keeps_the_point_count() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [1.0, 0.0, 0.0]);

        let start = pixel([0.0, 0.0]);
        tool.on_event(
            &event_at(PointerKind::Down, Some(MouseButton::Left), Some([0.0, 0.0, 0.0]), start),
            None,
        );

        // Past the threshold the grabbed vertex follows the pointer.
        let moved = [0.5, 0.5, 0.0];
        tool.on_event(
            &event_at(PointerKind::Move, None, Some(moved), pixel([0.5, 0.5])),
            snap(moved),
        );
        assert_eq!(tool.dragging(), Some(0));
        assert_eq!(tool.points(), &[moved, [1.0, 0.0, 0.0]]);
        assert_eq!(tool.points().len(), 2, "adjusting never changes the point count");

        // The adjacent segment is rubber-banded live: the committed wire carries the
        // moved vertex while the next-point band stays hidden during the drag.
        let committed = tool.items()[0].positions();
        assert_eq!(committed.len(), 2);
        assert!((committed[0][0] - 0.5).abs() < 1e-6, "{committed:?}");
        assert!(tool.items()[1].positions().is_empty(), "no trailing band mid-drag");

        // The release keeps the moved coordinate, ends the drag and selects the point.
        tool.on_event(
            &event_at(PointerKind::Up, Some(MouseButton::Left), Some(moved), pixel([0.5, 0.5])),
            snap(moved),
        );
        assert_eq!(tool.dragging(), None);
        assert_eq!(tool.active(), Some(0));
        assert_eq!(tool.points(), &[moved, [1.0, 0.0, 0.0]]);
    }

    #[test]
    fn a_click_on_empty_workplane_still_appends() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [0.5, 0.0, 0.0]);
        assert_eq!(tool.points(), &[[0.0, 0.0, 0.0], [0.5, 0.0, 0.0]]);
        assert_eq!(tool.hover(), None);
        assert_eq!(tool.active(), None);
    }

    #[test]
    fn backspace_removes_the_active_or_last_vertex_and_ctrl_z_restores_it() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [0.5, 0.0, 0.0]);
        place(&mut tool, [1.0, 0.0, 0.0]);
        assert_eq!(tool.points().len(), 3);

        // No active point: the last vertex goes.
        assert!(tool.on_key("backspace", false));
        assert_eq!(tool.points(), &[[0.0, 0.0, 0.0], [0.5, 0.0, 0.0]]);

        // The tool-local undo puts it back at its index.
        assert!(tool.on_key("z", true));
        assert_eq!(
            tool.points(),
            &[[0.0, 0.0, 0.0], [0.5, 0.0, 0.0], [1.0, 0.0, 0.0]]
        );
        assert_eq!(tool.active(), Some(2), "the restored point is selected");

        // `Delete` removes the active point, not the last one.
        tool.on_event(
            &event_at(
                PointerKind::Down,
                Some(MouseButton::Left),
                Some([0.0, 0.0, 0.0]),
                pixel([0.0, 0.0]),
            ),
            None,
        );
        tool.on_event(
            &event_at(
                PointerKind::Up,
                Some(MouseButton::Left),
                Some([0.0, 0.0, 0.0]),
                pixel([0.0, 0.0]),
            ),
            None,
        );
        assert_eq!(tool.active(), Some(0));
        assert!(tool.on_key("delete", false));
        assert_eq!(
            tool.points(),
            &[[0.5, 0.0, 0.0], [1.0, 0.0, 0.0]],
            "the active vertex, not the last"
        );
        assert_eq!(tool.active(), None);

        // An unhandled key is left to the host.
        assert!(!tool.on_key("q", false));
    }

    #[test]
    fn cancelling_clears_the_editing_state_too() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [0.5, 0.0, 0.0]);
        assert!(tool.on_key("backspace", false));
        tool.on_event(
            &event_at(PointerKind::Move, None, None, pixel([0.0, 0.0])),
            None,
        );

        assert!(tool.cancel());
        assert!(tool.points().is_empty());
        assert_eq!(tool.hover(), None);
        assert_eq!(tool.active(), None);
        assert_eq!(tool.dragging(), None);
        assert!(emit(&tool).is_empty());
        assert!(!tool.on_key("z", true), "no removal survives the cancel");
    }

    #[test]
    fn every_transient_item_stays_non_selectable() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [0.5, 0.0, 0.0]);
        tool.on_event(
            &event_at(PointerKind::Move, None, Some([0.8, 0.8, 0.0]), pixel([0.8, 0.8])),
            None,
        );
        assert!(tool.items().iter().all(|item| !item.selectable()));
    }

    #[test]
    fn finishing_hands_over_the_points_as_a_creating_commit() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        place(&mut tool, [1.0, 0.0, 0.0]);
        place(&mut tool, [1.0, 1.0, 0.0]);

        let commit = tool.finish().expect("three points commit");
        assert!(commit.creates, "a finished tool creates, it does not edit");
        assert_eq!(commit.manipulator, POLYLINE_MANIPULATOR_ID);
        assert_eq!(commit.action, "create");
        assert_eq!(
            commit.values,
            vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
            "the world-space points, in order"
        );
        assert_eq!(commit.readout, "3 points");
        assert!(tool.points().is_empty(), "the commit owns the geometry now");
        assert!(tool.finish().is_none(), "a second finish cannot create a twin");
        assert!(emit(&tool).is_empty(), "nothing is left on screen");
    }

    #[test]
    fn a_single_point_finishes_without_a_commit() {
        let mut tool = PolylineTool::new();
        place(&mut tool, [0.0, 0.0, 0.0]);
        assert!(tool.finish().is_none(), "one point is not a polyline");
    }

    #[test]
    fn the_tag_is_what_the_commit_carries() {
        // The same state machine, two workbench meanings: the tag is the only
        // difference between `Part_Polyline` and `Sketch_Polyline`.
        let mut tool = TaggedPolyline::new("sketch_polyline");
        assert_eq!(tool.tag(), "sketch_polyline");
        for point in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]] {
            let press = event(PointerKind::Down, Some(MouseButton::Left), Some(point));
            tool.on_event(&press, snap(point));
        }
        assert_eq!(tool.status().points, 2, "the inner tool's state is reported");

        let commit = tool.finish().expect("two points commit");
        assert_eq!(commit.manipulator, "sketch_polyline");
        assert_eq!(commit.action, "create");
        assert_eq!(commit.values, vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert!(tool.finish().is_none(), "the commit owns the geometry");
    }
}
