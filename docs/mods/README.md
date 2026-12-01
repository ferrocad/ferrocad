# Mods: the external contract

Status: guide (2026-10-22).

This section is for people who write a FerroCAD mod, drive `FreeCAD` from a
script, or drive the JSON bridge from an automated client. It describes the
API FerroCAD actually accepts today, with runnable snippets.

If you are not sure whether you need the window or the API, start with
[UI users and API users](../user/explanation/ui-and-api.md): the short version is
that the window is one client of the API, and a mod is the API packaged for other
people.

It is deliberately **not**:

- [`../developer/workbenches/`](../developer/workbenches/) — internal design notes about bringing up
  upstream workbenches.
- [`../python-api/`](../python-api/) — the generated signature reference.

Use this section for the contract and the patterns; use those for the internals
and the exact signatures.

## Who this is for

| You are | Start here |
| --- | --- |
| Writing a mod or workbench | [`minimal-mod.md`](minimal-mod.md), then [`mod-anatomy.md`](mod-anatomy.md) |
| Writing a script that drives `FreeCAD` | [`commands.md`](commands.md) and [`display-and-interaction.md`](display-and-interaction.md) |
| Writing an automated client (AI agent, MCP server) | the JSON table below, then [`commands.md`](commands.md) |

## What a mod is in FerroCAD

A mod is a **directory** under a mods path, containing Python scripts that run at
boot:

```text
mods/
  MyMod/
    Init.py        # non-GUI hook
    InitGui.py     # GUI hook (commands, feature providers, overlays)
    Resources/     # icons, shaders, data
    package.xml    # conventional FreeCAD metadata; not read by FerroCAD
```

### Which FreeCAD?

A mod that imports only `FreeCAD`/`FreeCADGui` and uses only upstream names is
**FreeCAD-compatible**: a port of an upstream workbench should need nothing else.
Importing `FerroCAD`/`FerroCADGui` marks the mod **FerroCAD-only** — a deliberate
dependency, and worth stating in the mod's README. The boundary is
[`../developer/architecture/api-namespaces.md`](../developer/architecture/api-namespaces.md).

The loader does not use an upstream `Workbench` class, there is no build step,
and there is no package manager. `FreeCADGui.addWorkbench` does not exist. The
loader runs `Init.py` then `InitGui.py` for every subdirectory (see
[`mod-anatomy.md`](mod-anatomy.md)). Registration is a side effect of running
the script.

A mod is not sandboxed: it runs in the same interpreter as the application. The
isolation rules in [`mod-anatomy.md`](mod-anatomy.md) say where a failure is
contained and where it is not.

The reference mods in this tree are:

| Mod | What it contributes |
| --- | --- |
| `mods/GridOverlay` | the `GridOverlay_Settings` command and the `ferrocad` backend of the `grid` feature |
| `mods/GridOverlayCoin` | the `GridOverlayCoin_Settings` command, the `coin` backend, and a Coin overlay |
| `mods/AxisOverlayJs` | a JS workbench that publishes the axis cross through `window.ferrocad.overlay`, with a declarative settings dialog |
| `python/ferrocad_toy/__init__.py` | a complete small mod in one file: two commands, a display provider, an interaction provider |

A **JS workbench** is `mods/<Name>/InitGui.js`, an ES module exporting `install()`.
It merges its commands into `window.__ferrocadJs`, reaches the document through the
generated facade the host installs on the same object — `ferrocad.doc.create(…)`,
`ferrocad.Part.makeCylinder(…)`, `ferrocad.Mesh.*` — where a call answers the verb's
`result` and a refusal throws, and may use the three presentation channels the JS
kernel installs: `ferrocad.overlay(spec)` for a program overlay, `.view(request)`
for a `{"view": …}` request, and `.dialog(spec)` for a declarative dialog. The facade is
one function per doorway verb, generated from `contracts/script-api/*.json`
(`docs/developer/architecture/script-api.md` §5); `ferrocad.call(request)` (JSON text) and
`.dispatch(request)` (a value) stay available for a bundle or a generated client. It may
also own a **viewport tool**: a command that answers `{"tool": "js:<name>"}` starts it —
`runCommand` may return the original boolean or a JSON outcome (`ok`, `tool`, `view`,
`status`), so an existing command needs no change —
and the page implements four hooks on the page object — `tool(name)` declares it
(`picksWorkplane`, the strip's first status), `toolEvent(name, request)` receives each
pointer event (device position, button, the hit's point/normal/part, and the resolved
snap) and answers `{items, status, completed}`, `toolKey(name, key, ctrl)` takes editing
keys, and `toolCommand(name, "cancel"|"finish")` ends the session. One `items` entry is a
mesh plus a draw mode and colours (`{positions, normals, triangles, edges, mode,
color}`). The tool commits through the same facade (`ferrocad.doc`, `ferrocad.Part`), so
`finish` — or the `toolEvent` that completes it — is where a scripted tool creates its
objects. It may
also own a **feature's rebuild**: create a `Part::FeaturePython` and implement
`onRecompute(names)` on the page object — the doorway calls it between recompute passes
with the objects that asked for a rebuild, and a write back through the facade is seen by
the next pass (64 passes maximum, then the recompute is refused). It may
also register a feature
provider by exposing `providers`, `setProvider`, `releaseProvider`, `refreshProvider`,
`providerSummary` and `providerSkin` on the page object; `JsScriptHost` forwards the
provider verbs to them, so the JS backend appears in `Mods_Settings`, Dev Tools and the
header popover. A page that draws a feature mirrors the shared policy from
`onViewState(state)` instead of keeping its own settings, so it renders the same store
as the native backend and follows the same switch.
`mods/Explode`, `mods/Fasteners` and `mods/AxisOverlayJs` are the shipped examples; the
browser packs the modules beside the Python workbenches (`tools/mods_pack.py`). Merge
with `Object.assign({}, page, { … })`, not a fresh object: the page object carries hooks
(`onEvent`, `onDocumentEvent`, `onDialogAccept`, `onViewState`, `providers`, …) that a
later package must not drop.

## The five things a mod can contribute

| Contribution | API | Registration lifetime |
| --- | --- | --- |
| **Commands** | `FreeCADGui.addCommand(name, command)` | until `removeCommand(name)`; a duplicate id raises |
| **A display provider** | `FerroCAD.register_display_provider(provider)` | process lifetime; there is no unregister |
| **An interaction provider** | `FerroCAD.register_interaction_provider(provider)` | process lifetime; there is no unregister |
| **Feature providers** | `FerroCADGui.registerProvider(...)` | until `unregisterProvider(feature, backend)`; re-registering replaces the record |
| **Overlays** | `FerroCADGui.addOverlay(node)` / `removeOverlay(node)` | until removed; needs a `pivy.coin` facade that provides the bridge |

- A **display provider** is asked per document object: "give me a mesh, or
  `None`".
- An **interaction provider** is asked per manipulator commit: "apply this edit,
  or return `None`".
- A **feature provider** is a named backend for a named feature (for example the
  native grid versus the Coin grid). Exactly one backend per feature is active.
- An **overlay** is a Coin node drawn beside the document scene, not a per-object
  display mesh.

Settings and parameters are not a sixth contribution: they are the persistence
layer a mod uses ([`settings-and-parameters.md`](settings-and-parameters.md)).
A **feature provider** can advertise its knobs with `settings=[...]`, which is what
the shell renders under `Settings/<Feature>`; a provider without a schema keeps its
`command` as the settings entry ([`providers.md`](providers.md)).
A feature provider may also implement `refresh`, which
`FerroCADGui.refreshProviders(feature)` runs when the feature's shared state
changes without a switch ([`providers.md`](providers.md)).

## Reading order

1. [`minimal-mod.md`](minimal-mod.md) — a complete mod you can load today.
2. [`mod-anatomy.md`](mod-anatomy.md) — directory, scripts, lifecycle, isolation.
3. [`commands.md`](commands.md) — commands, resources, dialogs, view/tool requests.
4. [`display-and-interaction.md`](display-and-interaction.md) — meshes and edits.
5. [`providers.md`](providers.md) — one backend per feature, and who owns the switch.
6. [`settings-and-parameters.md`](settings-and-parameters.md) — `ParamGet` and `FerroCAD.Grid`.
7. [`testing-a-mod.md`](testing-a-mod.md) — headless tests, no GPU.

## The JSON boundary (for automated clients)

`ferrocad_shell` is the host bridge. Every function below returns a **JSON
string**; all of them run with `FreeCAD.GuiUp == 0`.

| Function | Returns |
| --- | --- |
| `bootstrap(doc_name="Shell")` | the sample document, version and backend |
| `model_tree()` | documents and their objects |
| `properties(object_name)` | property rows for the editor |
| `set_property(object_name, prop, text)` | `{ok, error}`; one transaction |
| `evaluate(code)` | `{ok, output}` from one console line |
| `stage_meshes()` | the display meshes to draw |
| `interaction(object_name, manipulator, action, element, values_json)` | `{ok, ...}` from the interaction provider |
| `commands()` | command ids, resources, `surface`, `parent`, `enabled`, `checked` |
| `run_command(name)` | `{ok, status?, value?, view?, tool?, dialog?, token?}` |
| `dialog_accept(payload_json)` | the callback's result; payload is `{"token": ..., "values": {...}}` |
| `dialog_cancel(token)` | `{ok: true}` |
| `set_selection(pairs_json)` | `{ok: true}`; payload is `[{"object": name, "elements": [...]}, ...]` |
| `set_view_state(state_json)` | `{ok: true}`; mirrors the shell's view state |

The generated signatures are in
[`../python-api/ferrocad_shell.md`](../python-api/ferrocad_shell.md).

```python
import json
import ferrocad_shell

for command in json.loads(ferrocad_shell.commands()):
    print(command["id"], command["enabled"])
```

`FreeCADGui` and `FreeCAD` are ordinary Python modules. An automated client that
can call Python can use them directly; a client that can only exchange JSON
should go through the functions above.

## Background

- [`../general/README.md`](../general/README.md) — the geometry,
  tessellation and naming pipeline behind the API, and how FerroCAD's crates map onto
  it.
- [`../user/explanation/how-the-shell-talks-to-the-document.md`](../user/explanation/how-the-shell-talks-to-the-document.md)
  — why the shell is a client of the facade, and why dialogs are data.
- [`../user/how-to/toy-workbench.md`](../user/how-to/toy-workbench.md) — a
  complete small mod exercised end to end.
- [`../user/how-to/selection-and-commands.md`](../user/how-to/selection-and-commands.md)
  — selection, command enablement, and the dialog round trip.

## What is not implemented

These are stated here so a client does not code against them:

- `FreeCADGui.addWorkbench`, `FreeCADGui.activeDocument`, and `ViewProvider` are
  absent. A mod is the script contract above, not an upstream workbench object.
- `FreeCADGui.Selection` is read-only. The shell pushes the snapshot; a mod cannot
  add or remove selection entries.
- `package.xml` is not read by the FerroCAD loader.
- Parameters are in memory (`ParamGet` is a shim); there is no cross-session
  persistence yet.
- Overlays need a `pivy.coin` build that exposes `addOverlay`/`removeOverlay`.
  Drawing them needs the viewport and a GPU.
