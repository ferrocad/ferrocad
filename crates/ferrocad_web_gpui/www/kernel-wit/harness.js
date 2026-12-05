// End-to-end harness for the browser `ferrocad:geometry@0.1.0` lane.
//
// It drives the standalone jco component through the worker adapter and asserts
// the same geometry the desktop parity suite does, so the browser lane is graded
// on results, not just on "the module loaded". The worker is a separate thread
// and the adapter mints generation-scoped handles, so the lifecycle leg proves
// the stale-handle rule the desktop host enforces.
import { KernelClient, KernelError } from './kernel-adapter.js';

const result = {
  status: 'running',
  generation: null,
  capabilities: [],
  checks: [],
  metrics: {},
  error: null,
};

window.__ferrocadKernel = result;

const log = (message, ...rest) => console.log(`ferrocad kernel-wit: ${message}`, ...rest);

function check(name, fn) {
  return Promise.resolve()
    .then(fn)
    .then(
      (detail) => {
        result.checks.push({ name, ok: true, detail: detail ?? null });
        log(`ok   ${name}${detail === undefined ? '' : ` — ${detail}`}`);
      },
      (error) => {
        const message = error instanceof Error ? error.message : String(error);
        result.checks.push({ name, ok: false, detail: message });
        log(`FAIL ${name} — ${message}`);
        throw error;
      },
    );
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function near(actual, expected, tolerance = 1e-6) {
  return Math.abs(actual - expected) <= tolerance;
}

/// Decode just enough of the length-prefixed mesh body to count triangles.
/// Layout (see `ferrocad_geom::tessellation_wire`): positions, normals,
/// triangles, then the remaining lists; every list is a `u32` count.
function decodeMesh(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let offset = 0;
  const u32 = () => {
    const value = view.getUint32(offset, true);
    offset += 4;
    return value;
  };
  const positions = u32();
  offset += positions * 3 * 4;
  const normals = u32();
  offset += normals * 3 * 4;
  const indices = u32();
  return { positions, normals, indices, triangles: indices / 3, bytes: bytes.length };
}

async function ms(fn) {
  const start = performance.now();
  const value = await fn();
  return { value, ms: performance.now() - start };
}

const IDENTITY = { base: { x: 0, y: 0, z: 0 }, rotation: { q: [1, 0, 0, 0] } };
const QUARTER_Z = {
  base: { x: 1, y: 2, z: 3 },
  rotation: { q: [Math.SQRT1_2, 0, 0, Math.SQRT1_2] },
};

async function run() {
  const client = new KernelClient();
  try {
    await client.ready();
    result.generation = client.generation;

    await check('capabilities advertise the wired ops', async () => {
      const capabilities = await client.capabilities();
      result.capabilities = capabilities.supportedOps;
      assert(capabilities.supportedOps.includes('booleans'), 'booleans missing');
      assert(capabilities.supportedOps.includes('fillet'), 'fillet missing');
      assert(capabilities.supportedOps.includes('tessellation'), 'tessellation missing');
      assert(capabilities.supportedOps.includes('topology'), 'topology missing');
      return capabilities.supportedOps.join(',');
    });

    const box = await client.makeBox(10, 10, 10);
    result.metrics.makeBoxHandle = box;

    await check('make_box bounds are 0..10', async () => {
      const bounds = await client.bounds(box);
      assert(bounds, 'bounds returned none');
      assert(near(bounds.min.x, 0) && near(bounds.min.y, 0) && near(bounds.min.z, 0), `min ${JSON.stringify(bounds.min)}`);
      assert(near(bounds.max.x, 10) && near(bounds.max.y, 10) && near(bounds.max.z, 10), `max ${JSON.stringify(bounds.max)}`);
      return `min=(${bounds.min.x},${bounds.min.y},${bounds.min.z}) max=(${bounds.max.x},${bounds.max.y},${bounds.max.z})`;
    });

    await check('make_box mass properties', async () => {
      const mass = await client.massProperties(box);
      assert(mass, 'mass returned none');
      assert(near(mass.volume, 1000, 1e-3), `volume ${mass.volume}`);
      assert(near(mass.area, 600, 1e-3), `area ${mass.area}`);
      return `volume=${mass.volume} area=${mass.area}`;
    });

    await check('make_box queries', async () => {
      assert(await client.isValid(box), 'box is not valid');
      assert((await client.elementKind(box)) === 'solid', 'box is not a solid');
      const faces = await client.countSubShapes(box, 'Face');
      const edges = await client.countSubShapes(box, 'Edge');
      assert(faces === '6', `face count ${faces}`);
      assert(edges === '12', `edge count ${edges}`);
      const hash = await client.shapeHash(box);
      assert(typeof hash === 'string' && hash.length > 0, 'shape hash missing');
      return `faces=${faces} edges=${edges} hash=${hash}`;
    });

    await check('face and edge names', async () => {
      const edges = await client.elements(box, 'edge');
      assert(edges.length === 12, `edge names ${edges.length}`);
      assert(edges[0] === 'Edge1', `first edge ${edges[0]}`);
      const faces = await client.elements(box, 'face');
      assert(faces.length === 6 && faces[0] === 'Face1', `face names ${faces.join(',')}`);
      return `${edges.length} edges, ${faces.length} faces`;
    });

    await check('sub-shape fanout returns owned handles', async () => {
      const children = await client.subShapes(box, 'face');
      assert(children.length === 6, `fanout ${children.length}`);
      for (const child of children) client.validate(child);
      for (const child of children) client.drop(child);
      return `${children.length} face handles`;
    });

    const mesh = await client.tessellateBinary(box, { linear: 0.2, angular: 0.5, relative: false });
    const decoded = decodeMesh(mesh);

    await check('tessellate_binary is a 12-triangle box', async () => {
      assert(decoded.triangles === 12, `triangles ${decoded.triangles}`);
      assert(decoded.positions >= 24, `positions ${decoded.positions}`);
      return `${decoded.triangles} triangles, ${decoded.positions} vertices, ${decoded.bytes} B`;
    });

    const saved = await client.saveShape(box);
    result.metrics.brepBytes = saved.length;

    await check('save_shape returns BRep bytes', async () => {
      assert(saved.length > 0, 'empty BRep');
      return `${saved.length} B`;
    });

    await check('load_shape round-trips save_shape', async () => {
      const loaded = await client.loadShape(saved);
      const reloaded = await client.saveShape(loaded);
      assert(reloaded.length === saved.length, `round-trip ${reloaded.length} != ${saved.length}`);
      client.drop(loaded);
      return `${reloaded.length} B`;
    });

    const edge = await client.resolve(box, 'Edge1');

    await check('resolve names a handle and degeneracy', async () => {
      assert(edge !== null, 'Edge1 did not resolve');
      assert((await client.isEdgeDegenerate(edge, 'Edge1')) === false, 'Edge1 reported degenerate');
      const missing = await client.resolve(box, 'Nope');
      assert(missing === null, 'a missing name returned a handle');
      return 'Edge1 resolves, not degenerate';
    });

    const filleted = await client.fillet(box, ['Edge1'], 1);
    await check('fillet(Edge1, 1) is a valid solid', async () => {
      assert(await client.isValid(filleted), 'fillet is not valid');
      const filletMesh = decodeMesh(await client.tessellateBinary(filleted, { linear: 0.2, angular: 0.5, relative: false }));
      result.metrics.filletTriangles = filletMesh.triangles;
      return `${filletMesh.triangles} triangles`;
    });

    const small = await client.makeBox(5, 5, 5);
    const fused = await client.fuse(box, small, 0);
    const cut = await client.cut(box, small, 0);

    await check('fuse and cut produce valid solids', async () => {
      assert(await client.isValid(fused), 'fuse is not valid');
      assert(await client.isValid(cut), 'cut is not valid');
      const fusedMass = await client.massProperties(fused);
      assert(fusedMass.volume > 1000, `fused volume ${fusedMass.volume}`);
      return `fused volume=${fusedMass.volume}`;
    });

    await check('place (location only) moves the bounds', async () => {
      const placed = await client.place(box, QUARTER_Z);
      const bounds = await client.bounds(placed);
      assert(bounds, 'placed bounds none');
      // A 90° rotation about Z swaps X/Y, then the base translates by (1,2,3).
      assert(near(bounds.min.x, -9, 1e-6), `placed min.x ${bounds.min.x}`);
      assert(near(bounds.max.y, 12, 1e-6), `placed max.y ${bounds.max.y}`);
      return `min.x=${bounds.min.x} max.y=${bounds.max.y}`;
    });

    await check('transform_geometry (baked) keeps a valid solid', async () => {
      // Row-major with translation in the last column (`Matrix4::translation`).
      const m = [
        1, 0, 0, 5,
        0, 1, 0, 5,
        0, 0, 1, 5,
        0, 0, 0, 1,
      ];
      const moved = await client.transformGeometry(box, { m });
      const bounds = await client.bounds(moved);
      assert(await client.isValid(moved), 'transformed shape invalid');
      assert(bounds && near(bounds.min.x, 5, 1e-6), `transformed min.x ${bounds?.min.x}`);
      return 'translated by (5,5,5)';
    });

    // The lifecycle leg: retire the worker, then prove pre-retirement handles
    // are refused and the respawn serves. `cancel()` is terminate + respawn,
    // the browser's coarse analogue of epoch interruption.
    await check('cancel retires the worker and stale handles are refused', async () => {
      const before = client.generation;
      const doomed = await client.makeBox(1, 1, 1);
      client.cancel();
      assert(client.generation === before + 1, `generation ${client.generation} != ${before + 1}`);
      let stale = false;
      try {
        await client.bounds(doomed);
      } catch (error) {
        stale = error instanceof KernelError && error.code === 'StaleShape';
      }
      assert(stale, 'a pre-cancel handle was not refused');
      const fresh = await client.makeBox(2, 2, 2);
      const freshBounds = await client.bounds(fresh);
      assert(freshBounds && near(freshBounds.max.x, 2), 'the respawned worker did not serve');
      return `generation ${before} -> ${client.generation}`;
    });

    await check('an in-flight call is rejected on cancel', async () => {
      const a = await client.makeBox(10, 10, 10);
      const b = await client.makeBox(10, 10, 10);
      const inflight = client.fuse(a, b, 0);
      client.cancel();
      let cancelled = false;
      try {
        await inflight;
      } catch (error) {
        cancelled = error instanceof KernelError && error.code === 'Cancelled';
      }
      assert(cancelled, 'the in-flight call was not reported as cancelled');
      return 'rejected with Cancelled';
    });

    await check('timing: box, tessellate, save', async () => {
      const warm = await client.makeBox(10, 10, 10);
      await client.tessellateBinary(warm, { linear: 0.2, angular: 0.5, relative: false });
      const timings = {};
      timings.makeBox = (await ms(() => client.makeBox(10, 10, 10))).ms;
      timings.tessellate = (await ms(() => client.tessellateBinary(warm, { linear: 0.2, angular: 0.5, relative: false }))).ms;
      timings.save = (await ms(() => client.saveShape(warm))).ms;
      result.metrics.timings = timings;
      return `makeBox=${timings.makeBox.toFixed(2)}ms tess=${timings.tessellate.toFixed(2)}ms save=${timings.save.toFixed(2)}ms`;
    });

    client.close();
    result.status = 'pass';
    log(`harness PASS in generation ${result.generation}`);
  } catch (error) {
    result.status = 'fail';
    result.error = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
    log(`harness FAIL — ${result.error}`);
    client.close();
  } finally {
    const failed = result.checks.filter((entry) => !entry.ok).length;
    log(`harness ${result.status}: ${result.checks.length - failed}/${result.checks.length} checks passed`);
    const out = document.getElementById('result');
    if (out) out.textContent = JSON.stringify(result, null, 2);
  }
}

run();
