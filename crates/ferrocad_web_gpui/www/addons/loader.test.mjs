// The wasm bundle ABI, run under Node against the real `ferrocad_addon_toy.wasm`.
//
// The host doorway is faked here on purpose: this test is about the boundary — memory,
// packing, allocation, and that the bundle speaks the real JSON protocol (`create`,
// `set`, `properties`, `document`) — not about the document, which `ferrocad_doc_api`'s
// own tests cover. The fake answers the same envelope the real one does.
//
//     cargo build -p ferrocad_addon_toy --release --target wasm32-unknown-unknown
//     node --test crates/ferrocad_web_gpui/www/addons/loader.test.mjs

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

import { WRITE_VERBS, WasmBundle, instantiate, isWrite } from "./loader.js";

const WASM =
  process.env.FERROCAD_ADDON ??
  new URL(
    "../../../../target/wasm32-unknown-unknown/release/ferrocad_addon_toy.wasm",
    import.meta.url,
  );

/** A doorway that behaves like `ferrocad_doc_api::DocApi` for the verbs a bundle uses. */
function host() {
  const documents = [];
  let nextEntity = 0;
  const named = (name) => documents.find((object) => object.name === name);
  const ok = (result) => JSON.stringify({ ok: true, version: 1, result });
  const no = (error) => JSON.stringify({ ok: false, version: 1, error });

  return (request) => {
    const call = JSON.parse(request);
    switch (call.call) {
      case "document":
        return ok({ name: "Sample", objects: documents });
      case "properties": {
        const object = named(call.object);
        return object ? ok(object.properties) : no(`no object ${call.object}`);
      }
      case "create": {
        const object = {
          name: call.name,
          label: call.name,
          type_id: call.type,
          entity: ++nextEntity,
          additional_type_ids: call.type.split("::"),
          driven: [],
          properties: Object.entries(call.properties ?? {}).map(([name, spec]) => ({
            name,
            type_id: spec.type,
            kind: "quantity",
            value: spec.value,
            choices: [],
          })),
        };
        documents.push(object);
        return ok({
          name: object.name,
          properties: Object.keys(call.properties ?? {}),
          recomputed: 1,
        });
      }
      case "set": {
        const object = named(call.object);
        if (!object) return no(`no object ${call.object}`);
        const row = object.properties.find((property) => property.name === call.property);
        if (!row) return no(`${call.object} has no property ${call.property}`);
        row.value = call.value;
        return ok({ object: call.object, property: call.property, value: call.value });
      }
      default:
        return no(`unknown call ${call.call}`);
    }
  };
}

// The toy workbench creates and edits, so the fixtures that run it grant writes; the
// default is read-only and is tested below.
async function bundle(capability = "read-write") {
  return instantiate(await readFile(WASM), host(), { document: capability });
}

const height = (mesh) => Math.max(...mesh.positions.map((point) => point[2]));

test("a read-only bundle cannot write the document", async () => {
  const doorway = host();
  // No capability passed: the loader's default, which is the safe one.
  const addon = await instantiate(await readFile(WASM), doorway);

  assert.equal(addon.run("Toy_Slab"), false, "the command cannot create its object");
  assert.deepEqual(
    JSON.parse(doorway('{"call":"document"}')).result.objects,
    [],
    "the refused write never reached the host",
  );

  // Reads still work, so a read-only bundle is useful rather than inert.
  assert.equal(addon.stageMeshes("[]"), "[]");
});

test("the write verbs are the sandbox's list", async () => {
  // Mirrors `ferrocad_shell_api::document_api::is_write`; keep them in step.
  assert.deepEqual(WRITE_VERBS, ["create", "set", "declare", "delete", "recompute"]);
  assert.equal(isWrite('{"call":"create"}'), true);
  assert.equal(isWrite('{"call":"set","object":"Toy"}'), true);
  assert.equal(isWrite('{"call":"declare","object":"Toy"}'), true);
  assert.equal(isWrite('{"call":"delete","object":"Toy"}'), true);
  assert.equal(isWrite('{"call":"recompute"}'), true);
  assert.equal(isWrite('{"call":"document"}'), false);
  assert.equal(isWrite("not json"), false);
});

test("the bundle registers its commands", async () => {
  const addon = await bundle();
  assert.deepEqual(
    JSON.parse(addon.commands()).map((command) => command.id),
    ["Toy_Slab", "Toy_Taller"],
  );
});

test("a command crosses the import and writes the document", async () => {
  const doorway = host();
  const addon = await instantiate(await readFile(WASM), doorway, { document: "read-write" });

  // An id that is not this bundle's is refused without touching the document.
  assert.equal(addon.run("Someone_Else"), false);
  assert.deepEqual(JSON.parse(doorway('{"call":"document"}')).result.objects, []);

  assert.equal(addon.run("Toy_Slab"), true);
  const document = JSON.parse(doorway('{"call":"document"}')).result;
  assert.equal(document.objects.length, 1);
  assert.equal(document.objects[0].name, "Toy");
  assert.equal(document.objects[0].type_id, "App::FeaturePython");
  assert.equal(document.objects[0].properties[0].name, "Height");
  assert.equal(document.objects[0].properties[0].value, "20 mm");
});

test("the display hook's mesh crosses back intact", async () => {
  const addon = await bundle();

  // Nothing to draw before the object exists.
  assert.equal(addon.stageMeshes("[]"), "[]");

  assert.equal(addon.run("Toy_Slab"), true);
  const [mesh] = JSON.parse(addon.stageMeshes("[]"));
  assert.equal(mesh.object, "Toy");
  assert.equal(mesh.entity, 1);
  assert.equal(mesh.display, "shaded_edges");
  assert.equal(mesh.positions.length, 24);
  assert.equal(mesh.triangles.length, 36);
  assert.equal(mesh.triangle_parts.length, 12);
  assert.equal(mesh.segment_parts.length, 24);
  assert.equal(height(mesh), 20);

  // A second command edits the same object, and the hook reads the new height.
  assert.equal(addon.run("Toy_Taller"), true);
  const [taller] = JSON.parse(addon.stageMeshes("[]"));
  assert.equal(height(taller), 40);

  // The `have` rule: the host says it already meshed the object.
  assert.equal(addon.stageMeshes('["Toy"]'), "[]");
});

test("a bundle without the binary export answers null, not empty bytes", () => {
  // The distinction the shell relies on: `null` is "no binary hook, use JSON"; a
  // present hook that stages nothing still answers its 9-byte empty frame.
  const addon = new WasmBundle({ exports: {} });
  assert.equal(addon.stageMeshesBinary("[]"), null);
});

// The wire header: `FCMB`, one version byte, then a `u32` row count. Named here so a
// codec version/layout change fails the test for the format reason, not a bare `9`.
const MAGIC = [0x46, 0x43, 0x4d, 0x42]; // "FCMB"
const VERSION = 1;
const HEADER = MAGIC.length + 1 + 4;

const count = (bytes) =>
  new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(5, true);

test("the binary display hook is probed once and carries the same body", async () => {
  const addon = await bundle();

  // Nothing to draw: a valid empty frame (magic, version, row count 0), not zero
  // bytes. `null` is the loader's "this bundle has no binary hook" answer.
  const empty = addon.stageMeshesBinary("[]");
  assert.equal(empty.length, HEADER);
  assert.deepEqual([...empty.slice(0, 4)], MAGIC);
  assert.equal(empty[4], VERSION);
  assert.equal(count(empty), 0);

  assert.equal(addon.run("Toy_Slab"), true);
  const bytes = addon.stageMeshesBinary("[]");
  assert.ok(bytes instanceof Uint8Array, "bytes, not text");
  assert.deepEqual([...bytes.slice(0, 4)], MAGIC, "FCMB magic");
  assert.equal(bytes[4], VERSION);
  assert.equal(count(bytes), 1);

  // The JSON hook still answers, and both describe the same object.
  const [mesh] = JSON.parse(addon.stageMeshes("[]"));
  assert.equal(mesh.object, "Toy");
  assert.equal(mesh.entity, 1);

  // The `have` rule applies to the binary hook too.
  assert.equal(count(addon.stageMeshesBinary('["Toy"]')), 0);
});
