//! A scripted viewport tool over JSON, shared by every runtime that speaks it.
//!
//! The JS page and a wasm addon describe an interactive tool the same way — four entry
//! points, JSON in and out:
//!
//! ```text
//! tool(name)                    -> {"picksWorkplane": bool, "status": {...}}
//! toolEvent(name, request)      -> {"items": [...], "status": {...}, "completed": bool}
//! toolKey(name, key, ctrl)      -> bool
//! toolCommand(name, verb)       -> {"cancelled": bool, "items": [...], "status": {...}}
//! ```
//!
//! `request` is the pointer event:
//!
//! ```json
//! {"event": {"kind": "down", "x": 640, "y": 360, "button": "left",
//!            "world": [1, 2, 0], "normal": [0, 0, 1], "part": 6},
//!  "snap": {"point": [1, 2, 0], "kind": "grid", "local": [1, 2], "major": false}}
//! ```
//!
//! `snap` is `null` when the pointer resolved none. This module is the only place that
//! wire is turned into the stage's types: a script never sees `ShapeItem` or
//! `ToolStatus`, and a transient visual is built from a
//! [`Tessellation`](ferrocad_stage::Tessellation). A host supplies a [`ToolChannel`] —
//! the page for JS, the bundle for wasm — and [`JsonTool`] is the `Tool` the shell holds.
//!
//! **The script commits its own work.** A drawing tool calls the same doorway a command
//! does (the facade's `ferrocad.doc.create`, `Part` verbs, or `ferrocad.call` from a
//! bundle) from `toolCommand("finish")` — or from the event that completes it — so
//! [`Tool::finish`] returns nothing and the shell's scripted-tool path refreshes the
//! model afterwards, exactly as it does for a Python tool.

use ferrocad_stage::{
    DrawMode, MouseButton, PointerEvent, PointerKind, ShapeItem, Snap, SnapKind, Tessellation,
    Tool, ToolField, ToolStatus,
};
use serde::Deserialize;

/// What a host must answer for one scripted tool.
///
/// The channel captures the tool's name, so the generic wire below never has to know
/// whether the script addresses tools by name (JS: `toolEvent(name, …)`) or by module
/// (a wasm bundle: one tool per module).
pub trait ToolChannel {
    /// One pointer event: the request JSON in, the step JSON out.
    fn event(&self, request: &str) -> Result<String, String>;
    /// An editing key: whether the script consumed it.
    fn key(&self, key: &str, ctrl: bool) -> Result<bool, String>;
    /// A session verb (`cancel`/`finish`): the script's answer JSON.
    fn command(&self, verb: &str) -> Result<String, String>;
}

/// The first pick id a transient item gets when the script does not name one.
///
/// Above the declarative handles' id and clear of document entities, and never
/// selectable, so a preview can neither be picked nor mistaken for a body.
const TRANSIENT_ENTITY: u32 = 4_000_100;

/// One pointer event as the script receives it.
pub fn event_payload(event: &PointerEvent, snap: Option<Snap>) -> String {
    let kind = match event.kind {
        PointerKind::Move => "move",
        PointerKind::Down => "down",
        PointerKind::Up => "up",
    };
    let button = event.button.map(|button| match button {
        MouseButton::Left => "left",
        MouseButton::Middle => "middle",
        MouseButton::Right => "right",
    });
    let hit = event.hit.as_ref();
    serde_json::json!({
        "event": {
            "kind": kind,
            "x": event.position[0],
            "y": event.position[1],
            "button": button,
            "world": event.world(),
            "normal": hit.map(|hit| hit.normal),
            "part": hit.map(|hit| hit.part),
        },
        "snap": snap.map(|snap| serde_json::json!({
            "point": snap.point,
            "kind": snap_kind(snap.kind),
            "local": snap.local,
            "major": snap.major,
        })),
    })
    .to_string()
}

/// The wire name of a [`SnapKind`].
fn snap_kind(kind: SnapKind) -> &'static str {
    match kind {
        SnapKind::Point => "point",
        SnapKind::Grid => "grid",
        SnapKind::Vertex => "vertex",
        SnapKind::EdgeMid => "edge_mid",
        SnapKind::Centre => "centre",
        SnapKind::Origin => "origin",
        SnapKind::Plane => "plane",
    }
}

/// The wire name of a [`DrawMode`], and back.
fn draw_mode(name: &str) -> Result<DrawMode, String> {
    match name {
        "shaded" => Ok(DrawMode::Shaded),
        "wireframe" => Ok(DrawMode::Wireframe),
        "shaded_edges" | "shadedEdges" => Ok(DrawMode::ShadedWithEdges),
        other => Err(format!(
            "unknown draw mode {other:?} (shaded, wireframe, shaded_edges)"
        )),
    }
}

/// What the script answered when the tool was resolved.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Declaration {
    picks_workplane: bool,
    status: Option<StatusSpec>,
}

/// One pointer event's answer.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StepSpec {
    items: Vec<ItemSpec>,
    status: Option<StatusSpec>,
    completed: bool,
}

/// One transient visual.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ItemSpec {
    entity: Option<u32>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    triangles: Vec<u32>,
    edges: Vec<u32>,
    mode: Option<String>,
    color: Option<[f32; 4]>,
    edge_color: Option<[f32; 4]>,
}

impl ItemSpec {
    /// The item, with `index` keeping unnamed items' pick ids distinct.
    fn into_item(self, index: usize) -> Result<ShapeItem, String> {
        let mesh = Tessellation {
            positions: self.positions,
            normals: self.normals,
            triangles: self.triangles,
            edges: self.edges,
            ..Tessellation::default()
        };
        let entity = self.entity.unwrap_or(TRANSIENT_ENTITY + index as u32);
        let mut item = ShapeItem::from_tessellation_owned(entity, mesh)
            .with_selectable(false)
            .with_lit_surface();
        if let Some(mode) = self.mode.as_deref() {
            item.set_draw_mode(draw_mode(mode).map_err(|error| format!("item {index}: {error}"))?);
        }
        if let Some(color) = self.color {
            item.set_surface_color(color);
        }
        if let Some(color) = self.edge_color {
            item.set_edge_color(color);
        }
        Ok(item)
    }
}

/// The tool strip's state.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StatusSpec {
    id: String,
    label: String,
    /// `None` keeps the previous value (absent in a step), or means "active" in a
    /// declaration.
    active: Option<bool>,
    points: Option<usize>,
    hint: String,
    fields: Vec<FieldSpec>,
}

impl StatusSpec {
    fn into_status(self, name: &str, previous: Option<&ToolStatus>) -> ToolStatus {
        ToolStatus {
            id: if self.id.is_empty() {
                name.to_string()
            } else {
                self.id
            },
            label: self.label,
            active: self
                .active
                .or_else(|| previous.map(|status| status.active))
                .unwrap_or(true),
            points: self
                .points
                .or_else(|| previous.map(|status| status.points))
                .unwrap_or(0),
            hint: self.hint,
            fields: self.fields.into_iter().map(FieldSpec::into_field).collect(),
            mode: None,
            mode_switchable: false,
        }
    }
}

/// One editable strip field.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FieldSpec {
    id: String,
    label: String,
    value: String,
    unit: String,
    step: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
}

impl FieldSpec {
    fn into_field(self) -> ToolField {
        ToolField {
            id: self.id,
            label: self.label,
            value: self.value,
            unit: self.unit,
            step: self.step.unwrap_or(1.0),
            min: self.min,
            max: self.max,
        }
    }
}

/// A tool whose behaviour lives in a script, over JSON.
///
/// The stage calls [`Tool`] methods on the UI thread; each one is a synchronous call
/// into the script (a wasm call in the browser, a job on QuickJS's channel, a wasmi
/// entry call for a bundle). Only events cross that boundary: `items` and `status` are
/// cached from the last answer, so the viewport's per-frame read is a slice.
pub struct JsonTool<C: ToolChannel> {
    channel: C,
    name: String,
    picks_workplane: bool,
    items: Vec<ShapeItem>,
    status: ToolStatus,
    completed: bool,
}

impl<C: ToolChannel> JsonTool<C> {
    /// The tool a script declared for `name`, or the reason it cannot be built.
    pub fn new(channel: C, name: &str, declaration: &str) -> Result<Self, String> {
        let declaration: Declaration = if declaration.trim().is_empty() {
            Declaration::default()
        } else {
            serde_json::from_str(declaration)
                .map_err(|error| format!("tool {name}: {error}"))?
        };
        let status = declaration
            .status
            .unwrap_or_default()
            .into_status(name, None);
        Ok(Self {
            channel,
            name: name.to_string(),
            picks_workplane: declaration.picks_workplane,
            items: Vec::new(),
            status,
            completed: false,
        })
    }

    /// Take one answer from the script: the transient visuals, the strip and the
    /// completion flag.
    fn accept(&mut self, answer: &str) -> Result<(), String> {
        let StepSpec {
            items,
            status,
            completed,
        } = serde_json::from_str(answer)
            .map_err(|error| format!("tool {}: {error}", self.name))?;
        self.items = items
            .into_iter()
            .enumerate()
            .map(|(index, spec)| spec.into_item(index))
            .collect::<Result<_, _>>()?;
        if let Some(status) = status {
            self.status = status.into_status(&self.name, Some(&self.status));
        }
        self.completed = completed;
        Ok(())
    }
}

impl<C: ToolChannel> Tool for JsonTool<C> {
    fn on_event(&mut self, event: &PointerEvent, snap: Option<Snap>) {
        let payload = event_payload(event, snap);
        match self.channel.event(&payload) {
            Ok(answer) => {
                if let Err(error) = self.accept(&answer) {
                    log::error!("ferrocad script tool: {error}");
                }
            }
            Err(error) => log::debug!("ferrocad script tool: toolEvent: {error}"),
        }
    }

    fn items(&self) -> &[ShapeItem] {
        &self.items
    }

    fn status(&self) -> ToolStatus {
        self.status.clone()
    }

    fn completed(&self) -> bool {
        self.completed
    }

    fn picks_workplane(&self) -> bool {
        self.picks_workplane
    }

    /// An editing key the host did not consume. The script answers whether it took it.
    fn on_key(&mut self, key: &str, ctrl: bool) -> bool {
        match self.channel.key(key, ctrl) {
            Ok(consumed) => consumed,
            Err(error) => {
                log::debug!("ferrocad script tool: toolKey: {error}");
                false
            }
        }
    }

    /// Cancel the session. The script clears its visuals and answers `cancelled`; the
    /// shell also sends the `cancel` verb, so the script's handler must be idempotent —
    /// the same rule the Python bridge states.
    fn cancel(&mut self) -> bool {
        match self.channel.command("cancel") {
            Ok(answer) => {
                if let Err(error) = self.accept(&answer) {
                    log::debug!("ferrocad script tool: {error}");
                }
                command_flag(&answer, "cancelled")
            }
            Err(error) => {
                log::debug!("ferrocad script tool: toolCommand cancel: {error}");
                false
            }
        }
    }
}

/// Whether a command answer carries `key: true`.
fn command_flag(answer: &str, key: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(answer)
        .ok()
        .and_then(|value| value.get(key).and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}
