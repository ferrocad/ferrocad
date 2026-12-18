# The viewport toolbar

The environment controls are a compact row floating in the **top-left** of the canvas,
and each control is its own **semi-transparent pill**. The row itself paints no background,
so it is not a pane header: the scene reaches the title bar, and a pill's own glass keeps
it legible over the canvas. The row occludes only itself, so a press on the canvas beside
it still orbits or selects.

<div class="fc-tabs" data-fc-tabs>
<div class="fc-tabs__bar" role="tablist" aria-label="Which host draws the figure">
<button class="fc-tabs__tab is-active" data-fc-tab="desktop" type="button" role="tab" aria-selected="true">Desktop</button>
<button class="fc-tabs__tab" data-fc-tab="web" type="button" role="tab" aria-selected="false">Web</button>
</div>
<figure class="fc-tabs__panel" data-fc-panel="desktop" role="tabpanel">
<img src="../images/ui-toolbar-desktop-window.png" alt="The viewport toolbar highlighted in the desktop application window">
<img class="fc-tabs__closeup" src="../images/ui-toolbar-desktop.png" alt="Close-up of the viewport toolbar">
<figcaption><strong>Desktop</strong> — the row in reading order: Grid, Axes, WP, Gizmo, Select and Snap. A label runs the primary command; its caret opens the popover.</figcaption>
</figure>
<figure class="fc-tabs__panel" data-fc-panel="web" role="tabpanel">
<img src="../images/ui-toolbar-web-window.png" alt="The viewport toolbar highlighted in the browser build">
<img class="fc-tabs__closeup" src="../images/ui-toolbar-web.png" alt="Close-up of the viewport toolbar in the browser build">
<figcaption><strong>Web</strong> — the same row and the same order in the browser build, with the inspector column beside the canvas. The labels, carets and popovers are the shared shell controls.</figcaption>
</figure>
</div>

## The controls, left to right

| Control | Kind | Label | The caret opens |
| --- | --- | --- | --- |
| **Grid** | capability | shows or hides the reference grid | the active provider and its spacing, the provider choices, and the grid commands |
| **Axes** | capability | shows or hides the world axis cross | the active provider and its length/width, the provider choices, and the axis commands |
| **WP** | selector | the active workplane (`WP: XY`, `WP: Face1`, …) | the datum-plane menu |
| **Gizmo** | capability | shows or hides the transform gizmo | the provider choices, `Show gizmo`, `Gizmo settings…` and `Reset to edition defaults` |
| **Select** | selector | the topology filter (`Select: Body`, …) | `Auto`, `Body`, `Face` and `Edge` |
| **Snap** | capability | the global snap switch | the six snap modes |
| **Scene** | selector | the viewport's look (`Scene`) | the theme, the light direction and the occlusion/edge toggles |

**The grid is also the snap grid.** A creation tool places on the plane it is drawing on —
the active workplane, or the face the pointer is about to bind — and with the grid shown
the point snaps to that plane's lines: a cyan marker with dashed rays to the plane's axes
shows which node was caught (a nearby vertex, edge midpoint or face centre wins over the
grid). Hide the grid and the point sits exactly under the pointer, on the plane, with
nothing to snap to.

The order is stable: Grid, Axes, WP, Gizmo, Select, Snap, Scene. The `Gizmo` control sits
between `WP` and `Select` so the environment controls keep one visual order.

## Toggles and selectors

The shell distinguishes a **capability** from a **selector**:

- **Capabilities** — Grid, Axes, Gizmo and Snap — can be on or off. The label runs the
  primary command, and the glyph ink carries the state: greyscale when off, colour when
  on. Hovering the label states it in words as well.
- **Selectors** — WP, Select and Scene — always have a value. There is no dot, because
  the value is the label itself. A custom workplane and an overridden selection filter are
  drawn in accent ink, so a non-default state is visible without opening the menu.

`Select` is the [topology filter](ui-tool-loadout.md#the-select-filter): it shares one
store with the bottom-left loadout bar. Equipping a slot sets the filter to that slot's
default; choosing a value here overrides the filter without changing the hand, and the
label turns cyan while the override differs from the slot's default.

## Split buttons

Grid, Axes, Gizmo and Snap are **split buttons**:

- the **label** runs the primary command;
- the **caret** opens the popover;
- a **right press on the label** opens the popover too, and never runs the command;
- opening is not a toggle — an outside press dismisses the popover before the caret's
  click is dispatched, so a toggle would immediately reopen it.

`WP`, `Select` and `Scene` are single selectors: a press anywhere on the control opens
their menu.

## The scene look

`Scene ▾` changes how the model is drawn, never what it contains — it is view state,
like the grid switches. Its popover has four sections:

- **Theme** — one of three locked bundles: *Void Gradient* (the default dark canvas),
  *Flat Void* (the same palette with a flat backdrop), and *Inspection* (a slate floor
  with high-contrast cyan wires for a glare-lit screen). The canvas, the wire ink and
  the grid's major lines always move together, so no combination can wash the model
  out. An object's own colour is its **fill** — the scene owns the background, the
  wires and the hidden-edge ink — so *Inspection* re-draws the same solid in cyan without
  changing the document.
- **Finish** — *Matte* (the default) is the calm, low-glare dielectric look; *Satin* is
  the review/hero preset with a stronger anodized sheen and deeper contact occlusion.
  The finish is independent of the ghost-edges toggle.
- **Light direction** — *Headlamp* keeps the light in front of the camera as you orbit;
  *Top-Left* and *Top-Right* are fixed studio positions; *Custom* starts from the light
  you are looking at and steps by `15°`. The `AZI`/`ELV` numbers are read from the light
  direction, so they always agree with what you see.
- **Occlusion / edges** — *Hidden edges* is off by default, leaving one clean outline;
  turn it on for a faint hidden wire (the label says `Hidden Edges`, or `High Contrast`
  under *Inspection*) when checking wall thickness or alignment. *Facet split* switches
  between the two-tone glass look and a single surface tone.

<div class="fc-tabs">
<figure class="fc-tabs__panel">
<img src="../images/ui-scene-desktop.png" alt="The Scene popover open under the toolbar: THEME, FINISH, LIGHT DIRECTION with the AZI/ELV readout, and the two occlusion toggles">
<figcaption><strong>The Scene popover</strong> — the three themes, the Matte/Satin finish, the four light seats with the derived <code>AZI</code>/<code>ELV</code> readout and its 15° steppers, and the two diagnostic toggles. Every control is a selector: the label stays <code>Scene</code>, the state lives here and on the status line.</figcaption>
</figure>
</div>

The three themes are complete bundles, not colour pickers. Each row below is the same
document with the same camera and the same light; only the scene look changed.

<div class="fc-tabs">
<figure class="fc-tabs__panel">
<img src="../images/ui-scene-void-gradient.png" alt="The default Void Gradient scene: a dark canvas with a subtle vertical falloff, dark graphite wires and the Scene popover open">
<figcaption><strong>Void Gradient</strong> (the default) — a dark canvas with a subtle vertical falloff, so the model reads as an object in a room. Dark graphite visible wires; hidden edges are off by default.</figcaption>
</figure>
<figure class="fc-tabs__panel">
<img src="../images/ui-scene-flat-void.png" alt="The Flat Void scene: the same palette with a single flat canvas and dark graphite wires">
<figcaption><strong>Flat Void</strong> — the same palette with the falloff removed. One flat backdrop reads as paper: useful for a diagram, a screenshot or a print-like view.</figcaption>
</figure>
<figure class="fc-tabs__panel">
<img src="../images/ui-scene-inspection.png" alt="The Inspection scene: a slate canvas, brighter surfaces and cyan wires, with the High Contrast row in the popover">
<figcaption><strong>Inspection</strong> — a slate floor, brighter fills and high-contrast cyan wires that survive a glare-lit screen. The occluded-edge row is renamed <code>High Contrast</code>, because that is what the preset makes it.</figcaption>
</figure>
</div>

Every change is reported on the status line (`Inspection viewport applied`, `Light:
Top-Right`, …). The look is not saved in the document, so opening the same file on
another machine does not carry it along.

## What a popover contains

The popovers are not modal. They have no backdrop and do not swallow a click on the
canvas; the control itself occludes, so pressing it does not start an orbit.
`Esc`, a click elsewhere, or choosing a one-shot action closes the popover.

Rows come in two kinds:

- **State rows** — a command toggle, a provider choice, or a filter segment. These keep
  the popover open after the click so several options can be set in one visit, and their
  status dot follows the change.
- **Action rows** — a one-shot command. Choosing one runs it and dismisses the popover.

A Grid, Axes or Gizmo popover starts with read-only **provider** rows, such as
`Provider: …` and `Spacing: …`, before the choices. If no provider is registered, one
muted row says so rather than showing empty values.

## One provider per feature

Grid, axes and the gizmo can each have more than one registered backend. The popover
lists them as a radio set with a dot on the active one; only that backend draws. The
switch belongs to the feature, not to the backend, so there is one control and one
appearance setting even when the drawing has several implementations. The contract is
[Providers](../../mods/providers.md).

## Where the rows come from

The toolbar is presentation over the command registry. A command says where it belongs
with `FerroCAD_Surface` (`grid`, `workplane`, `axis`, `snap`, `radial`, `mods`, `dock` or
`hidden`) and which header control owns it with `FerroCAD_Parent`. The shell does not
name a workbench; it places whatever the registry provides. Mod authors should read
[Commands](../../mods/commands.md) for the exact keys.

The selection-dependent verbs are deliberately **not** here. They live in the
[wheel menu](ui-wheel-menu.md) and the [tool loadout](ui-tool-loadout.md), so the
environment controls never reflow when the selection changes.
