//! The app-shell view (S1).
//!
//! One window with a title bar, a model inspector, a 3D viewport, a property editor
//! and a Python console. The layout and the interpreter wiring are the S1 deliverable:
//! the tree, editor and console are already driven by the live document through
//! `python/ferrocad_shell`; the viewport renders the sample scene until the geometry
//! kernel/`ViewProvider`s produce real geometry; richer widgets, commands and menus
//! come in later slices (see `docs/project/direction/app-shell-vision.md`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{
    Anchor, AnyElement, App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    FontWeight, IntoElement, KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ScrollHandle, SharedString, Size,
    Subscription, Window, WindowHandle, WindowId, anchored, canvas, deferred, div, point,
    prelude::*, px, rgb, rgba, size,
};

use ferrocad_geom::SelectionRef;
use ferrocad_inventor::{Scene, Viewport};
use ferrocad_stage::{
    DeclarativeManipulator, DressUpKind, GizmoAxis, GizmoHandle, GizmoMode, GizmoValue,
    InteractionCommit, Manipulator, NumericField, RingSweep, ShapeItem, SnapKind, Stage,
    TRANSFORM_ID, ToolStatus, TransformGizmo, TransformSession, TransformTape, WorkplaneLive,
};
use ferrocad_types::{Matrix4, Rotation, Vector3};
use ferrocad_ui::Form;
use ferrocad_viewport::scene;
use ferrocad_viewport::{
    HoverReport, InventorViewport, PickScope, PreviewPhase, SelectionAnchor, SelectionEvent,
    TransformPreview, ViewportEvent,
};
use ferrocad_wgpu::AdapterSummary;
#[cfg(not(target_family = "wasm"))]
use ferrocad_wgpu::{AdapterChoice, WgpuRenderer};
use ferrocad_widgets::accordion::{AccordionSection, AccordionState, accordion};
use ferrocad_widgets::color;
use ferrocad_widgets::form;
use ferrocad_widgets::scroll::scroll_area;
use ferrocad_widgets::scrub;
use ferrocad_widgets::slider;
use ferrocad_widgets::wheel::{WheelEvent, WheelMenu, WheelSlot, WheelTone};
use ferrocad_widgets::window_chrome::window_frame_with_title_controls;
use ferrocad_widgets::{ChangeEvent, RejectedChar, SubmitEvent, TextAreaState, TextInput};

use crate::app;
use crate::commands::{self, CommandInfo};
use crate::contributions::Contributions;
use crate::dev_tools::DevTools;
use crate::dialog::{self, DialogSpec, Kind, ValueState};
use crate::display::{DisplaySync, StageMesh};
use crate::forms::{FormDialog, FormEvent, FormResult};
use crate::manipulators;
use crate::runtime::render_view::ShellView;
use crate::selection::{self, SelectionItem};
use crate::shortcuts::Accelerator;
use crate::types::{
    AxisSummary, Bootstrap, Composition, DocumentNode, FailureView, GridSummary, PropRow,
    SampleInfo, WorkbenchReport,
};
use crate::view::{ProjectionName, ViewRequest, ViewState, WorkplaneAction};

pub mod bridge;
mod files;
pub mod hud;
pub mod panels;
// B17a: the About card's preferences controls (live providers, next-boot mods).
pub(crate) mod prefs;
// The transient status toast that replaced the bottom status strip.
pub(crate) mod toast;

// Keep the flat `shell::<name>` paths as aliases of the grouped modules, so both
// `shell::move_hud` and `shell::hud::move_hud` work.
pub use bridge::{context, dispatch, picking, viewport};
pub use hud::{manipulator_form, move_hud, pill};
pub use panels::{
    creation, devtools, dialogs, forms, loadout, palette, popovers, properties, tool_fields,
};

// The context gate: every action entry point asks `Shell::gate` (see `shell/bridge/context.rs`).
pub(crate) use context::Action;

pub(crate) use creation::{CREATION_KEYS, CreationDock};
pub(crate) use loadout::{Loadout, SelectFilter, Slot};

/// Which hand owns the canvas.
///
/// The two hands are exclusive by construction: the Add hand exists only while a creation
/// tool owns the pointer, and the Modify hand owns it otherwise. The state is **derived**
/// from the running tool rather than stored, so the two cannot disagree — a second flag is
/// exactly what used to let the bars read as two live hands
/// (`docs/developer/interaction/creation-pill-loadout.md` §9).
///
/// Every path that equips a Modify slot goes through
/// [`Shell::yield_to_modify_hand`](Shell), the one place the Add hand is stood down, and
/// both chrome bars paint their accent only for the live hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hand {
    /// The Modify hand: handles, the `Δ` row, the topology filter.
    Modify,
    /// The Add hand: a creation tool owns the pointer.
    Add,
}

impl Hand {
    /// Whether the Add hand — a creation tool — owns the canvas.
    pub(crate) fn is_add(self) -> bool {
        matches!(self, Self::Add)
    }

    /// Whether the Modify hand owns the canvas.
    pub(crate) fn is_modify(self) -> bool {
        matches!(self, Self::Modify)
    }
}

mod render;
mod timing;
use render::*;
// `dev_tools.rs` renders the body through the shell module path.
pub(crate) use render::dev_tools_body;

// The packed-sRGB tokens live in the leaf `ferrocad_theme` crate (V0 of
// `docs/developer/interaction/visual-language.md`). Re-exported here so the shell's modules
// keep their `crate::shell::FG` paths while the widget layer can use the same table
// without depending on the shell.
pub(crate) use ferrocad_theme::ui::{
    ACCENT, AXIS_X, AXIS_Y, AXIS_Z, BG, CHROME_ACTIVE_BG, DOCK_BG, DOCK_BORDER, FG, MUTED, PANEL,
    PANEL_ALT, WHEEL_GLASS,
};

/// The registry feature whose provider supplies the gizmo skin.
const GIZMO_FEATURE: &str = "gizmo";

/// The property-row kind whose string value is a `#rrggbb` colour.
const KIND_COLOR: &str = "color";
/// The property-row kind of a boolean (rendered as a toggle switch).
const KIND_BOOL: &str = "bool";
/// The property-row kind of an enumeration (rendered as a select box).
const KIND_ENUM: &str = "enum";

/// The synthetic namespace the app script puts above the documents.
///
/// Its children (`Settings/<Feature>`) are provider settings, not objects, and the
/// root itself is not a document: the model tree never switches to it.
const SETTINGS_ROOT: &str = "Settings";

/// How long the creation pill lingers in its accent after a commit (`PILL_HOLD`).
///
/// Long enough to read as "that is the tool that just ran", short enough that it is
/// plainly not a pending decision — the design's `PILL_HOLD` is not `SESSION_HOLD`.
pub(crate) const PILL_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

/// Whether `now` is a *new* history entry relative to `seen`.
///
/// An undo moves the depth down; a redo or a new transaction moves it up. A transaction
/// that replaces the top after an undo keeps the depth but changes the name, so the top
/// label is the tie-breaker. View changes move neither.
fn advanced_history(seen: &(usize, String), now: &(usize, String)) -> bool {
    now.0 > seen.0
        || (now.0 == seen.0 && !now.1.is_empty() && now.1 != seen.1)
}

/// The most status cards the bottom-right feed shows at once. A new message displaces
/// the oldest information first; a solver alert keeps its place until it is dismissed or a
/// success clears it.
pub(crate) const MAX_STATUS_TOASTS: usize = 3;

/// How long a pass-through note (`clicked through: creation_pill`) stays on the line.
pub(crate) const PASS_THROUGH_WINDOW: std::time::Duration =
    std::time::Duration::from_millis(1500);

/// Whether two names address the same tree node.
///
/// Document objects match exactly. The synthetic `Settings` namespace accepts a
/// title-cased feature segment (`Settings/Grid`) as well as the registered id
/// (`Settings/grid`), because the Python resolver accepts both spellings.
fn same_node(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let alias = |candidate: &str, other: &str| {
        let Some((root, segment)) = candidate.split_once('/') else {
            return false;
        };
        root == SETTINGS_ROOT
            && other
                .strip_prefix("Settings/")
                .is_some_and(|live_segment| live_segment.eq_ignore_ascii_case(segment))
    };
    alias(left, right) || alias(right, left)
}

/// Whether `name` names a live tree node.
///
/// Document objects match exactly; a `Settings` node may use either spelling, so
/// a `select` directive is not pruned just because it uses the display form.
fn live_node(name: &str, live: &HashSet<String>) -> bool {
    live.contains(name) || live.iter().any(|candidate| same_node(name, candidate))
}

/// The commands matching a palette query, case-insensitively over the id, the label,
/// the tooltip and the accelerator. An empty query lists every command.
fn palette_filtered<'a>(commands: &'a [CommandInfo], query: &str) -> Vec<&'a CommandInfo> {
    let needle = query.trim().to_lowercase();
    commands
        .iter()
        .filter(|command| {
            needle.is_empty()
                || command.id.to_lowercase().contains(&needle)
                || command.label().to_lowercase().contains(&needle)
                || command.tooltip.to_lowercase().contains(&needle)
                || command.accel.to_lowercase().contains(&needle)
        })
        .collect()
}

/// The key that escalates an armed gizmo into the Move HUD.
///
/// `Tab` opens the HUD with no typed character; a numeric key (`0-9`, `-`, `.`)
/// opens it and the character is inserted into the focused field. Chorded keys and
/// shifted symbols are not escalation: they belong to the shortcut/typing path.
/// The number a **shifted** digit press addresses, if any.
///
/// The platform reports `Shift`+`1` as the character the layout prints on that key
/// (`!`) *and clears the `shift` flag for symbols* — the Linux backend's convention, so
/// a binding can say `ctrl-!` — which means `modifiers.shift` and the base digit are both
/// gone by the time the shell sees the key. The shifted digit is therefore read from the
/// character itself; a backend (or the test harness) that keeps the base digit and the
/// modifier is handled by the fallback.
fn shifted_digit(event: &KeyDownEvent) -> Option<usize> {
    let key = event.keystroke.key.as_str();
    let mut chars = key.chars();
    if let (Some(symbol), None) = (chars.next(), chars.next()) {
        let digit = match symbol {
            '!' => 1,
            '@' => 2,
            '#' => 3,
            '$' => 4,
            '%' => 5,
            '^' => 6,
            '&' => 7,
            '*' => 8,
            '(' => 9,
            ')' => 0,
            _ => 10,
        };
        if digit <= 9 {
            return Some(digit);
        }
    }
    if !event.keystroke.modifiers.shift {
        return None;
    }
    key.parse::<usize>().ok().filter(|digit| (1..=9).contains(digit))
}

fn escalation_key(event: &KeyDownEvent) -> Option<Option<char>> {
    let modifiers = &event.keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform {
        return None;
    }
    if event.keystroke.key == "tab" {
        return Some(None);
    }
    if modifiers.shift {
        return None;
    }
    // Prefer the typed character: a shifted digit's `key` is still its base digit
    // while `key_char` carries the symbol the user actually typed.
    let typed = match event.keystroke.key_char.as_deref() {
        Some(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Some(ch),
                _ => None,
            }
        }
        None => {
            let mut chars = event.keystroke.key.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Some(ch),
                _ => None,
            }
        }
    }?;
    matches!(typed, '0'..='9' | '-' | '.').then_some(Some(typed))
}

/// Whether the event is the palette's `Ctrl+K` (`Cmd+K` on macOS).
fn is_palette_shortcut(event: &KeyDownEvent) -> bool {
    let modifiers = &event.keystroke.modifiers;
    event.keystroke.key == "k"
        && (modifiers.control || modifiers.platform)
        && !modifiers.alt
        && !modifiers.shift
}

/// The console transcript: the log lines plus a fresh prompt.
/// The picker a shell starts with: the platform prompt everywhere but wasm, where
/// the host installs the page's picker (a browser has no path API).
fn default_file_picker() -> Option<Box<dyn crate::files::FilePicker>> {
    #[cfg(target_family = "wasm")]
    {
        None
    }
    #[cfg(not(target_family = "wasm"))]
    {
        Some(Box::new(crate::files::NativeFilePicker))
    }
}

fn transcript_of(model: &Arc<Mutex<ShellModel>>) -> String {
    let m = model.lock().unwrap();
    format!("{}\n>>> ", m.console.join("\n"))
}

/// The note to append when the view state accepts a `gizmo.backend` the build cannot
/// host.
///
/// [`ferrocad_stage::NATIVE_BACKEND`] is hosted by the build itself. Any other id is
/// hosted only by the skin its provider supplies through the registry; when that
/// provider supplies none, the shell says so rather than implying the handles changed
/// hands. Either way the native manipulator remains the event owner (hover, picking,
/// drag servicing and commits): the skin changes materials, never behaviour.
///
/// `None` when the backend did not change, when it names the native backend, or when
/// a skin was supplied.
fn gizmo_backend_note(previous: &str, current: &str, skin_supplied: bool) -> Option<String> {
    if previous == current || current == ferrocad_stage::NATIVE_BACKEND || skin_supplied {
        return None;
    }
    Some(format!(
        "gizmo backend {current} supplied no skin (native handles stay active)"
    ))
}

/// The status-line name of a pivot snap.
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

/// The translation a gizmo drag is already showing, used to seed the Move pill when
/// escalation starts.
///
/// `axis` is the field the pill should focus (0 = X, 1 = Y, 2 = Z); a plane drag
/// focuses X, matching the typed-field order. Built by [`Shell::gizmo_seed`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct GizmoSeed {
    pub axis: usize,
    pub delta: [f64; 3],
}

/// The field a world-space translation should focus (0 = X, 1 = Y, 2 = Z).
///
/// Only one component moving focuses it; a plane drag and an unmoved drag both
/// focus X, matching the Δ field order.
fn axis_of(delta: [f64; 3]) -> usize {
    match (delta[0] != 0.0, delta[1] != 0.0, delta[2] != 0.0) {
        (false, true, false) => 1,
        (false, false, true) => 2,
        _ => 0,
    }
}

/// The gizmo mode a command's `gizmo` directive names.
///
/// `translate`/`move`, `rotate` and `universal`/`both` are the accepted spellings;
/// an unknown one is reported by the caller rather than guessed.
fn gizmo_mode_named(name: &str) -> Option<GizmoMode> {
    match name.trim().to_ascii_lowercase().as_str() {
        "translate" | "move" => Some(GizmoMode::Translate),
        "rotate" => Some(GizmoMode::Rotate),
        "universal" | "both" => Some(GizmoMode::Universal),
        _ => None,
    }
}

/// Everything the window renders, kept in an `Arc<Mutex<_>>` so click handlers
/// can mutate it and tests can inspect it.
#[derive(Debug, Default, Clone)]
pub struct ShellModel {
    pub title: String,
    pub version: String,
    pub backend: String,
    /// The active document's name, without the window-title decoration. The file
    /// verbs use it for the suggested/save name, so it must name the *document* and
    /// not the first model-tree node (which is the synthetic `Settings` root when a
    /// provider is registered).
    pub document: String,
    pub tree: Vec<DocumentNode>,
    /// The primary selected object (the property editor's subject).
    pub selected: Option<String>,
    /// The full selection in click order (A2); the last item is the primary.
    pub selection: Vec<SelectionItem>,
    pub properties: Vec<PropRow>,
    /// The workbench actions, with their live enablement (A1).
    pub commands: Vec<CommandInfo>,
    /// The presentation state: grid and projection (A5).
    pub view: ViewState,
    /// The active tool's status while its session runs (the tool strip). `None` — or
    /// an inactive status — hides the strip.
    pub tool: Option<ToolStatus>,
    /// Whether the current selection armed a transform gizmo. The gizmo is a transient
    /// tool handle, so the dock's `Gizmo` control exists only while this is true.
    pub gizmo_armed: bool,
    pub console: Vec<String>,
    pub status: String,
    /// What `status` means for the toast's ink and persistence.
    pub status_kind: toast::StatusKind,
    /// Bumped by every [`ShellModel::note_status`] call. The toast uses it to tell a
    /// repeated message ("moved 1 object" twice) from no update at all.
    pub status_revision: u64,
    /// The typed failure behind the current status, when there is one.
    ///
    /// This is the single value the failure surfaces read (`operation-failure-modelling.md`
    /// §4.1). A plain status clears it, so a stale card cannot outlive the message.
    pub status_failure: Option<FailureView>,
    /// The newest undo-stack entry, for the Undo tooltip and the toast's inline Undo.
    pub undo_label: String,
    /// The number of entries on the undo stack. A toast compares this before and after
    /// its action to decide whether the action is undoable at all.
    pub undo_depth: usize,
    /// The newest redo-stack entry, for the Redo tooltip.
    pub redo_label: String,
    /// What the host composed for this run (the About card's inventory). Empty when the
    /// host installed none — a test, `--check-init`, a headless run.
    pub composition: Composition,
    /// What the host read before boot (B17a): the refusals, the mods this boot could see
    /// and where the store keeps them. The About card's controls read and write it.
    pub prefs: crate::types::PrefsReport,
    /// The workbench scripts the boot loaded, and the ones that raised. The console keeps
    /// the one-line summary; the About card lists them by name.
    pub workbenches: WorkbenchReport,
    /// The samples the edition registered for the Samples pill. Read once at boot; the
    /// app script's registry is static for the process.
    pub samples: Vec<SampleInfo>,
}

/// What the Samples card has selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CardSelection {
    /// A registered sample, by id.
    Sample(String),
    /// An entry in the session's recent documents, by index.
    Recent(usize),
    /// The footer's `Open File…` action.
    OpenFile,
}

/// One document the session opened, for the card's RECENT section.
///
/// Session-scoped: the shell records it when a path opens successfully and shows the
/// last few. Persisting it across runs would need the settings store.
pub(crate) struct RecentDocEntry {
    /// The base file name shown in the row (`bracket_v3.fcstd`).
    pub display_name: String,
    pub path: std::path::PathBuf,
    /// The object count at open time, for the row's `<nn> ops`.
    pub op_count: Option<u16>,
    /// When it was opened in this session, for `2d ago`-style labels.
    pub opened: web_time::Instant,
}

/// A load the dirty guard is holding until the user decides.
pub(crate) struct PendingDocumentLoad {
    pub selection: CardSelection,
}

/// The Documents / Samples card's transient state.
pub(crate) struct DocumentsCardState {
    pub open: bool,
    /// The card was opened by the cold-start boot (`LAUNCH_HOLD`), not by the user.
    pub launch_hold: bool,
    /// Narrow viewports collapse the card to a pinned bar while a touch orbit is live.
    pub collapsed_for_orbit: bool,
    pub selected: Option<CardSelection>,
    /// Set when `Open` would replace a draft with unsaved edits.
    pub pending_dirty_confirm: Option<PendingDocumentLoad>,
}

impl Default for DocumentsCardState {
    fn default() -> Self {
        Self {
            open: false,
            launch_hold: false,
            collapsed_for_orbit: false,
            selected: None,
            pending_dirty_confirm: None,
        }
    }
}

/// Whether the **active document** has no objects.
///
/// The viewport's stage is empty both for an empty document and for an edition with
/// no display provider (which shows its own scene at its own scale), so the stage
/// alone cannot tell them apart. Only the former should get the working-scale empty
/// frame; the latter already has a scene worth keeping in view.
fn active_document_is_empty(tree: &[DocumentNode]) -> bool {
    match tree.iter().find(|node| node.active) {
        Some(active) => active.objects.is_empty(),
        None => tree.iter().all(|node| node.objects.is_empty()),
    }
}

impl ShellModel {
    /// The commands grouped by the surface that owns their control (P0.6, T0).
    pub fn surfaces(&self) -> commands::SurfaceGroups<'_> {
        commands::group_by_surface(&self.commands)
    }

    /// Record a status line and classify it for the transient toast.
    ///
    /// Every status writer goes through here so a repeated message still starts a fresh
    /// toast (the revision changes even when the text does not).
    pub(crate) fn note_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.status_kind = toast::classify(&self.status);
        self.status_failure = None;
        self.status_revision = self.status_revision.wrapping_add(1);
    }

    /// Record a status that carries a typed failure.
    ///
    /// The class, reason and recovery come from `failure`; the status text is the
    /// user-facing sentence the workbench wrote. The toast is always an error and is
    /// sticky, because the user has a decision to take.
    pub(crate) fn note_failure(&mut self, text: impl Into<String>, failure: FailureView) {
        self.status = text.into();
        self.status_kind = toast::StatusKind::Error;
        self.status_failure = Some(failure);
        self.status_revision = self.status_revision.wrapping_add(1);
    }

    /// The typed failure the current status carries, if any.
    pub fn failure(&self) -> Option<&FailureView> {
        self.status_failure.as_ref()
    }
}

pub struct Shell {
    model: Arc<Mutex<ShellModel>>,
    /// The host's file picker for `App_Open`/`App_Save`. Native starts with
    /// [`NativeFilePicker`](crate::files::NativeFilePicker); a browser installs its
    /// own with [`Shell::set_file_picker`] before the window opens.
    file_picker: Option<Box<dyn crate::files::FilePicker>>,
    /// The console transcript plus the live input line (S5's text area).
    console: Entity<TextAreaState>,
    /// The 3D viewport, once [`Shell::enable_viewport`] has created it.
    /// `None` headlessly (no GPU), where the pane shows a placeholder. The element is
    /// generic over its renderer: the readback renderer natively, a size-only view on
    /// the web (the presenter owns the device).
    viewport: Option<Entity<InventorViewport<ShellView>>>,
    /// One uncontrolled field per editable property, keyed by `object.property`.
    prop_inputs: HashMap<String, PropInput>,
    /// The entity → document-object map, rebuilt from the app script's display meshes.
    display: DisplaySync,
    /// The model-tree document row the user last clicked. A document is not a
    /// selectable object, so `Enter` in the tree has nothing else to act on: the row
    /// switches on a double click, and this is what a press repeats.
    tree_document: Option<String>,
    /// The workbench manipulators the edition contributes (none in the base app).
    contributions: Contributions,
    /// The enabled global accelerators, rebuilt with the command list (A4).
    shortcuts: Vec<(Accelerator, String)>,
    /// The interactive tool the last `{"tool": id}` started (A5).
    active_tool: Option<String>,
    /// The Add hand: the two creation slots, the last tool armed and the flyout's tab.
    /// Session state, not a preference: arming any `creation`-surface command remembers
    /// it in its slot, and the dock's pills repeat it.
    creation: CreationDock,
    /// The tool strip's numeric field being edited (C2). `None` while every field is
    /// resting, which is the default: the canvas keeps the keyboard.
    tool_field: Option<tool_fields::ToolFieldEdit>,
    /// When a creation commit last landed, for `PILL_HOLD`: the pill lingers in its
    /// accent for a moment so the tool that made the shape is the one the next click
    /// repeats. It is **not** a context: it holds no uncommitted state and gates nothing.
    pill_hold: Option<web_time::Instant>,
    /// The overlay a click just passed through (`"creation_pill"`), with when it happened.
    /// Reported on the status line for a moment; no document concept is involved.
    pass_through: Option<(&'static str, web_time::Instant)>,
    /// The transient status cards, oldest first, in the bottom-right feed. Each has its
    /// own life; a new status appends (or refreshes an identical newest one) instead of
    /// replacing the stack, and the oldest information gives way at the cap.
    status_toasts: Vec<toast::Toast>,
    /// The status revision the newest toast was built from.
    toast_revision: u64,
    /// The document history left by the previous toast's action. A new status is
    /// undoable only when the stack advanced past this.
    toast_undo_seen: (usize, String),
    /// The toast whose history check has not resolved yet: a status can land a frame
    /// before the document refresh that records its transaction.
    toast_pending: Option<u64>,
    /// The document the stack describes. Replacing the document clears the stack.
    toast_document: String,
    /// The open command dialog (A3); one at a time.
    dialog: Option<OpenDialog>,
    /// Focus for the modal, so Esc cancels and Enter in a field accepts.
    dialog_focus: FocusHandle,
    /// Focus the modal on the next render (it is opened outside a window context).
    focus_dialog: bool,
    /// The Move pill's focused Δ field and drag-axis memory. The pill has one shape —
    /// the three Δ fields — and no field owns the keyboard until the user asks for one
    /// with `Tab`, a digit, a click or a ruler tag (U2).
    pill: pill::PillState,
    /// The always-on Move form (three fields, absolute/relative toggle, conditional
    /// ✓/✗). It is not an [`OpenDialog`](shell::OpenDialog): it belongs to the Move
    /// hand, so it survives a commit and never blocks another command's dialog.
    move_hud: Option<move_hud::MoveHud>,
    /// A field the next render must focus (a ruler tag's click, which arrives outside a
    /// window context). Cleared by the render that consumes it.
    pill_focus_request: Option<usize>,
    /// Give the keyboard back to the viewport on the next render, after a Move HUD
    /// finishes: `Enter`, ✓, `Esc` or ✗ all leave the fields behind.
    restore_viewport_focus: bool,
    /// The rendered form dialog (`FreeCADGui.Control.showDialog`). It owns the
    /// keyboard while present; a command dialog and a form never share the shell.
    form_dialog: Option<Entity<FormDialog>>,
    /// Keeps the form's [`FormEvent`] subscription alive; a footer-button close
    /// releases the shell modal through it.
    form_events: Option<Subscription>,
    /// Focus the shell root on the next render after a form opens, so `Esc`
    /// (reject) and `Enter` (accept) reach [`Shell::handle_key`].
    focus_form: bool,
    /// The result the last form left when it closed (`None` for `closeDialog`).
    form_result: Option<FormResult>,
    /// The Ctrl+K command palette, when it is open.
    palette: Option<Palette>,
    /// Focus the palette's field on the next render (it opens outside a window
    /// context, and from either window).
    focus_palette: bool,
    /// The focus to hand back when the palette closes, captured when it took the
    /// keyboard.
    palette_restore_focus: Option<FocusHandle>,
    /// The window root's focus handle: `Esc` and the command shortcuts need a focused
    /// element in the main window now that the console lives in Dev Tools.
    root_focus: FocusHandle,
    /// The one open header popover, keyed by its control (`"grid"`, `"wp"`, `"mods"`).
    /// At most one is open at a time.
    open_popover: Option<String>,
    /// The window-space pointer position of the press that opened the popover.
    /// The flex header gives an `Anchored` child a negative layout origin, so the
    /// shell anchors from the actual event instead.
    popover_anchor: Option<Point<Pixels>>,
    /// The Documents / Samples card: its open flag, selection and dirty guard. The
    /// selected row's wireframe is published as a transient preview, so the canvas shows
    /// the placement without building the sample; opening the row clears it and loads
    /// the sample.
    documents: DocumentsCardState,
    /// The preview items the Samples popover replaced when it opened, restored when it
    /// closes. `None` when the popover is closed; an empty list means it replaced none.
    samples_preview_saved: Option<Vec<ferrocad_stage::ShapeItem>>,
    /// The documents this session opened, newest first (the card's RECENT section).
    /// Session-scoped: it is not persisted across runs.
    recent: Vec<RecentDocEntry>,
    /// Whether the create dock's flyout is up because `Shift` is **held** rather than
    /// because the user opened it (the caret or a press). The peek owns only what it
    /// opened: releasing the key closes the flyout it borrowed, and never one the user
    /// asked for. See `Shell::peek_creation_flyout`.
    /// The held-`Shift` peek that is open: a creation pill's flyout (`create`) or the
    /// live hand slot's tool list (`slot-tools`).
    modify_peek: bool,
    creation_peek: bool,
    /// The grid's provider and spacing, read once when its popover opens (T4).
    /// `None` until the first open, or after a settings edit invalidates it.
    grid_summary: Option<GridSummary>,
    /// The axis cross's provider and geometry, read once when its popover opens.
    /// `None` until the first open, or after a settings edit invalidates it.
    axis_summary: Option<AxisSummary>,
    /// Every provider feature for the Dev Tools providers panel, refreshed when the
    /// window opens and after a switch. `None` until the first open.
    provider_features: Option<Vec<crate::types::ProviderFeature>>,
    /// The persisted viewport GPU setting for the Dev Tools GPU panel. `None` until
    /// the window is opened or a viewport is created.
    gpu_preference: Option<String>,
    /// Every adapter the machine offers, for the GPU panel. Enumerated when the Dev
    /// Tools window opens, never per frame. `None` until the first open.
    gpu_adapters: Option<Vec<AdapterSummary>>,
    /// The viewport fell back to the CPU image path: the technical reason, shown as a
    /// dismissible notice with a copy action. `None` while presentation is accelerated
    /// (or before the first paint has negotiated with the window device).
    gpu_notice: Option<String>,
    /// The user dismissed [`gpu_notice`](Self::gpu_notice) for this session.
    gpu_notice_dismissed: bool,
    /// The modeless settings card, opened for a `Settings/<Feature>` node.
    settings_card: Option<SettingsCard>,
    /// Which handles the transform gizmo shows. Session tool state, not a document
    /// setting: it survives re-selection and re-arming, and a `Move` resets it to
    /// translate because that command's fields describe a translation.
    gizmo_mode: GizmoMode,
    /// The active tool loadout (U4): the slot in the user's hand and the topology
    /// filter both the bottom-left bar and the header's `Select ▾` write. View state,
    /// not a document property.
    loadout: Loadout,
    /// The workbench manipulator hand currently armed (Sculpt's `"cage"`), if any.
    ///
    /// It arms the selection's contributed manipulator and suppresses the slot's own
    /// gizmo, so a workbench mode owns its grip and form instead of borrowing a loadout
    /// slot. Cleared by a slot pick, a tool start, or selecting a different object. View
    /// state, like [`loadout`](Self::loadout).
    workbench_hand: Option<String>,
    /// The **document** object the hand was armed for (its name, not the stage entity —
    /// that changes on every rebuild). A transient recompute can leave the stage without
    /// the cage's `Point*` parts for a frame, so the hand is kept for the same object and
    /// dropped only when a different object (or no selection) appears.
    workbench_object: Option<String>,
    /// The body an idle triad is shown for while the pointer hovers it (U5). This is a
    /// **preview**, not a selection: pressing one of its handles or clicking the
    /// interior promotes the body. `None` when the Move hand is not equipped, a
    /// selection is latched, or the pointer is away.
    hover_arm: Option<SelectionRef>,
    /// The session pivot the user dragged the origin handle to. It is applied instead of
    /// the object origin while set; it is not undoable and not a document property. A
    /// selection change or a wheel promotion clears it, and `Esc` restores the object
    /// origin.
    user_origin: Option<Vector3>,
    /// The anchored overlay a property row opened (a colour palette or a range
    /// slider). It is UI state only: the value itself lives in the parameter store.
    row_popup: Option<RowPopup>,
    /// The live vertical scrub from a property row's handle. It owns the scale
    /// overlay and the release commit; `None` when no handle is held.
    scrub: Option<ScrubDrag>,
    /// The radial sidecar: it owns the gesture and its overlay. The shell only
    /// triggers it (right-press / Space) and maps a selected id to a command.
    wheel: Entity<WheelMenu>,
    /// Keeps the wheel's event subscription alive.
    _wheel_events: Subscription,
    /// The context target the open wheel resolved. It is promoted to the selection
    /// only when a verb is chosen; closing the wheel discards it.
    wheel_target: Option<WheelTarget>,
    /// The last pointer position in window coordinates. Space opens the wheel
    /// there; a keyboard-only session falls back to the window centre.
    last_pointer: Option<Point<Pixels>>,
    /// The running gizmo drag's baseline: the pending value at its press. `None` between
    /// drags. The value itself lives in [`session`](Self::session); this only accumulates
    /// the viewport's per-drag transform onto the session's absolute delta.
    drag_start: Option<[f64; 3]>,
    /// The running **rotate** drag's baseline: the pending step's angle at its press. A
    /// ring reports an absolute sweep from its own press, so each tick re-applies it on
    /// top of this baseline instead of compounding into the session. `None` between drags.
    rotation_start: Option<f64>,
    /// The live transform session, when a Move drag has opened one.
    ///
    /// This is the uncommitted value: the datum the gesture started from, the accumulated
    /// translation, and the matrix the item would be drawn with. The Δ fields are a rounded
    /// **view** of it and write parsed values back; a drag updates it from the exact
    /// viewport transform. The shell owns it because the commit and the eventual ghost
    /// tape both belong to the session, not to the form — and because a second window
    /// must not start a second session on the same object.
    ///
    /// It is `None` until a Move pill opens or a drag begins on an item the shell has a
    /// stage for: a session with no datum would have to invent one (see
    /// `TransformSession::begin`).
    session: Option<TransformSession>,
    /// A released manipulator's commit, held until `✓` applies it or `✗` discards it.
    ///
    /// A manipulator drag previews a change (a push/pull distance, a fillet radius) and
    /// the release decides the value; it does **not** write it. The commit waits here so
    /// the document sees exactly one transaction, spent by the same finish pair the Move
    /// form uses. The manipulator keeps its ghost at the pending value meanwhile. `None`
    /// at rest.
    pending_interaction: Option<InteractionCommit>,
    /// The docked numeric row for the armed manipulator, when it publishes one.
    ///
    /// It mirrors the same pending value a drag produces (see
    /// [`manipulator_form`](crate::shell::manipulator_form)), so a distance or a radius can
    /// be typed instead of dragged. `None` when the hand hosts no numeric manipulator.
    manipulator_form: Option<manipulator_form::ManipulatorForm>,
    /// Kernel-backed value ranges for the armed manipulator, by
    /// `(object, element, manipulator)`.
    ///
    /// The stage gives a conservative range on its own; this is the document half's
    /// answer, which can be the value that actually fails. `None` is cached too — "asked,
    /// and it had no opinion" — so a probe runs once per arming rather than per frame. The
    /// map is cleared when the shape changes.
    probe_cache: HashMap<(String, String, String), Option<crate::types::ManipulatorProbe>>,
    /// The key a probe is owed for. `Some` between the request and the answer.
    probe_pending: Option<(String, String, String)>,
    /// The live `Offset Workplane…` session (W2), if its floating HUD is open.
    ///
    /// A workplane offset is **transient viewport state** with no document object and
    /// no undo step, and the session lives exactly as long as its HUD. It is owned per
    /// window: two shells cannot share a stem, its base or its live drag.
    workplane_session: Option<WorkplaneSession>,
    /// The floating HUD's last painted rect (window coordinates). It is the hit-test
    /// for "is the pointer over the HUD" and supplies the real size for clamping.
    hud_rect: Option<Bounds<Pixels>>,
    /// The floating HUD's frozen origin. Set while the pointer is over the HUD or a
    /// field is focused, so typing a large Δ never slides the inputs out from under
    /// the cursor. Cleared when both conditions lapse.
    hud_lock: Option<Point<Pixels>>,
    /// The Dev Tools second window, if one has been opened. The window owns no model:
    /// its view reads this `Shell` entity. A closed window leaves the handle stale
    /// until the next toggle notices and reopens.
    // The browser host has one window, so it shows the panels inline instead.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    dev_tools: Option<WindowHandle<DevTools>>,
    /// Which Dev Tools panel is expanded. The window's column cannot hold every
    /// pane, so the inactive ones collapse to their headers (see
    /// [`ferrocad_widgets::accordion`]); this outlives a closed and reopened window.
    dev_accordion: AccordionState,
    /// The Dev Tools panes' scroll positions. gpui reserves scrollbar space but
    /// paints no scrollbar, so the widget needs a tracked handle to size and place
    /// its thumb; owning them here keeps a pane's position across repaints and a
    /// closed/reopened window.
    dev_scroll: DevScroll,
    /// Whether the inspector/properties/console are shown **beside the canvas** instead
    /// of in the second Dev Tools window. Only a host with one window (the browser)
    /// compiles this in; see [`Shell::dev_tools_open`].
    #[cfg(target_family = "wasm")]
    panels_open: bool,
    /// The viewport's event subscription (selection and interaction commits).
    _viewport_events: Option<Subscription>,
    /// The viewport's **notification** observation: a wheel zoom or an orbit moves the
    /// camera without emitting an event, and the facade's next `getCameraNode` must see
    /// the camera that gesture produced (not the one the last render published). The
    /// same effect mirrors an `Offset Workplane…` stem drag, whose tick also only
    /// notifies the viewport.
    _viewport_camera: Option<Subscription>,
    /// The document stage as last built, so a transient preview change can redraw
    /// without re-reading the tessellations from the kernel (S4.6).
    last_stage: Option<Stage>,
    /// The preview generation the drawn stage was built for.
    preview_generation: u64,
    _submit: Subscription,
}

/// An uncontrolled property field plus the value it was last seeded with.
struct PropInput {
    state: Entity<TextInput>,
    seeded: String,
    _submit: Subscription,
}

/// The `Offset Workplane…` session one window hosts (W2).
///
/// The stem is a viewport overlay and the floating HUD is a shell surface, so the
/// session is split: the shell owns the base and the field mirror, the stem owns the
/// gesture and writes its live total into `live`. Nothing here is process-wide, so a
/// second window opens its own session and neither can drive the other.
struct WorkplaneSession {
    /// The plane offset the session opened at; a cancelled session restores it.
    base: f64,
    /// The armed stem's live drag read (see `ferrocad_stage::WorkplaneLive`).
    live: WorkplaneLive,
    /// The session total last written into the HUD field. A tick that did not move
    /// the stem writes nothing, and a typed value is not overwritten by a stale one.
    field: Option<f64>,
}

/// One tracked scroll handle per Dev Tools pane.
///
/// `ScrollHandle` is a shared cell, so cloning it is cheap; the shell owns the set
/// only so each pane keeps its position across repaints and window reopens. The
/// settings card has its own handle because it is a separate surface over the same
/// property rows.
#[derive(Default)]
struct DevScroll {
    providers: ScrollHandle,
    gpu: ScrollHandle,
    commands: ScrollHandle,
    model: ScrollHandle,
    properties: ScrollHandle,
    settings: ScrollHandle,
}

/// What an anchored property-row overlay shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowPopupKind {
    /// The fixed colour palette (`kind == "color"`).
    Color,
    /// The log/linear range slider (a number with declared bounds).
    Slider,
    /// The choices of an enumeration (`kind == "enum"`).
    Choices,
}

/// A slider's declared range.
#[derive(Clone, Copy, Debug)]
struct RowRange {
    min: f64,
    max: f64,
}

/// The overlay a property row opens, anchored below the pointer.
///
/// It floats over the pane instead of pushing its rows down (the palette used to
/// expand inline). `window` gates rendering: the same rows are built for the
/// settings card and for the Dev Tools window, and the overlay belongs to the one
/// that was clicked.
struct RowPopup {
    key: String,
    label: String,
    kind: RowPopupKind,
    /// The row value when the popup opened (`#94a3b8`, `80`, `10 mm`).
    value: String,
    /// The slider's range; `None` for the palette.
    range: Option<RowRange>,
    /// The quantity unit (`mm`), for the slider's and dial's readout.
    unit: String,
    /// An enumeration's options, for the dropdown.
    choices: Vec<String>,
    /// When set, a pick edits this dialog field instead of `key`'s property.
    dialog_field: Option<usize>,
    /// The pointer position that opened it (window coordinates).
    anchor: Point<Pixels>,
    /// The slider track's last painted bounds.
    track: Option<Bounds<Pixels>>,
    /// The window that opened it.
    window: WindowId,
    /// The slider value while dragging (committed on release).
    draft: Option<f64>,
    dragging: bool,
}

/// A live vertical scrub from a property row's handle.
///
/// The overlay is not a `RowPopup`: the handle is dragged directly, the scale
/// appears while the button is held, and the release commits. The window root
/// forwards the moves (a drag leaves the 18 px handle immediately), and `window`
/// keeps the overlay in the window that started it.
struct ScrubDrag {
    /// The `<object>.<property>` key `commit_property` takes.
    key: String,
    label: String,
    unit: String,
    scrub: scrub::Scrub,
    /// The press position; the scale is anchored beside it.
    anchor: Point<Pixels>,
    window: WindowId,
}

/// The modeless settings card (A3/T5): a draggable 380 px panel over the canvas.
///
/// It shows one `Settings/<Feature>` node and is **independent of the document
/// selection**: opening settings must not deselect the object being edited (which
/// used to drop its gizmo), and selecting something else must not close the card.
/// It is dismissed explicitly — its `✕` or `Esc`.
struct SettingsCard {
    /// The synthetic settings node the card edits (`Settings/Gizmo`).
    node: String,
    /// The rows for `node`, re-read after every edit: the card cannot use
    /// `ShellModel::properties`, which follows the selection.
    rows: Vec<PropRow>,
    /// Window coordinates of the card's top-left corner.
    position: Point<Pixels>,
    /// Pointer and card origin when a drag starts.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
}

/// The open command palette (Ctrl+K): a query, a cursor into the filtered rows,
/// and the focus to hand back when it closes.
struct Palette {
    /// The focused search field.
    input: Entity<TextInput>,
    /// The live query, mirrored from the field's `ChangeEvent`.
    query: String,
    /// The cursor into the filtered rows (clamped at render and accept time).
    selected: usize,
    /// The focus that held the keyboard before the palette took it.
    previous_focus: Option<FocusHandle>,
    /// Drop the field's subscriptions with the palette.
    _change: Subscription,
    _submit: Subscription,
}

/// The open modal: the spec, the collected values, and its single-use token.
struct OpenDialog {
    token: String,
    spec: DialogSpec,
    /// One per field: text (text-like), flag (bool) or choice index (enum).
    states: Vec<ValueState>,
    /// The text input for a text-like field; `None` for a bool/enum row.
    inputs: Vec<Option<Entity<TextInput>>>,
    /// The first validation or callback error, shown inside the modal.
    error: Option<String>,
    /// Keep the per-field submit subscriptions alive for the dialog's lifetime.
    _submits: Vec<Subscription>,
    /// Keep the per-field change subscriptions alive: a live preview reads them.
    _changes: Vec<Subscription>,
}

/// What a wheel was opened for: a **context target**, not a selection change.
///
/// Opening a context menu must not mutate the document's selection; the target is
/// promoted only when the user chooses an object verb.
#[derive(Clone, Debug)]
struct WheelTarget {
    reference: SelectionRef,
    anchor: Option<SelectionAnchor>,
}

impl Shell {
    /// Boot the engine, create the sample document, and return the model the view is
    /// built from.
    ///
    /// The view itself is created with [`from_model`](Self::from_model) because
    /// entities (the console input) need an `App` context. The host installs its
    /// [`AppBackend`](crate::app::AppBackend) before calling this.
    pub fn boot(cx: &mut App) -> Result<Arc<Mutex<ShellModel>>, String> {
        // The host installs its composition and its prefs beside the backend (it chose
        // the halves, bundles and the set before the backend existed), so read them here
        // and hand them to the model.
        let composition = crate::app::composition(cx);
        let prefs = crate::app::prefs_report(cx);
        let model = match crate::app::with_backend_mut(cx, |backend| Self::boot_with(backend)) {
            Some(result) => result?,
            None => {
                return Err(
                    "no app backend installed (the host must call install_backend before boot)"
                        .to_string(),
                );
            }
        };
        if let Ok(mut model) = model.lock() {
            model.composition = composition;
            model.prefs = prefs;
        }
        Ok(model)
    }

    /// Boot against `backend` directly, with no `App`.
    ///
    /// [`boot`](Self::boot) reads the installed backend and forwards here. The
    /// `--check-init` path and the headless tests use this form: it proves the
    /// engine loads without creating a GPUI application (so it needs no display
    /// server and no GPU).
    pub fn boot_with(
        backend: &mut dyn crate::app::AppBackend,
    ) -> Result<Arc<Mutex<ShellModel>>, String> {
        let mut boot: Bootstrap = backend.bootstrap()?;
        backend.open_startup_document(&mut boot)?;
        let tree = backend.model_tree().unwrap_or_default();
        let mut console = vec![format!(
            "FerroCAD shell · FreeCAD {} · backend {}",
            boot.version, boot.backend
        )];
        match backend.hello() {
            Ok(line) => console.push(line),
            Err(e) => console.push(format!("engine: {e}")),
        }
        // Load workbenches best-effort: a broken one is reported, never fatal.
        let mut workbenches = WorkbenchReport::default();
        match backend.load_workbenches() {
            Ok(report) => {
                if !report.loaded.is_empty() {
                    console.push(format!(
                        "workbenches: loaded {} script(s)",
                        report.loaded.len()
                    ));
                }
                for error in &report.errors {
                    console.push(format!(
                        "workbench {} / {} failed (see stderr)",
                        error.workbench, error.script
                    ));
                    eprintln!(
                        "ferrocad: workbench {} {} failed:\n{}",
                        error.workbench, error.script, error.traceback
                    );
                }
                workbenches = report;
            }
            Err(e) => console.push(format!("workbench loader: {e}")),
        }
        let objects: usize = tree.iter().map(|d| d.objects.len()).sum();
        let samples = backend.samples().unwrap_or_default();
        let status = format!(
            "{objects} object{} · {}",
            if objects == 1 { "" } else { "s" },
            boot.document
        );
        // A fresh document starts with an empty selection snapshot: the process may
        // have booted before (tests), and stale names must not leak into `IsActive`.
        let _ = backend.set_selection(&[]);
        // The edition's appearance preset is materialised in the parameter store, but a
        // *stored* value is not a request: without this the first window would draw the
        // built-in Rust defaults and only pick up the preset after the user touched a
        // setting. Ask the backend to fold the preset and the user's values into one
        // request, then apply it exactly like a command's.
        let mut view = ViewState::default();
        match backend.appearance_view() {
            Ok(report) => {
                if let Some(request) = report.view.as_ref() {
                    if let Err(error) = view.apply(request) {
                        console.push(format!("appearance: {error}"));
                    }
                }
            }
            Err(error) => console.push(format!("appearance: {error}")),
        }
        let _ = backend.set_view_state(&view);
        let mut commands = backend.commands().unwrap_or_default();
        commands.extend(crate::shell::panels::samples::sample_commands(&samples));
        // The document's history is read once at boot; `refresh` keeps it current after
        // every edit.
        let (undo_label, undo_depth, redo_label) = tree
            .iter()
            .find(|document| document.active)
            .map(|document| {
                (
                    document.undo_names.first().cloned().unwrap_or_default(),
                    document.undo_names.len(),
                    document.redo_names.first().cloned().unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        Ok(Arc::new(Mutex::new(ShellModel {
            title: format!("FerroCAD — {}", boot.document),
            version: boot.version,
            backend: boot.backend,
            document: boot.document,
            tree,
            selected: None,
            selection: Vec::new(),
            properties: Vec::new(),
            commands,
            view,
            tool: None,
            gizmo_armed: false,
            console,
            status_kind: toast::classify(&status),
            status_revision: u64::from(!status.is_empty()),
            status_failure: None,
            undo_label,
            undo_depth,
            redo_label,
            status,
            composition: Composition::default(),
            prefs: crate::types::PrefsReport::default(),
            workbenches,
            samples,
        })))
    }

    /// Re-list the workbench commands after the host loaded mods.
    ///
    /// [`boot_with`](Self::boot_with) snapshots the command registry once, before a
    /// browser has fetched anything: a pack loaded after the first frame (B19) brings
    /// commands the palette, toolbar and global shortcuts have not seen. A host calls this
    /// once per batch, after [`note_mod_report`](Self::note_mod_report); it is also why
    /// the call repaints, so the new rows appear without waiting for the next unrelated
    /// event.
    pub fn refresh_after_mods(&mut self, cx: &mut Context<Self>) {
        self.refresh_commands(cx);
        // A pack fetched after the first frame registers its providers *after*
        // `enable_viewport` ran `bootstrap_providers`, so a persisted Coin grid would
        // be selected but never claim `grid_overlay`. Deliver the claims now.
        self.bootstrap_providers(cx);
        cx.notify();
    }

    /// Show `text` in the status bar, outside a command's own status.
    ///
    /// A host doing work the shell did not start — the browser fetching mods after the
    /// first frame (B19) — says so here rather than waiting for the next command.
    pub fn set_status(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.model.lock().unwrap().note_status(text);
        cx.notify();
    }

    /// Reconcile the transient status toast stack with the model's latest status.
    ///
    /// Called from the render that follows a status change: the model bump is the
    /// trigger, so no status writer has to know about the HUD. A new status appends a
    /// toast (or refreshes the newest one when it repeats), leaving the older messages
    /// visible. A confirmation schedules its own fade; a warning or error stays until it
    /// is dismissed, undone, or replaced by the next status.
    fn sync_toast(&mut self, cx: &mut Context<Self>) {
        let (revision, text, kind, document, depth, label, failure) = {
            let model = self.model.lock().unwrap();
            (
                model.status_revision,
                model.status.clone(),
                model.status_kind,
                model.document.clone(),
                model.undo_depth,
                model.undo_label.clone(),
                model.status_failure.clone(),
            )
        };
        let history = (depth, label);

        // A document replacement starts a new history: the old stack is not ours.
        let document_changed = document != self.toast_document;
        if document_changed {
            self.toast_document = document;
            self.status_toasts.clear();
            self.toast_undo_seen = history.clone();
            self.toast_pending = None;
        }

        if revision == self.toast_revision {
            // A status can land a frame before the refresh that records its
            // transaction. Keep the pending check alive across renders; the refresh may
            // arrive after the toast has already painted. A newer status replaces the
            // pending id, so a stale check cannot claim another action.
            if let Some(id) = self.toast_pending
                && history != self.toast_undo_seen
            {
                if advanced_history(&self.toast_undo_seen, &history)
                    && let Some(toast) = self
                        .status_toasts
                        .iter_mut()
                        .find(|toast| toast.id == id)
                {
                    toast.mark_history(history.0, history.1.clone());
                }
                self.toast_undo_seen = history;
                self.toast_pending = None;
            }
            return;
        }
        self.toast_revision = revision;
        if text.trim().is_empty() {
            return;
        }

        let now = web_time::Instant::now();
        // A successful action is the "next valid modelling action" that dismisses an
        // older solver alert; an error or a warning arriving later does not clear one.
        if kind == toast::StatusKind::Success {
            self.status_toasts.retain(|toast| !toast.kind.sticky());
        }
        // A repeated action ("Moved Box" twice) refreshes the newest pill instead of
        // stacking a duplicate. The new id retires the old timer at the same time.
        let index = if let Some(newest) = self
            .status_toasts
            .last_mut()
            .filter(|toast| toast.text == text && toast.kind == kind)
        {
            newest.id = revision;
            newest.shown_at = now;
            newest.failure = failure;
            self.status_toasts.len() - 1
        } else {
            self.status_toasts
                .push(toast::Toast::new(revision, text, kind, now).with_failure(failure));
            toast::trim_to_cap(&mut self.status_toasts, MAX_STATUS_TOASTS);
            self.status_toasts.len() - 1
        };

        // Undo belongs to the action that moved the history, not to every status. The
        // status usually lands after its refresh, so the comparison is immediate; when
        // it does not, the next render resolves it.
        if !document_changed && history != self.toast_undo_seen {
            if advanced_history(&self.toast_undo_seen, &history) {
                self.status_toasts[index].mark_history(history.0, history.1.clone());
            }
            self.toast_undo_seen = history;
            self.toast_pending = None;
        } else {
            self.toast_pending = Some(revision);
        }

        // Notify at each motion step; each pill computes its own opacity and slide from
        // `shown_at`, so this task only has to keep the frames coming. A warning or an
        // error animates in but never fades or clears itself.
        let sticky = kind.sticky();
        let id = revision;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |shell, cx| {
            for _ in 0..=toast::TOAST_ENTER_STEPS {
                let _ = shell.update(cx, |_shell, cx| cx.notify());
                executor
                    .timer(toast::TOAST_ENTER / toast::TOAST_ENTER_STEPS)
                    .await;
            }
            if sticky {
                return;
            }
            executor
                .timer(toast::TOAST_LIFE - toast::TOAST_ENTER)
                .await;
            for _ in 0..=toast::TOAST_FADE_STEPS {
                let _ = shell.update(cx, |_shell, cx| cx.notify());
                executor
                    .timer(toast::TOAST_FADE / toast::TOAST_FADE_STEPS)
                    .await;
            }
            let _ = shell.update(cx, |shell, cx| {
                if let Some(index) = shell.status_toasts.iter().position(|toast| toast.id == id) {
                    shell.status_toasts.remove(index);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Drop one toast (its ✕ or its inline Undo).
    pub(crate) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.status_toasts.iter().position(|toast| toast.id == id) {
            self.status_toasts.remove(index);
            cx.notify();
        }
    }


    /// Fold one fetched pack's report into the window (B19).
    ///
    /// `ShellModel.workbenches` is what the About card reads, so a pack loaded after
    /// boot has to land there or the card would keep saying "none loaded"; a failed
    /// script gets the same console line the boot path gives it. The commands are *not*
    /// re-listed here: a host fetches a batch and calls
    /// [`refresh_after_mods`](Self::refresh_after_mods) once at the end.
    pub fn note_mod_report(&mut self, report: &WorkbenchReport, cx: &mut Context<Self>) {
        {
            let mut model = self.model.lock().unwrap();
            model.workbenches.loaded.extend(report.loaded.iter().cloned());
            model
                .workbenches
                .errors
                .extend(report.errors.iter().cloned());
        }
        if !report.loaded.is_empty() {
            self.console_line(
                format!("mods: loaded {} script(s)", report.loaded.len()),
                cx,
            );
        }
        for error in &report.errors {
            self.console_line(
                format!(
                    "workbench {} / {} failed (see stderr)",
                    error.workbench, error.script
                ),
                cx,
            );
            // Two sinks on purpose: the desktop edition installs no `log` logger, so
            // `eprintln!` is where it sees the traceback; the browser's `eprintln!` goes
            // nowhere (no stderr on wasm) while `gpui::web_init` installs a `log` logger,
            // so `log::warn!` is where the page sees it.
            eprintln!(
                "ferrocad: workbench {} {} failed:\n{}",
                error.workbench, error.script, error.traceback
            );
            log::warn!(
                "ferrocad: workbench {} {} failed:\n{}",
                error.workbench,
                error.script,
                error.traceback
            );
        }
        cx.notify();
    }

    /// Build a shell around an existing model (the window and tests use this).
    pub fn from_model(model: Arc<Mutex<ShellModel>>, cx: &mut Context<Self>) -> Self {
        let transcript = transcript_of(&model);
        let shortcuts = global_shortcuts(&model.lock().unwrap().commands);
        // The boot status is not an action: do not toast it. Its history is the
        // baseline the first real action is compared against.
        let (toast_revision, toast_undo_seen, toast_document) = {
            let model = model.lock().unwrap();
            (
                model.status_revision,
                (model.undo_depth, model.undo_label.clone()),
                model.document.clone(),
            )
        };
        let console = cx.new(|cx| {
            let mut area = TextAreaState::new(cx);
            area.set_transcript(transcript, cx);
            area
        });
        let submit = cx.subscribe(
            &console,
            |this: &mut Shell, _emitter, event: &SubmitEvent, cx| {
                this.run(&event.text, cx);
            },
        );
        // The radial sidecar: one entity for the window's lifetime. It owns the
        // gesture and overlay; the shell maps its selection to a registry command.
        let wheel = cx.new(WheelMenu::new);
        let wheel_events = cx.subscribe(
            &wheel,
            |this: &mut Shell, _wheel, event: &WheelEvent, cx| match event {
                WheelEvent::Selected(id) => this.commit_wheel(id.as_ref(), cx),
                WheelEvent::Closed => {
                    this.wheel_target = None;
                    cx.notify();
                }
            },
        );
        Self {
            model,
            file_picker: default_file_picker(),
            console,
            viewport: None,
            prop_inputs: HashMap::new(),
            display: DisplaySync::new(),
            tree_document: None,
            contributions: Contributions::new(),
            shortcuts,
            active_tool: None,
            creation: CreationDock::default(),
            tool_field: None,
            pill_hold: None,
            pass_through: None,
            status_toasts: Vec::new(),
            toast_revision,
            toast_undo_seen,
            toast_pending: None,
            toast_document,
            dialog: None,
            dialog_focus: cx.focus_handle(),
            focus_dialog: false,
            pill: pill::PillState::resting(),
            move_hud: None,
            pill_focus_request: None,
            restore_viewport_focus: false,
            form_dialog: None,
            form_events: None,
            focus_form: false,
            form_result: None,
            palette: None,
            focus_palette: false,
            palette_restore_focus: None,
            root_focus: cx.focus_handle(),
            open_popover: None,
            popover_anchor: None,
            documents: DocumentsCardState::default(),
            samples_preview_saved: None,
            recent: Vec::new(),
            modify_peek: false,
            creation_peek: false,
            grid_summary: None,
            axis_summary: None,
            provider_features: None,
            gpu_preference: None,
            gpu_adapters: None,
            gpu_notice: None,
            gpu_notice_dismissed: false,
            settings_card: None,
            gizmo_mode: GizmoMode::Translate,
            loadout: Loadout::default(),
            workbench_hand: None,
            workbench_object: None,
            hover_arm: None,
            user_origin: None,
            row_popup: None,
            scrub: None,
            wheel,
            _wheel_events: wheel_events,
            wheel_target: None,
            last_pointer: None,
            drag_start: None,
            rotation_start: None,
            session: None,
            pending_interaction: None,
            manipulator_form: None,
            probe_cache: HashMap::new(),
            probe_pending: None,
            workplane_session: None,
            hud_rect: None,
            hud_lock: None,
            dev_tools: None,
            dev_accordion: AccordionState::with_open([
                dev_section::COMMANDS,
                dev_section::MODEL,
                dev_section::PROPERTIES,
            ]),
            dev_scroll: DevScroll::default(),
            #[cfg(target_family = "wasm")]
            // Closed by default: the browser opens the inspector column through
            // `Dev_ToggleTools` (Ctrl+Shift+D), like the desktop's Dev Tools window.
            panels_open: false,
            _viewport_events: None,
            _viewport_camera: None,
            last_stage: None,
            preview_generation: 0,
            _submit: submit,
        }
    }

    /// Set the edition's workbench contributions (its manipulators).
    ///
    /// Call once, before [`enable_viewport`](Self::enable_viewport). The base app
    /// contributes none, so it links no workbench.
    pub fn set_contributions(&mut self, contributions: Contributions) {
        self.contributions = contributions;
    }

    /// The console's focus handle, so the window can put the caret there at boot.
    pub fn console_focus_handle(&self, cx: &App) -> FocusHandle {
        self.console.read(cx).focus_handle(cx)
    }

    /// The main window root's focus handle, so boot can focus the shell (the console
    /// now lives in Dev Tools and is not in this window's element tree).
    pub fn root_focus_handle(&self) -> FocusHandle {
        self.root_focus.clone()
    }

    /// Every provider feature and its backends for the Dev Tools providers panel.
    /// Empty until the Dev Tools window is opened (or a switch refreshes it).
    pub(crate) fn provider_features(&self) -> &[crate::types::ProviderFeature] {
        self.provider_features.as_deref().unwrap_or(&[])
    }

    /// The persisted GPU setting, for the Dev Tools GPU panel's selected row.
    /// Empty until the window opens or a viewport is created.
    pub(crate) fn gpu_setting(&self) -> &str {
        self.gpu_preference.as_deref().unwrap_or("auto")
    }

    /// Every adapter the machine offers, for the Dev Tools GPU panel.
    /// Empty until the Dev Tools window has been opened once.
    pub(crate) fn gpu_adapters(&self) -> &[AdapterSummary] {
        self.gpu_adapters.as_deref().unwrap_or(&[])
    }

    /// Notice when the viewport fell back to the CPU image path.
    ///
    /// The presenter negotiates with the window's device on its first paint, so this
    /// polls each render until there is an answer; `Dismiss` keeps it quiet for the
    /// session. The card carries the copyable technical report.
    fn poll_gpu_notice(&mut self, cx: &mut Context<Self>) {
        if self.gpu_notice.is_some() || self.gpu_notice_dismissed {
            return;
        }
        let note = self
            .viewport
            .as_ref()
            .and_then(|viewport| viewport.read(cx).presenter_note());
        if let Some(note) = note {
            self.gpu_notice = Some(note);
            cx.notify();
        }
    }

    /// The adapter the viewport's own renderer runs on, if there is a viewport.
    ///
    /// Zero-copy presentation builds a separate renderer on the window's adapter;
    /// this reports the image-path renderer's adapter (see the panel's note).
    pub(crate) fn in_use_adapter(&self, cx: &App) -> Option<AdapterSummary> {
        #[cfg(target_family = "wasm")]
        {
            // The browser has no adapter list and no image-path renderer to ask: the
            // presenter owns the window's device, and the view is a placeholder.
            let _ = cx;
            None
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.viewport
                .as_ref()
                .map(|viewport| viewport.read(cx).view().adapter_info())
        }
    }

    /// Finish the active tool session from the active-action surface's **Finish**
    /// button and from the shell's `Enter` path.
    ///
    /// A Python-backed session commits through its own `doCommand` and ends through
    /// [`finish_tool`](Self::finish_tool). A native session ends through the
    /// viewport's `finish_tool`, which is the same operation `Enter` reaches when the
    /// viewport owns focus. Both the button and the key call this one handler, so they
    /// cannot drift. Returns whether a session was active.
    pub fn finish_active_tool(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .active_tool
            .as_deref()
            .is_some_and(|id| dispatch::script_tool_name(id).is_some())
        {
            return self.finish_tool(cx);
        }
        let had_tool = self.active_tool.is_some() || self.model.lock().unwrap().tool.is_some();
        if let Some(viewport) = self.viewport.clone() {
            let (status, commit) = viewport.update(cx, |viewport, cx| {
                let finished = viewport.finish_tool();
                if finished {
                    cx.notify();
                }
                (
                    viewport.take_tool_state(),
                    viewport.take_interaction_commit(),
                )
            });
            if let Some(status) = status {
                self.on_viewport_event(&ViewportEvent::ToolState(status), cx);
            }
            // A tool that produced geometry hands it over on finish; route it exactly
            // like a manipulator commit so the workbench creates it in one transaction.
            if let Some(commit) = commit {
                self.on_interaction(&commit, cx);
            }
        }
        self.active_tool = None;
        self.model.lock().unwrap().tool = None;
        // The hand is still equipped: its handles and form come back with its target.
        self.rearm_selection(cx);
        cx.notify();
        had_tool
    }

    /// The shell's global key path, shared by both windows.
    ///
    /// `cancel_dialog` is enabled when the event comes from the Dev Tools window: the
    /// modal lives in the main window, and `Esc` there must still reach it. The main
    /// window keeps the modal's own focused `Esc` handling.
    pub(crate) fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        cancel_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A rendered form dialog is modal like a command dialog or the palette:
        // Esc rejects it, Enter accepts it, and no registry accelerator (or Ctrl+K)
        // fires over it. Keys it does not own bubble without running a command.
        if self.form_dialog.is_some() {
            return match event.keystroke.key.as_str() {
                "escape" => {
                    self.reject_form(cx);
                    true
                }
                "enter" => {
                    self.accept_form(cx);
                    true
                }
                _ => false,
            };
        }
        // The palette is modal: Esc closes it before the popover, tool and card paths.
        if event.keystroke.key == "escape" && self.close_palette(cx) {
            return true;
        }
        if is_palette_shortcut(event) {
            self.toggle_palette(cx);
            return true;
        }
        // The radial menu closes before any popover: it is the most transient layer.
        if event.keystroke.key == "escape" && self.close_radial(cx) {
            return true;
        }
        // `Backspace` inside the wheel is "one ring out": a hierarchical menu needs a
        // way back that does not throw the whole gesture away.
        if event.keystroke.key == "backspace" && self.wheel_open(cx) {
            self.back_radial(cx);
            return true;
        }
        // The creation flyout is a **numbered list**: `1`–`8` pick that tool into its
        // pill, exactly as clicking the row does. The panel owns the digits while it is
        // open, so a number means the list here and a pill (`5`–`9`) otherwise.
        if !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Ok(row) = event.keystroke.key.parse::<usize>()
            && (1..=crate::chrome::CREATION_ROW_KEYS).contains(&row)
            && self.select_creation_row(row - 1, cx)
        {
            return true;
        }
        // A floating dialog does not own the keyboard once the pointer clicks the
        // canvas (the viewport focuses itself), so dismiss it here as well: `Esc` must
        // cancel from anywhere while the HUD is open. A panel that already handled the
        // key has cleared `dialog`, making this a no-op.
        if event.keystroke.key == "escape" && self.dialog.is_some() {
            self.cancel_dialog(cx);
            return true;
        }
        // Typing belongs to the editor that owns the keyboard. The settings card is
        // modeless and a Dev Tools pane (console, properties, tree) takes keys in its own
        // window, so neither may have a digit stolen to open the Move HUD or an `Enter`
        // stolen to finish a tool. Before this, typing a spacing in `Grid settings`
        // opened the Move HUD and the rest of the number went into `dx`.
        //
        // A focused Δ field is the same case: once `Tab` puts the caret in it, every
        // digit belongs to that field, not to the loadout. `handle_key` returning `true`
        // stops propagation, so without this check a typed `1` was eaten by the slot
        // hotkey and never reached the text input.
        //
        // A property row's field is a third case, and the one the single-window browser
        // shell exposed: natively the property editor lives in Dev Tools, whose body
        // takes the keys, but when the panels are docked in the main window the shell
        // root's handler runs first and would take every digit for a loadout slot.
        // `Shell::typing_focused` is that whole question in one place, because the
        // `Shift` peek asks it too.
        let field_focused = self.typing_focused(window, cx);
        // `=` flips the Move form between offsets and coordinates. It is not a number
        // character, so it works whether a field owns the keyboard or the canvas does —
        // but another surface with a text field (a modal, the settings card, the palette)
        // keeps its own `=`.
        if event.keystroke.key == "="
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && self.move_hud.is_some()
            && !self.modal_open()
            && self.settings_card.is_none()
            && !self.wheel.read(cx).is_open()
        {
            self.toggle_move_mode(window, cx);
            return true;
        }
        let editing = self.settings_card.is_some() || cancel_dialog || field_focused;
        // The armed tool's numeric strip (C2): `Tab` focuses a field, a digit starts one,
        // `Backspace` edits it, and the inner `Esc` gives the keyboard back to the canvas.
        // Only a tool that **publishes** fields takes these keys, so a two-click tool's own
        // digit shortcuts (the polygon's side count) are untouched.
        if !editing
            && !self.modal_open()
            && self.active_tool.is_some()
            && !self.wheel.read(cx).is_open()
            && self.has_tool_fields()
        {
            match event.keystroke.key.as_str() {
                "tab" => {
                    self.cycle_tool_field(event.keystroke.modifiers.shift, cx);
                    return true;
                }
                "escape" if self.tool_field.is_some() => {
                    self.clear_tool_field(cx);
                    return true;
                }
                "backspace" | "delete" if self.tool_field.is_some() => {
                    self.backspace_tool_field(cx);
                    return true;
                }
                _ => {
                    // The row's caret is the shell's own edit state (`tool_field`), not a
                    // focus handle: while it is in a box, every digit is that box's. A
                    // **resting** row hands the digits to the loadout, and only `-`/`.`
                    // (which name no slot) open the first field.
                    if !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                        && !event.keystroke.modifiers.platform
                        && let Some(Some(typed)) = escalation_key(event)
                        && (self.tool_field.is_some() || matches!(typed, '-' | '.'))
                        && self.type_into_tool_field(typed, cx)
                    {
                        return true;
                    }
                }
            }
        }
        // In the tree window, Enter switches to the document row that was last
        // clicked. A document is not a selectable object, so nothing else in this
        // handler owns the key there; the row's double click is the mouse twin.
        if cancel_dialog
            && event.keystroke.key == "enter"
            && !self.modal_open()
            && let Some(name) = self.tree_document.clone()
        {
            self.activate_document(&name, cx);
            return true;
        }
        // The Move HUD owns two keys while a field is **not** focused: `Enter` accepts
        // it and `Tab` opens a field on the remembered drag axis. Everything else — in
        // particular `1`–`4` and `Shift`+digit — belongs to the viewport and the loadout:
        // the fields are visible but resting, so a digit switches tools rather than
        // starting a number. Once a field has focus its own handlers take the digits and
        // `Enter`, and `Tab` bubbles to the HUD panel to cycle the next field.
        if !editing && self.move_pill_open() {
            match event.keystroke.key.as_str() {
                "enter" => {
                    self.commit_session(cx);
                    return true;
                }
                "tab" => {
                    self.cycle_move_focus(event.keystroke.modifiers.shift, window, cx);
                    return true;
                }
                _ => {
                    // The form is **open but out of focus**: the digits switch tools,
                    // exactly as they do with no form on screen. Only `-` and `.` — which
                    // name no slot — start a number in the remembered field; a value is
                    // otherwise typed after `Tab` or a click puts the caret in a field.
                    if let Some(Some(typed)) = escalation_key(event)
                        && matches!(typed, '-' | '.')
                        && self.type_into_move_field(typed, window, cx)
                    {
                        return true;
                    }
                }
            }
        }
        // The manipulator's numeric row owns the same keys as the Move form: `Tab` cycles
        // its fields, and while it is resting the digits stay with the loadout (`2`
        // equips Push/Pull even with the row visible), exactly as beside the Move form.
        if !editing && self.manipulator_form_open() {
            match event.keystroke.key.as_str() {
                "tab" => {
                    self.cycle_manipulator_focus(event.keystroke.modifiers.shift, window, cx);
                    return true;
                }
                _ => {
                    // Same resting rule as Move and the completion row: digits switch
                    // tools, and only `-`/`.` open the remembered field.
                    if let Some(Some(typed)) = escalation_key(event)
                        && matches!(typed, '-' | '.')
                        && self.type_into_manipulator_field(typed, window, cx)
                    {
                        return true;
                    }
                }
            }
        }
        // The held-key list owns the digits while it is open, exactly as a pill's flyout
        // does: `1`–`n` arm that tool of the live slot.
        if !editing
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Some(row) = event.keystroke.key.parse::<usize>().ok()
            && (1..=crate::chrome::CREATION_ROW_KEYS).contains(&row)
            && self.select_slot_tool_row(row - 1, cx)
        {
            return true;
        }
        // `Shift`+digit picks the tool **inside** the slot that owns the canvas — the
        // list the held key shows — instead of switching slots. It runs before the plain
        // slot keys, so `Shift`+`2` on Slot 1 is Rotate rather than Push/Pull. A digit
        // past the slot's own list is not ours and falls through.
        if !editing
            && !self.modal_open()
            && !self.wheel.read(cx).is_open()
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Some(row) = shifted_digit(event)
            && (1..=crate::chrome::CREATION_ROW_KEYS).contains(&row)
            && self.select_current_slot_tool(row - 1, cx)
        {
            return true;
        }
        // The loadout slots: `1`–`4` equip Move / Push-Pull / Fillet / Inspect. They sit
        // above the gizmo escalation below, so `2` on an armed triad equips the face
        // hand instead of seeding the Move HUD with 2. A focused Δ field consumes its
        // own digits first; the Move HUD's resting fields do not count as a modal.
        //
        // They are offered while a creation tool runs too: the press is the request to
        // take the canvas back, and `activate_loadout_slot` decides it — an unbegun tool
        // is ended (the switch is free), a begun one answers with its finish pair. A
        // tool with a numeric row eats digits first, above, so a value never becomes a
        // hand switch.
        if !editing
            && !self.modal_open()
            && !self.wheel.read(cx).is_open()
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Some(slot) = Slot::from_key(&event.keystroke.key)
        {
            self.activate_loadout_slot(slot, cx);
            return true;
        }
        // The Add hand's slots: `5`–`9` arm the pill at that position (`5` Sketch,
        // `6` Solid, `7` Surface, `8` Text, `9` Mesh — in strip order). They continue the
        // Modify hand's `1`–`4` rather than restarting beside them, so one digit space
        // addresses both hands: a press selects the pill and arms the tool it names, and a
        // press on the pill that already holds the armed tool **steps to the next tool in
        // that category** — the loadout's own idea of a slot with several tools behind it,
        // the same shape as Slot 1's `1` Move ⇄ Rotate. Nothing here opens the flyout; that
        // is the caret's and the wheel's. A tool that publishes fields takes its digits
        // before this path is reached.
        if !editing
            && !self.modal_open()
            && !self.wheel.read(cx).is_open()
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Some(index) = CREATION_KEYS
                .iter()
                .position(|key| *key == event.keystroke.key)
            && self.activate_creation_slot(index, cx)
        {
            return true;
        }
        // Space in the **tree** window toggles the selected object's `Visibility`
        // (the tree is a Dev Tools pane, so its key press has `cancel_dialog` set).
        // In the main window Space opens the object-verb wheel at the last pointer
        // position (or the window centre for a keyboard-only session); it is the
        // main window's gesture, so a Dev Tools key press does not open it off-screen.
        if event.keystroke.key == "space"
            && self.dialog.is_none()
            && self.palette.is_none()
            && self.settings_card.is_none()
            && self.active_tool.is_none()
        {
            if cancel_dialog {
                return self.toggle_visibility(cx);
            }
            return self.space_radial(window, cx);
        }
        // The Documents card's keyboard model: `↑`/`↓` move the selection and `Enter`
        // opens it. They run before the tool and manipulation paths because the card is
        // the active surface while it is up.
        if self.documents.open && (event.keystroke.key == "up" || event.keystroke.key == "down") {
            let delta = if event.keystroke.key == "up" { -1 } else { 1 };
            if self.move_card_selection(delta, cx) {
                return true;
            }
        }
        if event.keystroke.key == "enter" && self.documents.open && self.open_selected(cx) {
            return true;
        }
        // `Esc` on the dirty guard dismisses only the guard, leaving the draft and the
        // card selection intact (a cancellation, never a `FailureView`).
        if event.keystroke.key == "escape" && self.documents.pending_dirty_confirm.is_some() {
            self.cancel_dirty_guard(cx);
            return true;
        }
        if event.keystroke.key == "escape" && self.close_popover(cx) {
            return true;
        }
        if event.keystroke.key == "escape" {
            if cancel_dialog && self.dialog.is_some() {
                self.cancel_dialog(cx);
                return true;
            }
            if self.dialog.is_none() && self.active_tool.is_some() {
                self.cancel_tool(cx);
                return true;
            }
            // The settings card is modeless, so Esc is its normal dismissal.
            if self.dialog.is_none() && self.close_settings_card(cx) {
                return true;
            }
            // A released manipulator is the user's work as well, and nothing was written:
            // `Esc` is its rollback. The handle is re-armed at rest, so the ghost goes
            // back to where the drag started rather than staying at the pending value.
            if self.pending_interaction.is_some() {
                self.discard_pending_interaction(cx);
                return true;
            }
            // A pending move is the user's work: Esc is its **rollback**, and the form
            // stays (it belongs to the Move hand). A *clean* form does not swallow Esc:
            // the pivot and tool paths below still run.
            if self.move_hud.is_some() && self.move_is_pending(cx) {
                self.dismiss_move_hud(cx);
                return true;
            }
            // A session pivot is a pending re-pivot: Esc drops it and rebuilds the
            // triad at the object origin.
            if self.clear_user_origin(cx) {
                return true;
            }
            // A **clean** form is still a surface: the next `Esc` closes it instead of
            // waiting for the selection to change. A dirty form was rolled back above, so
            // this never spends a value.
            if self.move_hud.is_some() && !cancel_dialog {
                self.close_move_hud(cx);
                return true;
            }
            // At rest, Esc clears the selection: the form, the triad and the ruler go
            // with it. (A dirty move was rolled back above; a pivot was dropped first.)
            if !cancel_dialog
                && matches!(self.loadout.slot(), Slot::Move | Slot::Inspect)
                && !self
                    .session
                    .as_ref()
                    .is_some_and(TransformSession::is_dirty)
                && !self.model.lock().unwrap().selection.is_empty()
            {
                self.clear_selection(cx);
                return true;
            }
            // A pending transform is the user's work: Esc is its **rollback** — the
            // session is dropped and the preview with it, and nothing was ever written,
            // so no undo entry is spent. (`Esc` on a clean session falls through, so a
            // second press still clears the selection.)
            if self.session.is_some() {
                self.drop_session("move cancelled", cx);
                return true;
            }
        }
        // Enter applies a released manipulator's held commit. It is the same decision as
        // the in-context `✓`, and it runs before the Move session's because a held commit
        // has no move session to spend.
        if event.keystroke.key == "enter"
            && !editing
            && !self.modal_open()
            && self.pending_interaction.is_some()
        {
            self.commit_pending_interaction(cx);
            return true;
        }
        // Enter commits a pending transform as its own checkpoint. It runs before the
        // tool branch because a pending move outranks finishing a tool, and after the
        // modal checks so a dialog's Enter still accepts the dialog.
        if event.keystroke.key == "enter"
            && !editing
            && !self.modal_open()
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.is_dirty())
        {
            self.commit_session(cx);
            return true;
        }
        // Enter finishes the active tool session. A Python-backed tool commits
        // through its own `doCommand`; a native tool ends the same way the viewport's
        // own `Enter` path ends it. This is the handler the HUD's Finish button calls.
        if event.keystroke.key == "enter"
            && !editing
            && !self.modal_open()
            && self.active_tool.is_some()
        {
            self.finish_active_tool(cx);
            return true;
        }
        // Fast escalation (P3): while a TransformGizmo is armed, `Tab` or a numeric
        // key opens the floating Move HUD instead of traversing focus or typing into
        // whatever happened to be focused. It is seeded with the live drag delta
        // (zero when idle) and focuses the field for the armed handle. A modal keeps
        // its own keys, so `Tab` still cycles an open dialog's fields.
        if !editing
            && !self.modal_open()
            && self.model.lock().unwrap().gizmo_armed
            && let Some(typed) = escalation_key(event)
        {
            let seed = self.gizmo_seed(cx);
            if self.escalate_to_move_hud(seed, typed, window, cx) {
                return true;
            }
        }
        if let Some(id) = self.shortcut_for(event) {
            self.run_command(&id, cx);
            return true;
        }
        false
    }

    /// Toggle the selected object's visibility (the tree's `Space`).
    ///
    /// The backend owns what that means. Natively the write is one named transaction,
    /// so it is one undo step: `Visibility` is the object's own `App::PropertyBool`
    /// when it declares one, and an object that does not gets it added on the first
    /// toggle — the Part display hook reads `obj.Visibility`, so the toggle reaches the
    /// display path and `undo` restores it. The browser backend has no transaction
    /// engine; it flips the object's headless view state, which the stage rebuild
    /// reads.
    ///
    /// Returns whether an object was toggled (a `Settings/...` node or no
    /// selection is not).
    pub(super) fn toggle_visibility(&mut self, cx: &mut Context<Self>) -> bool {
        let object = match self.model.lock().unwrap().selected.clone() {
            Some(object) if !object.starts_with("Settings/") => object,
            _ => return false,
        };
        let (status, ok) = match crate::app::set_visibility(cx, &object, None) {
            Ok(outcome) if outcome.ok => {
                let verb = if outcome.visible { "show" } else { "hide" };
                (format!("{verb} {object}"), true)
            }
            Ok(outcome) if outcome.error.is_empty() => ("visibility failed".to_string(), false),
            Ok(outcome) => (format!("visibility: {}", outcome.error), false),
            Err(error) => (format!("visibility: {error}"), false),
        };
        if ok {
            self.refresh(cx);
            self.sync_stage(cx);
            self.rearm_selection(cx);
        }
        self.console_line(status.clone(), cx);
        self.model.lock().unwrap().note_status(status);
        cx.notify();
        ok
    }

    /// The persisted adapter choice, falling back to [`AdapterChoice::Auto`] with a
    /// console line when the stored value is malformed.
    ///
    /// A browser window has no adapter list to choose from (the presenter takes the
    /// window's own device), so this is native-only.
    ///
    /// The setting is read across the Python bridge (file-backed preferences); a
    /// parse failure is a result the user can see and fix, not a fatal error.
    #[cfg(not(target_family = "wasm"))]
    fn stored_gpu_choice(&mut self, cx: &mut Context<Self>) -> AdapterChoice {
        let value = match app::gpu_adapter(cx) {
            Ok(value) => value,
            Err(error) => {
                self.console_line(format!("viewport GPU: {error}; using auto"), cx);
                return AdapterChoice::Auto;
            }
        };
        // Keep the panel's selected row in step with the persisted value.
        self.gpu_preference = Some(value.clone());
        match AdapterChoice::parse(&value) {
            Ok(choice) => choice,
            Err(error) => {
                self.console_line(format!("viewport GPU: {error}; using auto"), cx);
                AdapterChoice::Auto
            }
        }
    }

    /// Create the 3D viewport, best-effort: it needs a GPU.
    ///
    /// Called by the app after `from_model` (not by `from_model` itself), so headless
    /// tests stay GPU-free and render the placeholder. If no adapter is available the
    /// pane keeps the placeholder too.
    ///
    /// In a browser window there is no adapter to ask before a paint, so the element is
    /// built with a size-only view and the presenter creates the renderer on the
    /// window's own device during the first paint; the element still exists even if
    /// that negotiation later fails, so the pane shows the canvas with its header.
    ///
    /// The adapter comes from the persisted setting (`Adapters` panel); a malformed
    /// value falls back to **Auto** with a console line. The window compositor keeps
    /// its own adapter, so a forced choice only reaches the image path.
    ///
    /// The scene is built the workbench way — a `from pivy import coin` script
    /// extracted into a [`ferrocad_inventor::Scene`] ([`crate::app::inventor_scene`]) —
    /// falling back to the Rust sample if the interpreter is unavailable.
    pub fn enable_viewport(&mut self, cx: &mut Context<Self>) {
        // A bootstrap size only: `InventorViewport` resizes the render target and the
        // camera to its element's physical size on the first frame (see `sync_size`).
        const SIZE: [u32; 2] = [640, 480];
        // The browser has no adapter to create before a paint (`block_on` does not
        // return on wasm), so the element starts with a size-only view and the real
        // renderer is created by the zero-copy presenter on the first paint, from the
        // window's own device. Natively the element owns its renderer, as always.
        #[cfg(target_family = "wasm")]
        let renderer = crate::runtime::render_view::DeferredView::new(SIZE);
        #[cfg(not(target_family = "wasm"))]
        let renderer = {
            let choice = self.stored_gpu_choice(cx);
            match WgpuRenderer::new_with_choice(SIZE, &choice) {
                Ok(renderer) => renderer,
                Err(error) => {
                    // Auto keeps the old silent "no GPU" path; an explicit choice that
                    // cannot be satisfied is worth reporting.
                    if choice != AdapterChoice::Auto {
                        self.console_line(format!("viewport GPU: {error}"), cx);
                    }
                    return;
                }
            }
        };
        let camera = scene::sample_camera(Viewport::new(SIZE, 1.0));

        // The document's own shapes, when a display workbench is linked. An edition
        // without one (the base app has no kernel) keeps its `pivy.coin` placeholder;
        // an edition that draws the document shows an empty stage as an empty view.
        let stage = match self.build_stage(cx) {
            Ok(stage) if !stage.is_empty() => Some(stage),
            Ok(_) => None,
            Err(error) => {
                self.console_line(format!("stage: {error}"), cx);
                None
            }
        };
        let scene = if stage.is_some() {
            Scene::default()
        } else {
            app::inventor_scene(cx).unwrap_or_else(|_| scene::sample_scene())
        };
        let navicube = ferrocad_viewport::NaviCube::new(camera.viewport);
        let mut viewport = InventorViewport::new(renderer, camera, scene)
            .with_listener(Box::new(scene::HoverHighlight::default()))
            .with_listener(crate::app::event_listener(cx))
            .with_navicube(navicube);
        // Whether the *document* is empty, as opposed to the stage. An edition without a
        // display provider also yields an empty stage, but it shows its own scene at its
        // own scale, so re-framing it would shrink that scene; only a document with no
        // objects is the "empty" case the working-scale frame is for.
        let document_empty = active_document_is_empty(&self.model.lock().unwrap().tree);
        if let Some(stage) = stage {
            viewport.set_stage(self.stage_with_previews(&stage));
            // A document's scene is usually not the sample camera's scale: frame it once
            // so the viewport does not open from inside the model.
            viewport.frame_stage();
            self.last_stage = Some(stage);
            self.preview_generation = crate::stage_view::preview_generation();
        } else if document_empty {
            // An **empty** document has nothing for `frame_stage` to frame, so it would
            // keep the startup camera's distance — the demo cube's scale, which resolves
            // the adaptive grid to tenths of a millimetre and opens a 40 mm cage around
            // the eye. Open at a working scale instead.
            viewport.frame_empty_document();
            // Keep an (empty) document stage so a transient preview — the Samples
            // wireframe — has something to merge beside before the first edit.
            self.last_stage = Some(ferrocad_stage::Stage::default());
        }
        // G5: overlays registered through `FerroCADGui.addOverlay` before the viewport
        // existed are pulled in now, once the scene they merge beside is built. The
        // provider role travels with each scene: the grid one is replayed on the
        // hovered face's candidate plane.
        if crate::stage_view::overlays_dirty() {
            let overlays = crate::stage_view::overlay_scenes_tagged();
            viewport.set_overlays_tagged(overlays);
        }
        // The view state is the source of truth: a grid toggled before the viewport
        // existed is applied now, with its steps.
        //
        // G2: the skin is supplied by the active provider through the registry, not
        // shipped by the app. Fetch it before boxing the viewport; the viewport itself
        // stays GPU- and source-agnostic.
        let gizmo_skin = self.active_gizmo_skin(cx);
        {
            let state = self.model.lock().unwrap().view.clone();
            viewport.set_grid(state.grid);
            // The scene look is session state too: a preset chosen before the viewport
            // existed comes back with it.
            viewport.set_scene_style(state.scene);
            // The whole style is the source of truth (the boolean alias is folded into
            // `axis.enabled` before it reaches the state).
            viewport.set_axis_style(state.axis.clone());
            viewport.set_grid_steps(state.grid_minor, state.grid_major);
            viewport.set_grid_adaptive(state.grid_adaptive);
            viewport.set_grid_stroke(
                state.grid_minor_style,
                state.grid_major_width,
                state.grid_minor_width,
            );
            viewport.set_grid_radius(state.grid_radius);
            viewport.set_grid_overlay(state.grid_overlay);
            // The gizmo style is host policy too: a gizmo disabled or restyled before
            // the viewport existed is applied now, and stays applied to selections
            // armed later.
            viewport.set_gizmo_style(state.gizmo.clone());
            viewport.set_gizmo_skin(gizmo_skin);
        }
        // A tool started before the viewport existed (a script, a command while no
        // GPU was available) is applied now that there is one. A Python-backed
        // tool gets a fresh bridge: the session state lives in Python, so the
        // object is stateless between frames.
        if let Some(id) = self.active_tool.clone() {
            match self.tool_for(cx, &id) {
                Ok(tool) => viewport.set_tool(Some(tool)),
                Err(error) => self.console_line(error, cx),
            }
        }
        if let Some(error) = viewport.take_shader_error() {
            self.console_line(format!("shader: {error}"), cx);
        }
        // The presenter is always safe to install: it falls back to the image path
        // when the window's device cannot be shared.
        let viewport = match crate::zero_copy_presenter() {
            Some(presenter) => viewport.with_presenter(presenter),
            None => viewport,
        };
        let viewport = cx.new(move |_cx| viewport);
        let events = cx.subscribe(&viewport, |this, _viewport, event: &ViewportEvent, cx| {
            this.on_viewport_event(event, cx)
        });
        // Every camera change the viewport makes outside an event (a wheel notch, a
        // middle-button orbit, the navigation cube, a keyboard view preset) notifies the
        // entity but reports nothing, so the camera the facade answers with would stay
        // at the last render's. Observing the notification republishes it in the same
        // effect cycle as the gesture. The render path (`publish_view`) still covers
        // the animation-driven moves (inertia, a snap that settles between frames).
        let camera = cx.observe(&viewport, |this, _viewport, cx| {
            this.publish_camera(cx);
            // An `Offset Workplane…` stem drag changes the plane and notifies the
            // viewport each tick, but a manipulator has no preview event stream; the
            // session's live read is how that tick reaches the HUD's field.
            this.sync_workplane_drag(cx);
            // The pointer's hover target is what hover-to-arm materialises a triad for
            // (U5); the viewport notifies on every hover change, and a hover report is
            // not an event of its own.
            this.sync_hover_arm(cx);
            // The Inspect hand has no handles, so its target is the stage's selection
            // highlight: the hovered scope, or the latched selection when away.
            this.sync_inspect_highlight(cx);
        });
        self.viewport = Some(viewport);
        self._viewport_events = Some(events);
        self._viewport_camera = Some(camera);
        // The picker starts from the filter the shell already holds (Body on boot), and
        // follows it from here.
        self.sync_pick_scope(cx);
        self.bootstrap_providers(cx);
    }

    /// Deliver the declared providers' `view` claims once a viewport exists.
    ///
    /// A provider's `activate` runs on a document activation **inside Python**, and the
    /// `{"view": …}` request it returns never reaches the shell. A persisted Coin grid
    /// was therefore selected in the popover but never claimed `grid_overlay`: the native
    /// grid kept drawing underneath it, and the overlay was never pulled. Re-reading
    /// through `refreshProviders` delivers the same claim without switching providers;
    /// it is idempotent, so a later switch or toggle supersedes it.
    fn bootstrap_providers(&mut self, cx: &mut Context<Self>) {
        for feature in crate::app::provider_features(cx).unwrap_or_default() {
            if !feature.providers.iter().any(|provider| provider.active) {
                continue;
            }
            match crate::app::refresh_providers(cx, &feature.feature) {
                Ok(outcome) => {
                    if let Some(request) = outcome.view.as_ref() {
                        if let Err(error) = self.apply_view(request, cx) {
                            self.console_line(format!("{}: {error}", feature.feature), cx);
                        }
                    }
                }
                Err(error) => {
                    self.console_line(format!("{}: {error}", feature.feature), cx);
                }
            }
        }
    }

    /// Append a line to the console transcript.
    fn console_line(&mut self, line: String, cx: &mut Context<Self>) {
        self.model.lock().unwrap().console.push(line);
        let transcript = transcript_of(&self.model);
        self.console
            .update(cx, |area, cx| area.set_transcript(transcript, cx));
    }

    /// Apply a failure card's `ReduceRadius` recovery: write the radius the edge
    /// survives and rebuild.
    pub(crate) fn apply_reduce_radius(&mut self, object: &str, max: f64, cx: &mut Context<Self>) {
        let text = format!("{max}");
        let status = match crate::app::set_property(cx, object, "Radius", &text) {
            Ok(result) if result.ok => {
                self.after_document_edit(cx);
                format!("{object}.Radius = {max:.3}")
            }
            Ok(result) => result.error,
            Err(error) => format!("radius: {error}"),
        };
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// Copy a kernel failure's record for a bug report.
    ///
    /// Only a `Kernel` failure offers this; a domain failure must never look like a
    /// bug, so the action is refused here as well as absent from the card.
    pub(crate) fn report_failure(
        &mut self,
        failure: &crate::types::FailureView,
        cx: &mut Context<Self>,
    ) {
        if !failure.offers_report() {
            return;
        }
        let report = failure.report();
        cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
        self.console_line(format!("failure report: {report}"), cx);
        self.model
            .lock()
            .unwrap()
            .note_status("failure report copied to the clipboard");
        cx.notify();
    }

    /// Run a console snippet, refresh the tree (the model may have changed), and
    /// rebuild the transcript so the console text area shows the result and a
    /// fresh prompt.
    fn run(&mut self, code: &str, cx: &mut Context<Self>) {
        let result = crate::app::evaluate(cx, code);
        {
            let mut m = self.model.lock().unwrap();
            m.console.push(format!(">>> {code}"));
            match result {
                Ok(r) => {
                    if !r.output.is_empty() {
                        m.console.push(r.output);
                    }
                    m.note_status(if r.ok {
                        "ok".to_string()
                    } else {
                        "console error".to_string()
                    });
                }
                Err(e) => m.console.push(format!("error: {e}")),
            }
        }
        // A console line can add objects or change values; re-read the model.
        self.refresh(cx);
        // A console line is how a script selects (`Gui.Selection.addSelection`); the
        // facade queued those writes, and they are applied to the shell's selection
        // now — a console-driven selection therefore arms the same manipulators a
        // click does.
        self.drain_selection_requests(cx);
        self.sync_stage(cx);
        self.rearm_selection(cx);
        let transcript = transcript_of(&self.model);
        self.console
            .update(cx, |area, cx| area.set_transcript(transcript, cx));
        cx.notify();
    }

    fn snapshot(&self) -> ShellModel {
        self.model.lock().unwrap().clone()
    }
}

/// The copyable technical report behind the software-rendering notice.
///
/// Plain text on purpose: the user pastes it into a bug report or a chat. It names
/// the transport, the reason the presenter rejected the window device, what the
/// fallback costs, and the two settings that usually fix it.
pub(crate) fn gpu_notice_details(note: &str) -> String {
    format!(
        "FerroCAD — the viewport is presenting through the image path.\n\
         Hardware acceleration is unavailable for this window.\n\
         \n\
         Reason:\n\
         {note}\n\
         \n\
         What this means:\n\
         Every frame is rendered offscreen at the viewport's physical size, copied back\n\
         to the CPU as a full RGBA image, colour-swapped and uploaded for the window\n\
         renderer to composite. That is why the window is slow and one core stays busy\n\
         while it paints.\n\
         \n\
         How to fix it:\n\
         The zero-copy presenter exports a dma-buf from the window's wgpu device, so that\n\
         device must be Vulkan. On a hybrid laptop the window renderer has to run on the\n\
         display GPU's Vulkan adapter. Restricting the Vulkan loader to one ICD (for\n\
         example VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/nvidia_icd.json) hides the\n\
         display GPU's driver and forces the GL fallback; leave VK_ICD_FILENAMES unset\n\
         for the windowed app (the offscreen capture tools still need it).\n\
         ZED_DEVICE_ID=<pci device id> pins GPUI's window GPU when several adapters are\n\
         present.\n"
    )
}

/// The software-rendering notice: a dismissible card with a copy action.
fn gpu_notice_banner(note: String, cx: &mut Context<Shell>) -> AnyElement {
    let details = gpu_notice_details(&note);
    div()
        .id("gpu-notice")
        .debug_selector(|| "gpu-notice".to_string())
        .absolute()
        .bottom_2()
        .left_2()
        .max_w(px(460.))
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(0x8a6a2a))
        .text_xs()
        .text_color(rgb(FG))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Software rendering"),
                )
                .child(
                    div()
                        .id("gpu-notice-dismiss")
                        .cursor_pointer()
                        .px_1()
                        .rounded_sm()
                        .hover(|style| style.bg(rgb(PANEL_ALT)))
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.gpu_notice = None;
                            this.gpu_notice_dismissed = true;
                            cx.notify();
                        }))
                        .child("Dismiss"),
                ),
        )
        .child(div().text_color(rgb(MUTED)).child(
            "Hardware acceleration is unavailable; frames are read back and \
                 composited on the CPU.",
        ))
        .child(
            div()
                .id("gpu-notice-copy")
                .mt_1()
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(rgb(PANEL_ALT))
                .hover(|style| style.bg(rgb(ACCENT)))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(details.clone()));
                    this.model
                        .lock()
                        .unwrap()
                        .note_status("viewport diagnostics copied to the clipboard");
                    cx.notify();
                }))
                .child("Copy details"),
        )
        .into_any_element()
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timing = timing::start();
        // A capture tool or inspector waits for this to advance to know the frame an
        // action caused has been drawn (see `inspect::revision`).
        crate::inspect::bump_revision();
        // A capture tool or inspector reads the selector rectangles and projected handles
        // from a file; no-op unless `FERROCAD_INSPECT_OUT` is set.
        #[cfg(not(target_family = "wasm"))]
        self.publish_inspect(cx);
        // A status change anywhere in the shell bumps the model's revision; this is the
        // one place that turns it into the transient pill (and schedules its fade).
        self.sync_toast(cx);
        // A script's transient previews (S4.6) change without a document edit; the
        // generation check is a mutex read, and only a real change rebuilds the stage.
        self.sync_previews(cx);
        self.poll_gpu_notice(cx);
        // The armed manipulator decides whether the numeric row exists; the viewport owns
        // that set, so the row is reconciled here, where it is also painted.
        self.ensure_manipulator_form(cx);
        self.sync_manipulator_form(window, cx);
        // The kernel's range, if the document half has one: a cache hit applies here, a
        // miss schedules the probe for after this paint.
        self.sync_manipulator_probe(cx);
        let model = self.snapshot();
        // The hover report is a transient HUD now that the status strip is gone; read it
        // before the canvas so the overlay can paint it.
        let hover = self.hover_line(cx);
        // The app menu shows the window's real state; the registry cannot know it.
        let dev_tools_open = self.dev_tools_open(cx);
        // Everything above take the model's lock and sync state; everything below is
        // element building. They are the two halves `layout` cannot separate (see
        // `timing`).
        let timing_prep = timing::mark(timing);

        // A palette that closed hands the keyboard back before a dialog it may have
        // opened takes it (that run is deferred to the `focus_dialog` block below).
        if let Some(focus) = self.palette_restore_focus.take() {
            window.focus(&focus, cx);
        }
        // A dialog was opened outside a window context; focus its first field (or the
        // panel, when it has none) once rendered so typing starts immediately and
        // `Esc` still bubbles to the cancel path.
        if std::mem::take(&mut self.focus_dialog) {
            let first = self
                .dialog
                .as_ref()
                .and_then(|dialog| dialog.inputs.iter().flatten().next())
                .cloned();
            match first {
                Some(input) => {
                    let handle = input.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
                None => window.focus(&self.dialog_focus, cx),
            }
        }
        // A ruler tag was clicked: put the caret in the field it measures. Deferred
        // because the click arrives from a viewport event, before a window is available.
        if self.pill_focus_request.take().is_some() {
            self.focus_move_field(window, cx);
            if let Some(axis) = self.pill.focus() {
                self.select_move_field(axis, cx);
            }
        }
        // A finished Move HUD hands the keyboard back to the canvas, so the next digit
        // equips a loadout slot instead of landing in a hidden field.
        if std::mem::take(&mut self.restore_viewport_focus) {
            let target = self
                .viewport
                .as_ref()
                .and_then(|viewport| viewport.read(cx).focus_handle())
                .unwrap_or_else(|| self.root_focus.clone());
            window.focus(&target, cx);
        }
        // A form opens outside a window context too. Its own element is not
        // focusable, so the shell root takes the keyboard and routes Esc/Enter.
        if std::mem::take(&mut self.focus_form) {
            window.focus(&self.root_focus, cx);
        }
        // The palette was just opened (from either window): remember what held the
        // keyboard so closing can give it back, then move focus to the query field.
        // The palette lives in the main window, so a Ctrl+K pressed in Dev Tools
        // brings that window forward; otherwise the field would take focus while the
        // keystrokes kept going to the other window.
        if std::mem::take(&mut self.focus_palette) {
            let previous = window.focused(cx);
            if let Some(palette) = self.palette.as_mut() {
                palette.previous_focus = previous;
            }
            if let Some(palette) = self.palette.as_ref() {
                window.activate_window();
                let input = palette.input.read(cx).focus_handle(cx);
                window.focus(&input, cx);
            }
        }

        // The pane is the canvas now: the environment controls float over it as a
        // compact pill (see `chrome::viewport_header`) instead of taking a header row,
        // so the scene reaches the title bar.
        // The active plane is viewport state, so read it here rather than mirroring it
        // into the model: there is always a plane, and this cannot go stale.
        let workplane = self.viewport.as_ref().map(|viewport| {
            let active = viewport.read(cx).active_workplane();
            crate::chrome::WorkplaneBadge {
                label: active.display_label(),
                custom: !active.is_default(),
            }
        });
        let viewport = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(rgb(BG))
            .debug_selector(|| "main-viewport".to_string());
        // The armed tool's pill **adds a row** to the bottom-centre column (above the
        // create dock) instead of replacing the dock, so a session never hides the hand
        // that started it. The column is an overlay, so the canvas keeps its rectangle.
        let active_tool = model.tool.as_ref().filter(|tool| tool.is_active());
        // The canvas hosts the viewport, the floating control pill (top-left) and the
        // bottom-centre surface, which both have their own hitboxes so the scene still
        // receives pointer events around them.
        let mut canvas = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .debug_selector(|| "main-canvas".to_string())
            // The shell only triggers: a right-press arms the sidecar at the pointer,
            // and the move/release are forwarded so it can hover, flick or latch. The
            // sidecar owns the gesture state and its overlay. The viewport does not
            // consume right-clicks.
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                this.last_pointer = Some(event.position);
                this.hover_radial(event.position, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    if this.active_tool.is_none() && this.dialog.is_none() {
                        this.last_pointer = Some(event.position);
                        this.open_radial(event.position, cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    this.release_radial(event.position, cx);
                }),
            )
            .child(match &self.viewport {
                Some(viewport) => viewport.clone().into_any_element(),
                None => div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("viewport (no GPU)")
                    .into_any_element(),
            })
            .child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .child(crate::chrome::viewport_header(
                        &model,
                        self.grid_summary.as_ref(),
                        self.axis_summary.as_ref(),
                        workplane.as_ref(),
                        self.loadout,
                        self.open_popover.as_deref(),
                        self.popover_anchor,
                        cx,
                    )),
            )
            // The two hands share the bottom-left corner: the pending move's coordinates sit
            // directly above the row instead of floating over the handles, and the row grows
            // to the right — loadout first, then the create dock — so the pair reads as one
            // loadout and the armed tool's completion row sits directly above them.
            .child({
                let inspect_visible = self.loadout.slot().is_inspect()
                    && self.active_tool.is_none()
                    && !self.modal_open()
                    && !self.wheel.read(cx).is_open();
                // A tool that owns fields (`Create Box`, `Create Cage`) shows its
                // parameter row as soon as it is armed, so the size can be typed before
                // the corner is placed; a fieldless tool (a polyline) still waits for its
                // first click.
                let begun = active_tool.filter(|tool| {
                    crate::chrome::tool_has_begun(tool) || !tool.fields.is_empty()
                });
                let docked_dialog = self
                    .dialog
                    .as_ref()
                    .is_some_and(|dialog| dialog.spec.is_docked());
                div()
                    .absolute()
                    .bottom(px(12.))
                    .left(px(16.))
                    // A definite width, so the row can wrap when an edition registers more
                    // categories than the canvas has room for. The column paints nothing of
                    // its own, so this only bounds its children.
                    .right(px(16.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .child(move_fields_bar(self, cx))
                    .child(manipulator_fields_bar(self, cx))
                    .when(inspect_visible, |el| {
                        el.child(crate::chrome::inspect_bar(
                            self.loadout,
                            &model.selection,
                            cx,
                        ))
                    })
                    .when(begun.is_some(), |el| {
                        el.child(match begun {
                            Some(tool) => {
                                crate::chrome::tool_pill(tool, self.tool_field_edit(), cx)
                                    .into_any_element()
                            }
                            None => div().into_any_element(),
                        })
                    })
                    // A docked command dialog (the Edit Cage form) joins the same stack,
                    // directly above the pill bar, so its fields read as one control
                    // family with the tool fields rather than as a floating HUD.
                    .when(docked_dialog, |el| el.child(docked_dialog_row(self, cx)))
                    .child({
                        // One row, the loadout's own: the Modify hand's slots and then
                        // the Add hand's pills, which is what "the same digit space"
                        // means on screen. The row wraps only when an edition registers
                        // so many categories that it would leave the canvas.
                        //
                        // Both bars are told which hand is live, so exactly one of them
                        // paints an accent: the live hand, never a memory that happens to
                        // still name a tool.
                        let hand = self.active_hand();
                        let mut row = div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.));
                        row = row.child(crate::chrome::loadout_bar(
                            self.loadout,
                            self.gizmo_mode,
                            hand,
                            self.workbench_hand.is_some(),
                            // A pending move parks the bar: the hand cannot change until
                            // the user finishes it with `✗`/`✓`.
                            self.move_is_pending(cx),
                            self.popover_open("slot-tools"),
                            cx,
                        ));
                        if let Some(strip) = crate::chrome::create_dock(
                            &model.surfaces().creation,
                            &self.creation,
                            &model,
                            hand,
                            self.workbench_hand.is_some(),
                            self.move_is_pending(cx) || self.pending_interaction.is_some(),
                            self.pill_holding(),
                            cx,
                        ) {
                            row = row.child(strip);
                        }
                        row
                    })
            })
            // One overlay owns the bottom-right corner of the **viewport**, sixteen pixels
            // in from the right edge and clear of the bottom-left tool dock: the hover
            // report on top and the toast feed under it, the newest card nearest the
            // corner. Sharing a column is what keeps the two from covering each other now
            // that the cards no longer reserve a fixed width.
            .child(
                div()
                    .absolute()
                    .bottom(px(crate::chrome::TOAST_CORNER_BOTTOM))
                    .right(px(16.))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_2()
                    .when(!hover.trim().is_empty(), |corner| {
                        corner.child(crate::chrome::hover_hint(&hover))
                    })
                    .when(!self.status_toasts.is_empty(), |corner| {
                        corner.child(crate::chrome::status_toast_stack(
                            &self.status_toasts,
                            model.undo_depth,
                            &model.undo_label,
                            cx,
                        ))
                    }),
            )
            // The creation flyout is a canvas overlay like the wheel: the pills it hangs
            // from live in the bottom-left row now, and the panel is placed by the press.
            .child(if self.popover_open("slot-tools") {
                let slot = self.loadout.slot();
                crate::chrome::slot_tools_overlay(
                    self.slot_tool_labels(slot),
                    self.slot_tool_index(slot).unwrap_or(0),
                    self.popover_anchor,
                    cx,
                )
            } else if self.popover_open("create") {
                crate::chrome::creation_flyout_overlay(
                    &model,
                    &self.creation,
                    self.popover_anchor,
                    cx,
                )
                .unwrap_or_else(|| div().into_any_element())
            } else {
                div().into_any_element()
            })
            .child(self.wheel.clone().into_any_element());
        if let Some(note) = self.gpu_notice.clone() {
            canvas = canvas.child(gpu_notice_banner(note, cx));
        }
        let viewport = viewport.child(canvas);

        // The browser host has one window, so the inspector, property editor and console
        // sit beside the canvas there instead of in Dev Tools. The panels column is a
        // sibling of the viewport, not an overlay: it narrows the canvas and never takes
        // the pointer away from the scene beside it.
        let workspace = div().flex().flex_row().flex_1().min_h_0().child(viewport);
        #[cfg(target_family = "wasm")]
        let workspace = if self.panels_open {
            let panel = panels_sidebar(self, &model, window, cx);
            workspace.child(panel)
        } else {
            workspace
        };

        // The reset: the main window is the frame and the full-bleed viewport. Action
        // feedback is the transient toast over the canvas, not a permanent strip.
        let content = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .child(workspace);

        let body = div()
            .id("shell-root")
            .relative()
            .size_full()
            .debug_selector(|| "main-shell".to_string())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_key(event, false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            // The Add hand's peek: `Shift` down shows the equipped pill's flyout and `Shift`
            // up gives it back. It is a **modifier** transition rather than a key press
            // because the platform reports modifier keys through this event alone — a
            // Wayland session sends no key event at all for `Shift` itself. The peek does
            // not consume anything: the key still reaches the gizmo's plane drag and the
            // fields' capitals, which is why `peek_creation_flyout` stands down whenever
            // one of those owns the canvas.
            .on_modifiers_changed(cx.listener(
                |this, event: &ModifiersChangedEvent, window, cx| {
                    if event.modifiers.shift {
                        this.peek_slot_tools(window, cx);
                    } else {
                        this.end_slot_peek(cx);
                    }
                },
            ))
            // The settings card is dragged from its header, but the shell root sees
            // the moves so a fast drag does not stop at the card edge.
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                // The canvas records moves over the scene; the root also catches the
                // shell's own background, so `last_pointer` stays warm for a
                // keyboard-opened wheel. (Hover over the HUD is read from the
                // window's mouse position, which every element sees.)
                this.last_pointer = Some(event.position);
                this.drag_settings_card(event.position, event.pressed_button, cx);
                this.drag_scrub(event.position, event.pressed_button, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.end_settings_drag(cx);
                    this.end_scrub(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.end_scrub(cx);
                }),
            )
            .track_focus(&self.root_focus)
            .focusable()
            .child(content);
        // The form dialog draws its own full-window backdrop and occludes the
        // workspace. Only one modal is rendered at a time, so no second backdrop
        // can stack on it.
        let body = if let Some(dialog) = self.form_dialog.clone() {
            body.child(dialog)
        } else if self.dialog.is_some() {
            body.child(dialog_overlay(self, window, cx))
        } else if self.palette.is_some() {
            body.child(palette_overlay(self, &model, cx))
        } else if self.settings_card.is_some() {
            body.child(settings_card_view(self, window, cx))
        } else {
            body
        };
        // The Move form is not a modal: its coordinate row docks with the loadout, and
        // the in-context finish pair floats beside the gizmo while a move is pending.
        // A modal or the object wheel hides both rather than stacking; they come back
        // when that transient layer closes. A manipulator's finish pair is the same
        // control beside its dimension pill, and an armed tool's is the same pill beside
        // the shape it is drawing; the three cannot be live at once, so at most one pair
        // is drawn.
        let body = if self.modal_open() || self.wheel.read(cx).is_open() {
            body
        } else if self.move_hud.is_some() {
            body.child(move_finish_overlay(self, window, cx))
        } else if self.pending_interaction.is_some() {
            body.child(manipulator_finish_overlay(self, window, cx))
        } else if active_tool.is_some_and(crate::chrome::tool_has_begun) {
            body.child(tool_finish_overlay(self, window, cx))
        } else {
            body
        };
        // A row overlay (the colour palette, the slider or an enum dropdown) is
        // anchored at its click and can belong to the canvas, the settings card or a
        // dialog, so it is a root child rather than part of a pane. Its priority
        // keeps it above the card and the dialog HUD.
        let body = match row_popup_overlay(self, window, cx) {
            Some(overlay) => body.child(overlay),
            None => body,
        };
        // The scale of a handle being dragged in the settings card (the card can
        // live in this window).
        let body = match scrub_overlay(self, window) {
            Some(overlay) => body.child(overlay),
            None => body,
        };
        // The dirty-document guard: a `TOAST_BG` strip above the dock when a sample
        // `Open` would replace a draft with unsaved edits.
        let body = if self.documents.pending_dirty_confirm.is_some() {
            body.child(crate::chrome::dirty_guard_overlay(cx))
        } else {
            body
        };
        // The app menu lives in the window title bar, not the viewport header: it is
        // app-level chrome, and the title bar is the one place a native-looking app
        // menu belongs. The document actions (Undo/Redo/Save) sit beside the title,
        // because they act on the document it names. The Dev Tools window passes
        // neither group.
        let mut leading = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .debug_selector(|| "app-brand-icon".to_string())
                    .flex()
                    .items_center()
                    .child(ferrocad_widgets::brand::mark(18.0)),
            )
            .child(crate::chrome::app_menu(
                self.popover_open("app"),
                &model,
                dev_tools_open,
                cx,
            ));
        // Only an edition that registers samples shows the pill: the base app has
        // none, and its app menu already carries File > Open.
        if !model.samples.is_empty() {
            let session_hold = self.session_hold(cx);
            leading = leading.child(crate::chrome::samples_pill(
                self.popover_open("samples"),
                self.popover_anchor,
                &model.samples,
                self.documents.selected.as_ref(),
                &self.recent,
                session_hold,
                self.documents.launch_hold,
                cx,
            ));
        }
        // The browser installs the edition switcher; a desktop edition does not, so
        // its title bar shows the static edition name instead (and the base app,
        // whose composition names no edition, shows neither).
        if let Some(switcher) = crate::app::edition_switcher(cx) {
            leading = leading.child(crate::chrome::edition_switch(
                self.popover_open("edition"),
                &switcher,
                cx,
            ));
        } else if let Some(edition) = crate::chrome::edition_name(&model.composition.app) {
            leading = leading.child(crate::chrome::edition_label(edition));
        }
        let leading = leading.into_any_element();
        let document = crate::chrome::document_controls(
            &model,
            self.move_is_pending(cx) || self.pending_interaction.is_some(),
            cx,
        )
        .into_any_element();
        // Search is window-wide rather than document-specific, so it is centred between
        // the document group and the window buttons.
        let search = crate::chrome::search_pill(cx).into_any_element();
        let frame = window_frame_with_title_controls(
            window,
            model.title.clone(),
            Some(leading),
            Some(document),
            Some(search),
            body,
        );
        timing::finish(timing, timing_prep);
        frame
    }
}

#[cfg(test)]
mod tests;
