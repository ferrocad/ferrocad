// FerroCAD · the wasm bundle loader.
//
// A wasm bundle is an ordinary `WebAssembly` module with two conventions:
//
//   * it imports `ferrocad.call(ptr, len) -> i64`: the document API. The loader
//     implements it — read the request out of the addon's memory, call the host, and
//     write the answer back into a buffer the addon's own `ferrocad_alloc` returned;
//   * it exports `memory`, `ferrocad_alloc`/`ferrocad_dealloc`, and the entry points
//     this class calls.
//
// Only bytes cross a memory boundary, in either direction: the JSON protocol is UTF-8
// text, and the optional display body is the binary codec. The document stays the
// host's: a bundle holds no `Document`, so it cannot grow a second registry. Nothing
// here touches the DOM, which is why `loader.test.mjs` can run it under Node.
//
// **The capability.** A bundle is read-only unless its manifest (`<stem>.json`, which
// `run.sh` copies beside it) says `{"document": "read-write"}`. The refusal happens in
// the document API below, so a refused request never reaches the host — the same rule the
// desktop applies with `ferrocad_shell_api::document_api::is_write`, and `WRITE_VERBS`
// mirrors that list (it is five verbs; there is no cross-language check).

export const WRITE_VERBS = ["create", "set", "declare", "delete", "recompute"];

const REFUSAL = JSON.stringify({
  ok: false,
  error:
    "read-only: this bundle was not granted document writes " +
    '(its manifest does not say {"document": "read-write"})',
});

/** Whether a document API request changes the document. */
export function isWrite(request) {
  try {
    return WRITE_VERBS.includes(JSON.parse(request)?.call);
  } catch {
    return false;
  }
}

/** Instantiate `bytes` with `call` as the document API, and return the bundle. */
export async function instantiate(bytes, call, options = {}) {
  const writes = options.document === "read-write";
  const encoder = new TextEncoder();
  let instance;

  const imports = {
    ferrocad: {
      // `(ptr, len)` points into the addon's memory. The answer goes back into a
      // buffer **the addon** allocated, packed as `len << 32 | ptr`.
      call(ptr, len) {
        const request = decode(instance, ptr, len);
        // A read-only bundle's writes are answered here, not forwarded: it sees the
        // ordinary failure envelope and cannot learn anything it was not granted.
        const answer = encoder.encode(writes || !isWrite(request) ? call(request) : REFUSAL);
        const out = instance.exports.ferrocad_alloc(answer.length);
        new Uint8Array(instance.exports.memory.buffer, out, answer.length).set(answer);
        return (BigInt(answer.length) << 32n) | BigInt(out >>> 0);
      },
    },
  };

  ({ instance } = await WebAssembly.instantiate(bytes, imports));
  return new WasmBundle(instance);
}

/** The addon functions the page calls, over the packed-string ABI. */
export class WasmBundle {
  #instance;
  #decoder = new TextDecoder();
  #encoder = new TextEncoder();
  // The export table is static for an instance, so the binary/JSON choice is made
  // once here and never re-probed. It is keyed on the instance, not on the path: the
  // same bundle re-instantiated can answer differently.
  #binaryStageMeshes;

  constructor(instance) {
    this.#instance = instance;
    this.#binaryStageMeshes =
      typeof instance.exports.ferrocad_stage_meshes_bin === "function";
  }

  /** `[{ id, label, tooltip }]`, as the addon serialized it. */
  commands() {
    return this.#take(this.#instance.exports.ferrocad_commands());
  }

  /** `true` when the command ran; `false` when it is not the bundle's or it failed. */
  run(id) {
    const { ptr, len } = this.#give(id);
    try {
      return this.#instance.exports.ferrocad_run(ptr, len) === 1;
    } finally {
      this.#instance.exports.ferrocad_dealloc(ptr, len);
    }
  }

  /** The display hook: `have` as JSON in, a JSON array of meshes out. */
  stageMeshes(haveJson) {
    const { ptr, len } = this.#give(haveJson);
    try {
      return this.#take(this.#instance.exports.ferrocad_stage_meshes(ptr, len));
    } finally {
      this.#instance.exports.ferrocad_dealloc(ptr, len);
    }
  }

  /**
   * The optional binary display body, or `null` when the bundle has no
   * `ferrocad_stage_meshes_bin`.
   *
   * `null` and an empty result are different: `null` means "no binary hook, use JSON",
   * while an empty result from a present hook is a valid (empty) staging answer. The
   * codec frames an empty row list as 9 bytes, so the shell decodes it to `[]` and does
   * **not** fall back to JSON. The caller decodes (Rust `StageMesh::from_binary`; the
   * same wire format either way).
   */
  stageMeshesBinary(haveJson) {
    if (!this.#binaryStageMeshes) return null;
    const { ptr, len } = this.#give(haveJson);
    try {
      return this.#takeBytes(
        this.#instance.exports.ferrocad_stage_meshes_bin(ptr, len),
      );
    } finally {
      this.#instance.exports.ferrocad_dealloc(ptr, len);
    }
  }

  /**
   * One **optional** JSON entry point, or `null` when the bundle exports none.
   *
   * The interactive hooks (`ferrocad_tool`, `ferrocad_manipulator_specs`, …) are
   * optional by design: a bundle that only registers commands exports none of them, and
   * the page reads `null` as "no provider", the same answer a missing
   * `window.__ferrocadJs` hook gives.
   */
  entry(name, request) {
    const fn = this.#instance.exports[name];
    if (typeof fn !== "function") return null;
    const { ptr, len } = this.#give(request);
    try {
      return this.#take(fn(ptr, len));
    } finally {
      this.#instance.exports.ferrocad_dealloc(ptr, len);
    }
  }

  /** The same for an entry that answers `0`/`1` (`ferrocad_tool_key`, `ferrocad_on_recompute`). */
  entryFlag(name, request) {
    const fn = this.#instance.exports[name];
    if (typeof fn !== "function") return null;
    const { ptr, len } = this.#give(request);
    try {
      return fn(ptr, len) !== 0;
    } finally {
      this.#instance.exports.ferrocad_dealloc(ptr, len);
    }
  }

  /** The bundle's tool declaration for `name` (`""` when it is not the bundle's). */
  tool(name) {
    return this.entry("ferrocad_tool", name);
  }

  toolEvent(request) {
    return this.entry("ferrocad_tool_event", request);
  }

  toolKey(request) {
    return this.entryFlag("ferrocad_tool_key", request);
  }

  toolCommand(request) {
    return this.entry("ferrocad_tool_command", request);
  }

  manipulatorSpecs(request) {
    return this.entry("ferrocad_manipulator_specs", request);
  }

  applyInteraction(request) {
    return this.entry("ferrocad_apply_interaction", request);
  }

  manipulatorProbe(request) {
    return this.entry("ferrocad_manipulator_probe", request);
  }

  onRecompute(namesJson) {
    return this.entryFlag("ferrocad_on_recompute", namesJson);
  }

  /** One host event (`{"id", "payload"}`), when the bundle exports `ferrocad_on_event`. */
  onDocumentEvent(request) {
    return this.entryFlag("ferrocad_on_event", request);
  }

  /** Copy a string into the addon's memory. */
  #give(text) {
    const bytes = this.#encoder.encode(text);
    const ptr = this.#instance.exports.ferrocad_alloc(bytes.length);
    if (bytes.length > 0) {
      new Uint8Array(this.#instance.exports.memory.buffer, ptr, bytes.length).set(bytes);
    }
    return { ptr, len: bytes.length };
  }

  /**
   * Copy a packed `(len << 32 | ptr)` answer out as bytes, then free it.
   *
   * The `.slice()` is load-bearing: `ferrocad_dealloc` frees the guest buffer on the
   * next line, so a zero-copy view over `memory.buffer` would dangle (or read a later
   * allocation). Do not "optimize" it away.
   */
  #takeBytes(packed) {
    const ptr = Number(packed & 0xffffffffn);
    const len = Number((packed >> 32n) & 0xffffffffn);
    if (len === 0) {
      return new Uint8Array(0);
    }
    const bytes = new Uint8Array(this.#instance.exports.memory.buffer, ptr, len).slice();
    this.#instance.exports.ferrocad_dealloc(ptr, len);
    return bytes;
  }

  /** Copy a packed `(len << 32 | ptr)` answer out, then free it. */
  #take(packed) {
    const ptr = Number(packed & 0xffffffffn);
    const len = Number((packed >> 32n) & 0xffffffffn);
    if (len === 0) {
      return "";
    }
    const bytes = new Uint8Array(this.#instance.exports.memory.buffer, ptr, len).slice();
    this.#instance.exports.ferrocad_dealloc(ptr, len);
    return this.#decoder.decode(bytes);
  }
}

function decode(instance, ptr, len) {
  if (len === 0) {
    return "";
  }
  const bytes = new Uint8Array(instance.exports.memory.buffer, ptr, len).slice();
  return new TextDecoder().decode(bytes);
}
