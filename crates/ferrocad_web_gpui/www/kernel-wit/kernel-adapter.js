// Main-thread client for the WIT geometry worker.
//
// The API mirrors the Rust `WasmGeometryHost` shape: async calls return opaque
// shape handles, and `cancel()` retires the worker and respawns it. A handle is
// an adapter-local id paired with the generation that minted it, so a handle
// from before a `cancel()` is refused after the respawn instead of aliasing a
// fresh resource (the same token+generation rule the desktop host enforces).
//
// This is the browser analogue of `ShapeLease`, not a `GeometryBackend` impl:
// the guest is JS, so it cannot be installed into the Rust shell as a trait
// object. It exists to prove and exercise the lane end to end.

/** A host-lifecycle or guest error, with a stable `code` for assertions. */
export class KernelError extends Error {
  constructor(code, message, extra = {}) {
    super(message);
    this.name = 'KernelError';
    this.code = code;
    Object.assign(this, extra);
  }
}

export class KernelClient {
  #workerUrl;
  #worker = null;
  #nextRequest = 1;
  #pending = new Map();
  #generation = 1;
  #nextHandle = 1;
  #handles = new Map();
  #closed = false;
  #workerReady = false;
  #outbox = [];

  /**
   * @param {{ workerUrl?: string | URL }} [options]
   */
  constructor(options = {}) {
    this.#workerUrl =
      options.workerUrl ?? new URL('./kernel.worker.js', import.meta.url);
  }

  get generation() {
    return this.#generation;
  }

  /** Start the worker and wait for the component to answer a capability probe. */
  async ready() {
    await this.capabilities();
    return this;
  }

  #spawn() {
    if (this.#closed) throw new KernelError('Closed', 'the client is closed');
    const worker = new Worker(this.#workerUrl, {
      type: 'module',
      name: 'ferrocad-kernel-wit',
    });
    this.#workerReady = false;
    this.#outbox = [];
    worker.onmessage = (event) => this.#onMessage(event);
    worker.onerror = (event) => {
      const message = event?.message ?? 'worker error';
      console.error(`ferrocad kernel-wit: adapter: worker error — ${message}`);
      this.#rejectAll(new KernelError('Worker', message));
      // Forget the failed worker so the next call spawns a fresh one.
      this.#worker = null;
      this.#workerReady = false;
      worker.terminate();
      event?.preventDefault?.();
    };
    this.#worker = worker;
    return worker;
  }

  #workerOrSpawn() {
    return this.#worker ?? this.#spawn();
  }

  #onMessage(event) {
    if (event.data?.__log !== undefined) {
      console.log(`ferrocad kernel-wit: worker: ${event.data.__log}`);
    }
    if (event.data?.__ready) {
      // A module worker drops messages posted before its async module
      // evaluation finishes, so requests are held here until it says ready.
      this.#workerReady = true;
      for (const entry of this.#outbox) entry.worker.postMessage(entry.message);
      this.#outbox = [];
      return;
    }
    if (event.data?.__log !== undefined) return;
    const { id, ok, value, error } = event.data ?? {};
    const pending = this.#pending.get(id);
    if (!pending) return;
    this.#pending.delete(id);
    if (ok) {
      pending.resolve(value);
    } else {
      pending.reject(
        new KernelError(error?.tag === 'host' ? (error.code ?? 'Host') : 'Component', error?.message ?? 'component error', {
          tag: error?.tag,
          payload: error,
        }),
      );
    }
  }

  #rejectAll(error) {
    const pending = [...this.#pending.values()];
    this.#pending.clear();
    this.#outbox = [];
    for (const entry of pending) entry.reject(error);
  }

  #request(op, { handle, args } = {}) {
    const worker = this.#workerOrSpawn();
    const id = this.#nextRequest++;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      const message = { id, op, handle, args };
      if (this.#workerReady) worker.postMessage(message);
      else this.#outbox.push({ worker, message });
    });
  }

  // --- handle table -------------------------------------------------------

  #register(workerHandle) {
    if (workerHandle === null || workerHandle === undefined) return null;
    if (Array.isArray(workerHandle)) return workerHandle.map((h) => this.#register(h));
    const handle = this.#nextHandle++;
    this.#handles.set(handle, {
      id: workerHandle,
      generation: this.#generation,
    });
    return handle;
  }

  #workerHandle(handle) {
    const entry = this.#handles.get(handle);
    if (!entry || entry.generation !== this.#generation) {
      throw new KernelError('StaleShape', `shape handle ${handle} is stale`);
    }
    return entry.id;
  }

  /** Throw `StaleShape` unless `handle` belongs to the current generation. */
  validate(handle) {
    this.#workerHandle(handle);
  }

  #shapeCall(op, handle, ...args) {
    return this.#request(op, { handle: this.#workerHandle(handle), args });
  }

  #shapeResult(promise) {
    return promise.then((workerHandle) => this.#register(workerHandle));
  }

  // --- backend ------------------------------------------------------------

  capabilities() {
    return this.#request('capabilities');
  }

  makeBox(dx, dy, dz) {
    return this.#shapeResult(this.#request('makeBox', { args: [dx, dy, dz] }));
  }

  loadShape(bytes) {
    return this.#shapeResult(this.#request('loadShape', { args: [bytes] }));
  }

  /** Release a handle. Best-effort: a stale handle is simply forgotten. */
  drop(handle) {
    const entry = this.#handles.get(handle);
    if (!entry) return false;
    this.#handles.delete(handle);
    if (entry.generation === this.#generation) {
      this.#request('drop', { handle: entry.id }).catch(() => {});
    }
    return true;
  }

  // --- shape resource -----------------------------------------------------

  elements(handle, kind) {
    return this.#shapeCall('elements', handle, kind);
  }

  resolve(handle, name) {
    return this.#shapeResult(this.#shapeCall('resolve', handle, name));
  }

  subShapes(handle, kind) {
    return this.#shapeResult(this.#shapeCall('subShapes', handle, kind));
  }

  isEdgeDegenerate(handle, edge) {
    return this.#shapeCall('isEdgeDegenerate', handle, edge);
  }

  fillet(handle, edges, radius) {
    return this.#shapeResult(this.#shapeCall('fillet', handle, edges, radius));
  }

  fuse(handle, other, tolerance) {
    return this.#shapeResult(
      this.#shapeCall('fuse', handle, this.#workerHandle(other), tolerance),
    );
  }

  cut(handle, other, tolerance) {
    return this.#shapeResult(
      this.#shapeCall('cut', handle, this.#workerHandle(other), tolerance),
    );
  }

  place(handle, placement) {
    return this.#shapeResult(this.#shapeCall('place', handle, placement));
  }

  moved(handle, placement) {
    return this.#shapeResult(this.#shapeCall('moved', handle, placement));
  }

  transformGeometry(handle, matrix) {
    return this.#shapeResult(this.#shapeCall('transformGeometry', handle, matrix));
  }

  bounds(handle) {
    return this.#shapeCall('bounds', handle);
  }

  massProperties(handle) {
    return this.#shapeCall('massProperties', handle);
  }

  shapeTolerance(handle) {
    return this.#shapeCall('shapeTolerance', handle);
  }

  shapeHash(handle) {
    return this.#shapeCall('shapeHash', handle);
  }

  isValid(handle) {
    return this.#shapeCall('isValid', handle);
  }

  elementKind(handle) {
    return this.#shapeCall('elementKind', handle);
  }

  countSubShapes(handle, kind) {
    return this.#shapeCall('countSubShapes', handle, kind);
  }

  async tessellateBinary(handle, options) {
    const { bytes } = await this.#shapeCall('tessellateBinary', handle, options);
    return bytes;
  }

  async saveShape(handle) {
    const { bytes } = await this.#shapeCall('saveShape', handle);
    return bytes;
  }

  // --- lifecycle ----------------------------------------------------------

  /**
   * Retire the worker and respawn it. In-flight calls reject with `Cancelled`,
   * the generation bumps, and handles minted before the call become stale.
   * This is a coarse cancel (terminate), not wasmtime's epoch interruption.
   */
  cancel() {
    if (this.#closed) return false;
    const worker = this.#worker;
    if (!worker) return false;
    this.#rejectAll(new KernelError('Cancelled', 'the worker was cancelled'));
    worker.terminate();
    this.#worker = null;
    this.#generation += 1;
    return true;
  }

  /** Permanently stop the client. */
  close() {
    this.#closed = true;
    this.#rejectAll(new KernelError('Closed', 'the client is closed'));
    this.#worker?.terminate();
    this.#worker = null;
  }
}
