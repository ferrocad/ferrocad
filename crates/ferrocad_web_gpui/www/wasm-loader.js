// Shared wasm loading for the page.
//
// Both the shell (`pkg/ferrocad_web_gpui_bg.wasm`) and the jco-transpiled
// geometry kernel (`kernel-wit/generated/ferrocad_geometry.core.wasm`) prefer a
// Brotli `.br` sibling: GitHub Pages does not negotiate `Content-Encoding: br`
// and only gzips the `.wasm`. A host that does negotiate it already returns the
// decoded module; the wasm magic check handles that. A missing `.br` falls back
// to the raw module.

const nativeFetch = globalThis.fetch.bind(globalThis);

export const looksLikeWasm = (bytes) =>
  bytes.length >= 4 && bytes[0] === 0 && bytes[1] === 0x61 &&
  bytes[2] === 0x73 && bytes[3] === 0x6d;

let brotliPromise = null;
const brotli = () => {
  brotliPromise ??= import("./vendor/brotli-dec/index.js").then((module) => module.default);
  return brotliPromise;
};

// Read `response` into a Uint8Array, reporting (loaded, total) as chunks arrive.
// `content-length` is the compressed transfer, so a decoded count can exceed it.
export const readBytes = async (response, onProgress) => {
  const total = Number(response.headers.get("content-length")) || 0;
  if (!response.body) {
    const bytes = new Uint8Array(await response.arrayBuffer());
    onProgress?.(bytes.byteLength, bytes.byteLength);
    return bytes;
  }
  const reader = response.body.getReader();
  const chunks = [];
  let received = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
    received += value.length;
    onProgress?.(total > 0 ? Math.min(received, total) : received, total);
  }
  const bytes = new Uint8Array(received);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  onProgress?.(bytes.byteLength, total > 0 ? total : bytes.byteLength);
  return bytes;
};

const finishWasm = async (bytes, { onStage, onUnpack } = {}) => {
  if (looksLikeWasm(bytes)) return bytes;
  onStage?.("unpack");
  onUnpack?.(0, 0);
  // Let the boot status paint before the synchronous decode of the large module.
  await new Promise((resolve) => requestAnimationFrame(() => resolve()));
  const decoded = (await brotli()).decompress(bytes);
  onUnpack?.(decoded.byteLength, decoded.byteLength);
  return decoded;
};

// Fetch `url` as wasm bytes, preferring its `.br` sibling.
export const loadWasmBytes = async (
  url,
  { onProgress, onStage, onUnpack, fetchImpl, init } = {},
) => {
  const doFetch = fetchImpl ?? nativeFetch;
  const href = typeof url === "string" ? url : url.href;
  try {
    const compressed = await doFetch(`${href}.br`, init);
    if (compressed.ok) {
      return await finishWasm(
        await readBytes(compressed, onProgress),
        { onStage, onUnpack },
      );
    }
  } catch (error) {
    console.warn("wasm: Brotli module unavailable, using the raw file", error);
  }
  const response = await doFetch(href, init);
  if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
  return await finishWasm(
    await readBytes(response, onProgress),
    { onStage, onUnpack },
  );
};

export const wasmResponse = (bytes) =>
  new Response(bytes, { headers: { "Content-Type": "application/wasm" } });

// Route `.wasm` requests under `prefix` through the loader above, so a library
// that calls `fetch(url).then(WebAssembly.compileStreaming)` — the jco kernel —
// gets the smaller `.br` on a host that cannot negotiate it. Installing twice
// is a no-op.
export const installBrotliFetch = (prefix, { onProgress, onStage, onUnpack } = {}) => {
  const original = globalThis.fetch;
  if (original.__ferrocadBrotli) return;
  const wrapped = async (input, init) => {
    const href = input instanceof Request ? input.url : String(input);
    const path = new URL(href, location.href).pathname;
    const method = (init?.method ?? "GET").toUpperCase();
    if (method !== "GET" || !path.startsWith(prefix) || !path.endsWith(".wasm")) {
      return original(input, init);
    }
    return wasmResponse(
      await loadWasmBytes(href, {
        onProgress,
        onStage,
        onUnpack,
        fetchImpl: original,
        init,
      }),
    );
  };
  wrapped.__ferrocadBrotli = true;
  globalThis.fetch = wrapped;
};
