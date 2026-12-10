//! The backend-neutral WIT contract for FerroCAD's geometry seam.
//!
//! This crate carries no code: it packages the `ferrocad:geometry@0.1.0` world
//! in [`WIT_DIR`], which a geometry guest exports and a host imports. Keeping
//! the contract in its own crate lets a non-OCCT guest and a generic host share
//! it without depending on an OCCT crate.
//!
//! `wit_bindgen::generate!` and `wasmtime::component::bindgen!` resolve `path:`
//! relative to the calling crate's `CARGO_MANIFEST_DIR`, not relative to a
//! dependency, so workspace guests and hosts point at `../ferrocad_geom_wit/wit`.
//! A crate that publishes (the Wasmtime host) cannot reach a sibling directory
//! from a `.crate`, so it carries a generated copy of `geometry.wit` in its own
//! tree (`tools/gen_geometry_wit.py` mirrors it). Use [`WIT_DIR`] from tests and
//! tooling.

/// The directory holding `geometry.wit`.
///
/// Valid for a built crate and for a packaged one: `CARGO_MANIFEST_DIR` is the
/// crate root in both.
pub const WIT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/wit");

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn the_contract_ships_with_the_crate() {
        let path = Path::new(super::WIT_DIR).join("geometry.wit");
        assert!(path.is_file(), "missing {}", path.display());
    }
}
