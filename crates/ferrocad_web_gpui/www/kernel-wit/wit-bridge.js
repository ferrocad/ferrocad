// The browser's WIT geometry lane, exported for the Rust shell.
//
// The component is transpiled by jco (`generated/ferrocad_geometry.js`) and its
// calls are synchronous, so the page installs this module on the main thread as
// `globalThis.__ferrocadWit` and the wasm shell calls it through wasm-bindgen.
// No worker or SharedArrayBuffer is involved: the shell already runs geometry on
// the main thread, and a worker would add a blocking hop with no UI benefit.
//
// Guest `Shape` resources never leave this module: the shell sees integer ids
// and this table owns the resources, releasing one on `drop` (the last clone's
// `BrowserShape` drop on the Rust side).
import { backend } from './generated/ferrocad_geometry.js';

let nextHandle = 1;
/** @type {Map<number, { shape: any, parent?: number, name?: string }>} */
const shapes = new Map();

function register(shape, parent, name) {
  if (shape === undefined || shape === null) return -1;
  const id = nextHandle++;
  shapes.set(id, { shape, parent, name });
  return id;
}

function entry(id) {
  const found = shapes.get(id);
  if (found === undefined) throw new Error(`ferrocad WIT bridge: stale shape ${id}`);
  return found;
}

function placement(value) {
  return {
    base: value.base,
    rotation: {
      q: new Float64Array(value.rotation.q),
      rawAxis: value.rotation.rawAxis ?? undefined,
    },
  };
}

function matrix(value) {
  return { m: new Float64Array(value.m) };
}

function vec3(value) {
  return { x: value.x, y: value.y, z: value.z };
}

function options(value) {
  return {
    linear: value.linear ?? undefined,
    angular: value.angular,
    relative: value.relative,
  };
}

export function capabilities() {
  return JSON.stringify(backend.capabilities().supportedOps);
}

export function makeBox(dx, dy, dz) {
  return register(backend.makeBox(dx, dy, dz));
}

export function makeSphere(radius, centerJson) {
  return register(backend.makeSphere(radius, vec3(JSON.parse(centerJson))));
}

export function makeCylinder(radius, height, baseJson, directionJson) {
  return register(
    backend.makeCylinder(
      radius,
      height,
      vec3(JSON.parse(baseJson)),
      vec3(JSON.parse(directionJson)),
    ),
  );
}

export function makeCone(radius1, radius2, height, baseJson, directionJson) {
  return register(
    backend.makeCone(
      radius1,
      radius2,
      height,
      vec3(JSON.parse(baseJson)),
      vec3(JSON.parse(directionJson)),
    ),
  );
}

export function makeVertex(pointJson) {
  return register(backend.makeVertex(vec3(JSON.parse(pointJson))));
}

export function loadShape(bytes) {
  return register(backend.loadShape(bytes));
}

export function drop(id) {
  const found = shapes.get(id);
  if (found === undefined) return;
  shapes.delete(id);
  try {
    found.shape[Symbol.dispose]?.();
  } catch {
    // The instance may already be stopping; a failed dispose is not fatal.
  }
}

export function elements(id, kind) {
  const { shape } = entry(id);
  return JSON.stringify(
    shape.elements(kind).map((name) => ({
      name,
      id: register(shape.resolve(name), id, name),
    })),
  );
}

export function resolve(id, name) {
  return register(entry(id).shape.resolve(name), id, name);
}

export function subShapes(id, kind) {
  return JSON.stringify(entry(id).shape.subShapes(kind).map((shape) => register(shape)));
}

// The trait takes the edge *shape*; the WIT op takes its name on a parent. A
// sub-shape from `elements`/`resolve` remembers that parent and name.
export function isDegenerate(id) {
  const found = entry(id);
  if (found.parent === undefined || found.name === undefined) return false;
  return entry(found.parent).shape.isEdgeDegenerate(found.name);
}

export function fillet(id, edgesJson, radius) {
  return register(entry(id).shape.fillet(JSON.parse(edgesJson), radius));
}

export function fuse(id, other, tolerance) {
  return register(entry(id).shape.fuse(entry(other).shape, tolerance));
}

export function cut(id, other, tolerance) {
  return register(entry(id).shape.cut(entry(other).shape, tolerance));
}

export function place(id, placementJson) {
  return register(entry(id).shape.place(placement(JSON.parse(placementJson))));
}

export function moved(id, placementJson) {
  return register(entry(id).shape.moved(placement(JSON.parse(placementJson))));
}

export function transformGeometry(id, matrixJson) {
  return register(entry(id).shape.transformGeometry(matrix(JSON.parse(matrixJson))));
}

export function bounds(id) {
  const value = entry(id).shape.bounds();
  return value ? JSON.stringify(value) : '';
}

export function massProperties(id) {
  const value = entry(id).shape.massProperties();
  return value ? JSON.stringify(value) : '';
}

export function staticMoments(id) {
  const value = entry(id).shape.staticMoments();
  return value ? JSON.stringify(value) : '';
}

export function inertiaMatrix(id) {
  const value = entry(id).shape.inertiaMatrix();
  return value ? JSON.stringify({ m: Array.from(value.m) }) : '';
}

export function principalProperties(id) {
  const value = entry(id).shape.principalProperties();
  if (!value) return '';
  return JSON.stringify({
    symmetryAxis: value.symmetryAxis,
    symmetryPoint: value.symmetryPoint,
    moments: Array.from(value.moments),
    axes: value.axes.map((axis) => ({ x: axis.x, y: axis.y, z: axis.z })),
    radiusOfGyration: Array.from(value.radiusOfGyration),
  });
}

export function shapeType(id) {
  return entry(id).shape.shapeType() ?? '';
}

export function orientation(id) {
  return entry(id).shape.orientation() ?? '';
}

export function shapeTolerance(id) {
  return entry(id).shape.shapeTolerance();
}

export function shapeHash(id) {
  return String(entry(id).shape.shapeHash());
}

export function isValid(id) {
  return entry(id).shape.isValid();
}

export function elementKind(id) {
  return entry(id).shape.elementKind() ?? '';
}

export function countSubShapes(id, kind) {
  return String(entry(id).shape.countSubShapes(kind));
}

export function tessellateBinary(id, optionsJson) {
  return entry(id).shape.tessellateBinary(options(JSON.parse(optionsJson)));
}

export function saveShape(id) {
  return entry(id).shape.saveShape();
}

export function relocate(id, placementJson) {
  return register(entry(id).shape.relocate(placement(JSON.parse(placementJson))));
}

export function transform(id, matrixJson) {
  return register(entry(id).shape.transform(matrix(JSON.parse(matrixJson))));
}

export function generalTransform(id, matrixJson) {
  return register(entry(id).shape.generalTransform(matrix(JSON.parse(matrixJson))));
}

export function sew(id, tolerance) {
  return register(entry(id).shape.sew(tolerance));
}

export function reversed(id) {
  return register(entry(id).shape.reversed());
}

export function edgeFirstVertex(id) {
  return register(entry(id).shape.edgeFirstVertex());
}

export function edgeLastVertex(id) {
  return register(entry(id).shape.edgeLastVertex());
}

export function outerWire(id) {
  return register(entry(id).shape.outerWire());
}

export function clean(id) {
  return register(entry(id).shape.clean());
}

export function refine(id) {
  return register(entry(id).shape.refine());
}

export function children(id) {
  return JSON.stringify(entry(id).shape.children().map((shape) => register(shape)));
}

export function subShapesOfType(id, kind) {
  return JSON.stringify(entry(id).shape.subShapesOfType(kind).map((shape) => register(shape)));
}

export function vertexPoint(id) {
  const value = entry(id).shape.vertexPoint();
  return value ? JSON.stringify(vec3(value)) : '';
}

export function lineDirection(id) {
  const value = entry(id).shape.lineDirection();
  return value ? JSON.stringify(vec3(value)) : '';
}

export function planarNormal(id) {
  const value = entry(id).shape.planarNormal();
  return value ? JSON.stringify(vec3(value)) : '';
}

export function optimalBounds(id, useTriangulation, useTolerance) {
  const value = entry(id).shape.optimalBounds(useTriangulation, useTolerance);
  return value ? JSON.stringify(value) : '';
}

export function edgeParameterRange(id) {
  const value = entry(id).shape.edgeParameterRange();
  return JSON.stringify({ first: value.first, last: value.last });
}

export function faceParameterRange(id) {
  const value = entry(id).shape.faceParameterRange();
  return JSON.stringify({ u0: value.u0, u1: value.u1, v0: value.v0, v1: value.v1 });
}

export function surfaceBounds(id) {
  const value = entry(id).shape.surfaceBounds();
  return JSON.stringify({ u0: value.u0, u1: value.u1, v0: value.v0, v1: value.v1 });
}

export function surfacePeriodicity(id) {
  const value = entry(id).shape.surfacePeriodicity();
  return JSON.stringify({
    uPeriodic: value.uPeriodic,
    vPeriodic: value.vPeriodic,
    uPeriod: value.uPeriod,
    vPeriod: value.vPeriod,
  });
}

export function faceIsPartOfDomain(id, u, v) {
  return entry(id).shape.faceIsPartOfDomain(u, v);
}

export function edgeValueAt(id, t) {
  return JSON.stringify(vec3(entry(id).shape.edgeValueAt(t)));
}

export function edgeDerivativeAt(id, t, order) {
  return JSON.stringify(vec3(entry(id).shape.edgeDerivativeAt(t, order)));
}

export function edgeCurvatureAt(id, t) {
  return entry(id).shape.edgeCurvatureAt(t);
}

export function edgeParameterByLength(id, length, tolerance) {
  return entry(id).shape.edgeParameterByLength(length, tolerance);
}

export function edgeDiscretize(id, mode, value, curvature, minimum, first, last) {
  return JSON.stringify(
    entry(id).shape.edgeDiscretize(mode, value, curvature, minimum, first, last).map(vec3),
  );
}

export function faceValueAt(id, u, v) {
  return JSON.stringify(vec3(entry(id).shape.faceValueAt(u, v)));
}

export function faceCurvatureAt(id, u, v) {
  const value = entry(id).shape.faceCurvatureAt(u, v);
  return JSON.stringify({ min: value.min, max: value.max });
}

export function faceDerivativeAt(id, u, v, order) {
  const value = entry(id).shape.faceDerivativeAt(u, v, order);
  return JSON.stringify({ du: vec3(value.du), dv: vec3(value.dv) });
}

export function faceUvNodes(id) {
  return JSON.stringify(entry(id).shape.faceUvNodes().map((node) => ({ u: node.u, v: node.v })));
}

export function surfaceNormal(id, u, v) {
  return JSON.stringify(vec3(entry(id).shape.surfaceNormal(u, v)));
}

export function surfaceParameter(id, pointJson) {
  const value = entry(id).shape.surfaceParameter(JSON.parse(pointJson));
  return JSON.stringify({ u: value.u, v: value.v });
}

export function surfaceCurvature(id, u, v) {
  const value = entry(id).shape.surfaceCurvature(u, v);
  return JSON.stringify({ min: value.min, max: value.max });
}

export function globalTolerance(id, mode) {
  return entry(id).shape.globalTolerance(mode);
}

export function isClosed(id) {
  return entry(id).shape.isClosed();
}

export function isEqual(a, b) {
  return entry(a).shape.isEqual(entry(b).shape);
}

export function isPartner(a, b) {
  return entry(a).shape.isPartner(entry(b).shape);
}

export function distToShape(a, b) {
  const value = entry(a).shape.distToShape(entry(b).shape);
  return JSON.stringify({
    distance: value.distance,
    first: vec3(value.first),
    second: vec3(value.second),
  });
}

export function toNurbs(id) {
  return register(entry(id).shape.toNurbs());
}

export function complement(id) {
  return register(entry(id).shape.complement());
}

export function shellFreeEdges(id) {
  return register(entry(id).shape.shellFreeEdges());
}

export function faceValidate(id) {
  return register(entry(id).shape.faceValidate());
}

export function fixShape(id, precision, minTolerance, maxTolerance) {
  return register(entry(id).shape.fixShape(precision, minTolerance, maxTolerance));
}

export function connectEdgesToWires(id, shared, tolerance) {
  return register(entry(id).shape.connectEdgesToWires(shared, tolerance));
}

export function splitEdge(id, parametersJson) {
  return register(entry(id).shape.splitEdge(new Float64Array(JSON.parse(parametersJson))));
}

export function withOrientation(id, orientation) {
  return register(entry(id).shape.withOrientation(orientation));
}

export function section(id, other) {
  return register(entry(id).shape.section(entry(other).shape));
}

export function slice(id, directionJson, distance) {
  return JSON.stringify(
    entry(id)
      .shape.slice(JSON.parse(directionJson), distance)
      .map((shape) => register(shape)),
  );
}

export function isSeam(id, face) {
  return entry(id).shape.isSeam(entry(face).shape);
}

export function isInside(id, pointJson, tolerance, checkFace) {
  return entry(id).shape.isInside(JSON.parse(pointJson), tolerance, checkFace);
}

export function faceNormalAt(id, u, v) {
  return JSON.stringify(vec3(entry(id).shape.faceNormalAt(u, v)));
}

export function brepString(id) {
  return entry(id).shape.brepString();
}

export function dumpString(id) {
  return entry(id).shape.dumpString();
}

export function brepBinary(id) {
  return entry(id).shape.brepBinary();
}

export function stepBytes(id) {
  return entry(id).shape.stepBytes();
}

export function igesBytes(id) {
  return entry(id).shape.igesBytes();
}

export function stlBytes(id, deflection) {
  return entry(id).shape.stlBytes(deflection);
}

export function toleranceIn(id, minimum, maximum, kind) {
  return JSON.stringify(
    entry(id)
      .shape.toleranceIn(minimum, maximum, kind)
      .map((shape) => register(shape)),
  );
}

export function toleranceOver(id, value, kind) {
  return JSON.stringify(
    entry(id)
      .shape.toleranceOver(value, kind)
      .map((shape) => register(shape)),
  );
}

export function childShapesOfType(id, kind, avoid) {
  return JSON.stringify(
    entry(id)
      .shape.childShapesOfType(kind, avoid)
      .map((shape) => register(shape)),
  );
}

export function common(id, other, tolerance) {
  return register(entry(id).shape.common(entry(other).shape, tolerance));
}

export function chamfer(id, edgesJson, d1, d2) {
  return register(entry(id).shape.chamfer(JSON.parse(edgesJson), d1, d2));
}

export function revolve(id, centerJson, axisJson, angle) {
  return register(
    entry(id).shape.revolve(vec3(JSON.parse(centerJson)), vec3(JSON.parse(axisJson)), angle),
  );
}

// `ancestors` names elements on the receiver, so resolve each name to a handle
// and remember the parent exactly as `elements` does.
export function ancestors(id, element, kind) {
  const { shape } = entry(id);
  return JSON.stringify(
    shape.ancestors(element, kind).map((name) => ({
      name,
      id: register(shape.resolve(name), id, name),
    })),
  );
}

export function continuity(id, a, b) {
  return entry(id).shape.continuity(a, b);
}

export function generalFuse(shapesJson, tolerance) {
  const shapes = JSON.parse(shapesJson).map((id) => entry(id).shape);
  return register(backend.generalFuse(shapes, tolerance));
}

export function makeCompound(shapesJson) {
  const shapes = JSON.parse(shapesJson).map((id) => entry(id).shape);
  return register(backend.makeCompound(shapes));
}

export function fromStepBytes(bytes) {
  return register(backend.fromStepBytes(bytes));
}

export function fromBrepString(brep) {
  return register(backend.fromBrepString(brep));
}

export function fromBrepBinary(bytes) {
  return register(backend.fromBrepBinary(bytes));
}
