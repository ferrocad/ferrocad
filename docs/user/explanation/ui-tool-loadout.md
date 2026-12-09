# The tool loadout

The tool loadout is the bar at the **bottom-left** of the canvas. FerroCAD's pointer
carries **one hand at a time**; the loadout names the equipped hand, shows its key, and
switches it.

<div class="fc-tabs" data-fc-tabs>
<div class="fc-tabs__bar" role="tablist" aria-label="Which host draws the figure">
<button class="fc-tabs__tab is-active" data-fc-tab="desktop" type="button" role="tab" aria-selected="true">Desktop</button>
<button class="fc-tabs__tab" data-fc-tab="web" type="button" role="tab" aria-selected="false">Web</button>
</div>
<figure class="fc-tabs__panel" data-fc-panel="desktop" role="tabpanel">
<img src="../images/ui-loadout-desktop-window.png" alt="The tool loadout highlighted in the desktop application window">
<img class="fc-tabs__closeup" src="../images/ui-loadout-desktop.png" alt="Close-up of the tool loadout">
<figcaption><strong>Desktop</strong> — the four slots: <code>1 Move</code>, <code>2 Push/Pull</code>, <code>3 Fillet</code> and <code>4 Inspect</code>. The active slot is drawn in accent ink over a tinted background.</figcaption>
</figure>
<figure class="fc-tabs__panel" data-fc-panel="web" role="tabpanel">
<img src="../images/ui-loadout-web-window.png" alt="The tool loadout highlighted in the browser build">
<img class="fc-tabs__closeup" src="../images/ui-loadout-web.png" alt="Close-up of the tool loadout in the browser build">
<figcaption><strong>Web</strong> — the same bar and the same slots in the browser build. The hand is view state, so it is not saved with the document.</figcaption>
</figure>
</div>

![Switching hands with the loadout](../images/ui-tools.gif)

*Animation (desktop): click a body, then switch hands with `1` (Move/Rotate), `2`, `3`
and `4`. Each hand re-picks its target so the relevant handles appear.*

## The bar

The bar reads `[1 Move] [2 Push/Pull] [3 Fillet] [4 Inspect]` and shares its baseline and
its glass with the create dock, which sits right after it in the same bottom row. Each slot
shows its key, a glyph and a label. The slot you are holding
is drawn in accent ink over a tinted background; a click equips it exactly as its key
does, so the hotkey stays discoverable without opening a menu.

**One hand owns the canvas at a time**, so only one of the two bars is lit: while a
creation tool runs, `Move`/`Push-Pull`/`Fillet` keep their names but lose the accent, and
the create dock's pill is the lit one. Pressing or clicking a slot is also the request to
take the canvas back — a tool that has not placed anything yet simply steps aside, while
one that has placed something answers `Polyline: finish (Enter / ✓) or cancel (Esc) before
you switch tools`, because that in-progress shape is yours to finish or drop.

Slot 1 hosts both handle sets, so its label names the one you will actually get: `Move`
for the translation arrows, `Rotate` for the rotation rings. Pressing `1` while Move is
already equipped toggles between them.

Slot 3 hosts both dress-ups the same way. It reads `3 Fillet`; pressing `3` (or clicking
the pill) again switches it to `3 Chamfer`, and once more brings the fillet back. The
label, the glyph and the handle you get all follow, and the docked numeric row shows the
same switch beside its fields: a fillet offers one radius (`R`), a chamfer two distances
(`D1`, `D2`). Picking an existing fillet's or chamfer's face sets the slot to that
feature's kind, so re-opening it edits it rather than stacking a second dress-up on top.

## The slots

| Key | Slot | A drag with this hand | `Select ▾` default |
| --- | --- | --- | --- |
| `1` | **Move** / **Rotate** | moves or rotates the selected body with the transform triad | Body |
| `2` | **Push/Pull** | extrudes or pockets the face under the pointer | Face |
| `3` | **Fillet** / **Chamfer** | rounds or bevels the edge under the pointer; `3` again toggles which | Edge |
| `4` | **Inspect Body / Face / Edge** | selects and inspects; no handles appear, and the highlighted scope follows the pointer. The slot holds its three scopes as three tools: `4` steps them, `Shift`+`1`–`3` picks one | Body |

The bar always lists all four slots, each naming the **one tool it is holding** (`1 Move`
or `1 Rotate`, `3 Fillet` or `3 Chamfer`, `4 Inspect Body`). A slot with more than one tool
carries a `▾` on its live pill that opens the slot's tools, and the digit that owns the
slot steps through them; `Shift`+digit picks one by position. Push/Pull and Fillet do
something where the edition supplies the matching manipulator (the Part workbench does);
Move and Inspect are always available. Inspect is its own selection hand, not a paused
Move: it shows no handles and adds no numeric surface, and its form above the bar names
the object the current selection holds (`nothing selected` when there is none).

## The Add hand

Right after the bar sits the **create dock**: one pill per category, each naming the tool
it was last left on. It is always there — nothing folds it away.

```
[ 1 Move │ 2 Push/Pull │ 3 Fillet │ 4 Inspect ][ 5 ⊕ Sketch: Rectangle ▾ │ 6 ⊕ Solid: Box ▾ │ 7 ⊕ Surface: Loft ▾ ]
```

- The **left half** of a pill is that pill's *slot*: pressing its key and clicking it do
  the same thing. Each pill shows its key in front of the `⊕` (`5 Sketch: Rectangle`), the
  way the Modify bar shows `1 Move`, because the two hands are **one contiguous set of
  digits**: `1`–`4` equip the Modify hand, and `5`–`9` are the create dock's pills — `5`
  Sketch, `6` Solid, `7` Surface, `8` Text, `9` Mesh. The row reads `1 2 3 4 5 6 7 8 9`
  with no gap.
- Pressing a pill's key **selects** it and starts the tool it names; the pill lights up,
  like the hand the Modify bar is holding — and the Modify bar stops lighting its slot at
  the same time, because only one hand owns the canvas. Pressing the same key again **steps
  to the next
tool in that category** — so `5`, `5`, `5` walks the sketch tools, wrapping round — and
each press starts the one it lands on. A tool that needs a selection you do not have is
skipped rather than selected.
- Starting a tool does not take anything away. A tool that owns numeric fields shows its
  **completion row** — the same boxed `W`/`L`/`H` inputs — as soon as it is armed, so the
  size is typed before the first click; a point-based tool shows no row until its first
  click places the anchor. The row sits in the bottom-left column directly above the slots,
  with the tool's name, its numbers or point count, and its hint; the `✗`/`✓` pair that
  ends the session appears once a point is placed. The numeric fields are the same boxed
  inputs the Move and manipulator rows use: click one (or `Tab` to it) and type. The slots,
  the dock and Search stay where they were while you draw.
- **The camera still works while a pill is armed.** Dragging anywhere — over the plane,
  over a body, over empty space — orbits the view exactly as it does with no tool: a press
  is only a click once you let go without moving. The tool's ghost follows the pointer the
  whole time, so release in place and the point lands where you see it; drag and the view
  turns and nothing is placed. Letting go anywhere ends the drag — over the chrome or
  outside the window too, not only over the canvas. The middle button navigates anywhere,
  including mid-session.
- **A click lands on the workplane, on the grid you can see.** The dock's tools place on
  whatever is under the pointer: a body's face, an edge, or — with nothing there — the
  workplane you are working on (`WP: XY` by default, or the plane a first click bound to a
  face). With the grid shown, the point snaps to the lines of the plane you are drawing
  on — the workplane's, or the face's own grid — and a cyan marker with dashed rays shows
  what it caught; a vertex, edge midpoint or face centre within about 10 px wins over the
  grid. Hide the grid and the point sits exactly under the pointer. The anchor marker
  follows the pointer across all of it, so creating is never limited to hovering a body.
- Clicking `▾` opens that pill's flyout: its own category's tools, and nothing else. The
  row of pills is the category choice, so the list has no header of tabs — opening a
  different category is that pill's `▾` (or `Create ▸` on the wheel). Picking a tool puts
  it in its pill and starts it; opening a list starts nothing.
- The list is **numbered**: press `1`–`8` while it is open to pick that tool into its
  pill without moving the pointer. A row that needs a selection says so instead (for
  example `select at least 2 profiles` for Loft). The caret reads `^` while a pill's list
  is open.
- **Hold `Shift`** to see the tools of the loadout you are holding: a creation pill's
  menu appears while the key is held (that is how you look before you hop to another
  tool), and a hand slot lists its own tools — `1 Move`, `2 Rotate` — with the live one
  marked. Letting go gives the list back, and it stays out of the way when `Shift` is
  busy elsewhere (editing a number, typing in a field). A list you opened yourself with a
  caret is never closed by the key.
- **`Shift` + a digit** picks that tool of the held loadout without opening the list, and
  a plain digit on the slot you already hold steps to the slot's next tool: `1` walks
  Move ⇄ Rotate, `3` walks Fillet ⇄ Chamfer, and `5`–`9` walk their category.

Each hand has its own page: [Move](ui-move.md), [Rotate](ui-rotate.md), [Extrude](ui-extrude.md)
and [Fillet](ui-fillet.md).

## The `Select` filter

The header's `Select: <value> ▾` control — between `Gizmo ▾` and `Snap ▾` — is the
**topology filter**. It decides which element a click reports:

| Value | What a pick reports |
| --- | --- |
| **Auto** | whatever the viewport's pick reports; the pre-loadout behaviour |
| **Body** | the whole body, even when you click a face or an edge |
| **Face** | the first sub-element the pick reports (`Face6`, …) |
| **Edge** | the nearest drawn edge of the body under the pointer |

Equipping a slot resets the filter to that slot's default (the last column of the slot
table). The header control can override the filter without changing the hand; its label
turns cyan while the override differs from the slot's default. The bar and the header
read and write the same store, so they can never disagree.

`Edge` is a real scope, not a label. It resolves to the nearest drawn edge of the body
under the pointer at any distance, and never falls back to the face. In a wireframe view
there is no surface to hit, so the edge is found within about 8 px of the pointer.

With **Inspect** equipped, the same filter appears as a compact `Body | Face | Edge`
switcher just above the loadout bar. It reads and writes the same store as the header;
`Auto` stays a header-only choice. The switcher appears when Inspect is active and no
tool, modal or wheel is open.

## Hover-to-arm

With **Move** equipped and nothing selected, hovering a body materialises the triad at
the body's origin in a dimmed idle ink — a preview, not a selection. Pressing a handle
selects the body and opens the move in the same gesture. Leaving the body dissolves the
preview; a latched selection keeps its triad.

## A pending step locks the loadout

While a move or rotation is pending, the loadout bar dims and refuses clicks. Switching
hands, changing `Select`, selecting another object or starting another editing command is
blocked until you finish with `✓`/`Enter` or roll back with `✗`/`Esc`. View commands such
as `Grid` and `Axes` still work, and `Esc` with nothing pending clears the selection.

The loadout is **view state**: it belongs to the window, not to the document, and it is
not saved.

The task-by-task guide — including the pending-move keys, hover-to-arm and the Move/Rotate
form — is [Switch tools with the loadout](../how-to/tool-loadout.md).
