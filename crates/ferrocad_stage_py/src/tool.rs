//! Interactive tools: a Python base class, and a Rust adapter that drives it.
//!
//! A script subclasses [`Tool`] and overrides `on_event`; the host wraps the instance in
//! a [`PyTool`], which implements the Rust [`ferrocad_stage::Tool`] interface, so a
//! scripted tool can be dropped into the viewport exactly like `PolylineTool`.

use ferrocad_stage as fs;
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use crate::input::PointerEvent;
use crate::shape::ShapeItem;

/// An interactive tool, for Python subclassing.
///
/// Override [`on_event`](Self::on_event) and manage the transient visuals with
/// [`add_item`](Self::add_item)/[`set_items`](Self::set_items)/[`clear_items`](Self::clear_items).
#[pyclass(subclass, module = "ferrocad_stage", name = "Tool")]
pub struct Tool {
    pub(crate) items: Vec<fs::ShapeItem>,
}

#[pymethods]
impl Tool {
    #[new]
    fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// React to a pointer event. **Override this in a subclass.** Returns whether the
    /// event was consumed (a host may use it to stop propagation).
    #[pyo3(signature = (event))]
    fn on_event(&self, event: &PointerEvent) -> PyResult<bool> {
        let _ = event;
        Ok(false)
    }

    /// Append a transient visual.
    fn add_item(&mut self, item: &ShapeItem) {
        self.items.push(item.inner.clone());
    }

    /// Replace the transient visuals.
    fn set_items(&mut self, items: Vec<PyRef<'_, ShapeItem>>) {
        self.items = items.iter().map(|item| item.inner.clone()).collect();
    }

    /// Drop the transient visuals.
    fn clear_items(&mut self) {
        self.items.clear();
    }

    /// The transient visuals (as copies).
    #[getter]
    fn items(&self) -> Vec<ShapeItem> {
        self.items.iter().cloned().map(ShapeItem::wrap).collect()
    }
}

/// Register this module's classes.
pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Tool>()?;
    Ok(())
}

/// A Python [`Tool`] instance driven through the native [`ferrocad_stage::Tool`]
/// interface.
///
/// The transient items are cached Rust-side and refreshed after every event (Python owns
/// the list, but the renderer needs a `&[ShapeItem]`).
pub struct PyTool {
    object: Py<PyAny>,
    items: Vec<fs::ShapeItem>,
}

impl PyTool {
    /// Wrap a Python `Tool` (or subclass) instance.
    pub fn new(py: Python<'_>, object: Py<PyAny>) -> PyResult<Self> {
        let mut tool = Self {
            object,
            items: Vec::new(),
        };
        tool.refresh(py)?;
        Ok(tool)
    }

    /// The wrapped Python object.
    pub fn object(&self) -> &Py<PyAny> {
        &self.object
    }

    /// Re-read the transient items from the Python instance.
    fn refresh(&mut self, py: Python<'_>) -> PyResult<()> {
        let bound = self.object.bind(py).downcast::<Tool>().map_err(|_| {
            PyTypeError::new_err("expected a `ferrocad.stage.Tool` instance")
        })?;
        self.items = bound.borrow().items.clone();
        Ok(())
    }
}

impl fs::Tool for PyTool {
    fn on_event(&mut self, event: &fs::PointerEvent, snap: Option<fs::Snap>) {
        // A raising handler is reported, not propagated: one broken tool must not take
        // down the frame loop.
        Python::with_gil(|py| {
            let event = match Bound::new(py, PointerEvent::wrap(*event, snap)) {
                Ok(event) => event,
                Err(err) => {
                    err.print(py);
                    return;
                }
            };
            if let Err(err) = self.object.bind(py).call_method1("on_event", (event,)) {
                err.print(py);
            }
            if let Err(err) = self.refresh(py) {
                err.print(py);
            }
        });
    }

    fn items(&self) -> &[fs::ShapeItem] {
        &self.items
    }

    /// Read the live status from a Python `status()` method, when the tool has one.
    ///
    /// The method returns a mapping with `id`, `label`, `active`, `points` and
    /// `hint`; a missing method (or a raising one) means "no session state", which
    /// is exactly what the default [`fs::ToolStatus::inactive`] describes.
    fn status(&self) -> fs::ToolStatus {
        Python::with_gil(|py| {
            let Ok(value) = self.object.bind(py).call_method0("status") else {
                return fs::ToolStatus::inactive();
            };
            let Ok(status) = value.downcast::<PyDict>() else {
                return fs::ToolStatus::inactive();
            };
            let string = |key: &str| {
                status
                    .get_item(key)
                    .ok()
                    .flatten()
                    .and_then(|value| value.extract::<String>().ok())
                    .unwrap_or_default()
            };
            fs::ToolStatus {
                id: string("id"),
                label: string("label"),
                active: status
                    .get_item("active")
                    .ok()
                    .flatten()
                    .and_then(|value| value.extract::<bool>().ok())
                    .unwrap_or(false),
                points: status
                    .get_item("points")
                    .ok()
                    .flatten()
                    .and_then(|value| value.extract::<usize>().ok())
                    .unwrap_or(0),
                hint: string("hint"),
                // A scripted tool's fields are not parsed here: the bridge's strip is the
                // native tools' surface, and a Python tool that wants fields reports them
                // through its own status dict once that seam exists.
                fields: Vec::new(),
                mode: None,
                mode_switchable: false,
            }
        })
    }

    /// Forward cancellation to a Python `cancel()` method, when the tool has one.
    /// Returns whether the handler ran (a tool without one cancels nothing).
    fn cancel(&mut self) -> bool {
        Python::with_gil(|py| match self.object.bind(py).call_method0("cancel") {
            Ok(value) => value.extract::<bool>().unwrap_or(true),
            Err(_) => false,
        })
    }
}

/// Wrap a Python `Tool` instance in the native [`fs::Tool`] interface.
pub fn extract_tool(py: Python<'_>, object: Py<PyAny>) -> PyResult<PyTool> {
    PyTool::new(py, object)
}
