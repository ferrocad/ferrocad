# ferrocad_addon_component

The WIT addon pilot guest. Not the shipped addon ABI: the shipped bundles
(`ferrocad_addon_toy`/`_spring`) stay on the raw core-wasm `ferrocad.call`
contract hosted by `wasmi`. This crate exists to test the addon-shaped WIT
boundary and the lifecycle model on a component runtime.

## The world

`wit/addon.wit` is deliberately narrow:

- `import document` — `call(request: string) -> string`. The dynamic verbs
  (`create`/`set`/`declare`/`delete`, namespaces) stay JSON; WIT types only the
  transport.
- `export api` — `commands`, `run`, and a `resource shape` with
  `make-shape(entity) -> shape`. The resource is the lifecycle surface.
- **`stage-meshes` is deliberately absent.** The binary mesh body already ships
  on the raw boundary (`ferrocad_stage_meshes_bin`); the pilot does not
  re-litigate a 10–20 MB payload.

## Build

Target pinned to `wasm32-unknown-unknown` (the other target in the audit,
`wasm32-wasip1`, is not needed — nothing here links the OCCT kernel). The guest
is opt-in behind `component-model`, matching the host:

```sh
sh crates/ferrocad_addon_component/build.sh
# equivalent to:
# cargo build -p ferrocad_addon_component --target wasm32-unknown-unknown \
#   --release --features component-model
```

That builds the guest and runs `wasm-tools component new`, producing
`target/ferrocad_addon_component.component.wasm`. Pass it to the host tests via
`FERROCAD_COMPONENT_WASM`.

## The gate is an allowlist, not zero-import

The addon shape carries the lowered import
`ferrocad:addon-component/document@0.1.0` `call` `(i32,i32,i32)` on its **inner
core module**. That is expected for an import-bearing component and is not the
kernel's zero-host-import invariant. The gate needs the versioned allowlist:

```sh
python3 tools/wasm_imports.py --check \
  --allow-component-internal \
  --allow-import 'ferrocad:addon-component/document@0.1.0.call' \
  <inner-core-module.wasm>
```

Reproduce it with `sh crates/ferrocad_addon_component/gate.sh`; the script also
asserts that `stage-meshes` is **absent** from the world, so a future edit that
adds it fails the gate rather than only the WIT review. That assertion is
**name-based and deliberately conservative**: it proves the world has no
`stage-meshes` export, not that no mesh payload exists anywhere (the `shape`
resource has only `entity`). Verified 2026-12-04 with wasm-tools 1.264.0:

- The inner `$main` module (extracted with `wasm-tools component unbundle`) has
  **3 imports**: `[export]…/[resource-new]shape`, `[resource-drop]shape`, and
  `ferrocad:addon-component/document@0.1.0.call`. It **passes** with
  `--allow-component-internal` and the versioned allowlist. The gate's last-dot
  split keeps `@0.1.0` with the module name.
- The wrapper has **1 component-scope import**, so `--component-scope` fails —
  that is a **kernel** check (zero wrapper imports), and the addon is not
  export-only.
- The `$wit-component-fixup` module carries synthetic `actual.1` /
  `shim.$imports`; a gate must check the `$main` module, not the fixup (or
  exempt it explicitly).

## Scope

Desktop-only: the pilot host is `wasmtime::component`. A component-capable
browser path (jco or equivalent) is a separate decision and is not attempted.
