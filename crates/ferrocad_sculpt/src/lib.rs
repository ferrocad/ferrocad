//! FerroCAD: Sculpt — the edition binary and its presentation half.
//!
//! The binary (`src/main.rs`) composes the app; this library carries what the edition
//! contributes to the interaction seam. It is one manipulator, [`cage_manipulator`],
//! with three kinds of handle: a **control point** (`cage_point/move`, its new world
//! position), a **hull edge** (`cage_edge/slide`, one world delta for both endpoints)
//! and a **cage face** (`cage_face/extrude`, the new centroid the script projects onto
//! the face normal). The app script (`python/ferrocad_sculpt`) publishes the handles to
//! the stage and applies each commit, so the manipulator names no document and the
//! script names no viewport.
//!
//! See [`cage`] for the contract, and `docs/developer/workbenches/sculpt.md` for the
//! bundle's design.

pub mod cage;

pub use cage::{
    CAGE_EDGE_ID, CAGE_EDGE_SLIDE, CAGE_FACE_EXTRUDE, CAGE_FACE_ID, CAGE_POINT_ID,
    CAGE_POINT_MOVE, CagePointGrip, ControlPoint, cage_manipulator,
};
