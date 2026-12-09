//! FerroCAD: Sculpt — the edition binary and its presentation half.
//!
//! The binary (`src/main.rs`) composes the app; this library carries what the edition
//! contributes to the interaction seam: a **placement tool** for the create gesture and
//! one **manipulator** for editing the result.
//!
//! [`cage_tool`] is `Mesh: Create Cage`: the box tool's placement contract (hover ghost,
//! `W`/`L`/`H`, click to place the corner, `Enter` to commit) with the cage's identity,
//! so a cage is placed exactly like a box instead of appearing at the origin.
//!
//! [`cage_manipulator`] has three kinds of handle: a **control point**
//! (`cage_point/move`, its new world position), a **hull edge** (`cage_edge/slide`, one
//! world delta for both endpoints) and a **cage face** (`cage_face/extrude`, the new
//! centroid the script projects onto the face normal). The app script
//! (`python/ferrocad_sculpt`) publishes the handles to the stage and applies each
//! commit, so the manipulator names no document and the script names no viewport.
//!
//! See [`cage`] for the grip's contract, and `docs/developer/workbenches/sculpt.md` for
//! the bundle's design.

pub mod cage;

pub use cage::{
    CAGE_EDGE_ID, CAGE_EDGE_SLIDE, CAGE_FACE_EXTRUDE, CAGE_FACE_ID, CAGE_POINT_ID,
    CAGE_POINT_MOVE, CagePointGrip, ControlPoint, cage_manipulator,
};

/// The tool id `Mesh: Create Cage` arms (`{"tool": "cage"}`).
pub const CAGE_TOOL_ID: &str = "cage";
/// The manipulator id a committed cage carries; `Sculpt.interaction` creates it.
pub const CAGE_MANIPULATOR_ID: &str = "cage";
/// The operation within the manipulator.
pub const CAGE_ACTION_CREATE: &str = "create";
/// The default box cage's size in millimetres — the sample's 40 × 30 × 20.
pub const CAGE_DEFAULT_SIZE: [f64; 3] = [40.0, 30.0, 20.0];
/// The placement hint: a click places the corner, `Enter` creates the cage.
pub const CAGE_HINT: &str =
    "type a size · click to place the corner · Enter to create · Esc to cancel";

/// The placement session behind `Mesh: Create Cage`.
///
/// A cage is a **box-shaped** primitive: a footprint on the active plane, a height
/// along its normal, and `W`/`L`/`H` as the numbers — which is the box tool's contract
/// exactly, so the edition reuses that tool instead of a second copy of the placement
/// math. Two things differ, and both are the workbench's decision, not the stage's:
///
/// * the commit says `cage`, so `Sculpt.interaction` builds the cage rather than a
///   `Part::Feature`;
/// * the ghost draws the control hull (twelve edges, no faces) instead of a solid, and
///   binds no face host — a cage has no boolean to offer.
///
/// The grip that edits the finished cage is [`cage_manipulator`]; this is only the
/// create gesture.
pub fn cage_tool() -> ferrocad_stage::BoxTool {
    ferrocad_stage::BoxTool::with_spec(ferrocad_stage::BoxToolSpec {
        id: CAGE_TOOL_ID,
        label: "Cage",
        manipulator: CAGE_MANIPULATOR_ID,
        default_size: CAGE_DEFAULT_SIZE,
        hint: CAGE_HINT,
        filled: false,
        hosts: false,
    })
}
