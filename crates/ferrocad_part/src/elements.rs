//! The sub-shape lists: each parks the sub-shapes and answers their handles.
//!
//! Also the ElementMap reads: `getElement` resolves a name to its sub-shape,
//! `shapesByName` enumerates one kind by name, and `getElementHistory` reports the
//! lineage a shape carries on its own. All three go through the
//! [`GeometryBackend`](ferrocad_geom::GeometryBackend) trait, so this crate names
//! no kernel type and the desktop and browser share one implementation.
//!
//! `shapesByName` is **not** upstream's `Shape.mapShapes(generated, modified, op)`:
//! that one *builds* an element map from relation pairs and is not implemented here
//! (the doorway parks a shape, not a mapping). The name is deliberately different so
//! an upstream script cannot reach enumeration semantics by accident.

use ferrocad_doc_api::schema::{Kind, arg};
use ferrocad_geom::{Capabilities, ElementKind};
use serde_json::{Map, Value, json};

use crate::geometry::{element_list, handle_id, handle_of, shape_by_id, with_shape};
use crate::schema::SHAPE;
use ferrocad_doc_api::verb_group;

fn faces(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Face)
}

fn edges(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Edge)
}

fn vertexes(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Vertex)
}

fn solids(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Solid)
}

fn shells(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Shell)
}

fn wires(request: &Value) -> Result<Value, String> {
    element_list(request, ElementKind::Wire)
}

/// The shape's immediate sub-shapes, one topology level down (`TopoDS_Iterator`).
///
/// Unlike the per-kind lists this never recurses: a compound answers its members,
/// a solid its shell, a shell its faces, and so on.
fn child_shapes(request: &Value) -> Result<Value, String> {
    with_shape(request, |backend, shape| {
        let handles: Vec<Value> = backend.children(shape).into_iter().map(handle_of).collect();
        Ok(json!({ "shapes": handles }))
    })
}

/// The ancestors of `element` that are of `kind` (`Shape.ancestorsOfType`).
///
/// Upstream walks upwards only. The backend's `ancestors` also walks downwards for
/// its own continuity work, so the direction is filtered here: an equal or finer
/// kind answers nothing, which is what upstream does for a vertex's "face
/// ancestors".
fn ancestors_of_type(request: &Value) -> Result<Value, String> {
    let element = shape_by_id(handle_id(request, "element")?)?;
    let name = request
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "request has no `kind` string (Face, Edge, Vertex, Wire, Shell or Solid)"
                .to_string()
        })?;
    let kind = element_kind(name).ok_or_else(|| {
        format!(
            "unknown element kind {name:?}; expected one of Face, Edge, Vertex, Wire, Shell, Solid"
        )
    })?;
    let empty = || json!({ "shapes": Vec::<Value>::new() });
    with_shape(request, |backend, shape| {
        let Some(source) = backend.element_kind(&element) else {
            return Ok(empty());
        };
        let rank = |kind: ElementKind| ElementKind::ALL.iter().position(|known| *known == kind);
        let (Some(target_rank), Some(source_rank)) = (rank(kind), rank(source)) else {
            return Ok(empty());
        };
        if target_rank >= source_rank {
            return Ok(empty());
        }
        let reference = ferrocad_geom::ElementRef {
            shape: element.clone(),
            name: String::new(),
        };
        let handles: Vec<Value> = backend
            .ancestors(shape, &reference, kind)
            .into_iter()
            .map(|found| handle_of(found.shape))
            .collect();
        Ok(json!({ "shapes": handles }))
    })
}

/// The element kind an upstream prefix names (`Face`, `Edge`, …).
fn element_kind(name: &str) -> Option<ElementKind> {
    ElementKind::ALL
        .into_iter()
        .find(|kind| kind.prefix() == name)
}

/// The refusal a backend that cannot see sub-elements answers.
fn require_topology(backend: &dyn ferrocad_geom::GeometryBackend) -> Result<(), String> {
    if backend.capabilities().contains(Capabilities::TOPOLOGY) {
        Ok(())
    } else {
        Err("the geometry backend cannot resolve or enumerate sub-elements".to_string())
    }
}

/// Resolve one element name (`Face1`) to the sub-shape it denotes.
///
/// Upstream's `getElement(name, silent=False)`: a well-formed name that does not
/// exist is a refusal naming it, unless `silent` asks for `null`.
/// The element map recorded beside `shape`, if this host recorded one.
///
/// The booleans attach it to their results in [`ferrocad_geom::lineage_store`], so a
/// shape that an operation produced carries the naming its result was built with; a
/// primitive carries nothing and answers from its intrinsic lineage instead.
fn recorded_lineage(
    backend: &dyn ferrocad_geom::GeometryBackend,
    shape: &ferrocad_geom::Shape,
) -> Option<ferrocad_geom::Lineage> {
    backend
        .shape_hash(shape)
        .ok()
        .and_then(ferrocad_geom::lineage_store::get)
}

/// The sub-shape the shape's recorded element map names, if one is recorded.
fn recorded_element(
    backend: &dyn ferrocad_geom::GeometryBackend,
    shape: &ferrocad_geom::Shape,
    name: &str,
) -> Option<ferrocad_geom::Shape> {
    recorded_lineage(backend, shape).and_then(|lineage| lineage.map().get(name).cloned())
}

/// The sub-shape a public element name names, the way `Shape.getElement` resolves it.
///
/// Part-design features use this rather than the document lineage: after a
/// boolean the lineage's `Face6` can point at a different face than the shape's
/// element map does, and a caller names faces the way `getElement` reads them.
pub(crate) fn element_by_name(shape: &ferrocad_geom::Shape, name: &str) -> Option<ferrocad_geom::Shape> {
    let backend = crate::backend();
    recorded_element(backend.as_ref(), shape, name).or_else(|| backend.resolve(shape, name))
}

fn get_element(request: &Value) -> Result<Value, String> {
    let name = request
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `name` string".to_string())?;
    let silent = request
        .get("silent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resolved = with_shape(request, |backend, shape| {
        require_topology(backend)?;
        // Prefer the element map the operation recorded for this shape: a positional
        // resolve answers the kernel's current order, which is exactly what a stable
        // name must not depend on. A primitive carries no recorded map and still
        // answers from the positional resolve.
        if let Some(found) = recorded_element(backend, shape, name) {
            return Ok(Some(handle_of(found)));
        }
        Ok(backend.resolve(shape, name).map(handle_of))
    })?;
    match resolved {
        Some(shape) => Ok(json!({ "shape": shape })),
        None if silent => Ok(json!({ "shape": null })),
        None => Err(format!(
            "no element named {name:?} in this shape; expected a name such as \"Face1\" or \"Edge3\""
        )),
    }
}

/// Enumerate the elements of one kind, keyed by their names.
///
/// The kinds are upstream's prefixes (`Face`, `Edge`, …); the result carries the
/// kernel's own names, so `shapesByName("Face")["Face1"]` is the same sub-shape
/// `getElement("Face1")` answers. This is FerroCAD's enumeration read, not
/// upstream's `mapShapes`, which builds a map from relation pairs (see the module
/// docs).
fn shapes_by_name(request: &Value) -> Result<Value, String> {
    let name = request
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "request has no `kind` string (Face, Edge, Vertex, Solid, Shell or Wire)".to_string()
        })?;
    let kind = element_kind(name).ok_or_else(|| {
        format!(
            "unknown element kind {name:?}; expected one of Face, Edge, Vertex, Solid, Shell, Wire"
        )
    })?;
    with_shape(request, |backend, shape| {
        require_topology(backend)?;
        let mut shapes = Map::new();
        for element in backend.elements(shape, kind) {
            shapes.insert(element.name, handle_of(element.shape));
        }
        Ok(json!({ "shapes": Value::Object(shapes) }))
    })
}

/// The mapped-name history behind one element name, if the shape carries one.
///
/// Upstream's `getElementHistory(name)` answers `(tag, original, [intermediates])`
/// or `None`. There are no document hashes here, so `tag` is `0`. The intermediates
/// are the producers the element map records: the one an operation attached to the
/// result (see [`ferrocad_geom::lineage_store`], which the booleans fill), or the
/// shape's intrinsic lineage when nothing was recorded, which is what a primitive
/// carries. An element the map only names after itself has no operation history and
/// answers `null`, as upstream does.
fn get_element_history(request: &Value) -> Result<Value, String> {
    let name = request
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `name` string".to_string())?;
    with_shape(request, |backend, shape| {
        let lineage = match recorded_lineage(backend, shape) {
            Some(lineage) => lineage,
            None => backend.intrinsic_lineage(shape).map_err(|error| {
                format!("the geometry backend cannot report an element lineage: {error}")
            })?,
        };
        if lineage.map().is_empty() && lineage.reverse().is_empty() {
            return Err(
                "the geometry backend keeps no element lineage in this host".to_string(),
            );
        }
        let producers = lineage.reverse().get(name).unwrap_or(&[]);
        let has_history = producers.iter().any(|producer| producer != name);
        if !has_history {
            return Ok(json!({ "history": null }));
        }
        Ok(json!({
            "history": {
                "tag": 0,
                "original": name,
                "intermediates": producers,
            }
        }))
    })
}

verb_group! {
    "faces": "List a shape's faces as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: faces,

    "edges": "List a shape's edges as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: edges,

    "vertexes": "List a shape's vertices as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: vertexes,

    "solids": "List a shape's solids as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: solids,

    "shells": "List a shape's shells as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: shells,

    "wires": "List a shape's wires as handles.", writes: false,
    args: [ SHAPE ], result: "{shapes: [handle]}", handler: wires,

    "childShapes": "List a shape's immediate sub-shapes, one topology level down.",
    writes: false,
    args: [ SHAPE ],
    result: "{shapes: [handle]}",
    handler: child_shapes,

    "ancestorsOfType": "List the ancestors of one sub-shape that are of a kind.",
    writes: false,
    args: [
        SHAPE,
        arg("element", Kind::Handle, true, None, "the sub-shape whose ancestors to list"),
        arg("kind", Kind::String, true, None, "Face, Edge, Vertex, Wire, Shell or Solid"),
    ],
    result: "{shapes: [handle]}",
    handler: ancestors_of_type,

    "getElement": "Resolve an element name (Face1) to its sub-shape.", writes: false,
    args: [
        SHAPE,
        arg("name", Kind::String, true, None, "the element name, such as Face1 or Edge3"),
        arg("silent", Kind::Boolean, false, Some("false"), "answer null instead of refusing a missing name"),
    ],
    result: "{shape: handle|null}",
    handler: get_element,

    "shapesByName": "Enumerate a shape's elements of one kind, keyed by name.", writes: false,
    args: [
        SHAPE,
        arg("kind", Kind::String, true, None, "Face, Edge, Vertex, Solid, Shell or Wire"),
    ],
    result: "{shapes: {name: handle}}",
    handler: shapes_by_name,

    "getElementHistory": "Report the mapped-name history behind an element name.", writes: false,
    args: [
        SHAPE,
        arg("name", Kind::String, true, None, "the element name, such as Face1"),
    ],
    result: "{history: {tag, original, intermediates}|null}",
    handler: get_element_history,

    "getChildShapes": "List sub-shapes of a type, minus those inside an avoided type.",
    writes: false,
    args: [
        SHAPE,
        arg("kind", Kind::String, true, None, "Face, Edge, Vertex, Wire, Shell or Solid"),
        arg("avoid", Kind::String, false, None, "a type not to descend into"),
    ],
    result: "{shapes: [handle]}",
    handler: crate::geometry::get_child_shapes,

    "findSubShapesWithSharedVertex": "Find sub-shapes whose vertex set matches a probe.",
    writes: false,
    args: [
        SHAPE,
        arg("other", Kind::Handle, true, None, "the Face, Edge or Vertex to search for"),
        arg("needName", Kind::Boolean, false, Some("false"), "answer (name, shape) pairs"),
        arg("checkGeometry", Kind::Boolean, false, Some("true"), "also compare the geometry"),
        arg("tol", Kind::Number, false, Some("1e-7"), "the vertex tolerance"),
        arg("atol", Kind::Number, false, Some("1e-12"), "the angular tolerance"),
        arg("singleResult", Kind::Boolean, false, Some("false"), "stop after the first match"),
    ],
    result: "{names: [string], shapes: [handle]}",
    handler: crate::geometry::find_shared_vertex,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::handle;

    fn setup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| crate::register(std::sync::Arc::new(ferrocad_occt::OcctBackend::new())));
    }

    /// A 60 x 40 x 5 box's shape handle.
    fn box_shape() -> Value {
        crate::geometry::make_box(&json!({
            "length": 60.0,
            "width": 40.0,
            "height": 5.0,
        }))
        .expect("a box")
        .get("shape")
        .cloned()
        .expect("a shape handle")
    }

    fn call(name: &str, request: Value) -> Value {
        handle(name, &request)
            .unwrap_or_else(|| panic!("the elements group serves {name}"))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// `Face1` resolves to the first face the `faces` list answers.
    #[test]
    fn get_element_resolves_the_named_sub_shape() {
        setup();
        let shape = box_shape();
        let listed = call("faces", json!({ "shape": shape.clone() }))["shapes"]
            .as_array()
            .expect("the box has faces")
            .first()
            .cloned()
            .expect("at least one face");

        let resolved = call("getElement", json!({ "shape": shape, "name": "Face1" }));
        assert_eq!(
            crate::geometry::shape_type(&json!({ "shape": resolved["shape"] }))
                .expect("a kind")["shapeType"],
            json!("Face"),
        );
        let same = crate::shapes::handle(
            "isSame",
            &json!({ "shape": resolved["shape"], "other": listed }),
        )
        .expect("the shapes group serves isSame")
        .expect("two faces compare");
        assert_eq!(same["same"], json!(true), "Face1 is the first face the list answers");
    }

    /// A missing name refuses with the name in the message, unless silenced.
    #[test]
    fn get_element_names_the_missing_element() {
        setup();
        let shape = box_shape();
        let error = handle("getElement", &json!({ "shape": shape.clone(), "name": "Face99" }))
            .expect("the elements group serves getElement")
            .expect_err("a box has no Face99");
        assert!(error.contains("Face99"), "the refusal names it: {error}");

        let silenced = call(
            "getElement",
            json!({ "shape": shape, "name": "Face99", "silent": true }),
        );
        assert!(silenced["shape"].is_null(), "silent answers null: {silenced}");
    }

    /// `shapesByName` keys every element by the same name `getElement` resolves.
    #[test]
    fn shapes_by_name_names_every_element_of_a_kind() {
        setup();
        let shape = box_shape();
        let answer = call("shapesByName", json!({ "shape": shape.clone(), "kind": "Face" }));
        let shapes = answer["shapes"].as_object().expect("a name -> handle object");
        assert_eq!(shapes.len(), 6, "a box has six faces: {answer}");
        for (name, element) in shapes {
            let resolved = call(
                "getElement",
                json!({ "shape": shape.clone(), "name": name }),
            );
            let same = crate::shapes::handle(
                "isSame",
                &json!({ "shape": resolved["shape"], "other": element }),
            )
            .expect("the shapes group serves isSame")
            .expect("two faces compare");
            assert_eq!(
                same["same"],
                json!(true),
                "{name} resolves to the same sub-shape mapShapes parks"
            );
        }

        let error = handle("shapesByName", &json!({ "shape": shape, "kind": "Faces" }))
            .expect("the elements group serves shapesByName")
            .expect_err("the kind is the prefix, not the plural property");
        assert!(error.contains("Faces"), "an unknown kind names it: {error}");
    }

    /// A primitive carries no operation history; the verb says so rather than
    /// inventing one.
    #[test]
    fn element_history_is_absent_for_a_primitive() {
        setup();
        let shape = box_shape();
        let answer = call(
            "getElementHistory",
            json!({ "shape": shape, "name": "Face1" }),
        );
        assert!(answer["history"].is_null(), "a box has no history: {answer}");
    }
}
