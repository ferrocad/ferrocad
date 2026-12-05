# Spike: binary `stage_meshes` codec

Status: landed on desktop and in the browser, and **graded** (2026-12-04). This is
step (b) from the audit follow-up: the independently justified replacement for the
addon display hook's JSON body. The desktop path ships; the browser path passed
both conditions (see *Grading run record*).

## The question

The addon display hook (`ferrocad_stage_meshes`) is the largest marshalling
cost in the boundary: historically reported as ~61 million wasmi fuel for a
~4,600-triangle spring, but re-measured here at **20,837,138** on the shipped
spring (4,632 triangles). Does a length-prefixed binary body, modeled on the
existing OCCT `Tessellation` codec, materially reduce that cost while keeping the
same core-wasm ABI?

The spike answered it without touching production (the integration landed later; see
*Real spring measurement* and *Grading run record*):

- `codec/` — a length-prefixed `Row` codec mirroring
  `ferrocad_shell_api::display::StageMeshRow`;
- `guest/` — a core-wasm bundle exporting both `ferrocad_stage_meshes_json`
  and `ferrocad_stage_meshes_bin` over the existing `alloc`/`dealloc` +
  packed-`len << 32 | ptr` contract;
- `host/` — wasmi 2.0.4 drives both hooks, measures fuel with
  `Store::fuel_consumed()`, decodes both, and asserts the rows are identical.

The synthetic mesh is a 4,800-triangle tube (2,412 positions, 14,400 triangle
indices), comparable in shape to the spring.

## Run

```sh
sh run.sh
```

Measured (2026-12-04, wasmi 2.0.4):

```text
hook            body bytes   fuel first   fuel second
json                195766     18452693         16098
binary              115587      4222999         12960
first-call fuel ratio (json/binary): 4.37x
body-size ratio (json/binary):       1.69x
cache-hit body sizes agree: true / true
rows: 1 (2412 positions, 4800 triangles)
```

The first-call number includes building the synthetic rows and encoding them;
the second-call number is the cache-hit clone, which is what a real display
sync pays after the first sync. The JSON and binary bodies decoded to equal
`Row` values (`PartialEq`, not raw float bits).

## Real spring measurement (2026-12-04)

After the desktop integration (`ferrocad_shell_wasm` prefers the optional
binary export), the shipped spring bundle measured on the same first sync:

```text
spring stage_meshes fuel: json=20837138 bin=7111091
```

That is 4,632 triangles and a **2.93×** cold-path reduction. The audit's older
~61 M figure was not reproduced; use 20.8 M as the measured JSON baseline. The
synthetic spike's 4.37× was an overestimate for this mesh.

The exact binary figure is codegen-sensitive: moving the codec from
`ferrocad_addon` to the published `ferrocad_protocol` leaf moved it by ~0.1%
(7,118,605 → 7,111,091) without changing the JSON side. Treat the fuel number as
**stable to ~0.1% across builds and moving with code layout**: cite ~7.1 M and
~2.93×, not the last digit, and re-measure if the codec moves again.

Body size on the same spring, from `last_stage_bytes` (2026-12-04):

```text
spring stage_meshes body: json=216511 bin=111315
```

Binary is **0.514×** of JSON on the real spring. This is condition 1; it is graded
together with the browser decode in the *Grading run record* below (both pass,
2026-12-04).

## Read the numbers correctly

- **The synthetic 4.37× is a cold-path encode/decode win; the real spring is
  2.93×.** The warm-cache ratio is only ~1.24× because both formats cache the
  encoded body on a `have`-key hit and warm calls only pay the decode. The case
  for the binary codec rests on the cold path — the per-edit/sync cost — not on
  a per-frame improvement.
- **The production baseline is the measured spring (20.8 M JSON), not this
  tube.** The synthetic tube's 18.5 M was close, but the ratio was not; do not
  cite 4.37× or 61 M as the production number. The measured production number
  is 20,837,138 → 7,111,091 fuel (~2.93×).
- **Preserve the `have`-key cache.** The warm numbers are low because each
  format caches by `have`; the production binary path should inherit that
  same cache, not add a second one.
- **The JSON path stays.** This codec is for `stage_meshes` specifically. It
  does not generalize to `ferrocad_tool_event` or `ferrocad.call`; those keep
  their JSON contracts.

## Empty-body semantics

`null` from the loader means **no binary hook** — the shell falls back to JSON. A
bundle that *has* the hook but stages nothing answers the codec's 9-byte empty
frame (magic, version, row count 0), which decodes to `[]`; it does **not** fall
back to JSON. The desktop host already did this (`encode(&[])`, never a
zero-length body); the browser path now matches, so a bundle with an empty stage
is not silently routed through JSON on every sync.

## Browser slice: what transfers, and the decision rule

The desktop number is **wasmi cold-path fuel**, not browser latency. The
browser has no fuel, no per-call timeout, and no worker boundary (the bundle
runs in the page), and its decode path is V8 typed-array reads rather than an
interpreter, so 2.93× does **not** predict a 2.93× browser speedup. What
transfers to the browser is the body size — the synthetic body is ~1.69× smaller
(195,766 → 115,587 B), i.e. binary is **0.59×** of JSON — which means less
memory traffic and less GC pressure, not a measured page speedup. The body size
is re-measured on the real spring above (0.514×); the browser **decode** time is
measured in the *Grading run record* below.

This rule grades the **browser transport**, not the shared decoder. Desktop
(`WasmAddonHost`) and browser (`WebPage`/`js_stage_meshes`) share
`StageMesh::from_binary`, so the decode cost is common to both; what differs is
the transfer (a wasmi memory read versus a JS `Uint8Array` copy). A good browser
result therefore does not confirm the wasmi 2.93×, and vice versa.

The browser slice proceeds only if **both** hold:

1. the binary body is **≤ 0.7×** the JSON body size on the real spring; and
2. decode is **not measurably slower** in a representative page.

Why 0.7×: the synthetic mesh already lands at 0.59×, and 0.7× is deliberately
looser to allow for the spring's longer part names and string fields. Below that
point the smaller body should outweigh the decode difference (V8 typed-array
reads versus `TextDecoder` + `JSON.parse`); above it, the transport is not paying
for the compatibility surface.

**Tiebreak, written before the decode measurement.** The real spring is already
at **0.514×**, a stronger proxy than the 0.7× threshold anticipated. If decode
comes back slightly slower, the body win should not be vetoed by a small decode
cost: if the body is **≤ 0.6×** and decode is **within 10%** of JSON, proceed on
the transport win and treat decode as a follow-up optimization. The 10% bound
holds **because decode and transport are both once-per-sync, not per-frame**; if
the render path ever calls `stage_meshes` more often than once per display sync,
the bound must tighten.

**Grading status: graded, passed (2026-12-04).** Condition 1 (body size) is
0.514×, under the 0.7× threshold. Condition 2 was measured in headless Chrome on
the real spring through the host palette (n = 5 `rows: 1` syncs per format,
including one cold each; the `rows: 0` boot sync is excluded): JSON decode
**12.8 ms median** (4.4–14.6 ms) and binary decode **0.4 ms median**
(0.2–0.8 ms). The binary samples are **near `performance.now()`'s resolution**, so
the honest claim is **at least an order of magnitude faster**, not a precise
ratio. Both conditions pass; the tiebreak is not needed. **The browser decoder
ships.**

The measurement harness is [`grade.sh`](grade.sh) + [`grade.mjs`](grade.mjs): it
serves the built page, installs the spring bundle as `www/addons/toy.wasm` (the
page's wasm slot), launches headless Chrome, and drives `Spring_Insert` + four
`Spring_Tighten` commands through the `?keys=` palette. The palette is a **host
property**, not a harness quirk: stage rebuilds are driven by commands that go
through the host, so a direct `window.__ferrocadJs.runCommand` runs the bundle but
does **not** trigger `build_stage` — it yields only the boot sample. Any future
harness must drive the palette (or the host's own command path).

**Environment.** The run is headless Chrome 157 with SwiftShader (software GL).
Decode is CPU/JS and does not touch the GPU, so the result is expected to hold on
a headed browser with hardware GL, but that confirmatory run has not been made.
The sample count is five per format.

The measurement is wired behind **`?stage-timing`** (default off). It brackets
only the decode — `StageMesh::from_binary` on the binary path and
`StageMesh::from_json_array` on the JSON path — not the `#takeBytes` copy or the
wasm call, so it cannot fold the 0.514× transport win into the decode number.
Samples append to `window.__ferrocadStageTiming`, an array of
`{ ms, rows, bytes, format }`, and each one logs a console line.

Condition 2 is a **relative** claim, so the JSON baseline must be taken on the
same page: load with **`?stage-timing&force-json`**. That skips the binary hook
and records `format: "json"`, so the grading compares two samples from one
environment rather than against the wasmi decode. `console.time`/`timeEnd` is
acceptable as the same measurement.

**First-run sanity check (done 2026-12-04).** Before the wasm page was built, the
flag path was the one piece not compiler-checked. The grading run built
`ferrocad_web_gpui` for wasm and confirmed the `…, binary` and `…, json` console
lines appeared before reading any number; a silent run would have meant the hook
never fired, not that decode was fast.

**Grading procedure (used 2026-12-04; keep for re-runs).**

1. Build the real app page (`cd crates/ferrocad_web_gpui && ./run.sh`, which
   builds the wasm-bindgen package and serves `www/`) and open the spring
   document, so one display sync calls `stage_meshes` on the spring object — not
   the toy.
2. Load with `?stage-timing` (and `?js=1` if the JS half is not already in the
   runtime chain). Confirm the console line
   `ferrocad stage_meshes decode: … ms (… rows, … B, binary)` appears. A silent
   run means the flag never reached the JS half — stop, do not read a number. If
   the line says `json` on this run, the bundle lacks the binary export (or the
   probe failed) and the comparison is invalid; confirm
   `ferrocad_stage_meshes_bin` is present first.
3. Repeat over several syncs and take the steady-state (median) binary `ms`.
   `window.__ferrocadStageTiming` holds the samples when the console is not
   captured. **Read/copy the binary samples before reloading: a reload clears
   `window.__ferrocadStageTiming`, so the two runs produce separate arrays.**
4. Reload the same page and mesh with `?stage-timing&force-json` and repeat
   steps 2–3 for the `…, json` line / `format: "json"` samples.
5. Compare the two steady-state decode times. Condition 1 already passes
   (0.514×); apply condition 2 and the tiebreak (body ≤ 0.6× **and** decode
   within 10% → ship binary, decode is a follow-up).

Record the two `ms` values and the decision in this section when the run
happens, so the rule is graded once, against numbers from one environment. If
decode lands between 10% and badly slower (say 20–40%), the rule as written says
desktop-only; grade it as written and treat revisiting the tiebreak as a separate
decision.

### Grading run record

```text
Grading run — 2026-12-04, Chrome 157.0.8103.38 (headless, SwiftShader), Linux

Condition 1 (body size): json 216,511 B / binary 111,315 B = 0.514×  -> PASS
Condition 2 (decode):    json median 12.8 ms (4.4–14.6 ms)
                         binary median 0.4 ms (0.2–0.8 ms, near timer resolution)
                         ratio: at least one order of magnitude; the precise
                         ratio is below the timer's reliable resolution here
                         -> PASS
Samples (rows=1, one cold each):
                         binary [0.8, 0.4, 0.2, 0.2, 0.8] ms
                         json   [14.5, 6.2, 14.6, 12.8, 4.4] ms

Decision: ship binary (conditions 1 and 2 pass; tiebreak not needed)
```

The run installed the spring bundle in the page's wasm slot (`www/addons/toy.wasm`)
because that is the browser's only wasm-bundle path; the object and mesh are the
real `Spring`, and the body sizes match the desktop spring (216,511 / 111,315 B).
The JSON bodies vary by a few hundred bytes across tightenings (numeric string
lengths); the binary body stays fixed-size. The sub-millisecond binary values are
near `performance.now()`'s resolution, but the JSON values are an order of
magnitude larger, so the comparison is robust to the timer's granularity.

The failure branch did not happen: if condition 2 had failed, desktop-only would
be the shipping state and the browser decoder would stay landed-but-unshipped — a
decision about the performance condition, not a rejection of the decoder. This is
a different rule from the wasmi one; do not grade the browser result against
2.93×.

## What this spike does not do

- The spike directory changes no production crate. The landed integration does:
  the optional `ferrocad_stage_meshes_bin` export, with each host probing it once
  and falling back to JSON, so old and new bundles coexist. The browser
  `loader.js` and `toy-wasm.js` are part of that integration and the browser path
  ships (see *Grading run record*).
- The spike itself did not measure the real spring bundle; the desktop and
  browser integrations did. Both numbers are recorded above.
- It does not decide the WIT question. It is deliberately a core-wasm change
  that works in the browser loader and wasmi today.
