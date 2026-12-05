//! The script protocol's vocabulary: the document API trait, the document events, and
//! the optional binary display body (`stage_meshes`).
//!
//! This crate is deliberately a leaf. `ferrocad_shell_api` re-exports it — that is the
//! path every host already uses — and `ferrocad_doc_api` depends on it directly, so the
//! doorway does not pull the stage, the Inventor scene graph or the geometry seam merely
//! to implement a trait and name two events.
//!
//! Keep it that way: nothing here may depend on a host, a kernel, or the shell.

pub mod document_api;
pub mod events;
/// The optional binary `stage_meshes` body shared by a bundle and its hosts.
pub mod stage_meshes;

pub use document_api::{DocumentApi, PROTOCOL_VERSION, PendingRunner};
pub use events::{DocumentEvent, DocumentEventSink};
