//! The `"mesh"` namespace, described.
//!
//! `doorway.rs` implements these verbs; this file is their contract. The two are tied
//! together by [`every_described_verb_is_dispatched`], so adding a verb to one without
//! the other fails a test rather than a user.
//!
//! The description uses the doorway's schema types (`ferrocad_doc_api::schema`) because
//! the doorway is the one place both the document's verbs and a module's can name them.
//! Mesh names them here; the doorway never learns what a mesh is.

use ferrocad_doc_api::schema::{ArgSpec, Kind, NamespaceSpec, VerbSpec, arg, verb};

/// The mesh a verb reads (`{"$": "mesh", "id": N}`).
pub(crate) const MESH: ArgSpec = arg(
    "mesh",
    Kind::Handle,
    true,
    None,
    "a mesh handle from an earlier verb",
);

/// The points of a tessellation (`[[x, y, z], …]`).
pub(crate) const POINTS: ArgSpec = arg(
    "points",
    Kind::Array,
    true,
    None,
    "point coordinates, three numbers each",
);

/// The facets of a tessellation (`[[a, b, c], …]`, indices into `points`).
pub(crate) const FACETS: ArgSpec = arg(
    "facets",
    Kind::Array,
    true,
    None,
    "facet index triples into `points`",
);

const VERBS: &[VerbSpec] = &[
    verb(
        "empty",
        "An empty mesh.",
        false,
        &[],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "fromFacets",
        "A mesh from points and facets; corners are not welded.",
        false,
        &[POINTS, FACETS],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "fromTessellation",
        "A mesh from a tessellation, welding shared corners by coordinate.",
        false,
        &[POINTS, FACETS],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "fromSegmentedTessellation",
        "Per-part tessellations welded together, one facet group per part.",
        false,
        &[
            arg(
                "parts",
                Kind::Array,
                true,
                None,
                "`{\"points\": …, \"facets\": …}` per part",
            ),
            arg(
                "tolerance",
                Kind::Number,
                false,
                Some("1e-7"),
                "welding tolerance",
            ),
        ],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "points",
        "The mesh points.",
        false,
        &[MESH],
        "`{\"points\": [[x, y, z], …]}`",
    ),
    verb(
        "facets",
        "The facet index triples.",
        false,
        &[MESH],
        "`{\"facets\": [[a, b, c], …]}`",
    ),
    verb("area", "The surface area.", false, &[MESH], "`{\"area\": number}`"),
    verb(
        "volume",
        "The enclosed volume (zero for an open mesh).",
        false,
        &[MESH],
        "`{\"volume\": number}`",
    ),
    verb(
        "boundBox",
        "The axis-aligned bounds.",
        false,
        &[MESH],
        "`{\"boundBox\": {\"min\": […], \"max\": […]}}`",
    ),
    verb(
        "countPoints",
        "The number of points.",
        false,
        &[MESH],
        "`{\"count\": number}`",
    ),
    verb(
        "countFacets",
        "The number of facets.",
        false,
        &[MESH],
        "`{\"count\": number}`",
    ),
    verb(
        "isSolid",
        "Whether the mesh is closed and consistently oriented.",
        false,
        &[MESH],
        "`{\"solid\": boolean}`",
    ),
    verb(
        "isValid",
        "Whether the mesh passes the kernel's validity check.",
        false,
        &[MESH],
        "`{\"valid\": boolean}`",
    ),
    verb(
        "harmonizeNormals",
        "Make the facet normals point outwards consistently; answers the new mesh.",
        false,
        &[MESH],
        "`{\"mesh\": handle, \"changed\": boolean}`",
    ),
    verb(
        "decimate",
        "Reduce the facet count within a tolerance; answers the new mesh.",
        false,
        &[
            MESH,
            arg(
                "tolerance",
                Kind::Number,
                true,
                None,
                "the largest tolerated deviation",
            ),
            arg(
                "reduction",
                Kind::Number,
                false,
                Some("0"),
                "the fraction of facets to aim to remove",
            ),
        ],
        "`{\"mesh\": handle, \"changed\": boolean}`",
    ),
    verb(
        "removeDuplicatedPoints",
        "Merge coincident points; answers the new mesh.",
        false,
        &[MESH],
        "`{\"mesh\": handle, \"changed\": boolean}`",
    ),
    verb(
        "removeDuplicatedFacets",
        "Drop repeated facets; answers the new mesh.",
        false,
        &[MESH],
        "`{\"mesh\": handle, \"changed\": boolean}`",
    ),
    verb(
        "fixDegenerations",
        "Remove degenerate (zero-area) facets; answers the new mesh.",
        false,
        &[
            MESH,
            arg(
                "epsilon",
                Kind::Number,
                false,
                None,
                "the area below which a facet is degenerate",
            ),
        ],
        "`{\"mesh\": handle, \"changed\": boolean}`",
    ),
    verb(
        "copy",
        "An independent copy of the mesh.",
        false,
        &[MESH],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "placement",
        "The mesh's placement.",
        false,
        &[MESH],
        "`{\"placement\": {$: placement, base, rotation}}`",
    ),
    verb(
        "setPlacement",
        "The same mesh under a new placement, as a new handle.",
        false,
        &[
            MESH,
            arg(
                "placement",
                Kind::Value,
                true,
                None,
                "a Placement or a `{$: placement, base, rotation}` value",
            ),
        ],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "countSegments",
        "The number of facet groups (one per tessellated face).",
        false,
        &[MESH],
        "`{\"count\": number}`",
    ),
    verb(
        "getSegment",
        "One facet group's facet indices.",
        false,
        &[
            MESH,
            arg("index", Kind::Number, true, None, "the segment index"),
        ],
        "`{\"facets\": [a, b, c, …]}`",
    ),
    verb(
        "countComponents",
        "The number of connected components over shared points.",
        false,
        &[MESH],
        "`{\"count\": number}`",
    ),
    verb(
        "separateComponents",
        "One mesh per connected component, each parked as its own handle.",
        false,
        &[MESH],
        "`{\"meshes\": [handle, …]}`",
    ),
    verb(
        "planarSegments",
        "Groups of adjacent coplanar facets, within a distance deviation.",
        false,
        &[
            MESH,
            arg(
                "deviation",
                Kind::Number,
                true,
                None,
                "the largest distance from a group's plane",
            ),
            arg(
                "minFacets",
                Kind::Number,
                false,
                Some("0"),
                "drop groups smaller than this",
            ),
        ],
        "`{\"segments\": [[facet, …], …]}`",
    ),
    verb(
        "getSelfIntersections",
        "The intersecting facet pairs and a point on each intersection segment.",
        false,
        &[MESH],
        "`{\"intersections\": [{first, second, points: [[x, y, z], [x, y, z]]}, …]}`",
    ),
    verb(
        "hasNonManifolds",
        "Whether an edge is shared by more than two facets.",
        false,
        &[MESH],
        "`{\"flag\": boolean}`",
    ),
    verb(
        "hasNonUniformOrientedFacets",
        "Whether neighbouring facets disagree about which side is out.",
        false,
        &[MESH],
        "`{\"flag\": boolean}`",
    ),
    verb(
        "hasSelfIntersections",
        "Whether two facets cross each other.",
        false,
        &[MESH],
        "`{\"flag\": boolean}`",
    ),
    verb(
        "dumpsStl",
        "Serialise the mesh to binary STL, as base64.",
        false,
        &[MESH],
        "`{\"data\": base64 string}`",
    ),
    verb(
        "loadsStl",
        "A mesh from binary or ASCII STL bytes, as base64.",
        false,
        &[arg(
            "data",
            Kind::String,
            true,
            None,
            "STL bytes, as base64",
        )],
        "`{\"mesh\": handle}`",
    ),
    verb(
        "dumpsBms",
        "Serialise the mesh to FreeCAD BMS, as base64.",
        false,
        &[MESH],
        "`{\"data\": base64 string}`",
    ),
    verb(
        "loadsBms",
        "A mesh from FreeCAD BMS bytes, as base64.",
        false,
        &[arg(
            "data",
            Kind::String,
            true,
            None,
            "BMS bytes, as base64",
        )],
        "`{\"mesh\": handle}`",
    ),
];

/// The `"mesh"` namespace: handles over triangle meshes.
pub fn mesh() -> &'static NamespaceSpec {
    static MESH_NAMESPACE: std::sync::OnceLock<NamespaceSpec> = std::sync::OnceLock::new();
    MESH_NAMESPACE.get_or_init(|| NamespaceSpec {
        name: "mesh",
        summary: "Triangle meshes over mesh handles; parks results in the handle table.",
        verbs: VERBS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_doc_api::namespace::NamespaceHandler;

    /// Every described verb reaches the dispatcher.
    #[test]
    fn every_described_verb_is_dispatched() {
        for spec in mesh().verbs {
            let error = crate::doorway::dispatch(&serde_json::json!({ "call": spec.name }))
                .err()
                .unwrap_or_default();
            assert!(
                !error.contains("unknown mesh call"),
                "{} is described but not dispatched",
                spec.name
            );
        }
    }

    /// Every mesh verb parks or reads a handle; none edits the document.
    #[test]
    fn no_mesh_verb_writes_the_document() {
        for spec in mesh().verbs {
            assert!(!spec.writes, "{} must not be a document write", spec.name);
            assert!(
                !ferrocad_doc_api::namespace::is_write("mesh", spec.name),
                "{} is classified as a write",
                spec.name
            );
        }
    }

    #[test]
    fn every_required_arg_comes_before_every_optional_one() {
        for spec in mesh().verbs {
            let mut seen_optional = false;
            for argument in spec.args {
                if !argument.required {
                    seen_optional = true;
                } else {
                    assert!(
                        !seen_optional,
                        "{}: required `{}` follows an optional argument",
                        spec.name, argument.name
                    );
                }
            }
        }
    }

    /// The dumped description the manifest is assembled from is this table.
    #[test]
    fn the_checked_in_schema_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/script-api/mesh.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            panic!(
                "missing {}; run `cargo run -p ferrocad_mesh --example schema > {}`",
                path.display(),
                path.display()
            );
        };
        assert_eq!(
            text,
            mesh().json_text(),
            "{} is stale; run `cargo run -p ferrocad_mesh --example schema > {}`",
            path.display(),
            path.display()
        );
    }

    /// The handler's verb list and this description name the same verbs.
    #[test]
    fn the_schema_and_the_handler_agree() {
        let handler = crate::doorway::MeshNamespace;
        let described: Vec<&str> = mesh().verbs.iter().map(|spec| spec.name).collect();
        let served: Vec<&str> = handler.verbs().iter().map(|spec| spec.name).collect();
        assert_eq!(described, served, "the schema and the router disagree");
    }
}
