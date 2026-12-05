# Research notes

The spikes, assessments and upstream investigations that shaped FerroCAD. These are
historical: they record what was measured and what was decided at the time. When a
result becomes a stable design, the decision is written in
[`../../developer/`](../../developer/README.md) and this note stays linked, not copied.

- [geometry-and-topology.md](geometry-and-topology.md) — topological sorting vs
  topological naming, and the seam for a future geometry engine.
- [tns-decoupling.md](tns-decoupling.md) — whether naming can be decoupled from the
  kernel: what is kernel-neutral today, and what would have to be demonstrated.
- [occt-history-spike.md](occt-history-spike.md) — the first OCCT history spike: what
  FreeCAD depends on and what it implies for the trait.
- [coin-bridge-reuse-assessment.md](coin-bridge-reuse-assessment.md) — the evidence
  behind the Coin3D and scene-graph decisions.
- [gpu-interop-assessment.md](gpu-interop-assessment.md) — zero-copy GPU presentation:
  the dma-buf hand-off, the fallback and the platform matrix.
- [upstream-dmabuf-issue.md](upstream-dmabuf-issue.md) — the single-dma-buf race filed
  as `bite-gpui/gpui_interop#1` and the residual symptom.
- [python-ui-research.md](python-ui-research.md) — Python scripting and a Python-built
  UI: the research behind the shell.
- [grid-overlay-bringup.md](grid-overlay-bringup.md) — a third-party Coin/GLSL addon as
  a shader/extraction fixture.
- [simplecad-bringup.md](simplecad-bringup.md) — SimpleCAD as the canvas-first proving
  ground: the measured tree and S0–S5.
- [p3-addon-surface-spike.md](p3-addon-surface-spike.md) — the Curves/SubD call
  surface measured headlessly: what `Mesh::FeaturePython` and the patch/skin
  assembly answer, and the two call shapes that had to change.
- [occt-8-upgrade.md](occt-8-upgrade.md) — what OCCT 8.0.1 actually costs: the measured
  34-of-35 handle aliases plus 13 container aliases, the C++17 and version-gate
  blockers, the `TopoDS`/`Size()` breaks the build found, and the result — the fork
  compiles and the 78 backend tests pass on 8.0.1.
- [occt-8-api-audit.md](occt-8-api-audit.md) — the symbol-level companion: 225 unique
  includes, 156 member and 30 static bindings and 14 mirrored enums checked against
  `V8_0_1`, with the incompatibilities ordered by severity.
- [wasm-wit-audit.md](wasm-wit-audit.md) — the Wasm/WIT boundary decision record: the
  kernel boundary is CI-only and the addon boundary is the real third-party surface,
  why WIT is not indicated at the kernel now, the cross-backend handle bug, the
  derived-mesh vs mesh-native distinction, and the pilot order.
- [wit-geometry-contract.md](wit-geometry-contract.md) — the product-shaped WIT
  contract for `GeometryBackend`, refined against the real trait: the error
  taxonomy mirrors `FailureKind`, `mesh-view` is not implementable across the
  component boundary (use the binary FCMB body instead), and the open product
  decisions before expanding past the proven five-op subset.
- [web-wasm-host.md](web-wasm-host.md) — the minimal browser host, now implemented as
  `crates/ferrocad_web_gpui` (the probe crate `ferrocad_web` was retired in S2 once
  the shell host took over its checks): `ferrocad_wgpu`'s measured wasm status (it
  compiles; the canvas colour format was the blocker), the 13-symbol WASI shim that
  leaves zero imports, and the 10.4 MB optimized module.

The complete folder list is in [`../../README.md`](../../README.md); the file-by-file
map is [`../../INDEX.md`](../../INDEX.md).
