//! Print the `"mesh"` namespace schema as the JSON the manifest is assembled from.
//!
//! ```sh
//! cargo run -p ferrocad_mesh --example schema > contracts/script-api/mesh.json
//! ```
//!
//! `ferrocad_mesh::schema`'s test fails when the checked-in file is stale, so this is
//! only the way to *update* it.

fn main() {
    print!("{}", ferrocad_mesh::schema::mesh().json_text());
}
