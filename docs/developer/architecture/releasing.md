# Releasing FerroCAD (working note)

Status: reference (2026-10-05). Companion to
[`python-bindings.md`](python-bindings.md), [`milestones.md`](../../project/record/milestones.md),
[`architecture.md`](../architecture.md) and [`repackaging.md`](repackaging.md). It records
how the workspace reaches its consumers: the Rust crates on crates.io and the
`FreeCAD`-namespace Python distribution on PyPI.

**Status (2026-10-25, `0.1.4`).** Twenty-four crates are published:
`ferrocad_types`, `ferrocad_theme`, `ferrocad_lineage`, `ferrocad_curves`,
`ferrocad_ui`, `ferrocad_core`, `ferrocad_geom`, `ferrocad_graphics`,
`ferrocad_widgets`, `ferrocad_inventor`, `ferrocad_stage`, `ferrocad_inventor_py`,
`ferrocad_stage_py`, `ferrocad_occt`, `ferrocad_part`, `ferrocad_py`,
`ferrocad_wgpu`, `ferrocad_viewport`, `ferrocad_part_py`, `ferrocad_shell_api`,
`ferrocad_shell_core`, `ferrocad_shell_rust`, `ferrocad_shell_python` and
`ferrocad`. The 0.1.3 release publishes the viewport/UI stack for the first time
(theme, lineage, curves, ui, graphics, inventor, stage, inventor_py, stage_py,
wgpu, viewport), because the shell and the app now depend on it. Versions are
**per crate**: a release may bump only the crates whose sources changed, and the
publish workflow skips the rest (their version is already on crates.io); this
release bumps all of them to `0.1.4` in lockstep. `[workspace.package] version` is
the release/product version the git tag is checked against. The same tag produces
the self-contained desktop artifacts on the GitHub Releases page (§5): the base
app's Linux/Windows pair and, since the edition bundler landed, the Parametric
edition's pair. macOS is absent until the upstream GPUI fork builds.
`ferrocad_gen` (a wheel-only cdylib), `xtask`, `ferrocad_toy` and the edition
binaries set `publish = false`; the per-edition binaries are not published as
crates (see [`repackaging.md`](repackaging.md)).

## 1. What ships, and where

FerroCAD is one workspace that produces two kinds of deliverable.

| Crate | Artifact | Channel | Published? |
| --- | --- | --- | --- |
| `ferrocad` | lib + bin | crates.io | yes (app binary; embeds the payload) |
| `ferrocad_core` | `rlib` | crates.io | yes |
| `ferrocad_types` | `rlib` | crates.io | yes |
| `ferrocad_theme` | `rlib` | crates.io | yes (tokens shared by the shell and widgets) |
| `ferrocad_lineage` | `rlib` | crates.io | yes (topological-naming vocabulary) |
| `ferrocad_curves` | `rlib` | crates.io | yes (curve math) |
| `ferrocad_sketch_solver` | `rlib` | crates.io | yes (the 2-D sketch solver) |
| `ferrocad_geom` | `rlib` | crates.io | yes (the geometry seam) |
| `ferrocad_graphics` | `rlib` | crates.io | yes (scene drawing primitives) |
| `ferrocad_ui` | `rlib` | crates.io | yes (Qt-free form tree) |
| `ferrocad_inventor` | `rlib` | crates.io | yes (Inventor-compatible scene) |
| `ferrocad_stage` | `rlib` | crates.io | yes (manipulators and interaction) |
| `ferrocad_wgpu` | `rlib` | crates.io | yes (renderer) |
| `ferrocad_viewport` | `rlib` | crates.io | yes (the GPU viewport) |
| `ferrocad_occt` | `rlib` | crates.io | yes (needs OCCT to build) |
| `ferrocad_part` | `rlib` | crates.io | yes (kernel injected; OCCT is a dev-dep) |
| `ferrocad_py` | `rlib` + `cdylib` (module `ferrocad`) | crates.io and PyPI (maturin) | yes (both) |
| `ferrocad_inventor_py` | `rlib` + `cdylib` (module `pivy.coin`) | crates.io | yes |
| `ferrocad_stage_py` | `rlib` + `cdylib` (module `ferrocad.stage`) | crates.io | yes |
| `ferrocad_part_py` | `rlib` + `cdylib` (module `Part`) | crates.io | yes (needs OCCT to build) |
| `ferrocad_widgets` | `rlib` | crates.io | yes |
| `ferrocad_shell_api` | `rlib` | crates.io | yes (the `AppBackend` contract) |
| `ferrocad_shell_core` | `rlib` | crates.io | yes (the platform-neutral shell) |
| `ferrocad_shell_doc` | `rlib` | crates.io | yes (the kernel-free document half) |
| `ferrocad_shell_rust` | `rlib` | crates.io | yes (the Part engine; needs OCCT to build) |
| `ferrocad_shell_python` | `rlib` | crates.io | yes (the native shell; links libpython) |
| `ferrocad_gen` | `cdylib` (generated skeleton) | PyPI, via the wheel | no |
| `ferrocad_parametric` | `bin` (an edition) | GitHub Releases / installers | no |
| `xtask` | binary | build tool | no |

The Python distribution is named **`ferrocad`**, but its import namespace is
**`FreeCAD`** (see `python/FreeCAD`). `ferrocad` is also the name of the private
PyO3 backend module built from `crates/ferrocad_py`; a user only ever writes
`import FreeCAD`.

`ferrocad_gen` is a `cdylib`: it is loaded as an extension module, never linked as
a Rust library, so it has no business on crates.io. The publish set is the
dependency closure of the app (the ordered list in §2.1); anything the listed
crates pull in with a `path`/`version` dependency must appear before them.

The release workflow also packages the browser shell (`crates/ferrocad_web_gpui`)
as `ferrocad-web.tar.gz` and publishes it to a rolling `web-latest` prerelease; the
separate `ferrocad/app` repository downloads that asset and deploys it to
<https://ferrocad.github.io/app/> on a schedule. See
`crates/ferrocad_web_gpui/README.md`.

## 2. crates.io: the library crates

`ferrocad_core` is the pure-Rust engine; `ferrocad_geom`/`ferrocad_curves`/
`ferrocad_lineage` are the geometry seam; `ferrocad_graphics`/`ferrocad_wgpu`/
`ferrocad_inventor`/`ferrocad_stage`/`ferrocad_viewport` are the render and
interaction stack; `ferrocad_theme` and `ferrocad_widgets` are the reusable UI
pieces; `ferrocad_ui` is the Qt-free form tree; `ferrocad_shell_api` is the
shell/engine contract; `ferrocad_shell_core` is the platform-neutral application
shell built on them; `ferrocad_shell_doc` is the kernel-free document half both the
browser host and a desktop edition install; `ferrocad_shell_rust` plugs Part into it;
and `ferrocad_shell_python` is the
native assembly (it links libpython, because it embeds CPython). All are ordinary
`rlib`s with no path-only dependencies.

### 2.1 Publishing order

Dependencies are published before their dependents:

1. `ferrocad_types` (depends only on crates.io crates).
2. `ferrocad_theme`, `ferrocad_lineage`, `ferrocad_ui`, `ferrocad_text` (leaves;
   `ferrocad_ui` is deliberately Qt-, Python- and gpui-free).
3. `ferrocad_curves` (depends on `ferrocad_types`).
4. `ferrocad_sketch_solver` (depends on `ferrocad_curves`).
5. `ferrocad_geom` (depends on `ferrocad_types`, `ferrocad_curves`,
   `ferrocad_lineage`).
6. `ferrocad_core` (depends on `ferrocad_types` only; the typed operation
   failure lives in `ferrocad_types`, so the document stays kernel-free).
7. `ferrocad_graphics` (depends on `ferrocad_types`, `ferrocad_theme`).
8. `ferrocad_widgets` (depends on `ferrocad_theme` and `bite-gpui`).
9. `ferrocad_inventor` (depends on `ferrocad_types`, `ferrocad_graphics`).
10. `ferrocad_stage` (depends on `ferrocad_types`, `ferrocad_geom`,
    `ferrocad_graphics`).
11. `ferrocad_inventor_py`, `ferrocad_stage_py` (the Python bindings for the two
    above; `stage_py` is also a dev-dependency of `part_py`, so it must come
    first).
12. `ferrocad_occt` (depends on `ferrocad_geom`, `ferrocad_curves`,
    `ferrocad_types`, and `ferrocad_part_cxx` from
    [`ferrocad/ferrocad_occt_cxx`](https://github.com/ferrocad/ferrocad_occt_cxx);
    **needs OCCT**). Publish `ferrocad_part_cxx` (and the sys crate it wraps)
    from the fork repository first.
13. `ferrocad_part` (depends on `ferrocad_core`, `ferrocad_geom`,
    `ferrocad_curves`, `ferrocad_types`; OCCT is a *dev-dependency*, so publish
    `ferrocad_occt` first).
14. `ferrocad_py` (depends on `ferrocad_core`; `rlib` + `cdylib`).
15. `ferrocad_wgpu` (depends on `ferrocad_graphics`, `ferrocad_inventor`,
    `ferrocad_types`; `ferrocad_stage` is a dev-dependency).
16. `ferrocad_viewport` (depends on `ferrocad_geom`, `ferrocad_graphics`,
    `ferrocad_inventor`, `ferrocad_stage`, `ferrocad_theme`, `ferrocad_types`).
17. `ferrocad_part_py` (depends on `ferrocad_core`, `ferrocad_curves`,
    `ferrocad_geom`, `ferrocad_occt`, `ferrocad_part`, `ferrocad_py`,
    `ferrocad_sketch_solver`; `ferrocad_stage_py` is a dev-dependency; **needs OCCT**).
18. `ferrocad_shell_api` (depends on `ferrocad_types`, `ferrocad_stage`,
    `ferrocad_inventor`, `ferrocad_geom`; no gpui, no CPython).
19. `ferrocad_shell_core` (depends on `ferrocad_shell_api`, the widgets, UI,
    inventor, stage, viewport and wgpu crates).
20. `ferrocad_shell_doc` (depends on `ferrocad_core`, `ferrocad_stage`,
    `ferrocad_shell_api`; no kernel, no gpui, no CPython).
21. `ferrocad_python_host` (depends on `ferrocad_shell_api`, `ferrocad_stage`,
    `ferrocad_types`, `ferrocad_inventor`; the one Python script half, with no
    kernel and no CPython linkage of its own).
22. `ferrocad_shell_rust` (depends on `ferrocad_shell_doc`, `ferrocad_core`,
    `ferrocad_part`, `ferrocad_occt`, `ferrocad_geom`; **needs OCCT**).
23. `ferrocad_shell_python` (depends on `ferrocad_shell_core`, `ferrocad_shell_doc`,
    `ferrocad_python_host` and the Python bindings, with `ferrocad_shell_rust`
    behind its `part` feature; links libpython).
24. `ferrocad` (the app binary; depends on `ferrocad_shell_python` and `ferrocad_py`).

`ferrocad_python_payload` is a data-only leaf: it carries the Python pack
`ferrocad_shell_rust` and `ferrocad_shell_pywasm` embed, plus the app scripts an
embedded runtime can boot (`ferrocad_shell`, `ferrocad_parametric`,
`ferrocad_simplecad` and `Sketcher`). `include_str!`/`include_bytes!` cannot reach
outside a crate's package root, so the files live inside its `.crate`.
`tools/python_payload.py --check` keeps the vendored copy in sync with `python/`, and
the crate publishes before both shell halves.

`ferrocad_shell_python` also composes the script halves it optionally depends on, so
these publish before it too: `ferrocad_mesh` (for `ferrocad_shell_pywasm`),
`ferrocad_doc_api`, then `ferrocad_shell_js`, `ferrocad_shell_wasm` and
`ferrocad_shell_pywasm`. They are libraries; the browser assembly
`ferrocad_shell_web` stays unpublished.

`ferrocad_occt`, `ferrocad_part_py` and `ferrocad_shell_rust` are the crates whose
`cargo publish` verify-build compiles against a kernel, so the publish job extracts
the pinned OCCT 8.0.2 `occt-dist` prefix with `tools/occt-prepare.sh` and exports
`CMAKE_POLICY_VERSION_MINIMUM`, `OpenCASCADE_DIR`, `OCCT_INCLUDE_DIR` and
`LD_LIBRARY_PATH` before publishing. `ferrocad_occt` also
depends on `ferrocad_part_cxx`, so that crate (and the patched sys crate it
builds on) must be published from the fork repository before this job runs. `ferrocad_part` is
*not* one of them: it holds only the seam, and `ferrocad_occt` sits in its
`[dev-dependencies]`, which the verify-build does not compile.

**Discontinuity: `ferrocad_gpui` → `ferrocad_shell_gpui` (2026-11-03), renamed to `ferrocad_shell_python` (2026-11-05).** The GPUI
shell split into three crates for the browser target
([`wasm-shell.md`](../../project/record/tasks/wasm-shell.md)). The published
**`ferrocad_gpui` package stops at 0.1.5**; it is not a façade and receives no
further releases. Its successors are new packages:

| Retired | Successor |
| --- | --- |
| `ferrocad_gpui` 0.1.5 (shell library) | `ferrocad_shell_core` (UI) + `ferrocad_shell_api` (contract) |
| `ferrocad_gpui`'s `run`/`HostConfig` | `ferrocad_shell_gpui`, renamed **`ferrocad_shell_python`** (the native assembly) |

The first release that publishes the successors starts them at `0.1.5` (the
workspace version at the split) and must publish them in the order above, before
`ferrocad`. `cargo install ferrocad` is unaffected: the binary crate keeps its
name.

The workspace pins internal dependencies with **both** a `path` (for local
development) and a `version` (which the registry requires):

```toml
# [workspace.dependencies]
ferrocad_types = { path = "crates/ferrocad_types", version = "0.1.4" }
ferrocad_core  = { path = "crates/ferrocad_core",  version = "0.1.4" }
# ... one line per crate, all at the release version
```

Each dependency's `version` requirement must be satisfied by the version that
crate publishes at, and each crate's own `[package] version` is explicit (or
inherited from `[workspace.package]`) accordingly. A coordinated release bumps every
crate to the same version (this one, `0.1.4`); a targeted one bumps only the crates
whose sources changed and leaves the rest at their published version, so the
workflow republishes only those.

Crates that consume them write `ferrocad_core.workspace = true`. A `path`
dependency **without** a `version` makes `cargo publish` refuse the crate, which
is why the version is not optional.

### 2.2 Metadata the registry wants

`cargo publish` requires, per crate:

- a `description` (present),
- a `license` or `license-file` (both here use the SPDX expression
  `LGPL-2.1-or-later`; the full text is in `../LICENSE`),
- a `version` on every path dependency (see above).

`README.md`, `keywords`, `categories`, `documentation`, `repository` and
`homepage` are not hard errors but are what makes the crate page useful. Each
crate inherits `readme`, `repository`, `homepage` and `rust-version` from
`[workspace.package]` via `.workspace = true`, so the root `README.md` is
packaged into both. (`license` and `license-file` are mutually exclusive, so we
declare the SPDX id and keep the text as a repo file.)

### 2.3 Dry run, then publish

Always package-verify first. `cargo package` builds the crate *from the
tarball*, which is the only way to catch a dependency that resolves locally but
not on the registry:

```sh
. ../.toolchain/env.sh
cargo package -p ferrocad_core --allow-dirty   # builds the packaged crate
cargo package -p ferrocad_widgets   --allow-dirty

cargo publish -p ferrocad_core --dry-run
cargo publish -p ferrocad_widgets   --dry-run
```

`--allow-dirty` is only for testing before a commit; a real publish requires a
clean tree. Once the dry runs pass, publish in order:

```sh
cargo publish -p ferrocad_core
cargo publish -p ferrocad_widgets
```

New versions require a bump in `[workspace.package] version`, which every crate
inherits.

### 2.4 `cargo install ferrocad`

`cargo install ferrocad` builds a **self-contained** base app binary. The Python
facade and workbenches live outside any crate (in the workspace `python/` and
`mods/` trees), but crates.io requires a self-contained tarball and `cargo install`
has no data-file step. So the app crate carries the payload:

- the `ferrocad` tarball includes `python/` and, when staged, `mods/` (an explicit
  `include` allowlist in `crates/ferrocad/Cargo.toml`);
- `build.rs` and `include_dir!` bake them into the binary;
- on first run the app unpacks them to the per-user data directory and boots the
  interpreter from there.

Because the directories are not crate sources, they are staged only for the
publish:

```sh
cargo xtask stage-payload        # also: --python-only to keep the crate small
cargo publish -p ferrocad
cargo xtask unstage-payload
```

The app still prefers a payload it finds on disk (an installer's launcher, a
`python/` beside the binary, or a development checkout), so the embedded copy is
a fallback, never a stale override. The resolution order and the exact layout are
in [`distribution.md`](distribution.md) §8.

A binary installed from a `--python-only` publish behaves as before: it looks
next to the executable or via `FERROCAD_PYTHON_PATH`. That remains the development
path when the crate was published without workbenches.

### CI publishing

`.github/workflows/crates.yml` publishes on a `v*` tag. It fetches the pinned
OCCT 8.0.2 prefix (`tools/occt-prepare.sh`), verifies the tag against
`[workspace.package] version`, runs the tests, fetches the
workbench scripts (`cargo xtask mods`), and publishes the closure (21 crates) in dependency
order (§2.1), skipping any version already on crates.io (re-running a tag is safe).
It stages the payload (`cargo xtask stage-payload`) just before publishing
`ferrocad` and unstages it in an `EXIT` trap, so a failed job never leaves the
copies behind.

It needs a repository secret named **`CARGO_REGISTRY_TOKEN`** (a crates.io API
token with publish rights). The crates that set `publish = false` ship another way:
the wheel (`ferrocad_gen`), an installer (`ferrocad_parametric`) or not at all
(`xtask` is a build tool).

## 3. PyPI: the `FreeCAD` distribution

The wheel is built with [maturin](https://www.maturin.rs/) from
`pyproject.toml`:

- `manifest-path = "crates/ferrocad_py/Cargo.toml"` compiles the PyO3 crate;
- `module-name = "ferrocad"` makes it importable as the backend module;
- `python-source = "python"` ships the pure-Python `FreeCAD`/`FreeCADGui`
  facade;
- `features = ["extension-module"]` tells PyO3 **not** to link libpython, which
  is correct for an extension module loaded into an existing interpreter.

`build.sh` is the offline, no-maturin equivalent used by the sandbox: it builds
the crates and copies the `.so`s next to `python/FreeCAD`.

### 3.1 The `abi3` and forward-compatibility notes

The extension is built with PyO3 `abi3-py311`, so one wheel covers CPython 3.11
and later. (Every workspace crate names the same level: PyO3 resolves to the
*lowest* enabled `abi3-py3NN`, so a mix would silently lower the floor.) The
sandbox runs CPython 3.14, which is newer than PyO3 0.25
officially targets, so builds set:

```sh
PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1
```

This is a build-time escape hatch, not something a downstream user needs; the
resulting `abi3` wheel is ordinary.

### 3.2 `extension-module` is opt-in

`extension-module` is deliberately **not** a hard dependency feature of
`ferrocad_py`/`ferrocad_gen`. Enabling it globally would stop the workspace from
linking libpython, and `ferrocad_shell_python` embeds CPython and needs those
symbols.
Maturin and `build.sh` enable it only for the extension build.

## 4. The desktop application: what was chosen

How the desktop app is delivered is settled. It ships as self-contained artifacts
on the GitHub Releases page, each bundling the pinned `python-build-standalone`
runtime:

| Platform | Artifact | Built by |
| --- | --- | --- |
| Linux (base) | `ferrocad-x86_64.AppImage` | `packaging/linux/appimage.sh` (`appimagetool`) |
| Windows (base) | `ferrocad-windows-x86_64.zip` | `packaging/windows/portable.ps1` |
| Linux (Parametric) | `ferrocad-parametric-x86_64.AppImage` | `packaging/linux/appimage.sh --edition parametric --occt` |
| Windows (Parametric) | `ferrocad-parametric-windows-x86_64.zip` | `packaging/windows/portable.ps1 -Edition parametric -Occt` |

The Parametric edition additionally bundles the OCCT 8.0.2 toolkit closure under
`lib/`, so `import Part` works without a system OCCT. The closure and OCCT license
staging are described in [`edition-publishing.md`](edition-publishing.md) and
[`occt-bundling.md`](occt-bundling.md).

**The Windows edition needs a forked OCCT binding.** `opencascade-sys 0.3.0`
does not compile with MSVC — OCCT's `Handle_T` is a derived class there, not the
`Handle(T)` alias. The workspace depends on
[`ferrocad/ferrocad_occt_cxx`](https://github.com/ferrocad/ferrocad_occt_cxx)
published on crates.io (`ferrocad_occt_cxx = "0.4"`), our fork carrying upstream
[PR #234](https://github.com/bschwind/opencascade-rs/pull/234) (the three fix
classes plus `advapi32`). Publishing `ferrocad_occt` therefore requires
the `ferrocad_occt_cxx` version pinned by `Cargo.lock` to be on crates.io first;
the `crates.yml` preflight checks exactly that. Verified end to end on
`windows-latest` on 2026-10-25; see
[`edition-publishing.md`](edition-publishing.md) §6 and
[ferrocad#1](https://github.com/ferrocad/ferrocad/issues/1).

**macOS is not shipped.** The Apple target compiles against `bite-gpui` 1.25.203,
but the macOS release leg is not enabled: the Mach-O closure, signing and
packaging path is still unverified. The `.dmg` packager
(`packaging/macos/app.sh`) remains in the tree for that day; see
[`macos.md`](macos.md).

The trade is settled in favour of **bundling CPython**: a larger artifact
(~70-80 MB) that depends on nothing on the user's machine. Users who want extra
Python packages can still drop them under the app's `mods/` and `python/`.

`cargo install ferrocad` is the second channel: a self-contained binary whose
payload is embedded and unpacked on first run, because `cargo install` has no
data-file step. The two channels ship the same payload differently (loose files
vs. embedded); see [`distribution.md`](distribution.md) §6 and §8.

## 5. Cutting a release

`v0.1.1` exercised the whole path. The order:

1. Bump `[workspace.package] version` (the release version the tag is checked
   against), and bump only the crates whose sources changed; the rest keep their
   published version so the workflow skips them.
2. Push the tag `vX.Y.Z`. Three workflows run:
   - `crates.yml` publishes the changed crates in dependency order, staging the
     Python payload into the app crate for the `ferrocad` publish.
   - `release.yml` fetches the runtime, runs `packaging/*` to build the base,
     Parametric and Sculpt artifacts (the edition job also fetches the OCCT 8.0.2
     prefix),
     and attaches them to a GitHub Release. Its `web` job packages the browser
     shell as `ferrocad-web.tar.gz` and replaces the rolling `web-latest` release
     asset, which `ferrocad/app` deploys to <https://ferrocad.github.io/app/>.
   - `ci.yml` runs the headless and window tests.
3. The release body is generated by `packaging/release-notes.sh`, which measures
   the actual artifacts and fills the `<!--ARTIFACTS-->` marker in
   `packaging/release-notes.md`.

Outcome for `v0.1.1`: `ferrocad_core`/`ferrocad_py`/`ferrocad_widgets` `0.1.0` and
`ferrocad_shell_python`/`ferrocad` `0.1.1` on crates.io, plus three artifacts
(`ferrocad-x86_64.AppImage`, `FerroCAD.dmg`, `ferrocad-windows-x86_64.zip`) on the
GitHub Release. The macOS artifact is arm64-only and ad-hoc signed; Windows is an
unsigned zip.

`v0.1.2` (the Part-workbench milestone) bumps every crate to `0.1.2` and publishes
the five new ones for the first time: `ferrocad_types`, `ferrocad_geom`,
`ferrocad_occt`, `ferrocad_part` and `ferrocad_part_py`. This is the first tag whose
publish job needs OCCT (§2.1). The desktop artifacts still ship the base `ferrocad`
binary; bundling OCCT so the `ferrocad_parametric` edition rides along is
[`occt-bundling.md`](occt-bundling.md).

`v0.1.3` (the viewport/UI round) bumps every crate to `0.1.3` and publishes the
eleven new ones for the first time — `ferrocad_theme`, `ferrocad_lineage`,
`ferrocad_curves`, `ferrocad_ui`, `ferrocad_graphics`, `ferrocad_inventor`,
`ferrocad_stage`, `ferrocad_inventor_py`, `ferrocad_stage_py`, `ferrocad_wgpu`
and `ferrocad_viewport` — because `ferrocad_shell_python` now depends on them. The publish
order therefore includes the dev-dependency edges (`part_py` → `stage_py`, `wgpu` →
`stage`, `part` → `occt`). The desktop artifacts still ship the base `ferrocad`
binary.

**`v0.1.4` (the edition round).** `release.yml` gained an `edition` job that
fetches OCCT 8.0.1, builds `ferrocad_parametric`, walks its library closure and
attaches `ferrocad-parametric-x86_64.AppImage` beside the base artifacts, so that
tag yielded three (its Windows leg predated the MSVC fix, below). The macOS leg
was removed from the release matrix because the pinned GPUI fork does not build
there; see the note below. The crates themselves are a patch bump of the same 21
(no new crate), carrying the Part edition's move-gizmo fix, its
`Color`/`DisplayMode` properties and `Part_Box`. **From the next tag the Windows
Parametric zip is included too**, so a `v*` tag yields four.

**`v0.1.6` (the interaction/manipulator round).** The release gate for the
two-edition tag; the decisions that were open when it was cut:

- **Lockstep bump.** `[workspace.package] version`, every
  `[workspace.dependencies]` pin and every manifest that declares its own
  `[package] version` move to `0.1.6`; the browser binding's `__version__`
  constants move with them. A coordinated release is simpler to explain than a
  per-crate bump, and the publish job skips the versions already on crates.io.
- **Publish set audited.** `ferrocad_shell_doc` and `ferrocad_doc_api` were
  already in `crates.yml`'s list. `ferrocad_mesh_py` (only a path dev-dependency
  of `ferrocad_part_py`, stripped when packaging), `ferrocad_part_gui` (linked
  only by the unpublished edition binaries) and `ferrocad_ui_py` (no dependent)
  are deliberately absent; the comment above the list records the audit.
- **Six desktop artifacts.** `release.yml` builds base, Parametric and Sculpt,
  each as a Linux AppImage and a Windows zip; the kernel is attached beside them.
- **Book artifact.** A `book` job renders `docs/user` with `mdbook` and attaches
  `ferrocad-book.zip` to the release; the Pages site still comes from the
  separate `ferrocad/docs` repository.
- **Build-job cap.** The `edition` legs set `CARGO_BUILD_JOBS=2`, the one place
  the release compiles GPUI + OCCT + CPython together.
- **Forked sys crate.** `crates.yml` fails the tag early with publish
  instructions when `Cargo.lock`'s `ferrocad_occt_cxx` is not on crates.io; that
  stays a manual pre-tag step in the fork's repository.

**macOS is absent from `v0.1.3`.** The release with these crates published is
Linux and Windows only. The macOS release leg has not been enabled because the
Mach-O closure/signing/packaging work is still unverified. The same applies to
the Parametric edition on macOS: its bundler reports the blocker instead of
attempting an `otool`/`install_name_tool` walk. The re-enable checklist is in
[`macos.md`](macos.md).
