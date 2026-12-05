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
