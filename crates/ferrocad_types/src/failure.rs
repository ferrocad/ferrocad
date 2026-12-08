//! The kernel-neutral failure vocabulary: why an operation was refused, whether the
//! user can recover, and the record a document keeps.
//!
//! These are plain values — `String`, `f64`, `&'static str`, enums — with no shape,
//! document or kernel type in them. They live here, in the leaf crate the document
//! core and the geometry seam already share, so [`ferrocad_core`] can store a failure
//! on a document object without depending on `ferrocad_geom`. The seam re-exports
//! them, so `ferrocad_geom::{InvalidReason, FailureKind, …}` still names the same
//! types.

use std::fmt;

/// Why a backend rejected an input as invalid.
///
/// This is deliberately kernel-neutral plain data. The geometry seam's
/// `GeometryBackend` trait is object-safe and a workbench composes with it without
/// naming a specific kernel, so a reason cannot be recovered by downcasting above
/// the seam. Every variant means the *user* asked for something invalid and can
/// recover by changing the input; a kernel that cannot say that must report
/// [`FailureKind::Kernel`] instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidReason {
    /// A numeric input was zero, negative, non-finite, or outside its valid range
    /// (a fillet radius, an offset distance, a tolerance, a deflection, …).
    NonPositiveValue,
    /// The operation was given nothing to act on (no edges, no sections, no
    /// tools, …).
    EmptySelection,
    /// A shape handle was empty or otherwise unusable.
    NullShape,
    /// An element reference is not part of the shape it was applied to.
    EdgeNotOnShape,
    /// An element reference did not resolve to the kind of sub-shape the
    /// operation needs.
    UnresolvableElement,
    /// The selected edge already lies on a fillet the document owns, so a second
    /// fillet there is degenerate. The recovery names the feature that owns it.
    FilletOnFilletEdge,
    /// The requested radius is larger than the adjacent geometry can
    /// accommodate. The recovery proposes the largest value that builds.
    RadiusExceedsLocalCurvature,
    /// The profile has no extent around the axis it is revolved about, so the
    /// sweep would be empty (a curve lying on its own revolution axis).
    DegenerateProfile,
    /// An input this backend rejected that has no more specific variant yet. The
    /// original diagnostic text is kept so it is not lost.
    Other(String),
}

impl fmt::Display for InvalidReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidReason::NonPositiveValue => write!(f, "a size is out of range"),
            InvalidReason::EmptySelection => write!(f, "nothing was selected"),
            InvalidReason::NullShape => write!(f, "a shape is empty"),
            InvalidReason::EdgeNotOnShape => write!(f, "the edge is not part of the shape"),
            InvalidReason::UnresolvableElement => write!(f, "an element could not be resolved"),
            InvalidReason::FilletOnFilletEdge => write!(f, "the edge already has a fillet"),
            InvalidReason::RadiusExceedsLocalCurvature => {
                write!(f, "the radius is larger than the edge allows")
            }
            InvalidReason::DegenerateProfile => write!(f, "the profile lies on the revolve axis"),
            InvalidReason::Other(what) => write!(f, "{what}"),
        }
    }
}

/// The failure classes a caller must be able to tell apart.
///
/// The split is a product rule, not a rendering detail: a domain error presented
/// as a bug teaches users to distrust the tool, and a kernel bug presented as
/// user error hides real regressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureKind {
    /// The user asked for something invalid. Recoverable by steering the input;
    /// the UI must not offer to report it as a bug.
    Invalid {
        reason: InvalidReason,
        message: String,
    },
    /// A kernel anomaly — a bug in FerroCAD or in the geometry kernel. Reportable;
    /// the UI must never present it as the user's fault.
    Kernel {
        operation: &'static str,
        message: String,
    },
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailureKind::Invalid { reason, message } => {
                write!(f, "{message} (reason: {reason})")
            }
            FailureKind::Kernel { operation, message } if operation.is_empty() => {
                write!(f, "{message}")
            }
            FailureKind::Kernel { operation, message } => write!(f, "{operation}: {message}"),
        }
    }
}

/// A failure a document holds and the UI can act on.
///
/// [`FailureKind`] is the classification a backend produces at the seam; this is
/// the document's record of it, paired with the recovery the UI may offer. It
/// lives beside [`FailureKind`] so the conversion is one function; `ferrocad_core`
/// stores it on a document object, and `ferrocad_geom` re-exports it.
#[derive(Debug, Clone, PartialEq)]
pub enum OperationFailure {
    /// The user asked for something invalid. Recoverable by steering the input;
    /// the UI must not offer to report it as a bug.
    InvalidGeometry {
        reason: InvalidReason,
        recover: Recovery,
    },
    /// A kernel anomaly — a bug in FerroCAD or in the geometry kernel. Reportable.
    Kernel(StandardFailureRecord),
}

impl OperationFailure {
    /// Build the document record from a backend's [`FailureKind`].
    ///
    /// `kernel` names the backend that classified the error and is used only for
    /// a kernel record. A domain error starts with [`Recovery::RollBackOnly`];
    /// the specific recoveries are added by the feature that knows them.
    pub fn from_kind(kind: FailureKind, kernel: &'static str) -> Self {
        match kind {
            FailureKind::Invalid { reason, .. } => OperationFailure::InvalidGeometry {
                reason,
                recover: Recovery::RollBackOnly,
            },
            FailureKind::Kernel { operation, message } => {
                OperationFailure::Kernel(StandardFailureRecord {
                    operation,
                    message,
                    kernel,
                })
            }
        }
    }
}

impl fmt::Display for OperationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperationFailure::InvalidGeometry { reason, .. } => write!(f, "{reason}"),
            OperationFailure::Kernel(record) => {
                write!(f, "{}: {}", record.operation, record.message)
            }
        }
    }
}

/// How the UI can help the user recover from an invalid-geometry failure.
#[derive(Debug, Clone, PartialEq)]
pub enum Recovery {
    /// Select the feature that already owns the offending edge and open its
    /// radius field. `fillet` is the feature's **document name**, which survives
    /// serialization and needs no object-id plumbing above the seam.
    AdjustExistingFillet { fillet: String },
    /// Clamp the offending field to the largest value that works.
    ReduceRadius { max: f64 },
    /// No safe automatic repair: keep the last good shape and explain.
    RollBackOnly,
}

/// A plain-data snapshot of a kernel failure, constructible by any backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardFailureRecord {
    /// The operation that failed (`"fillet"`, `"cut"`, …).
    pub operation: &'static str,
    /// The kernel's own message.
    pub message: String,
    /// The backend that reported it (`"OCCT"`, …).
    pub kernel: &'static str,
}
