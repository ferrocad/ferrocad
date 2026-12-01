//! Print the `"part"` namespace schema as the JSON the manifest is assembled from.
//!
//! ```sh
//! cargo run -p ferrocad_part --example schema > contracts/script-api/part.json
//! ```
//!
//! `ferrocad_part::schema`'s test fails when the checked-in file is stale, so this is
//! only the way to *update* it.

fn main() {
    print!("{}", ferrocad_part::schema::part().json_text());
}
