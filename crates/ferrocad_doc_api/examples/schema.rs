//! Print the `"doc"` namespace schema as the JSON the manifest is assembled from.
//!
//! ```sh
//! cargo run -p ferrocad_doc_api --example schema > contracts/script-api/doc.json
//! ```
//!
//! `ferrocad_doc_api::schema`'s test fails when the checked-in file is stale, so this is
//! only the way to *update* it.

fn main() {
    print!("{}", ferrocad_doc_api::schema::doc().json_text());
}
