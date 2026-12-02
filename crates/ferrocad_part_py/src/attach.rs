//! PyO3 glue for the attachment engine.
//!
//! The property set and the attach-engine maths live in
//! [`ferrocad_part::attach`]. This module keeps the Python binding's extension
//! registration and the two extension-method trampolines, and re-exports the
//! engine so the old `crate::feature_python::attach::...` paths keep resolving.
//! `Attacher` is registered as an extension *attribute*; it answers with the
//! shared `Part._shared.AttachEngine`, so there is only one engine class.

pub use ferrocad_part::attach::{
    attached_placement, attachment_properties, change_attacher_type, has_attachment,
    position_by_support, provide, ATTACHER_3D, ATTACHER_LINE, ATTACHER_PLANE, ATTACHER_POINT,
    BASE_EXTENSION, EXTENSION, MODE_DEACTIVATED,
};

use ferrocad_core::{Document, ObjectId};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyTuple};

/// Register the extension with the Python binding.
///
/// The properties are installed by `addExtension(name)` via
/// [`ferrocad_part::attach::provide`]; the two methods and the `Attacher`
/// attribute are dispatched by `ferrocad_py` from the object's extension set.
/// Both names are registered: a script adds the Python template
/// (`Part::AttachExtensionPython`), while `Part::Part2DObjectPython` carries the
/// static base extension (`Part::AttachExtension`).
pub fn register() {
    for extension in [EXTENSION, BASE_EXTENSION] {
        ferrocad_py::register_extension_provider(extension, provide);
        ferrocad_py::register_extension_method(
            extension,
            "changeAttacherType",
            change_attacher_type_method,
        );
        ferrocad_py::register_extension_method(
            extension,
            "positionBySupport",
            position_by_support_method,
        );
        ferrocad_py::register_extension_attribute(extension, "Attacher", attacher_attribute);
    }
}

/// `obj.Attacher`: the shared `AttachEngine` hydrated from the object.
///
/// The shared class is the one engine implementation (the desktop binding does
/// not define a second `AttachEngine` PyO3 type). `_attacher_for` answers `None`
/// when `AttacherType` is empty, as upstream's getter does.
fn attacher_attribute(py: Python<'_>, object: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    let shared = match py
        .import("Part")
        .and_then(|part| part.getattr("_shared"))
    {
        Ok(shared) => shared,
        Err(_) => py.import("_part_shared")?.into_any(),
    };
    let helper = shared.getattr("_attacher_for")?;
    Ok(helper.call1((object,))?.unbind())
}

/// The first positional argument of an extension-method call.
fn first_string_argument<'py>(args: &Bound<'py, PyAny>, method: &str) -> PyResult<String> {
    let tuple = args
        .downcast::<PyTuple>()
        .map_err(|_| PyTypeError::new_err(format!("{method} expects positional arguments")))?;
    let item = tuple.get_item(0).map_err(|_| {
        PyTypeError::new_err(format!("{method} expects one string argument"))
    })?;
    item.extract::<String>().map_err(|_| {
        PyTypeError::new_err(format!("{method} expects one string argument"))
    })
}

/// `changeAttacherType(name) -> bool`.
fn change_attacher_type_method(
    doc: &mut Document,
    id: ObjectId,
    method: &str,
    args: &Bound<'_, PyAny>,
) -> PyResult<PyObject> {
    let py = args.py();
    let name = first_string_argument(args, method)?;
    let changed = ferrocad_part::attach::change_attacher_type(doc, id, &name)
        .map_err(PyValueError::new_err)?;
    Ok(PyBool::new(py, changed).to_owned().into_any().unbind())
}

/// `positionBySupport() -> bool`.
fn position_by_support_method(
    doc: &mut Document,
    id: ObjectId,
    _method: &str,
    args: &Bound<'_, PyAny>,
) -> PyResult<PyObject> {
    let py = args.py();
    let attached =
        ferrocad_part::attach::position_by_support(doc, id).map_err(PyValueError::new_err)?;
    Ok(PyBool::new(py, attached).to_owned().into_any().unbind())
}
