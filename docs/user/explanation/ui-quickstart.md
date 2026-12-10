# UI quickstart

FerroCAD's UI is a small set of floating controls around one 3-D canvas. This page is the
one-screen map: every surface, what it is for, and the page that explains it. Read it once,
then use the linked pages as the reference.

## The surfaces

| Control | Where it sits | What it does | Read more |
| --- | --- | --- | --- |
| **Window chrome** | around the canvas | the title bar (document actions and application menu), the action toast, and the Dev Tools window | [Window chrome](ui-chrome.md) |
| **Toolbar** | transparent row at the top-left | Grid, Axes, WP, Gizmo, Select and Snap | [The viewport toolbar](ui-toolbars.md) |
| **Globals** | title bar and navigation cube | Undo/Redo/Save, Search, and Fit | [The globals](ui-action-bar.md) |
| **Wheel menu** | at the pointer, on demand | the verbs for the object under the pointer: Move, Rotate, visibility, workplane and Delete in the built-in set | [The wheel menu](ui-wheel-menu.md) |
| **Tools** | bottom row: loadout at the bottom-left, create dock right after it | the hand the pointer carries (`1 Move`/`Rotate`, `2 Push/Pull`, `3 Fillet`, `4 Inspect`), then one pill per creation category | [The tool loadout](ui-tool-loadout.md) |

Also in the window:

- **Search palette** (`Ctrl+K`, or `Cmd+K` on macOS) — the pill centred in the
  title bar, over the command registry.
- **Dev Tools** — the application menu's second window, or the inspector column in the
  browser build.
- **Tool row** — joins the bottom-left column above the hands' bar. A tool with numeric
  fields (`Create Box`, `Create Cage`) shows its `W`/`L`/`H` row as soon as it is armed; a
  point-based tool shows the row once its first click places the anchor. The armed tool
  also shows a hover ghost on the canvas.
- **Pending-transform form** — the docked coordinate or angle row and the `✓`/`✗` pill.
- **Dialogs, the settings card and popovers** — transient surfaces over the canvas;
  `Esc` closes the topmost one.

## The pointer's tools

| Tool | Slot | What a drag does | Read more |
| --- | --- | --- | --- |
| **Move** | `1` | translates the selection with the transform triad | [Move](ui-move.md) |
| **Rotate** | `1` again | rotates the body with the three rings | [Rotate](ui-rotate.md) |
| **Extrude** | `2` Push/Pull | extrudes or pockets a face along its normal | [Extrude](ui-extrude.md) |
| **Fillet** | `3` | rounds or bevels an edge with the radius scrubber | [Fillet](ui-fillet.md) |
| **Inspect** | `4` | selects and inspects without growing handles | [The tool loadout](ui-tool-loadout.md#the-slots) |

![Switching hands with the loadout](../images/ui-tools.gif)

*The loadout switches hands; each hand re-picks its target so the relevant handles appear.*

## Why the wheel and the globals both exist

They serve different jobs. The wheel is the **immediate, spatial** layer: it opens at the
pointer and offers the verbs that fit the object under it. The globals are the
**persistent, explicit** layer: they keep the commands that are not tied to a
particular selection one click away. The wheel is fast and context-aware; the globals are
stable and legible about state. They are complementary, not competing.

![The wheel opening and flicking to Rotate](../images/ui-wheel.gif)

*The wheel is the immediate layer: it opens at the pointer, and flicking to a wedge
equips the hand. The persistent dock keeps the non-selection commands one click
away.*

A persistent bar is also the natural home for a **mode/context switch** between the 2-D
drafting and 3-D solid libraries. The current window has one 3-D canvas and does not yet
expose that split; when it does, the switch belongs with the stable chrome, not in the
selection-dependent wheel.

## Add or modify

The cleanest default sorting rule is **adding something** to an edge, face, object or
scene versus **modifying what is already there**. Creating a box — or, in a workbench that
offers them, a sketch or a surface cut — adds geometry; extruding a face or rounding an
edge modifies geometry that already exists. That gives a command a natural context and a
natural surface:

- **Add** verbs are usually creation commands. They belong in the create dock, and on the
  wheel when the creation target is the object under the pointer.
- **Modify** verbs are usually selection-tied. Move, Rotate, Push/Pull, Fillet and
  visibility belong on the wheel and in the loadout, because their target is the thing you
  are pointing at.

![Create Box adds a box](../images/ui-create.gif)

*Add: click the `⊕ Box` pill in the create dock (or pick a tool from its `▾` menu), then
press `Enter`. The armed tool adds its `W`/`L`/`H` row above the pill bar, and the status
line confirms that the box was created.*

*Add on a face: press `⊕ Box` on a body instead of empty space and the strip grows an
`⊕ Add` / `⊖ Cut` segment. `Add` fuses the box into that body and `Cut` pockets it; both
are one undo step, and the body is replaced by the result. The box always grows from the
corner you clicked along the face's own axes, so switching modes only turns the height
around — the footprint stays where the preview showed it. Typing a negative height
(`H = -4`) is the keyboard spelling of `⊖ Cut`.*

![Cutting a box into a face](../images/ui-box-cut.gif)

*Cut: the same pill and the same face; choose `⊖ Cut` and the sized box pockets the body in
one undo step. The preview turns to the subtractive ink while the size is typed, and
`Enter` (or `✓`) replaces the body with the pocket.*

![Dragging the Push/Pull stem](../images/ui-pushpull.gif)

*Modify a face: the amber stem is a selection-tied modify verb, so it lives in the
loadout and on the surface.*

![Dragging the Fillet radius arc](../images/ui-fillet.gif)

*Modify an edge: the same rule puts the Fillet scrubber on the edge under the pointer.*

## The in-between zones

The rule is a heuristic, not an airtight partition. Pending creation and pending
modification are the limbo: a running tool that has not finished collecting points, a
Push/Pull or Fillet drag whose value is not committed, or — when a workbench adds one — a
boolean whose inputs are not final. In those states "add" and "modify" blur, and the user
is least sure what comes next. The window handles them with explicit state rather than by
guessing:

- a running tool adds its pill over the canvas instead of replacing anything, so the chrome and the create dock stay put;
- a pending transform owns the context until `Enter`/`✓` or `Esc`/`✗`;
- the wheel does not open while a tool or dialog owns the canvas;
- `Esc` closes the topmost transient surface first.

![A pending Move and Esc rollback](../images/ui-pending.gif)

*Limbo: the Move is pending, the coordinate row and ✓/✗ pill are live, and `Esc` rolls
the body back without spending an undo step.*

## The practical rule

Treat **add versus modify** as the default sorting rule. Use the **wheel** for the
selection-tied actions it sorts well. Use the **persistent bars** for state and for the
limbo cases the rule cannot resolve. When a new command does not fit cleanly, put it on
the bar: a stable, explicit home is easier to learn than a wheel that changes its contents
unpredictably.

![Picking a body, a face and an edge](../images/ui-pick.gif)

*Selection-tied actions follow the `Select` filter: body, face or edge, named in the
header and the action toast.*

## Where to start

- Walk the surfaces in order: [Window chrome](ui-chrome.md),
  [The viewport toolbar](ui-toolbars.md), [The globals](ui-action-bar.md),
  [The wheel menu](ui-wheel-menu.md), [The tool loadout](ui-tool-loadout.md).
- Learn the hands: [Move](ui-move.md), [Rotate](ui-rotate.md), [Extrude](ui-extrude.md),
  [Fillet](ui-fillet.md), and Inspect in [The tool loadout](ui-tool-loadout.md#the-slots).
- Read the longer tour: [UI controls](ui-controls.md).
- See the interaction model:
  [Selection, gizmos, the floating form and the wheel](../../developer/interaction/selection-gizmos-and-forms.md).
