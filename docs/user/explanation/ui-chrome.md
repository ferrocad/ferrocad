# Window chrome

The chrome is everything around the canvas that belongs to the window rather than the
document: the title bar and its application menu, the transient action toast, and the
separate Dev Tools window.

<div class="fc-tabs" data-fc-tabs>
<div class="fc-tabs__bar" role="tablist" aria-label="Which host draws the figure">
<button class="fc-tabs__tab is-active" data-fc-tab="desktop" type="button" role="tab" aria-selected="true">Desktop</button>
<button class="fc-tabs__tab" data-fc-tab="web" type="button" role="tab" aria-selected="false">Web</button>
</div>
<figure class="fc-tabs__panel" data-fc-panel="desktop" role="tabpanel">
<img src="../images/ui-chrome-desktop-window.png" alt="The application menu open in the desktop window">
<img class="fc-tabs__closeup" src="../images/ui-chrome-desktop.png" alt="Close-up of the application menu">
<figcaption><strong>Desktop</strong> — the leading <code>☰</code> menu open over the canvas. It holds the file verbs and the Dev Tools toggle. The platform title bar is drawn by the compositor, so it is not part of this nested capture; the menu is the window-owned chrome, and action feedback appears as the transient toast over the canvas.</figcaption>
</figure>
<figure class="fc-tabs__panel" data-fc-panel="web" role="tabpanel">
<img src="../images/ui-chrome-web-window.png" alt="The application menu open in the browser build">
<img class="fc-tabs__closeup" src="../images/ui-chrome-web.png" alt="Close-up of the application menu in the browser build">
<figcaption><strong>Web</strong> — the browser build has one window. The same <code>☰</code> menu appears at the leading edge, and the inspector, property editor and console sit in the column beside the canvas instead of a second Dev Tools window.</figcaption>
</figure>
</div>

## The title bar and the application menu

The main window draws its own title bar when the desktop asks the application to do so
(rather than drawing the frame itself). The bar is draggable on a left press, opens the
window menu on a right press, and carries the minimize, maximize and close buttons. The
border around the window is a resize grip.

At the **leading edge** of the title bar is the **application menu** (`☰`). It is
app-level chrome, not a workbench menu, and it holds:

- the file verbs the host provides, such as `Open…` and `Save As…`;
- the **Dev Tools** toggle.

A workbench command whose group is `File` joins the file verbs, so a mod can put its own
open/save command in the same menu. If there is nothing to offer, the button is absent.

When the binary is an edition (`FerroCAD: Parametric`, `FerroCAD: Sculpt`, …), a
**`Ferro: <edition>`** label sits beside the menu. On the desktop it is a label: one
binary boots one edition. In the browser the same spot is a menu
(`Ferro: Sculpt ▾`) listing the editions the page can boot; choosing one reloads the
page with `?edition=…` so the document and the interpreter change together. The base
app and the generic shell name no edition, so they draw no chip.

When a compositor draws the window frame itself, there is no client title bar to put the
menu in. Rather than losing it, the shell draws a slim leading bar directly below the
platform title bar. The application menu stays at the same visual level; only the frame
ownership changes.

## The canvas and the floating controls

The main window is the frame and the full-bleed viewport. Everything else opens over
the canvas:

- the [toolbar](ui-toolbars.md) row at the top-left, and the
  [globals](ui-action-bar.md): `Undo`/`Redo`/`Save` and the Search pill in the title
  bar, and `Fit` beside the navigation cube;
- the bottom-left column: the Move coordinate row, the tool's completion row while a tool
  has begun, then the [tool loadout](ui-tool-loadout.md) with the create dock right after
  it;
- the [wheel menu](ui-wheel-menu.md) at the pointer;
- command dialogs, the Search palette, the settings card and the in-context `✗`/`✓`
  finish pill.

Those surfaces are deliberately sparse, and they stack in exactly one place: the
bottom-left column grows upward from the hands' row, so the canvas rectangle never moves.
The Move coordinates sit above the loadout so typing a large delta cannot move the inputs,
and a modal or the wheel hides the transient Move pieces rather than drawing on top of
them.

## The action toast

There is no permanent status strip: the viewport is full-bleed, and feedback is transient.

- **Confirmations** (`Moved Box_01`, `Created Box_02`) appear as compact 6 px-radius
  cards in the viewport's **bottom-right** corner, 16 px in from the right edge and above
  the tool dock, so a wide dock never runs under the newest card. A card is only as wide
  as its message, up to 340 px, so `Selected Rectangle` stays a short card while a long
  solver sentence wraps inside its own instead of running across the canvas. The
  newest card sits nearest the corner and pushes the older ones up. Each slides up the
  last 6 px as it fades in, stays crisp for six seconds, then fades over 300 ms. Clicking
  a card puts it away at once (the inline **Undo** chip keeps its own press). An identical
  consecutive message refreshes the newest card instead of duplicating it. The feed holds
  three cards: a fourth displaces the oldest information, while a warning or an error
  keeps its place.
- **Undo** appears as a chip only on the toast whose action still owns the top of the
  undo stack. A view toggle or an older action never offers to undo someone else's work;
  the chip is one tap away exactly when it is honest.
- **Warnings and errors** (`fillet radius too large`, `over-constrained sketch`) stay in
  amber or red until you click the card away, undo them, or complete the next valid
  action.
- **Hover** reports keep their own muted pill in the same corner, just above the toast
  feed, while the pointer is over something explainable, so you can see what a click
  would reach.
- **The Undo tooltip** is the passive memory of the last action: hovering `↶` names the
  top of the undo stack, e.g. `Undo: Move 1 object (Ctrl+Z)`.
- The version, backend and rest of the inventory live in the **About** card; **Dev Tools**
  stays in the application menu.

View commands such as `Grid` and `Axes` report through the same toast, and stay usable
while a transform is pending, because the pending context permits view-only commands.

## Dev Tools

**Dev Tools** is a second, floating window over the **same** shell. It owns no model of
its own; commands run there use the same registry and the same document, and a dialog
opened from it still appears over the canvas you are looking at. Its panes are:

| Pane | What it shows |
| --- | --- |
| **Providers** | the registered backends for each feature, and which one is active |
| **GPU adapter** | the viewport's adapter choice |
| **Commands** | every registered command, with its live enablement and owning surface |
| **Model** | the document tree |
| **Properties** | the property editor for the current selection |
| **Python console** | the transcript and the live input line |

The console in Dev Tools sees the same `FreeCAD` and `FreeCADGui` objects as the
viewport. On the browser host there is one window, so the inspector, property editor and
console sit in a column beside the canvas instead of a second window.

## Dismissing a surface

`Esc` closes the topmost surface. The order is palette → wheel → command dialog →
popover → tool → settings card → a pending move (rolled back, with the coordinates still
on screen) → the session pivot. Only at rest does `Esc` clear the selection. A surface
that owns a value — a dialog, a tool, a pending transform — consumes its own `Esc`, so
closing it never also clears the selection behind it.

See also [How a click becomes a document edit](how-the-shell-talks-to-the-document.md)
for why the window is a client of the document model rather than the model itself.
