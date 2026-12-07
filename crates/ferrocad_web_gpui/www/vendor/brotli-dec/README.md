# Vendored: `brotli-dec-wasm` 2.3.2

[`brotli-dec-wasm`](https://github.com/ustclug-dev/brotli-dec-wasm) by Yulong Ming,
dual-licensed MIT OR Apache-2.0 (`LICENSE-Apache.txt` covers the Apache side). These
files are copied unmodified from the npm tarball for `2.3.2`:

- `index.js`
- `pkg/brotli_dec_wasm.js`
- `pkg/brotli_dec_wasm_bg.wasm`
- `pkg/brotli_dec_wasm.d.ts`

`www/wasm-loader.js` imports `index.js` when it has to decode a `.br` in the
page; both the shell (`loadWasmBytes`) and the jco kernel (`installBrotliFetch`)
go through it. GitHub Pages does not negotiate `Content-Encoding: br`, so
fetching the `.br` and decoding it here recovers the Brotli transfer size. A host
that serves the `.wasm` with `Content-Encoding: br` skips the decoder (the
browser already decoded it, recognised by the wasm magic), and a missing or
undecodable `.br` falls back to the raw module.

To update, bump the version in the download step and re-copy the same files from the
npm tarball. `index.js` initialises `pkg/brotli_dec_wasm_bg.wasm` relative to its own
URL, so the `pkg/` layout must be preserved.
