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

// --- curve/surface DTOs and the parametric builders ----------------------

// jco returns typed arrays and `{tag, val}` variants; the Rust half reads JSON
// with plain arrays, so flatten one level of typed arrays on the way out.
function plain(value) {
  if (value === undefined || value === null) return value;
  if (ArrayBuffer.isView(value)) return Array.from(value);
  if (Array.isArray(value)) return value.map(plain);
  if (typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value)) out[key] = plain(value[key]);
    return out;
  }
  return value;
}

function floats(values) {
  return new Float64Array(values);
}

function ints(values) {
  return new Int32Array(values);
}

function vec3s(values) {
  return values.map((value) => vec3(value));
}

function shapesFrom(json) {
  return JSON.parse(json).map((id) => entry(id).shape);
}

function toCircle(value) {
  return { center: value.center, normal: value.normal, xAxis: value.xAxis, radius: value.radius };
}

function toEllipse(value) {
  return {
    center: value.center,
    normal: value.normal,
    xAxis: value.xAxis,
    majorRadius: value.majorRadius,
    minorRadius: value.minorRadius,
  };
}

function toHyperbola(value) {
  return toEllipse(value);
}

function toParabola(value) {
  return { vertex: value.vertex, normal: value.normal, xAxis: value.xAxis, focal: value.focal };
}

function toNurbsCurve(value) {
  return {
    degree: value.degree,
    knots: floats(value.knots),
    mults: ints(value.mults),
    poles: vec3s(value.poles),
    weights: floats(value.weights),
    periodic: value.periodic,
  };
}

function toEdgeCurve(value) {
  const val = value.val;
  switch (value.tag) {
    case 'line':
      return { tag: 'line', val: { origin: val.origin, direction: val.direction } };
    case 'line-segment':
      return { tag: 'line-segment', val: { start: val.start, end: val.end } };
    case 'circle':
      return { tag: 'circle', val: toCircle(val) };
    case 'arc':
      return { tag: 'arc', val: { circle: toCircle(val.circle), first: val.first, last: val.last } };
    case 'ellipse':
      return { tag: 'ellipse', val: toEllipse(val) };
    case 'elliptical-arc':
      return { tag: 'elliptical-arc', val: { ellipse: toEllipse(val.ellipse), first: val.first, last: val.last } };
    case 'hyperbola':
      return { tag: 'hyperbola', val: toHyperbola(val) };
    case 'arc-of-hyperbola':
      return { tag: 'arc-of-hyperbola', val: { hyperbola: toHyperbola(val.hyperbola), first: val.first, last: val.last } };
    case 'parabola':
      return { tag: 'parabola', val: toParabola(val) };
    case 'arc-of-parabola':
      return { tag: 'arc-of-parabola', val: { parabola: toParabola(val.parabola), first: val.first, last: val.last } };
    case 'bezier':
      return { tag: 'bezier', val: { poles: vec3s(val.poles), weights: floats(val.weights), first: val.first, last: val.last } };
    case 'bspline':
      return { tag: 'bspline', val: toNurbsCurve(val) };
    default:
      throw new Error(`ferrocad WIT bridge: unknown edge-curve tag ${value.tag}`);
  }
}

function toSurfaceData(value) {
  const val = value.val;
  switch (value.tag) {
    case 'plane':
      return { tag: 'plane', val: { origin: val.origin, xDir: val.xDir, yDir: val.yDir, normal: val.normal } };
    case 'cylinder':
      return { tag: 'cylinder', val: { origin: val.origin, axis: val.axis, xDir: val.xDir, radius: val.radius, direct: val.direct } };
    case 'sphere':
      return { tag: 'sphere', val: { center: val.center, axis: val.axis, xDir: val.xDir, radius: val.radius, direct: val.direct } };
    case 'cone':
      return { tag: 'cone', val: { origin: val.origin, axis: val.axis, xDir: val.xDir, radius: val.radius, semiAngle: val.semiAngle, direct: val.direct } };
    case 'torus':
      return { tag: 'torus', val: { center: val.center, axis: val.axis, xDir: val.xDir, majorRadius: val.majorRadius, minorRadius: val.minorRadius, direct: val.direct } };
    case 'other':
      return { tag: 'other', val: { typeId: val.typeId } };
    default:
      throw new Error(`ferrocad WIT bridge: unknown surface-data tag ${value.tag}`);
  }
}

function toSurfaceSpec(value) {
  const val = value.val;
  switch (value.tag) {
    case 'plane':
      return { tag: 'plane', val: { origin: val.origin, normal: val.normal, xDir: val.xDir, direct: val.direct } };
    case 'cylinder':
      return { tag: 'cylinder', val: { origin: val.origin, axis: val.axis, xDir: val.xDir, radius: val.radius, direct: val.direct } };
    case 'cone':
      return { tag: 'cone', val: { origin: val.origin, axis: val.axis, xDir: val.xDir, radius: val.radius, semiAngle: val.semiAngle, direct: val.direct } };
    case 'sphere':
      return { tag: 'sphere', val: { center: val.center, axis: val.axis, xDir: val.xDir, radius: val.radius, direct: val.direct } };
    case 'torus':
      return { tag: 'torus', val: { center: val.center, axis: val.axis, xDir: val.xDir, majorRadius: val.majorRadius, minorRadius: val.minorRadius, direct: val.direct } };
    default:
      throw new Error(`ferrocad WIT bridge: unknown surface-spec tag ${value.tag}`);
  }
}

function toBsplineEdit(value) {
  const val = value.val;
  switch (value.tag) {
    case 'increase-degree':
      return { tag: 'increase-degree', val: { degree: val.degree } };
    case 'increase-multiplicity':
      return { tag: 'increase-multiplicity', val: { index: val.index, multiplicity: val.multiplicity } };
    case 'increase-multiplicity-range':
      return { tag: 'increase-multiplicity-range', val: { fromIndex: val.fromIndex, toIndex: val.toIndex, multiplicity: val.multiplicity } };
    case 'increment-multiplicity':
      return { tag: 'increment-multiplicity', val: { fromIndex: val.fromIndex, toIndex: val.toIndex, increment: val.increment } };
    case 'insert-knots':
      return { tag: 'insert-knots', val: { knots: floats(val.knots), multiplicities: ints(val.multiplicities), tolerance: val.tolerance, add: val.add } };
    case 'set-knot':
      return { tag: 'set-knot', val: { index: val.index, value: val.value, multiplicity: val.multiplicity ?? undefined } };
    case 'segment':
      return { tag: 'segment', val: { u1: val.u1, u2: val.u2 } };
    case 'remove-knot':
      return { tag: 'remove-knot', val: { index: val.index, multiplicity: val.multiplicity, tolerance: val.tolerance } };
    case 'set-periodicity':
      return { tag: 'set-periodicity', val: { periodic: val.periodic } };
    default:
      throw new Error(`ferrocad WIT bridge: unknown bspline-edit tag ${value.tag}`);
  }
}

export function makeWire(edgesJson) {
  return register(backend.makeWire(shapesFrom(edgesJson)));
}

export function makeFace(wiresJson) {
  return register(backend.makeFace(shapesFrom(wiresJson)));
}

export function makeShell(facesJson) {
  return register(backend.makeShell(shapesFrom(facesJson)));
}

export function makeFilledFace(edgesJson) {
  return register(backend.makeFilledFace(shapesFrom(edgesJson)));
}

export function makeSolid(shell) {
  return register(backend.makeSolid(entry(shell).shape));
}

export function makeLoft(wiresJson, solid) {
  return register(backend.makeLoft(shapesFrom(wiresJson), solid));
}

export function makeRuledSurface(first, second) {
  return register(backend.makeRuledSurface(entry(first).shape, entry(second).shape));
}

export function makePipe(spine, profile, tolerance) {
  return register(backend.makePipe(entry(spine).shape, entry(profile).shape, tolerance));
}

export function makeBsplineEdge(pointsJson, periodic) {
  return register(backend.makeBsplineEdge(vec3s(JSON.parse(pointsJson)), periodic));
}

export function makeBsplinePoles(polesJson, degree, periodic) {
  return register(backend.makeBsplinePoles(vec3s(JSON.parse(polesJson)), degree, periodic));
}

export function bsplineSurfaceFace(rowsJson) {
  return register(backend.bsplineSurfaceFace(JSON.parse(rowsJson).map((row) => vec3s(row))));
}

export function makeShapeFromMesh(pointsJson, facetsJson, tolerance, sew) {
  return register(
    backend.makeShapeFromMesh(
      vec3s(JSON.parse(pointsJson)),
      JSON.parse(facetsJson).map((facet) => ({ a: facet.a, b: facet.b, c: facet.c })),
      tolerance,
      sew,
    ),
  );
}

export function makeHelix(pitch, height, radius, angle, left) {
  return register(backend.makeHelix(pitch, height, radius, angle, left));
}

export function makeThread(pitch, depth, height, radius) {
  return register(backend.makeThread(pitch, depth, height, radius));
}

export function makeEdge(curveJson) {
  return register(backend.makeEdge(toEdgeCurve(JSON.parse(curveJson))));
}

export function makeFaceOnSurface(surfaceJson, wiresJson) {
  return register(backend.makeFaceOnSurface(toSurfaceSpec(JSON.parse(surfaceJson)), shapesFrom(wiresJson)));
}

export function makeFaceOnBand(surfaceJson, u1, u2, v1, v2) {
  return register(backend.makeFaceOnBand(toSurfaceSpec(JSON.parse(surfaceJson)), u1, u2, v1, v2));
}

export function bsplineSurfaceInterpolate(rowsJson) {
  const value = backend.bsplineSurfaceInterpolate(JSON.parse(rowsJson).map((row) => vec3s(row)));
  return JSON.stringify(plain(value));
}

export function bsplineEditCurve(curveJson, editJson) {
  const value = backend.bsplineEditCurve(toNurbsCurve(JSON.parse(curveJson)), toBsplineEdit(JSON.parse(editJson)));
  return JSON.stringify(plain(value));
}

export function makeWires(id, op, tolerance) {
  return register(entry(id).shape.makeWires(op, tolerance));
}

export function removeInternalWires(id, minimumArea) {
  return register(entry(id).shape.removeInternalWires(minimumArea));
}

export function reflectLines(id, viewJson, positionJson, upJson, edgeType, visible, onShape) {
  return register(
    entry(id).shape.reflectLines(
      vec3(JSON.parse(viewJson)),
      vec3(JSON.parse(positionJson)),
      vec3(JSON.parse(upJson)),
      edgeType,
      visible,
      onShape,
    ),
  );
}

export function filletVariable(id, edgesJson, startsJson, endsJson) {
  return register(
    entry(id).shape.filletVariable(
      shapesFrom(edgesJson),
      floats(JSON.parse(startsJson)),
      floats(JSON.parse(endsJson)),
    ),
  );
}

export function extrude(id, vectorJson) {
  return register(entry(id).shape.extrude(vec3(JSON.parse(vectorJson))));
}

export function curveOf(id) {
  return JSON.stringify(plain(entry(id).shape.curveOf()));
}

export function surfaceType(id) {
  return entry(id).shape.surfaceType() ?? '';
}

export function surfaceData(id) {
  const value = entry(id).shape.surfaceData();
  return value ? JSON.stringify(plain(value)) : '';
}

export function faceCurveOnSurface(id, edge) {
  const value = entry(id).shape.faceCurveOnSurface(entry(edge).shape);
  return value ? JSON.stringify(plain(value)) : '';
}

export function makeThickness(id, closingFacesJson, thickness, tolerance) {
  return register(entry(id).shape.makeThickness(shapesFrom(closingFacesJson), thickness, tolerance));
}

export function makeOffset(id, distance, join) {
  return register(entry(id).shape.makeOffset(distance, join));
}

export function addWireToFace(id, wire) {
  return register(entry(id).shape.addWireToFace(entry(wire).shape));
}

export function defeature(id, facesJson) {
  return register(entry(id).shape.defeature(shapesFrom(facesJson)));
}

export function project(id, toolsJson) {
  return register(entry(id).shape.project(shapesFrom(toolsJson)));
}

export function projectShape(id, tool, directionJson, parallel) {
  return register(
    entry(id).shape.projectShape(entry(tool).shape, vec3(JSON.parse(directionJson)), parallel),
  );
}

export function makeEvolved(id, profile, join, axeProfile, solid, profileOnSpine, tolerance) {
  return register(
    entry(id).shape.makeEvolved(entry(profile).shape, join, axeProfile, solid, profileOnSpine, tolerance),
  );
}

export function fixTolerance(id, value, kind) {
  return entry(id).shape.fixTolerance(value, kind);
}

export function limitTolerance(id, tmin, tmax, kind) {
  return entry(id).shape.limitTolerance(tmin, tmax, kind);
}

export function edgeCenterOfCurvatureAt(id, t) {
  return JSON.stringify(plain(entry(id).shape.edgeCenterOfCurvatureAt(t)));
}

export function makeCompSolid(solidsJson) {
  return register(backend.makeCompSolid(shapesFrom(solidsJson)));
}

export function makeShellFromWires(wiresJson) {
  return register(backend.makeShellFromWires(shapesFrom(wiresJson)));
}

export function makeFaces(wiresJson) {
  return register(backend.makeFaces(shapesFrom(wiresJson)));
}

export function fromIgesBytes(bytes) {
  return register(backend.fromIgesBytes(bytes));
}

export function nullShape() {
  return register(backend.nullShape());
}
