// The browser half of the WIT geometry lane.
//
// This worker imports the jco-transpiled `ferrocad:geometry@0.1.0` component and
// owns every guest `Shape` resource. Handles never cross the thread boundary:
// the main thread sees small integer ids, and this table maps them to resources.
// Terminating the worker (the adapter's coarse `cancel()`) drops the whole table,
// which is what makes pre-termination ids stale rather than silently aliased.
//
// The generated module instantiates its 30 MB core wasm at import time (top-level
// await). Chrome drops messages posted to a module worker before that evaluation
// completes, so the adapter queues requests and this worker signals `__ready` at
// the end (see the bottom of this file).
import { backend, _util } from './generated/ferrocad_geometry.js';

const postLog = (message) => self.postMessage({ __log: message });

/** @type {Map<number, any>} adapter-owned id -> guest Shape resource */
const shapes = new Map();
let nextHandle = 1;

function register(shape) {
  if (shape === undefined || shape === null) return null;
  const handle = nextHandle++;
  shapes.set(handle, shape);
  return handle;
}

function lookup(handle) {
  const shape = shapes.get(handle);
  if (shape === undefined) {
    throw new HostError('StaleShape', `unknown shape handle ${handle}`);
  }
  return shape;
}

function drop(handle) {
  const shape = shapes.get(handle);
  if (shape === undefined) return false;
  shapes.delete(handle);
  try {
    shape[Symbol.dispose]?.();
  } catch {
    // The instance may already be stopping; a failed dispose is not fatal.
  }
  return true;
}

/// A non-result error from this host (unknown handle, bad bytes), as opposed to
/// a declared WIT `error` variant, which arrives as the thrown error's `payload`.
class HostError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

function toPlacement(value) {
  if (!value) throw new HostError('InvalidArgument', 'placement is required');
  const rotation = value.rotation ?? {};
  const q = rotation.q;
  return {
    base: { x: value.base.x, y: value.base.y, z: value.base.z },
    rotation: {
      q: q instanceof Float64Array ? q : new Float64Array(q ?? [0, 0, 0, 1]),
      rawAxis: rotation.rawAxis
        ? { x: rotation.rawAxis.x, y: rotation.rawAxis.y, z: rotation.rawAxis.z }
        : undefined,
    },
  };
}

function toMatrix(value) {
  if (!value) throw new HostError('InvalidArgument', 'matrix is required');
  const m = value.m;
  return { m: m instanceof Float64Array ? m : new Float64Array(m) };
}

function encodeError(error) {
  if (error instanceof HostError) {
    return { tag: 'host', code: error.code, message: error.message };
  }
  if (_util.isComponentError(error)) {
    const payload = error.payload;
    // WIT `variant error`: { tag, val } where val is a string or a record.
    const message =
      typeof payload?.val === 'string'
        ? payload.val
        : payload?.val?.message ?? String(payload?.val ?? error.message);
    return { tag: payload?.tag ?? 'component', message };
  }
  return { tag: 'host', code: 'Trap', message: String(error?.message ?? error) };
}

/// Encode a Uint8Array as a transferable buffer, copying if it is a view.
function transferable(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  return view.byteOffset === 0 && view.byteLength === view.buffer.byteLength
    ? view
    : view.slice();
}

const handlers = {
  async capabilities() {
    return backend.capabilities();
  },
  async makeBox(dx, dy, dz) {
    return register(await backend.makeBox(dx, dy, dz));
  },
  async loadShape(bytes) {
    const data = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    return register(await backend.loadShape(data));
  },
  drop(handle) {
    return drop(handle);
  },
  async elements(handle, kind) {
    return await lookup(handle).elements(kind);
  },
  async resolve(handle, name) {
    return register(await lookup(handle).resolve(name));
  },
  async subShapes(handle, kind) {
    return (await lookup(handle).subShapes(kind)).map(register);
  },
  async isEdgeDegenerate(handle, edge) {
    return await lookup(handle).isEdgeDegenerate(edge);
  },
  async fillet(handle, edges, radius) {
    return register(await lookup(handle).fillet(edges, radius));
  },
  async fuse(handle, other, tolerance) {
    return register(await lookup(handle).fuse(lookup(other), tolerance));
  },
  async cut(handle, other, tolerance) {
    return register(await lookup(handle).cut(lookup(other), tolerance));
  },
  async place(handle, placement) {
    return register(await lookup(handle).place(toPlacement(placement)));
  },
  async moved(handle, placement) {
    return register(await lookup(handle).moved(toPlacement(placement)));
  },
  async transformGeometry(handle, matrix) {
    return register(await lookup(handle).transformGeometry(toMatrix(matrix)));
  },
  async bounds(handle) {
    return (await lookup(handle).bounds()) ?? null;
  },
  async massProperties(handle) {
    return (await lookup(handle).massProperties()) ?? null;
  },
  async shapeTolerance(handle) {
    return await lookup(handle).shapeTolerance();
  },
  async shapeHash(handle) {
    // The guest value is a u64; stringify so the reply is JSON-safe.
    return String(await lookup(handle).shapeHash());
  },
  async isValid(handle) {
    return await lookup(handle).isValid();
  },
  async elementKind(handle) {
    return (await lookup(handle).elementKind()) ?? null;
  },
  async countSubShapes(handle, kind) {
    return String(await lookup(handle).countSubShapes(kind));
  },
  async tessellateBinary(handle, options) {
    const bytes = await lookup(handle).tessellateBinary(options);
    return { bytes: transferable(bytes) };
  },
  async saveShape(handle) {
    const bytes = await lookup(handle).saveShape();
    return { bytes: transferable(bytes) };
  },
};

self.onmessage = async (event) => {
  const { id, op, handle, args = [] } = event.data ?? {};
  const handler = handlers[op];
  if (typeof handler !== 'function') {
    self.postMessage({ id, ok: false, error: { tag: 'host', code: 'UnknownOp', message: `unknown op ${op}` } });
    return;
  }
  try {
    const value = handle === undefined ? await handler(...args) : await handler(handle, ...args);
    const transfer = value?.bytes instanceof Uint8Array ? [value.bytes.buffer] : [];
    self.postMessage({ id, ok: true, value }, transfer);
  } catch (error) {
    postLog(`error ${op} #${id}: ${error?.message ?? error}`);
    self.postMessage({ id, ok: false, error: encodeError(error) });
  }
};

// A single line so a harness can tell the module finished instantiating even
// before it sends a request.
try {
  const capabilities = backend.capabilities();
  postLog(`ready, ops = ${(capabilities?.supportedOps ?? []).join(',') || '(none)'}`);
} catch (error) {
  postLog(`failed to initialise: ${error?.message ?? error}`);
}

// The module (and its top-level-await instantiation) is done and the message
// handler is installed; only now can the adapter start posting requests.
self.postMessage({ __ready: true });
