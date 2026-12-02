//! Compatibility shim for the Python-feature object types.
//!
//! The pure-Rust `Part::FeaturePython` / `Part::Part2DObjectPython` types and the
//! attachment engine now live in [`ferrocad_part`](ferrocad_part::feature_python).
//! This module keeps the old `crate::feature_python::...` import paths and adds
//! the PyO3 extension registration that the kernel-agnostic crate cannot do.

#[path = "attach.rs"]
pub mod attach;

pub use ferrocad_part::feature_python::{FEATURE_PYTHON_TYPE, PART2D_PYTHON_TYPE};

/// Register both Python-feature object types and the attachment extension.
///
/// Idempotent. The object types are registered by `ferrocad_part`; the extension
/// providers and object methods are registered here, because only the binding can
/// reach `ferrocad_py`.
pub fn register() {
    ferrocad_part::feature_python::register();
    attach::register();
}
