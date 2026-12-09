//! The shell's view models: the UI-ready payloads an [`AppBackend`](crate::app::AppBackend)
//! returns.
//!
//! They are deliberately plain data with `serde` derives. A backend that speaks
//! JSON (the native Python bridge) decodes straight into them; a backend written in
//! Rust (the browser host) constructs them directly. The shell never learns which.

use serde::{Deserialize, Serialize};

use ferrocad_types::{OperationFailure, Recovery};

/// Shell status returned by [`AppBackend::bootstrap`](crate::app::AppBackend::bootstrap).
#[derive(Debug, Clone, Deserialize)]
pub struct Bootstrap {
    pub version: String,
    pub backend: String,
    pub document: String,
}

/// One sample an edition offers in the shell's Samples popover.
///
/// The app script registers samples by id at import time; the shell reads this list
/// once at boot and asks the backend to build the selected one. Building (rather than
/// opening a file) is what keeps the loaded document copy-on-write.
///
/// `ops` and `size` are declared by the registration, not measured: the popover shows
/// them as the row's metadata and draws the preview wireframe from `size`, so selecting
/// a row costs no kernel work.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct SampleInfo {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// The number of operations the sample performs (`03 ops`).
    #[serde(default)]
    pub ops: u32,
    /// The sample's bounding box in millimetres (`20×20×20 mm`), used for the preview
    /// wireframe; all-zero means the registration declared no size.
    #[serde(default)]
    pub size: [f64; 3],
}

/// The document `open_document` loaded.
#[derive(Debug, Clone, Deserialize)]
pub struct OpenedDocument {
    pub document: String,
    #[serde(default)]
    pub objects: usize,
}

/// The outcome of loading workbench scripts: what loaded, and what raised.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WorkbenchReport {
    #[serde(default)]
    pub loaded: Vec<String>,
    #[serde(default)]
    pub errors: Vec<WorkbenchError>,
}

/// A workbench script that raised. Loading is best-effort: the shell reports
/// these instead of failing.
#[derive(Debug, Clone, Deserialize)]
pub struct WorkbenchError {
    pub workbench: String,
    pub script: String,
    #[serde(default)]
    pub traceback: String,
}

/// What the host composed for this run: the About card's inventory.
///
/// The shell cannot derive this from the backend — the halves and bundles are chosen by
/// the host before the backend exists — so the host installs it beside the backend (see
/// `ferrocad_shell_core::app::install_composition`). It answers "what am I running"
/// without the window having to re-scan anything.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Composition {
    /// The edition's name (`FerroCAD: Parametric`).
    pub app: String,
    /// Where it runs: `desktop` or `browser`.
    pub platform: String,
    /// The script halves that installed, by runtime id (`cpython`, `js`, …). Empty is
    /// the document half alone, which is what `plain` and a wasm-only mod set mean.
    pub runtimes: Vec<String>,
    /// The sandboxed bundles loaded beside them, by file name.
    pub addons: Vec<String>,
}

/// A document in the model tree.
#[derive(Debug, Clone, Deserialize)]
pub struct DocumentNode {
    pub name: String,
    pub label: String,
    /// Whether this is the application's active document.
    ///
    /// The shell follows it for the title, the save name and the pane refresh, so a
    /// backend that lists several documents marks exactly one. The synthetic
    /// `Settings` root is never a document and is never active.
    #[serde(default)]
    pub active: bool,
    pub objects: Vec<ObjectNode>,
    /// The document's undo transaction names, newest first (FreeCAD `UndoNames`).
    /// The shell reads the first for the Undo tooltip and the toast's inline Undo.
    #[serde(default)]
    pub undo_names: Vec<String>,
    /// The document's redo transaction names, newest first (FreeCAD `RedoNames`).
    #[serde(default)]
    pub redo_names: Vec<String>,
    /// Whether the document has unsaved edits (`FreeCAD.Document.Modified`). The shell
    /// uses it to mount the dirty guard before a sample replaces the draft.
    #[serde(default)]
    pub modified: bool,
}

/// An object inside a document.
#[derive(Debug, Clone, Deserialize)]
pub struct ObjectNode {
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub type_id: String,
}

/// One row of the property editor.
#[derive(Debug, Clone, Deserialize)]
pub struct PropRow {
    pub name: String,
    /// A display label for a generated row (a command button). Empty for a normal
    /// property, whose label is its name.
    #[serde(default)]
    pub label: String,
    #[serde(rename = "type")]
    pub type_id: String,
    pub value: String,
    pub status: String,
    /// Whether the editor can change this property.
    #[serde(default)]
    pub editable: bool,
    /// The command this row runs instead of editing a value (`Reset to edition
    /// defaults` on a settings card).
    #[serde(default)]
    pub command: Option<String>,
    /// The editor kind (`text`, `bool`, `int`, `float`, `quantity`, `enum`,
    /// `color`). It picks the control: a `color` row gets a swatch and a palette,
    /// a bounded number gets the slider overlay.
    #[serde(default)]
    pub kind: String,
    /// The editor's inclusive bounds, when the schema declares them.
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    /// The quantity unit (`mm`), shown in the slider's readout.
    #[serde(default)]
    pub unit: Option<String>,
    /// An enumeration's options. Empty for every other kind; an enum row with
    /// choices renders as a select box instead of a text field.
    #[serde(default)]
    pub choices: Vec<String>,
}

/// The class of a typed failure, as the UI must present it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailureClass {
    /// The user asked for something invalid. Steer them; never offer to report it.
    Invalid,
    /// A kernel anomaly. Offer a report; never present it as the user's fault.
    Kernel,
}

/// The recovery a domain failure can offer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum RecoveryView {
    AdjustExistingFillet {
        fillet: String,
    },
    ReduceRadius {
        max: f64,
    },
    #[default]
    RollBackOnly,
}

/// One affordance a failure card offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FailureAction {
    /// Select the feature that already owns the edge.
    AdjustExistingFillet { fillet: String },
    /// Apply the largest radius the edge survives.
    ReduceRadius { max: f64 },
    /// Undo the edit that failed.
    RollBack,
    /// Copy the kernel record for a bug report.
    Report,
}

/// A document object's typed failure, reduced to the vocabulary the shell renders.
///
/// This is the one value the status card (and, later, the radial-menu arc and the 3-D
/// edge badge) reads. The UI never parses an error string to choose the class: the
/// enum is the truth.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureView {
    /// The object whose rebuild failed.
    pub object: String,
    pub class: FailureClass,
    /// The domain reason (`a size is out of range`, …), empty for a kernel failure.
    #[serde(default)]
    pub reason: String,
    /// The user-facing message (the kernel's own text for a kernel failure).
    pub message: String,
    #[serde(default)]
    pub recovery: RecoveryView,
    /// The kernel operation (`fillet`, `cut`, …), empty for a domain failure.
    #[serde(default)]
    pub operation: String,
    /// The backend that reported it (`OCCT`, …), empty for a domain failure.
    #[serde(default)]
    pub kernel: String,
}

impl FailureView {
    /// Reduce a document failure to the UI view, naming the object it belongs to.
    pub fn from_operation_failure(object: &str, failure: &OperationFailure) -> Self {
        match failure {
            OperationFailure::InvalidGeometry { reason, recover } => FailureView {
                object: object.to_string(),
                class: FailureClass::Invalid,
                reason: reason.to_string(),
                message: reason.to_string(),
                recovery: match recover {
                    Recovery::AdjustExistingFillet { fillet } => {
                        RecoveryView::AdjustExistingFillet {
                            fillet: fillet.clone(),
                        }
                    }
                    Recovery::ReduceRadius { max } => RecoveryView::ReduceRadius { max: *max },
                    Recovery::RollBackOnly => RecoveryView::RollBackOnly,
                },
                operation: String::new(),
                kernel: String::new(),
            },
            OperationFailure::Kernel(record) => FailureView {
                object: object.to_string(),
                class: FailureClass::Kernel,
                reason: String::new(),
                message: record.message.clone(),
                recovery: RecoveryView::RollBackOnly,
                operation: record.operation.to_string(),
                kernel: record.kernel.to_string(),
            },
        }
    }

    /// The one glyph the visual language uses for a failure.
    pub fn glyph(&self) -> &'static str {
        "!"
    }

    /// Whether the card may offer a report.
    ///
    /// **Never** for a domain error. This is a product rule
    /// (`operation-failure-modelling.md` §4.1), not a rendering detail.
    pub fn offers_report(&self) -> bool {
        matches!(self.class, FailureClass::Kernel)
    }

    /// The actions the card may offer, in order.
    ///
    /// A domain failure's actions all steer; a kernel failure's only action is the
    /// report. There is no path that yields both.
    pub fn actions(&self) -> Vec<FailureAction> {
        match self.class {
            FailureClass::Invalid => match &self.recovery {
                RecoveryView::AdjustExistingFillet { fillet } => {
                    vec![FailureAction::AdjustExistingFillet {
                        fillet: fillet.clone(),
                    }]
                }
                RecoveryView::ReduceRadius { max } => {
                    vec![FailureAction::ReduceRadius { max: *max }]
                }
                RecoveryView::RollBackOnly => vec![FailureAction::RollBack],
            },
            FailureClass::Kernel => vec![FailureAction::Report],
        }
    }

    /// The text a report action puts on the clipboard: enough to file a bug.
    pub fn report(&self) -> String {
        format!(
            "FerroCAD kernel failure\nobject: {}\noperation: {}\nkernel: {}\nmessage: {}",
            self.object, self.operation, self.kernel, self.message
        )
    }
}

/// The outcome of a property edit.
#[derive(Debug, Clone, Deserialize)]
pub struct SetResult {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    /// A presentation change the edit asks for (a settings row that changes the grid
    /// spacing or the gizmo palette). Without this the edit would be stored but the
    /// viewport would keep drawing the old state until something else repainted it.
    #[serde(default)]
    pub view: Option<crate::view::ViewRequest>,
}

impl Default for SetResult {
    fn default() -> Self {
        Self {
            ok: false,
            error: String::new(),
            view: None,
        }
    }
}

/// The outcome of a visibility change.
#[derive(Debug, Clone, Deserialize)]
pub struct VisibilityOutcome {
    pub ok: bool,
    /// The visibility that now applies. Meaningless when `ok` is false.
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub error: String,
}

impl Default for VisibilityOutcome {
    fn default() -> Self {
        Self {
            ok: false,
            visible: true,
            error: String::new(),
        }
    }
}

/// The outcome of evaluating a console line.
#[derive(Debug, Clone, Deserialize)]
pub struct EvalResult {
    pub ok: bool,
    pub output: String,
}

/// The outcome of a dress-up edit.
#[derive(Debug, Clone, Deserialize)]
pub struct ApplyResult {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    /// The typed failure behind a refusal, when the backend could capture it.
    #[serde(default)]
    pub failure: Option<FailureView>,
}

impl Default for ApplyResult {
    fn default() -> Self {
        Self {
            ok: false,
            error: String::new(),
            failure: None,
        }
    }
}

/// What the **document half** knows about one manipulator's operation on one element.
///
/// The host derives a conservative range from the stage's tessellation on its own; this
/// is the answer from whatever owns the kernel, so it can be the real limit (`a 5 mm
/// fillet fails on this edge`) instead of a bound that only says nothing larger could
/// possibly fit. `min`/`max` are **hard**, with the same meaning as `ferrocad_stage`'s
/// `NumericField`: the host clamps the value to them.
///
/// `values` is the operation the selection **already** carries: the signed length of an
/// existing extrusion, the radius of an existing fillet. The handle opens at that value,
/// so the same gesture *edits* the feature instead of adding one. Empty means "this is a
/// new operation".
///
/// A half that cannot answer returns `Ok(None)` — not an error and not a made-up range.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct ManipulatorProbe {
    /// The smallest value the kernel completed, when it found a floor.
    #[serde(default)]
    pub min: Option<f64>,
    /// The largest value the kernel completed, when it found a ceiling.
    #[serde(default)]
    pub max: Option<f64>,
    /// How the value was found (`bisection over 6 trials`), for the record and the log.
    #[serde(default)]
    pub note: String,
    /// The existing operation's value(s), in the manipulator's own field order.
    #[serde(default)]
    pub values: Vec<f64>,
    /// The existing feature's **kind**, when the probe re-opened one (`fillet`,
    /// `chamfer`).
    ///
    /// An edge scrubber is one of two operations, so picking the band of a chamfer must
    /// put Slot 3 in `Chamfer` mode before the handle is built — otherwise the reuse
    /// would rebuild a fillet over the feature it was asked to edit. Empty is "no
    /// opinion", which is right for every other manipulator.
    #[serde(default)]
    pub mode: String,
}

impl ManipulatorProbe {
    /// Whether this answer says anything at all.
    pub fn is_empty(&self) -> bool {
        self.min.is_none() && self.max.is_none() && self.values.is_empty()
    }
}

/// The grid's active provider and spacing, for the header popover (T4).
///
/// The shape is closed: with no provider registered, `backend`/`label`/`spacing`
/// are `None` and `providers` is empty, so the popover never special-cases it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct GridSummary {
    #[serde(default)]
    pub feature: String,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// The active provider's spacing as its display string (`"10 mm"`).
    #[serde(default)]
    pub spacing: Option<String>,
    #[serde(default)]
    pub providers: Vec<GridProvider>,
}

/// One registered grid backend, as the popover lists it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct GridProvider {
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub active: bool,
    /// The registry id this backend owns (`None` when it offers no command).
    ///
    /// The Dev Tools command list uses it to disable the losing backend's entry,
    /// so two same-purpose commands do not look equally runnable. This is a UI
    /// filter only: the registry is advisory and cannot stop a mod from drawing.
    #[serde(default)]
    pub command: Option<String>,
}

/// The axis cross's active provider and geometry, for the header popover.
///
/// The shape mirrors [`GridSummary`]: with no axis provider registered,
/// `backend`/`label`/`length`/`width` are `None` and `providers` is empty, so the
/// popover never special-cases the empty state. The providers reuse
/// [`GridProvider`] (backend, label, active) — the list has the same meaning.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct AxisSummary {
    #[serde(default)]
    pub feature: String,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// The stem length as its display string (`"80 px"`).
    #[serde(default)]
    pub length: Option<String>,
    /// The stem width as its display string (`"1.5 px"`).
    #[serde(default)]
    pub width: Option<String>,
    #[serde(default)]
    pub providers: Vec<GridProvider>,
}

/// One provider feature and its backends, for the Dev Tools providers panel.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct ProviderFeature {
    #[serde(default)]
    pub feature: String,
    #[serde(default)]
    pub providers: Vec<GridProvider>,
}

/// The result of persisting a GPU adapter preference.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GpuPreferenceOutcome {
    /// Whether the value was accepted and stored.
    pub ok: bool,
    /// The stored value (empty when rejected).
    #[serde(default)]
    pub value: String,
    /// Why the value was rejected; empty on success.
    #[serde(default)]
    pub error: String,
}

/// One write a script queued on `FreeCADGui.Selection`.
///
/// `op` is `add`, `remove`, `clear` or `preselect`. `object` is a document object
/// name (empty for `clear`), `elements` the kernel sub-element names, and `points`
/// the world points the pick reported (as far as the script knew them). The shape is
/// deliberately the facade's own record so the two sides cannot drift.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SelectionRequest {
    pub op: String,
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub elements: Vec<String>,
    #[serde(default)]
    pub points: Vec<(f64, f64, f64)>,
}

/// The WGSL skin the active provider of a feature supplies, if any.
///
/// The shader lives in the mod, not in the app: the registry is the only channel.
/// It answers for the **active** backend, so a provider switch can never leave a
/// stale skin behind in the shell.
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderSkin {
    /// The source text, or `None` when the active backend supplies no skin.
    pub source: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_types::{InvalidReason, StandardFailureRecord};

    #[test]
    fn a_domain_failure_never_offers_report() {
        let failure = OperationFailure::InvalidGeometry {
            reason: InvalidReason::RadiusExceedsLocalCurvature,
            recover: Recovery::ReduceRadius { max: 4.5 },
        };
        let view = FailureView::from_operation_failure("Fillet", &failure);
        assert!(!view.offers_report(), "a domain error is not a bug");
        assert!(
            view.actions()
                .iter()
                .all(|action| !matches!(action, FailureAction::Report)),
            "no report affordance: {:?}",
            view.actions()
        );
        assert!(matches!(
            view.actions().as_slice(),
            [FailureAction::ReduceRadius { max }] if (*max - 4.5).abs() < 1e-9
        ));
        assert_eq!(view.glyph(), "!");
    }

    #[test]
    fn a_kernel_failure_offers_report_and_nothing_to_fix() {
        let failure = OperationFailure::Kernel(StandardFailureRecord {
            operation: "fillet",
            message: "OCCT raised".to_string(),
            kernel: "OCCT",
        });
        let view = FailureView::from_operation_failure("Fillet", &failure);
        assert!(view.offers_report(), "a kernel anomaly is reportable");
        assert_eq!(view.actions(), vec![FailureAction::Report]);
        assert!(view.report().contains("OCCT raised"));
        assert!(view.report().contains("fillet"));
    }

    #[test]
    fn adjust_existing_fillet_names_the_feature_not_the_failing_object() {
        let failure = OperationFailure::InvalidGeometry {
            reason: InvalidReason::FilletOnFilletEdge,
            recover: Recovery::AdjustExistingFillet {
                fillet: "Fillet".to_string(),
            },
        };
        let view = FailureView::from_operation_failure("Fillet001", &failure);
        assert!(!view.offers_report());
        assert!(matches!(
            view.actions().as_slice(),
            [FailureAction::AdjustExistingFillet { fillet }] if fillet == "Fillet"
        ));
    }
}
