# Publishing an edition: FerroCAD: Parametric

Status: plan (2026-10-08); E1/E2 implemented, E3 partial (2026-10-25).
Companion to [`repackaging.md`](repackaging.md) (the edition model),
[`distribution.md`](distribution.md) (the payload/artifact mechanics),
[`occt-bundling.md`](occt-bundling.md) (the kernel closure), and
[`kernel-state-sharing.md`](kernel-state-sharing.md) (the one-core invariant and
the state scopes).

`ferrocad_parametric` runs from a source checkout (`cargo run -p
ferrocad_parametric`), but it is not shipped. This note settles how the first
edition reaches users.

## 1. What "publishing an edition" means

An edition is an application binary, not a crate ([`repackaging.md`](repackaging.md)
§4a), so it is **not** on crates.io. It ships the way the base app does: a
self-contained desktop artifact on the GitHub Release, plus (optionally, later) a
wheel. The distinction from the base artifact is not branding — it is a different
**Rust composition**:

| | base `ferrocad` | `ferrocad` edition (Parametric) |
| --- | --- | --- |
| binary crate | `ferrocad` | `ferrocad_parametric` |
| built-in modules | `ferrocad` | `ferrocad` + `Part` |
| links OCCT | no | yes (`ferrocad_occt` via `ferrocad_part_py`) |
| payload `lib/` | empty | the OCCT toolkit closure (~60 MiB) |
| `import Part` | unavailable | works, one core with `import FreeCAD` |
| license files | LGPL + PSF | + OCCT (LGPL-2.1 **with exception**) |

An edition that only changes config, scripts or branding (no new Rust module) can
share a binary and select a `HostConfig` at boot. `Parametric` is not one of those:
`Part` is a *linked* module, so it needs its own binary. That is the per-edition
"kernel composition" boundary `occt-integration.md` §4 draws.

`FerroCAD: Sculpt` is the second edition and the first **bundle** tier. Its Rust
composition is Parametric's minus `ferrocad_part_gui` (it contributes no
dress-up manipulator yet — the cage manipulator will plug in there), so
`contracts/editions.json` pins the two closures separately and `--edition sculpt`
stages the same `lib/` OCCT closure as `--edition parametric`. What differs is the
app script: `ferrocad_sculpt` re-exports `ferrocad_parametric` (so a
`Part::FeaturePython` skin gets exactly the Part display and interaction hooks)
and adds the `Sculpt_*` commands and a sculpted startup sample. A published
Sculpt artifact is therefore a naming/selection change, not new packaging work.

`FerroCAD: SimpleCAD` is the third edition, and the first whose Rust composition
differs from Parametric's by *adding* rather than by dropping a crate: it is
`ferrocad::base_contributions()` plus the two Part manipulators and the two
polyline tools (the ids its re-exported Parametric command set names) plus its own
two-click rectangle. `contracts/editions.json` therefore records it as Parametric's
closure plus `ferrocad_simplecad` itself, and `cargo xtask editions --check`
requires `ferrocad_part_gui` so the edition cannot lose the push/pull stem its own
command set assumes. Packaging is **not** wired: the `xtask` edition selector
knows `parametric` and `sculpt` only, and `packaging/editions/simplecad.json`,
the AppImage/portable cases and the release-matrix row are the release-round
work. Until then the edition runs from the checkout
(`cargo run -p ferrocad_simplecad`, or `-- --check-init` headlessly).

## 2. The moving parts

Everything below already exists for the base app; the edition extends each.

1. **The binary.** `cargo xtask bundle` builds `-p ferrocad`; the edition selector
   (`--edition parametric` or `--edition sculpt`) builds that edition's crate and
   stages its binary as `bin/ferrocad` so the launchers stay shared.
2. **The OCCT closure.** `xtask occt` ([`occt-bundling.md`](occt-bundling.md) §5)
   resolves the per-platform OCCT 8.0.2 prefix (or fetches it with
   `tools/occt-prepare.sh`) and records it under `target/occt-runtime/<triple>/`.
   `bundle --occt` walks the
   built binary's `DT_NEEDED` (`readelf -d` on Linux, the PE import table on
   Windows; macOS is blocked, see §6), copies each library that lives in the
   prefix under its exact soname into `lib/`, and records a `MANIFEST`.
3. **The launcher library path.** OCCT ships no `RUNPATH`, so the launchers add
   `lib/` beside the existing `PYTHONHOME`:
   - `packaging/linux/AppRun`: `LD_LIBRARY_PATH="$APPDIR/lib:$APPDIR/runtime/lib:…"`.
   - `packaging/macos/app.sh`: `Contents/Frameworks` + `install_name_tool` fixups
     (blocked with macOS; see the status section).
   - `packaging/windows/portable.ps1`: the `.dll`s sit beside `ferrocad.exe` and
     `ferrocad.bat` puts `bin/`/`lib/` on `PATH`.
4. **The build-time prefix.** The same prefix compiles the crates
   (`OpenCASCADE_DIR`, `OCCT_INCLUDE_DIR`) and is bundled, so there is one source
   of truth. Locally that is the OCCT 8.0.1 conda prefix the geometry CI already
   uses.
5. **Licenses.** Stage OCCT's license text and its exception under `LICENSES/`,
   as CPython's PSF text already is.
6. **The release matrix.** `release.yml` builds `ferrocad` and, in the `edition`
   job, each edition's artifact set named for the edition
   (`ferrocad-parametric-<os>`, `ferrocad-sculpt-<os>`); no edition is the default
   download. The `edition` matrix carries the edition name, so adding one is a
   matrix entry plus its `packaging/editions/<edition>.json`, not new workflow
   code.

## 2a. The curated payload

An edition that bundles a chosen set declares it in
`packaging/editions/<edition>.json` (see [`../../packaging/README.md`](../../packaging/README.md)
"Curated payloads"): the `mods` it stages, the `licenses` its add-ons require, and
its add-on review — both what it bundles and what it deliberately does not. `bundle`
fails on a named mod that is absent, so an artifact cannot claim a set it does not
ship, and writes `PAYLOAD.json` into the payload root so the artifact describes
itself.

`sculpt.json` is the first descriptor. It ships the viewport providers and none of
the demo mods; it names SubD Modeler (MIT) as the add-on the bundle is *for*, and
records Silk (GPL-3.0) as excluded because an LGPL-2.1 edition cannot ship it. The
add-on review is **closed** in the descriptor: SubD Modeler stays `planned` (no
source is vendored), and Curves is recorded as **excluded** because its
redistribution licence could not be established. The descriptor is the place that
disposition lands, not a claim that the add-on ships today.

## 3. Naming

- Artifact: `ferrocad-parametric-x86_64.AppImage`, `FerroCAD-Parametric.dmg`,
  `ferrocad-parametric-windows-x86_64.zip`; `ferrocad-sculpt-…` for the Sculpt
  edition (the AppImage and Windows scripts map both the short name and the crate
  name).
- Window title: `FerroCAD: Parametric` / `FerroCAD: Sculpt` (set in each
  edition's `main`).
- The payload keeps `bin/ferrocad` (generic) so `AppRun`/`.app`/`ferrocad.bat`
  need no edition-specific path; only the outer artifact name identifies it.

## 4. Slices

Numbered like the `D` slices in [`distribution.md`](distribution.md) §7.

- **E1.** `xtask occt` + `bundle --edition <name> --occt` + the Linux `AppRun`
  library path. Build a local AppImage from the edition and run `--check-init`
  against the unpacked payload, then open a window, on Linux. *Acceptance:* the
  AppImage boots with `import Part` available and no system OCCT installed.
**E2.** `release.yml` builds `ferrocad-parametric-*` beside `ferrocad-*`, fetching
  the per-platform OCCT prefix, and attaches both to the Release. *Acceptance:* a
  `v*` tag yields six artifacts (four while macOS is blocked — see §6); the
  Windows one passes `--check-init`.
- **E3.** macOS and Windows closures (`otool -L`/`install_name_tool`; PE import
  walk) and the license staging for all three. *Acceptance:* each platform's
  `--check-init` runs with only the bundled `lib/`.
- **E4 (optional).** A wheel that bundles Part (`pip install ferrocad[parametric]`),
  subject to manylinux OCCT constraints — a separate, heavier question. A bundled
  wheel can ship `ferrocad_combined.abi3.so`; the capsule ABI in §8 is only for
  separately distributed wheels.

## 5. Decisions to make

- **OCCT source.** `occt-dist` (decided): the release this project builds and
  signs, with one 8.0.2 artifact chain for native and wasm
  ([`occt-bundling.md`](occt-bundling.md) §3). Revisit the module selection
  (data exchange / visualization) only if the native asset's size becomes a
  problem.
- **Add or replace artifacts.** Ship both base and parametric (users pick), or make
  the parametric edition the default download. Recommend shipping both for one
  release, then deciding from download counts.
- **`cargo install`.** Now that `ferrocad_part_py` is on crates.io, the base app
  *could* gain an optional `part` feature (`cargo install ferrocad --features part`,
  needs a system OCCT). Recommend not yet: the artifacts are the supported path,
  and a kernel is not something `cargo install` should silently require.
- **Size budget.** ~60–80 MiB more per artifact for geometry-only OCCT.

## 6. Implementation status (2026-10-25)

**E1 — implemented.** `xtask` gained `occt` and the edition-aware `bundle`:

```sh
cargo xtask occt [--occt-prefix DIR] [--offline]
cargo xtask bundle --edition parametric --occt [--kernel] [--check-init]
cargo xtask bundle --edition parametric --occt-prefix DIR [--kernel] [--check-init]
```

`--kernel` (or `--kernel-dir DIR`) stages the sandboxed kernel the app now runs by
default: `ferrocad_occt_wasm.wasm` and its manifest, taken from `target/kernel` (where
`tools/package-kernel.sh` writes) or `DIR`, into `lib/ferrocad/kernel/`. That is the
layout `ferrocad_occt_wasm_host::locate` searches beside the executable, so the staged
`bin/ferrocad --check-init` exercises the wasm kernel, not just the linked fallback. The
package still carries the linked OCCT closure: with no kernel artifact present the app
logs the fallback and uses it.

- `--edition parametric` builds `ferrocad_parametric` and stages it as the
generic `bin/ferrocad` in `target/dist/ferrocad-parametric/`. `--occt` resolves
the pinned 8.0.2 prefix (or fetches it with `tools/occt-prepare.sh`; `--offline`
never does) and walks the binary's closure: `readelf -d` for `DT_NEEDED`, `ldd` for
resolution. Prefix-owned libraries are copied under their exact soname into
`lib/`, a `MANIFEST` records them, and OCCT's license and linking exception are
copied under `LICENSES/`. `packaging/linux/AppRun` puts `lib/` on
`LD_LIBRARY_PATH`.
- The walk refuses to bundle a binary linked against a different OCCT than the
prefix (for example a system 7.9 beside the 8.0.1 prefix), instead of silently
producing an artifact with missing libraries.
- `--check-init` runs the staged `bin/ferrocad --check-init` with only the staged
`lib/` and `runtime/lib` on the loader path. It never opens a window, and with
`--kernel` the boot reports `geometry kernel: OCCT in the wasm sandbox` before it
imports `Part`. The edition
entry point implements the flag and imports its app script, which imports
`Part`, so the check exercises the kernel and the display hooks, not just the
shared shell.
- `packaging/linux/appimage.sh --edition parametric --occt` wraps that payload as
`ferrocad-parametric-x86_64.AppImage`; the base invocation and artifact name are
unchanged.

**E2 — implemented; a tag now yields six desktop artifacts.** `.github/workflows/
release.yml` has an `edition` job (Linux + Windows) that fetches OCCT 8.0.1,
builds `ferrocad_parametric` and `ferrocad_sculpt`, walks their library closures and
uploads them beside the base ones: base, Parametric and Sculpt, each as a Linux
AppImage and a Windows zip. (`v0.1.4` shipped three; its Windows leg predated the
MSVC fix.) macOS is still absent, so eight would be the full set. The same workflow's
`web` job separately publishes the browser shell to the rolling `web-latest` release
for `ferrocad/app`.

**The Windows bridge needs a fork.** `opencascade-sys` 0.3.0 does not build with
MSVC. OCCT's `DEFINE_STANDARD_HANDLE` makes `Handle_T` a **derived class** on MSVC
(for C++/CLI export) while `Handle(C)` stays `opencascade::handle<C>`, so the two
are distinct types there and identical on GCC/Clang; the crate's bridge assumed
the alias. Three symptoms: the `unique_ptr<Handle_T>` allocations, cxx's
member/function-pointer bindings, and a link closure that needs `advapi32`.
Upstream PR
[bschwind/opencascade-rs#234](https://github.com/bschwind/opencascade-rs/pull/234)
fixes all three. We carry it in
[`ferrocad/ferrocad_occt_cxx`](https://github.com/ferrocad/ferrocad_occt_cxx)
(tag `v0.3.0-ferrocad.2`): the package is renamed `ferrocad_occt_cxx`, while the
library and the cxx include prefix stay `opencascade_sys` / `opencascade-sys`.
`ferrocad_occt` depends on it as `ferrocad_occt_cxx = "0.4"`, so
publishing that crate requires publishing the fork first. The fork is now itself on
crates.io (published from its own repository), so the
workspace resolves it like any other dependency and no `[patch.crates-io]` entry
remains. Verified end to end on
`windows-latest` on 2026-10-25: `cargo build -p ferrocad_occt`,
`bundle --edition parametric --occt --check-init`, the portable zip and
`ferrocad.bat --check-init` on the unpacked artifact. `.github/workflows/edition-windows.yml`
stays as the dispatch-only reproduction; drop the fork once upstream
`opencascade-sys` carries #234 (or an equivalent fix). Tracking:
[ferrocad#1](https://github.com/ferrocad/ferrocad/issues/1).

The `v0.1.4` first run failed here; the mechanism, the 17-site patch we started
with and the two follow-on classes are described above and in
[ferrocad#1](https://github.com/ferrocad/ferrocad/issues/1).

**E3 — partial.** The Windows closure is implemented with a dependency-free PE
import reader (`crates/xtask/src/pe.rs`, unit-tested on a synthetic PE image);
`bundle --occt` copies the OCCT DLLs beside `ferrocad.exe` and `ferrocad.bat`
puts `bin/` (and `lib/`, for an alternate layout) on `PATH`. That path is now
exercised for real: the 2026-10-25 `edition-windows` run built the edition,
bundled the DLLs, packaged the zip and passed `ferrocad.bat --check-init` on the
unpacked artifact. OCCT license staging is shared by every platform. macOS
remains deliberately blocked: the Apple target compiles against `bite-gpui`
1.25.203, but `xtask`'s Mach-O closure (`otool`/`install_name_tool`, signing) is
not implemented yet, so `xtask` reports that and does not attempt the walk. The
re-enable checklist is in [`macos.md`](macos.md). Do not re-enable the macOS
release leg until that work exists.

E4 (the bundled wheel) is still out of scope; §8 describes the composition it would
reuse.

## 7. What does not change

The Python facade, the `mods/` workbenches and the CPython runtime bundling are
identical for both editions — only the binary and the added `lib/` differ. So the
payload layout in [`distribution.md`](distribution.md) §4 holds, with `lib/`
finally populated.

## 8. State sharing

An edition binary (`ferrocad_parametric`) and the host-Python extension
(`ferrocad_combined_py`, imported as `ferrocad_combined`) are two packaging
compositions of the same invariant: **exactly one process-wide FerroCAD core**
(`ferrocad_core::application()` and its registries) per process. See
[`kernel-state-sharing.md`](kernel-state-sharing.md) for the symbol-isolation root
cause and the state scopes.

| Composition | Artifact | How single-core state is guaranteed |
| :--- | :--- | :--- |
| `ferrocad_parametric` | `bin/ferrocad` | Links `ferrocad_core`, `ferrocad_py`, `ferrocad_part_py` and `ferrocad_mesh_py` as `rlib`s into one executable, and calls `ferrocad_combined_py::register_builtins()` before the interpreter starts. |
| `ferrocad_combined_py` | `ferrocad_combined.abi3.so` | Links the same `rlib` graph into one shared library and publishes `ferrocad`, `Part`, `Mesh` and `MeshPart` into `sys.modules`. `python/FreeCAD` imports it only when `Part` is not a built-in. |
| Modular wheels (proposal) | separate `cdylib` wheels | The core would export a versioned `#[repr(C)]` service table through a `PyCapsule`; satellites consume it instead of linking a private `ferrocad_core`. Not implemented. |

Three rules keep the current slices independent of future modular-wheel work:

1. **No second core registry in a workbench crate.** `ferrocad_part_py` and
   `ferrocad_mesh_py` register into `ferrocad_core`'s object-type and property
   registries; they keep only workbench-local singletons (for example the OCCT
   `GeometryBackend`). They must never define their own document registry.
2. **Scoped state separation.** Documents and object/property factories are
   process-wide (`ferrocad_core::Application`, `object_registry`,
   `property_types`); PyO3 classes, exceptions and Python-object caches are
   interpreter state (the current `ferrocad_py` `OnceLock` caches are a known
   single-interpreter limitation); object graphs live on `App::Document`.
3. **Verified, not assumed.** `crates/ferrocad_part_py/tests/part_boot.rs` creates
   a `Part::Feature` and round-trips a `Part.Shape` with `ferrocad`;
   `crates/ferrocad_combined_py/tests/combined.rs` and
   `tests/test_packaged_modules.py` also round-trip a `Mesh` through `Part`,
   `Mesh` and `MeshPart`. The `_kernel_id` identity check and the capsule
   handshake are proposals, not current diagnostics.
