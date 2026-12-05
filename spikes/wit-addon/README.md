# Spike: WIT addon pilot

Status: spike, not production. This is the first WIT pilot from the
WebAssembly boundary audit: the **addon** boundary, not the OCCT kernel and not
the browser wasm-bindgen page.

## The question

The audit's recommendation is blocked on one build question:

> When a component is produced from a core module, do the canonical ABI's
> imports land on the **inner core module** or only on the **component
> wrapper**?

That decides whether `tools/wasm_imports.py` can be re-pointed at the inner
core module and keep the **no host-facing imports** invariant, or whether the
invariant has to be traded/redefined. The kernel is export-only; the addon
imports `document.call`. This spike builds both shapes so the difference is
visible. The resource-free export-only world is the easy case; the
`resource`-bearing world is the one the kernel decision rests on.

## What it builds

| Path | Shape | Purpose |
|---|---|---|
| `wit-import/addon.wit` | `import document; export api;` | the addon surface: one host import, JSON verbs, mesh/tool records |
| `wit-export/addon.wit` | `export api;` only | the resource-free kernel-shaped surface: no resources, no list/string exports |
| `wit-export-resource/addon.wit` | `export api;` with `resource shape` and `list<u8>`/`list<point>`/`string` returns | the representative kernel-shaped surface for the zero-import question |
| `guest/` | one Rust guest, two features | default `document-import` uses `wit-import`; `--no-default-features` uses `wit-export` |
| `guest-resource/` | a second Rust guest | implements the resource-bearing `wit-export-resource` world |
| `host/` | Wasmtime 51 + `component-model` | implements `document.call`, calls the exported API |

The guest deliberately keeps the document verbs as JSON strings. The WIT types
only the transport (`call: func(request: string) -> string`) and the small
command/tool/mesh records. That is the pilot's claim: WIT can simplify the
handshake without a typed verb schema.

## Run

```sh
# one-time
rustup target add wasm32-unknown-unknown
cargo install wasm-tools --locked

sh run.sh
```

`run.sh` builds all three components, runs `inspect.sh`, and then runs the
imported component through the Wasmtime host.

## The measurement (verified 2026-12-04, wasm-tools 1.264.0)

Artifact baseline from the verified run:

| Artifact | Size |
|---|---|
| `out/addon-import.component.wasm` | 41,972 B |
| `out/addon-export.component.wasm` | 27,869 B |
| `out/addon-export-resource.component.wasm` | 28,425 B |

### Resource-free export-only world (`wit-export/`)

```text
== out/addon-export.component.wasm
  core module 0: (core module $main (;0;)
    (no imports)
```

This world has no resources and no `list`/`string` in export position. It is
the **easy case**, not the representative one. Do not cite it as the kernel
result; the resource-bearing world below supersedes it.

### Imported addon world (`wit-import/`)

```text
== out/addon-import.component.wasm
  core module 0: (core module $main (;0;)
    import (import "ferrocad:addon-pilot/document@0.1.0" "call"
      (func ... (;0;) (type 3) (param i32 i32 i32)))
  core module 1: (core module $wit-component-shim-module (;1;)
    (no imports)
  core module 2: (core module $wit-component-fixup (;2;)
    import (import "actual" "0" (func $0 (;0;) (type 0) (param i32 i32 i32)))
    import (import "shim" "$imports" (table (;0;) 1 1 funcref))
```

The lowered `document.call(ptr, len) -> ptr` import is on the **inner `$main`
core module**, and also at component scope. The addon already has a host import
today, so this is not a functional regression, but the gate consequence is
sharper: the current `ferrocad.call` allowlist will **not** match the lowered
`ferrocad:addon-pilot/document@0.1.0` `call` with `(i32,i32,i32)` parameters. The
addon gate is a **new allowlist keyed on the versioned component import name**,
not an extension of the current check.

### Representative export-only world (`wit-export-resource/`, a′)

```text
== out/addon-export-resource.component.wasm
  core module 0: (core module $main (;0;)
    import (import "[export]ferrocad:addon-pilot/api@0.1.0" "[resource-new]shape"
      (func ... (;0;) (type 3) (param i32) (result i32)))
    import (import "[export]ferrocad:addon-pilot/api@0.1.0" "[resource-drop]shape"
      (func ... (;1;) (type 4) (param i32)))
  core module 1: (core module $wit-component-shim-module (;1;)
    (no imports)
  core module 2: (core module $wit-component-fixup (;2;)
    import (import "actual" "0" (func $0 (;0;) (type 0) (param i32)))
    import (import "shim" "$imports" (table (;0;) 1 1 funcref))
```

The resource-bearing inner `$main` module is **not import-free**. But its two
imports are the component-model resource intrinsics, under the `[export]`
namespace: they are satisfied by the component's own exported `api` instance,
not by the host. The component-scope import list is **empty**; there is no
`realloc`, no `post-return`, and no host-facing import on `$main`.

The classification is a **pattern, not a literal**: the gate matches a module
name beginning with `[export]` and a field beginning with `[resource-new]` or
`[resource-drop]`. It must not match the literal `ferrocad:addon-pilot/api@0.1.0`
name, or a wasm-tools bump will look like a kernel regression.

So the representative kernel verdict is:

- A naive "zero imports on `$main`" gate would reject the resource-bearing
  kernel.
- A gate that counts **host-facing imports only**, treating
  `[export]…/[resource-new]` and `[export]…/[resource-drop]` as
  component-internal, preserves the invariant. That is a parser change plus a
  precise classification rule, not a broad canonical-ABI allowlist.
- The addon shape cannot use that rule: its `document.call` import is
  host-facing and versioned.

The `shim`/`fixup` modules are wasm-tools scaffolding. Their imports are normal,
but a future gate must exempt them explicitly; the exact lines are above so the
exemption has a citation.

## Gate usage

The gate change is in `tools/wasm_imports.py`:

```sh
# Kernel inner core module (pre-wrap artifact): allow only the resource
# intrinsics under [export]…/[resource-new]* and [resource-drop]*.
python3 tools/wasm_imports.py --check --allow-component-internal kernel.core.wasm

# Kernel wrapper: no imports at component scope.
python3 tools/wasm_imports.py --component-scope kernel.component.wasm

# Addon inner core module: the lowered import is versioned, and the allowlist
# splits on the last dot, so the module name stays intact.
python3 tools/wasm_imports.py --check \
  --allow-import 'ferrocad:addon-pilot/document@0.1.0.call' addon.core.wasm
```

The kernel rule is a **pattern**, not a literal package/version: a module
starting with `[export]` and a field starting with `[resource-new]` or
`[resource-drop]`. Every other `$main` import still fails. The addon allowlist
is exact and versioned; it is a new gate, not an extension of the current
`ferrocad.call` check.

## Host output (verified)

```text
commands: [Command { id: "pilot", label: "WIT pilot", tooltip: "imported document.call" }]
run("pilot") = true
stage_meshes: 1 mesh(es)
  positions=3 triangles=1 parts=["Face1"]
tool_event: 0 item(s), completed=false
apply_interaction: {"ok":true,"result":{"echo":"{\"call\":\"names\"}","calls":4}}
document calls observed: 4
```

The exact `calls` count is 4 because `run`, `stage_meshes`, `tool_event`, and
`apply_interaction` each call the import.

## Conclusion

- The addon WIT pilot works end to end: a component guest with a host import,
  records, lists and strings, driven by a Wasmtime component host.
- The **resource-free** export-only component keeps the inner `$main` core
  module import-free. That proves the easy case.
- The **resource-bearing** export-only component is not import-free on `$main`:
  it carries `[export]…/[resource-new]shape` and `[export]…/[resource-drop]shape`,
  both component-internal, with an empty component-scope import list. The
  invariant that survives is **no host-facing imports on `$main` and no imports
  at component scope** — not literally "zero imports". The gate must distinguish
  host-facing imports from these self-referential resource intrinsics. That is
  the representative kernel case and the one the audit must cite.
- The addon-shaped component puts the lowered `document.call` import on the
  inner core module. That boundary already has a host import today, so this is
  not a functional regression, but the gate is a **new allowlist** keyed on the
  versioned `ferrocad:addon-pilot/document@0.1.0` import, not an extension of
  the current `ferrocad.call` check.
- The `stage_meshes` JSON cost remains a separate, independently justified
  binary-codec step; this pilot does not replace it.

## Fallback if `wasm-tools component new` wants a WASI adapter

The spike targets `wasm32-unknown-unknown` so the guest has no WASI imports,
matching the kernel's freestanding target. If your `wasm-tools` build insists on
a preview1 adapter, build for `wasm32-wasip1` instead and pass one:

```sh
rustup target add wasm32-wasip1
( cd guest && CARGO_TARGET_DIR=../target-wasi \
    cargo build --release --target wasm32-wasip1 )
wasm-tools component new target-wasi/wasm32-wasip1/release/ferrocad_wit_addon_pilot.wasm \
    --adapt wasi_snapshot_preview1=/path/to/wasi_snapshot_preview1.reactor.wasm \
    -o out/addon-import.component.wasm
```

Record which path was taken; the inner-module import section is the result.

## If the generated names differ

`wit-bindgen` and `wasmtime::component::bindgen!` generate module paths from the
WIT package/interface names; the exact spelling is version-sensitive. If a
path such as `self::exports::ferrocad::addon_pilot::api` or
`crate::ferrocad::addon_pilot::document::Host` does not resolve, inspect the
expanded code (`cargo expand` in the guest/host crate, or the generated files
under `target/`) and adjust only the Rust path. The WIT in `wit-import/` and
`wit-export/` is the stable part of the spike; the generated Rust paths are
not.

## What this spike is not

- It is not wired into `ferrocad_shell_wasm`, `ferrocad_web_gpui/www/addons`,
  or `ferrocad_occt_wasm_host`.
- It does not enable `component-model` in the production Wasmtime host.
- It does not replace the binary `stage_meshes` codec recommendation; that is a
  separate, independently justified step.
- It does not test the kernel's actual OCCT link. The export-only guest is a
  stand-in for the kernel's shape, not a componentized OCCT build.
