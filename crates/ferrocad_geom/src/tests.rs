use super::*;
use ferrocad_types::Rotation;

#[test]
fn a_rigid_move_carries_the_cached_tessellation_to_the_new_handle() {
    let cache = TessellationCache::new();
    let from = Shape::new(1u32);
    let to = Shape::new(2u32);
    cache
        .get_or_build(&from, 0.5, 0.5, || {
            Ok(Tessellation {
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
                ..Tessellation::default()
            })
        })
        .expect("a tessellation");

    assert!(cache.record_rigid(
        &from,
        &to,
        &Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity())
    ));

    // The moved handle answers without meshing: a build closure that must not run.
    let base = cache
        .get_or_build(&to, 0.5, 0.5, || {
            panic!("the memo must answer for the moved handle")
        })
        .expect("the carried tessellation");
    assert_eq!(
        base.positions[0],
        [0.0, 0.0, 0.0],
        "the carried mesh stays in the frame it was built in"
    );
    assert_eq!(
        cache.delta(),
        Placement::new(Vector3::new(5.0, 0.0, 0.0), Rotation::identity())
    );

    let moved = cache.placed();
    assert_eq!(moved.positions[0], [5.0, 0.0, 0.0]);
    assert_eq!(moved.positions[1], [6.0, 0.0, 0.0]);
    assert_eq!(
        moved.normals[0],
        [0.0, 0.0, 1.0],
        "a translation keeps normals"
    );

    // The entry was re-keyed, so the old handle no longer matches it.
    assert!(!cache.record_rigid(&from, &to, &Placement::identity()));
}

#[test]
fn a_rotation_keeps_the_normals_unit_length() {
    let cache = TessellationCache::new();
    let from = Shape::new(3u32);
    let to = Shape::new(4u32);
    cache
        .get_or_build(&from, 0.5, 0.5, || {
            Ok(Tessellation {
                positions: vec![[1.0, 0.0, 0.0]],
                normals: vec![[1.0, 0.0, 0.0]],
                ..Tessellation::default()
            })
        })
        .expect("a tessellation");

    // A quarter turn about Z.
    let turn = Placement::new(
        Vector3::zero(),
        Rotation::from_axis_angle(&Vector3::new(0.0, 0.0, 1.0), std::f64::consts::FRAC_PI_2),
    );
    assert!(cache.record_rigid(&from, &to, &turn));

    let moved = cache.placed();
    assert!(
        (moved.positions[0][1] - 1.0).abs() < 1e-6,
        "a quarter turn about Z sends +X to +Y: {:?}",
        moved.positions[0]
    );
    let normal = moved.normals[0];
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    assert!(
        (length - 1.0).abs() < 1e-6,
        "normal {normal:?} is not unit length"
    );
}

#[test]
fn null_backend_makes_placeholder_shapes() {
    let backend = NullBackend;
    let s = backend.make_box(1.0, 2.0, 3.0).unwrap();
    assert_eq!(
        s.downcast_ref::<NullShape>(),
        Some(&NullShape {
            kind: "box".to_string()
        })
    );
    assert!(s.kind().ends_with("NullShape"));
}

#[test]
fn null_backend_reports_no_history() {
    let backend = NullBackend;
    let a = backend.make_box(1.0, 1.0, 1.0).unwrap();
    let b = backend.make_box(1.0, 1.0, 1.0).unwrap();
    let out = backend.fuse(&a, &b, 0.0).unwrap();
    assert!(out.history.is_empty());
    assert!(backend.resolve(&out.shape, "Face1").is_none());
}

#[test]
fn shape_equality_is_handle_identity() {
    let a = Shape::new(1u32);
    let b = a.clone();
    let c = Shape::new(1u32);
    assert!(a.is_same(&b));
    assert_eq!(a, b);
    assert!(!a.is_same(&c));
    assert_ne!(a, c);
}

/// The memo must answer for the handle it was built from, and only that one.
#[test]
fn tessellation_cache_keys_on_handle_and_deflection() {
    let cache = TessellationCache::new();
    let shape = Shape::new(1u32);
    let build = || {
        Ok(Tessellation {
            positions: vec![[0.0, 0.0, 0.0]],
            ..Tessellation::default()
        })
    };

    let first = cache.get_or_build(&shape, 0.5, 0.5, build).unwrap();
    let again = cache.get_or_build(&shape, 0.5, 0.5, || panic!("a hit must not rebuild"));
    assert!(Arc::ptr_eq(&first, &again.unwrap()));

    // A different deflection, or a different handle, rebuilds.
    assert!(!Arc::ptr_eq(
        &first,
        &cache.get_or_build(&shape, 1.0, 0.5, build).unwrap()
    ));
    assert!(!Arc::ptr_eq(
        &first,
        &cache
            .get_or_build(&Shape::new(1u32), 0.5, 0.5, build)
            .unwrap()
    ));
}

#[test]
fn element_map_roundtrips() {
    let mut map = ElementMap::new();
    assert!(map.is_empty());
    map.insert("Face1", Shape::new("face".to_string()));
    assert_eq!(map.len(), 1);
    assert!(map.get("Face1").is_some());
    assert!(map.get("Face2").is_none());
}

#[test]
fn element_kinds_carry_their_freecad_prefixes() {
    assert_eq!(ElementKind::Face.prefix(), "Face");
    assert_eq!(ElementKind::Vertex.prefix(), "Vertex");
    assert_eq!(ElementKind::ALL.len(), 6);
}

#[test]
fn capabilities_compose_and_test_membership() {
    let solid = Capabilities::BOOLEANS | Capabilities::FILLET;
    assert!(solid.contains(Capabilities::FILLET));
    assert!(!solid.contains(Capabilities::CHAMFER));
    assert!(Capabilities::all().contains(Capabilities::all()));
    assert!(Capabilities::empty().is_empty());
    assert!(solid.contains(Capabilities::empty()));
    assert!(!Capabilities::empty().contains(Capabilities::TESSELLATION));
}

#[test]
fn element_map_folds_history() {
    let input = ElementRef {
        shape: Shape::new("in"),
        name: "Face1".to_string(),
    };
    let modified = ElementRef {
        shape: Shape::new("out-m"),
        name: "Face2".to_string(),
    };
    let generated = ElementRef {
        shape: Shape::new("out-g"),
        name: "Face3".to_string(),
    };
    let deleted = ElementRef {
        shape: Shape::new("gone"),
        name: "Face9".to_string(),
    };
    let mut history = History::default();
    history.modified.push((input.clone(), modified.clone()));
    history.generated.push((input, generated));
    history.deleted.push(deleted);

    let mut map = ElementMap::from_history(&history);
    let resolved = map.get("Face1").expect("the input name survives");
    assert!(resolved.is_same(&modified.shape), "the first output wins");
    assert!(map.get("Face9").is_none(), "a deleted element is absent");

    // A later rebuild that deletes the element removes the name.
    let deleted_now = History {
        deleted: vec![ElementRef {
            shape: Shape::new("gone"),
            name: "Face1".to_string(),
        }],
        ..History::default()
    };
    map.apply(&deleted_now);
    assert!(map.get("Face1").is_none(), "the name is retired");
}

#[test]
fn null_backend_reports_no_topology() {
    let backend = NullBackend;
    let shape = backend.make_box(1.0, 1.0, 1.0).unwrap();
    let face = ElementRef {
        shape: shape.clone(),
        name: "Face1".to_string(),
    };

    assert!(backend.capabilities().is_empty());
    assert!(backend.elements(&shape, ElementKind::Face).is_empty());
    assert!(
        backend
            .ancestors(&shape, &face, ElementKind::Edge)
            .is_empty()
    );
    assert!(backend.continuity(&shape, &face, &face).is_none());
    assert!(
        backend
            .tessellate(&shape, &TessellationOptions::default())
            .is_err()
    );
    assert!(backend.chamfer(&shape, &[face], 1.0, None).is_err());
}

#[test]
fn tessellation_reports_parts_and_primitives() {
    let mesh = Tessellation {
        positions: vec![[0.0_f32; 3]; 6],
        normals: Vec::new(),
        triangles: vec![0, 1, 2, 3, 4, 5],
        triangle_parts: vec![0, 1],
        edges: vec![0, 1, 2, 3, 4, 5],
        segment_parts: vec![0, 1, 0],
        vertices: vec![0, 2, 4],
        vertex_parts: vec![0, 0, 1],
        parts: vec!["Face1".to_string(), "Face2".to_string()],
    };

    assert!(!mesh.is_empty());
    assert_eq!(mesh.triangle_count(), 2);
    assert_eq!(mesh.segment_count(), 3);
    assert_eq!(mesh.part_id_of_triangle(1), Some(1));
    assert_eq!(mesh.part_id_of_segment(2), Some(0));
    assert_eq!(mesh.part_id_of_vertex(2), Some(1));
    assert_eq!(mesh.part_id_of_vertex(3), None);
    assert_eq!(mesh.part_name(1), Some("Face2"));
    assert_eq!(mesh.part_id("Face2"), Some(1));
    assert_eq!(mesh.part_id("Face3"), None);
    assert_eq!(mesh.part_id_of_triangle(2), None);
}

#[test]
fn selection_refs_describe_whole_objects_and_elements() {
    let whole = SelectionRef::whole(7);
    assert_eq!(whole.object, 7);
    assert!(whole.is_whole());

    let face = SelectionRef::element(7, "Face6");
    assert_eq!(face.elements, vec!["Face6".to_string()]);
    assert!(!face.is_whole());
}

#[test]
fn default_tessellation_options_are_scale_free() {
    let options = TessellationOptions::default();
    assert_eq!(options.linear_deflection, None);
    assert_eq!(options.angular_deflection, 0.5);
    assert!(!options.relative);
    assert_eq!(
        TessellationOptions::absolute(0.1).linear_deflection,
        Some(0.1)
    );
}

/// A tiny edge graph, so the tangent-chain walk is tested without a kernel:
/// `Edge1` and `Edge2` meet at `Vertex1` tangentially, `Edge2` and `Edge3` meet at
/// `Vertex2` sharply.
struct GraphBackend;

fn edge(name: &str) -> ElementRef {
    ElementRef {
        shape: Shape::new(NullShape {
            kind: name.to_string(),
        }),
        name: name.to_string(),
    }
}

impl GeometryBackend for GraphBackend {
    fn make_box(&self, _l: f64, _w: f64, _h: f64) -> Result<Shape, GeomError> {
        Err(unsupported("make box"))
    }

    fn fuse(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Err(unsupported("fuse"))
    }

    fn cut(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Err(unsupported("cut"))
    }

    fn fillet(
        &self,
        _shape: &Shape,
        _edges: &[ElementRef],
        _radius: f64,
    ) -> Result<OpResult, GeomError> {
        Err(unsupported("fillet"))
    }

    fn place(&self, _shape: &Shape, _placement: &Placement) -> Result<Shape, GeomError> {
        Err(unsupported("place"))
    }

    fn resolve(&self, _shape: &Shape, _name: &str) -> Option<Shape> {
        None
    }

    fn save_shape(&self, _shape: &Shape) -> Vec<u8> {
        Vec::new()
    }

    fn load_shape(&self, _bytes: &[u8]) -> Option<Shape> {
        None
    }

    fn elements(&self, _shape: &Shape, kind: ElementKind) -> Vec<ElementRef> {
        if kind == ElementKind::Edge {
            vec![edge("Edge1"), edge("Edge2"), edge("Edge3")]
        } else {
            Vec::new()
        }
    }

    fn ancestors(
        &self,
        _shape: &Shape,
        element: &ElementRef,
        kind: ElementKind,
    ) -> Vec<ElementRef> {
        if kind != ElementKind::Vertex {
            return Vec::new();
        }
        let vertices: &[&str] = match element.name.as_str() {
            "Edge1" => &["Vertex1"],
            "Edge2" => &["Vertex1", "Vertex2"],
            "Edge3" => &["Vertex2"],
            _ => &[],
        };
        vertices.iter().map(|name| edge(name)).collect()
    }

    fn continuity(&self, _shape: &Shape, a: &ElementRef, b: &ElementRef) -> Option<Continuity> {
        match (a.name.as_str(), b.name.as_str()) {
            ("Edge1", "Edge2") | ("Edge2", "Edge1") => Some(Continuity::G1),
            ("Edge2", "Edge3") | ("Edge3", "Edge2") => Some(Continuity::C0),
            _ => None,
        }
    }
}

fn graph_shape() -> Shape {
    Shape::new(NullShape {
        kind: "graph".to_string(),
    })
}

#[test]
fn a_tangent_chain_follows_smooth_neighbours_only() {
    let shape = graph_shape();
    let chain = tangent_chain(&GraphBackend, &shape, &edge("Edge1"));
    assert_eq!(
        chain.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Edge1", "Edge2"],
        "the sharp Edge3 does not join the chain"
    );

    // Starting mid-chain reaches the smooth side and stops at the sharp one.
    let chain = tangent_chain(&GraphBackend, &shape, &edge("Edge2"));
    assert_eq!(
        chain.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["Edge2", "Edge1"]
    );
}

#[test]
fn a_tangent_chain_of_an_isolated_edge_is_just_that_edge() {
    let shape = graph_shape();
    let seed = edge("Edge3");
    let names = |chain: Vec<ElementRef>| {
        chain
            .iter()
            .map(|edge| edge.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(tangent_chain(&GraphBackend, &shape, &seed)),
        ["Edge3"]
    );

    // A backend that reports no topology still returns the seed.
    assert_eq!(names(tangent_chain(&NullBackend, &shape, &seed)), ["Edge3"]);
}

#[test]
fn the_default_classification_never_blames_the_user() {
    // Neither dummy backend overrides `classify`, so this is the trait's
    // default: an error the backend cannot classify is reportable, not the
    // user's fault.
    let unsupported: GeomError = Box::new(UnsupportedOperation("fillet"));
    let foreign: GeomError = Box::new(std::io::Error::other("not from a kernel"));

    for backend in [&NullBackend as &dyn GeometryBackend, &GraphBackend] {
        for error in [&unsupported, &foreign] {
            assert_eq!(
                backend.classify(error),
                FailureKind::Kernel {
                    operation: "",
                    message: error.to_string(),
                }
            );
        }
    }
}

#[test]
fn the_failure_kinds_describe_themselves() {
    let invalid = FailureKind::Invalid {
        reason: InvalidReason::NonPositiveValue,
        message: "invalid input: fillet radius must be positive and finite".to_string(),
    };
    assert!(invalid.to_string().contains("a size is out of range"));
    assert!(invalid.to_string().contains("fillet radius"));

    let kernel = FailureKind::Kernel {
        operation: "fillet",
        message: "OCCT raised".to_string(),
    };
    assert_eq!(kernel.to_string(), "fillet: OCCT raised");

    let anonymous = FailureKind::Kernel {
        operation: "",
        message: "OCCT raised".to_string(),
    };
    assert_eq!(anonymous.to_string(), "OCCT raised");

    // `Other` keeps the backend's own text as its description.
    assert_eq!(
        InvalidReason::Other("boundary wire".to_string()).to_string(),
        "boundary wire"
    );
    assert_eq!(
        InvalidReason::FilletOnFilletEdge.to_string(),
        "the edge already has a fillet"
    );
    assert_eq!(
        InvalidReason::RadiusExceedsLocalCurvature.to_string(),
        "the radius is larger than the edge allows"
    );
}

/// A backend whose fillet only builds up to a fixed radius, so the default
/// [`GeometryBackend::max_fillet_radius`] bisection can be checked without a
/// kernel.
struct RadiusBackend(f64);

impl GeometryBackend for RadiusBackend {
    fn make_box(&self, _l: f64, _w: f64, _h: f64) -> Result<Shape, GeomError> {
        Err(unsupported("make_box"))
    }

    fn fuse(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Err(unsupported("fuse"))
    }

    fn cut(&self, _a: &Shape, _b: &Shape, _tolerance: f64) -> Result<OpResult, GeomError> {
        Err(unsupported("cut"))
    }

    fn fillet(
        &self,
        _shape: &Shape,
        _edges: &[ElementRef],
        radius: f64,
    ) -> Result<OpResult, GeomError> {
        if radius > 0.0 && radius <= self.0 {
            Ok(OpResult::new(
                Shape::new(NullShape {
                    kind: "fillet".to_string(),
                }),
                History::default(),
            ))
        } else {
            Err(unsupported("fillet"))
        }
    }

    fn place(&self, _shape: &Shape, _placement: &Placement) -> Result<Shape, GeomError> {
        Err(unsupported("place"))
    }

    fn resolve(&self, _shape: &Shape, _name: &str) -> Option<Shape> {
        None
    }

    fn save_shape(&self, _shape: &Shape) -> Vec<u8> {
        Vec::new()
    }

    fn load_shape(&self, _bytes: &[u8]) -> Option<Shape> {
        None
    }
}

#[test]
fn the_default_max_fillet_radius_bisects_the_largest_working_radius() {
    let backend = RadiusBackend(5.0);
    let shape = Shape::new(NullShape {
        kind: "box".to_string(),
    });
    let edges = vec![edge("Edge1")];

    let max = backend
        .max_fillet_radius(&shape, &edges, 20.0)
        .expect("a smaller radius works");
    assert!(
        max <= 5.0 && max > 4.999,
        "settles on the real maximum: {max}"
    );
    assert!(
        backend.fillet(&shape, &edges, max).is_ok(),
        "the suggested radius builds"
    );
    assert!(
        backend.fillet(&shape, &edges, max + 1e-3).is_err(),
        "nothing above the suggestion builds"
    );

    // A ceiling with no working radius below it stays a kernel failure.
    assert_eq!(
        RadiusBackend(0.0).max_fillet_radius(&shape, &edges, 20.0),
        None
    );
}
