# The visual language: tokens, type, strokes and states

Status: design (2026-10-20). Companion to [`axis-origin-grid.md`](axis-origin-grid.md)
(spatial tokens), [`gizmo-manipulators.md`](gizmo-manipulators.md) §8 (manipulator
tokens), [`navicube-spec.md`](navicube-spec.md) §5 (theme roles),
[`iconography.md`](iconography.md) (pictograms, grids and inks) and
[`app-shell-vision.md`](../../project/direction/app-shell-vision.md) (chrome).

This note is the **single source of truth for the look**: colour tokens, type scale,
stroke rules, and the idle → hover → drag state machine. It also records what the code
already does, because the tokens currently live in four places with three different
conventions.

> **Amended (2026-10-31).** The translation HUD's `Cancel`/`Move` chrome is replaced by an
> always-on coordinate row docked with the loadout, an in-context `✗`/`✓` pill beside the
> gizmo and a 3-D measuring tape (§1.5), and the state machine gains a post-drag
> `SESSION_HOLD` (§5); both are built. The mode switch flips the fields between offsets
> and world coordinates.
> Hover-to-arm is built too. Plans:
> [`../../project/record/tasks/transform-session.md`](../../project/record/tasks/transform-session.md)
> (form, tape, `SESSION_HOLD`) and
> [`../../project/record/tasks/tool-loadout.md`](../../project/record/tasks/tool-loadout.md) (hover-to-arm);
> every token and stroke rule here stays authoritative.

---

## 0. Principles

1. **Geometry is the interface.** Chrome recedes; it never masks the model.
2. **Dielectric, not opaque.** UI layers are frosted glass (`rgba(void, α)`) and thin
   vector strokes, not opaque rectangles.
3. **Zero modality.** A control materialises from pointer proximity or a drag and
   dissolves when idle; nothing is hidden behind a mode switch.
4. **Numbers never jump.** Every geometric readout is tabular monospace in a fixed
   pill.

---

## 1. Tokens

Colours are given as **sRGB hex + alpha**, the form a designer or a screenshot picker
produces. The renderer consumes **linear** RGBA (`Rgba8UnormSrgb` target), and gpui
consumes packed `0xRRGGBBAA`. A token is authoritative in one place and converted at
the boundary — see §7.

The same table is in the app: `Settings/Theme` in the model tree (and so in Dev Tools)
lists each draw token read-only, as its sRGB hex with the ink it names as the chip, read
from the constants (`crates/ferrocad_shell_doc/src/theme_settings.rs`). A token row is
**not** editable — a stored setting wins over a token, so where one exists the refusal
names it (`GRID_INK` → `Settings/Grid.color`, `AXIS_X` → `Settings/Axis.color_x`).

### 1.1 Canvas

| Token | Value | Today |
| --- | --- | --- |
| Canvas void | `#0F1218` | renderer `theme::CANVAS_VOID` (linear); shell `BG = 0x0f1218` ✅ |
| Canvas void (far) | `#161B22` | `theme::CANVAS_FAR`, the gradient's bottom end ✅ |
| Panel | `#16181D` | `PANEL` |
| Panel alt | `#1D2026` | `PANEL_ALT` |

The renderer clears to the canvas token and the shell `BG` matches it. A full-screen
triangle then paints the vertical `#0F1218 → #161B22` gradient; the
`the_background_is_the_canvas_gradient` readback asserts both endpoints (V2).

### 1.2 Accents and actions

| Token | sRGB | alpha | Linear (as in code) | Symbol today |
| --- | --- | --- | --- | --- |
| Active accent | `#38BDF8` | 1.0 | `[0.040, 0.509, 0.939]` | `gizmo::ACTIVE_COLOR`, `ShapeItem::HIGHLIGHT_COLOR` (selection wire) |
| Selection tint | `#38BDF8` | 0.12 | accent × 0.12 | `ShapeItem::HIGHLIGHT_TINT` |
| Hover rim | `#48E5FF` | 1.0 | `[0.065, 0.784, 1.0]` | proposed (state bloom) |
| Snap aurora | `#38BDF8` | 0.85 | accent × 0.85 | `axis-origin-grid.md` |
| Inactive structural | `#94A3B8` | 1.0 | `[0.296, 0.366, 0.479]` | `gizmo::INACTIVE_COLOR` |
| Grid / axis **default** ink | `#94A3B8` | 1.0 | `draw::GRID_INK` / `ui::GRID_INK` | `grid::GRID_COLOR`, the `FerroCAD.Grid.color` default; a user colour wins. One ink for **both** grid backends: the Coin shader reads `FerroCAD.Grid.color` through `setting("color")`, so the token, the Settings row and the drawn lattice cannot drift |
| Axis stems | `#F87171` / `#4ADE80` / `#38BDF8` | 1.0 | `draw::AXIS_X/Y/Z` / `ui::AXIS_X/Y/Z` | `axis::AXIS_COLORS`, the `FerroCAD.Axis.color_*` defaults |
| Preview ink | `#A78BFA` | 1.0 | `draw::PREVIEW_INK` / `ui::PREVIEW_INK` | every tool ghost's perimeter, the in-progress band and the anchor marker |
| Additive (push-pull) | `#F59E0B` | 1.0 | `draw::ADDITIVE_INK` / `ui::PUSH_PULL_COLOR` | `gizmo::PUSH_PULL_COLOR` (the stem), the wheel's additive rows |
| Subtractive (pocket) | `#EF4444` | 1.0 | `draw::SUBTRACTIVE_INK` / `ui::SUBTRACT_COLOR` | `gizmo::SUBTRACT_COLOR`, the `✗` hover ink |

The four linear constants are the **reference implementation** of these tokens (see the
conversion note in §1.7). The preview ink is deliberately its own accent — selection is
cyan, additive amber, subtractive red — so "this is not geometry yet" has a state of its
own, and the creation and the modify ghosts draw the same perimeter.

### 1.3 Surface glass

| Token | Value | Opaque composite over the void | Meaning |
| --- | --- | --- | --- |
| Glass top | `rgba(216, 230, 250, 0.35)` | `#555C67` | upward-facing facets |
| Glass shade | `rgba(30, 38, 52, 0.42)` | `#151A24` | side / downward facets |

**Constraint.** The opaque scene pipeline is `BlendState::REPLACE` and writes
depth; only overlay packets blend (`ALPHA_BLENDING`). So these alphas currently do
nothing on a surface: an entity renders opaque. The staged plan is:

1. **V2a** — ✅ ship the **opaque composites** (last column) as the surface tokens;
   the look is identical over the void and needs no transparency pass. A bare
   `ShapeItem` defaults to `GLASS_SHADE`.
2. **V2b** — ✅ a two-tone material: `dot(normal, up) > 0.5` picks glass-top,
   otherwise glass-shade, while the existing directional light keeps intra-facet
   gradation. **The world is Z-up**, so `up` is `(0, 0, 1)` — the same axis the
   camera's `world_up` and the NaviCube use. Document entities set `GLASS_TOP` as the
   surface ink and `GLASS_SHADE` as `StateSnapshot::shade`; the fragment shader selects
   between them.
3. **V2c** — true translucency needs an explicit ordered/wboit pass; deferred, and not
   a prerequisite for the look.

The spec's alpha is therefore a **design intent** and the composite is the build target
until V2c.

**Exception: the selection tint.** The highlight face pass is a `12%` cyan
`HIGHLIGHT_TINT` over the natural surface, with an opaque `HIGHLIGHT_COLOR` wire on
top. It asks for test-on/write-off depth, which is not the base opaque pipeline, so
the wgpu renderer gives it a **blended** scene-triangle variant; no depth write means
the tint cannot hide the wire drawn after it. This is a targeted blend for one pass,
not V2c ordered translucency: the body is still an opaque composite.

**Exception: the grid's wide strokes.** A grid line wider than the 1 px hairline is an
in-plane quad (`GridStyle.major_width`/`minor_width`), and its ink is the vertex alpha —
the user's `Grid.opacity`, the radial patch fade and the edge-on fade. Those quads
therefore ask for the same blended scene-triangle variant (`BLENDED_DEPTH`, test on /
write off), because a `REPLACE` pipeline silently ignores the alpha: the dots and
hairlines dimmed and the widely-stroked level did not. Blending in the same
front-to-back pass is safe here because the strokes are thin, coplanar quads that write
no depth — not the ordered translucency V2c is about.

### 1.4 Edges

| Token | Value | Today |
| --- | --- | --- |
| Front edge | `#D6E0F0` @ 0.62 | navicube `EDGE_COLOR = [0.84, 0.88, 0.94, 0.62]` |
| Occluded edge | `#D6E0F0` @ 0.10 | navicube `EDGE_AWAY = [0.55, 0.60, 0.68, 0.10]` |
| Entity edge (default) | `#2B313A` @ 0.74 | `theme::EDGE_FRONT` ✅ (front wire) |
| Entity occluded edge | `#2B313A` @ 0.13 | `theme::EDGE_OCCLUDED` ✅ (V1 ghost pass) |
| Entity surface (default) | glass-shade composite | `theme::GLASS_SHADE` ✅ |

The entity defaults are now the tokens. `ferrocad_shell_python::display` opts document
entities into `.with_ghost_edges()`; gizmos, the navicube and transient tools stay
overlays without a ghost pass. The display provider can still override per object
(the toy does).

### 1.5 Text and glass chrome

These tokens live in `ferrocad_theme::ui` as packed sRGB — `0xRRGGBB` opaque, passed
to `rgb()`, and `0xRRGGBBAA` translucent, passed to `rgba()`. The viewport chrome and
the shell bind the same constants.

| Token | Value | Today |
| --- | --- | --- |
| Text | `#D8DBE0` | `ferrocad_theme::ui::FG` (viewport chrome, shell); `TITLE_FG`, `INPUT_FG` still local |
| Muted | `#8B919A` | `ui::MUTED` (viewport chrome, shell) |
| Face label | `rgba(235, 242, 252, 0.78)` | navicube `LABEL_COLOR ≈ [0.92, 0.95, 1.0, 0.80]` (`ferrocad_theme::navicube`) |
| Glass background | `rgba(15, 18, 24, 0.75)` | popovers and the search pill `ui::GLASS` / `ui::DOCK_BG`; the environment row is transparent, and each of its controls carries its own `ui::GLASS` pill |
| Glass border | `#FFFFFF14` | pill, chrome `ui::CHROME_LINE` |
| Dock glass | `#16181D` @ 0.90 | `ui::DOCK_BG` |
| Dock border | `#FFFFFF` @ 0.12 | `ui::DOCK_BORDER` |
| Toast glass | `#0F1218` @ 0.88 | `ui::TOAST_BG` |
| Alert warning | `#FBBF24` | `ui::STATUS_WARNING` |
| Alert error | `#F87171` | `ui::STATUS_ERROR` |
| Wheel glass | `rgba(15, 18, 24, 0.75)` | `ui::WHEEL_GLASS` |
| Floating command HUD | `rgba(15, 18, 24, 0.75)` + dock border | `ui::WHEEL_GLASS` + `ui::DOCK_BORDER`; no backdrop |
| Field well | `#181C24` | `ui::FIELD_BG` — every numeric input (`TextInput`, and the creation row's parameter boxes) |
| Field hairline | `#FFFFFF14` | field border at rest (`ui::CHROME_LINE`) |
| Field focus ring | `#00E5FF` | `ui::FIELD_FOCUS` — the field's border and caret while it owns the keyboard |
| Axis X token | `#F87171` (coral) | `ui::AXIS_X` (floating HUD label) |
| Axis Y token | `#4ADE80` | `ui::AXIS_Y` (floating HUD label) |
| Axis Z token | `#38BDF8` | `ui::AXIS_Z` (floating HUD label) |
| Hover rim | `#48E5FF` | `ui::HOVER_RIM` (structural wedge) |
| Additive tone | `#F59E0B` | `ui::PUSH_PULL_COLOR` (push/pull, extrude) |
| Destructive tone | `#EF4444` | `ui::SUBTRACT_COLOR` (delete, pocket; the `✗` hover ink) |
| Hover tint | `#38BDF8` @ 0.12 | `ui::HIGHLIGHT_TINT` (hovered wedge) |
| Chrome accent | `#67D7FF` | `ui::CHROME_ACTIVE` (navicube bar, Dev Tools badge) |
| Chrome active fill | `#1B2B38` @ 0.33 | `ui::CHROME_ACTIVE_BG` (the active projection segment) |
| Error | `#EF4444` | dialog validation line |

**Popover panels.** An anchored menu or settings panel is one `POPOVER_BG`
(`#1D2026` @ 0.95) body with a 1 px `POPOVER_BORDER` (`#FFFFFF26`) hairline, `p_1` and
`rounded_md` — `ferrocad_widgets::panel`, used by every menu and by the `Scene ▾`
popover. Rows are `text_xs` with `px_2 py_1` and a `ROW_HOVER` wash; group labels are
`MUTED`. A segmented bar **inside** a panel (a menu's tabs, `Scene ▾`'s `THEME` and
`LIGHT DIRECTION`) is equal cells with `ACTIVE_ACCENT` ink on `ROW_HOVER` — no per-cell
border and no divider, because the panel supplies the only frame. The navicube's outer
`PERSP ┆ ORTHO` pill keeps `CHROME_ACTIVE` / `CHROME_ACTIVE_BG`: it floats over the
canvas rather than inside a panel.

**Translation form and measuring tape — built (U2/U3).** The translation HUD's
`Cancel`/`Move` button bar is replaced by one always-on coordinate row, an in-context
finish pill and a stage-side tape (all built 2026-10-31):

- **At rest** (a Move target, `Δ = 0`): the coordinates dock bottom-left, above the
  loadout, 12 px tabular monospace on `ui::DOCK_BG` with `ui::CHROME_LINE` hairlines —
  `[ Δ|XYZ  ΔX  0.00  ΔY  0.00  ΔZ  0.00 mm ]`. No `✗`/`✓` pill and no tape: nothing is
  pending.
- **Pending** (a drag or a typed value, `Δ ≠ 0`): the dashed ruler stretches from the ghost
  disc, and a flat segmented glass strip in the `PERSP ┆ ORTHO` / `Create Box ┆ Search`
  pattern materialises in the empty screen octant beside the triad (the negated sum of
  the projected stems and the tape leg). One `ui::WHEEL_GLASS` body, a `ui::DOCK_BORDER`
  hairline, a 1 px `ui::CHROME_LINE` divider, `overflow_hidden` — no nested boxes. `✗`
  is `ui::MUTED` until hover, when it takes `ui::SUBTRACT_COLOR` ink on a 14 % subtract
  wash; `✓` rests on `ui::CHROME_ACTIVE_BG` with `ui::CHROME_ACTIVE` ink (the
  `PERSP`/`1 Move` accent) and hovers to `ui::HIGHLIGHT_TINT` / `ui::HOVER_RIM`. State
  is ink, backgrounds are additive (§0.2 principles 2 and 5). The strip is not drawn at
  all while a drag is in progress, and the loadout bar dims to 45 % while this pending
  state locks the context.
  `Enter`/`✓` commits, `Tab`/`Shift+Tab` cycle the fields, `Esc`/`✗` rolls back; either
  dissolves the pill and the ruler, returning the row to rest.
- **Tape** (stage, not gpui): a 10 px ghost-origin ring in `INACTIVE_COLOR` at the session
  datum, then dashed 1 px stair-step legs along the frame basis in the `AXIS_X`/`AXIS_Y`/
  `AXIS_Z` tokens, with 6 px end-ticks and a midpoint ruler tag per non-zero leg; depth
  off, never picked, rebuilt from the session each frame (the `workplane_stem` contract).

The row, the pill and the tape are built (`shell::move_hud::MoveHud`,
`render::move_fields_bar`, `render::move_finish_overlay`, `shell::pill::PillState`,
`ferrocad_stage::measure_tape`). Authority for the specification:
[`../../project/record/tasks/transform-session.md`](../../project/record/tasks/transform-session.md) §3.

The two numeric surfaces are exclusive and screen-anchored: the Move row docks above the
loadout, and the Add hand's dimension pill is an overlay over the bottom of the canvas, so
only one input bar is ever live. The Add hand's version of this rule is in
[`creation-pill-loadout.md`](creation-pill-loadout.md) §3.3.

**Modal surface (A3).** An open command dialog is the one **modal** layer, and it is
not a floating pill: a centred `380 px` panel on `rgba(22, 24, 29, 0.95)` with a
`#FFFFFF26` border and a `rgba(15, 18, 24, 0.80)` backdrop. The backdrop blocks the
panes underneath; the panel carries the app text scale (`text_sm` title, `text_xs`
rows), the muted labels and the accent accept button. Validation errors are the
subtractive crimson above, inline under the fields. No animation, no drop shadow —
the contrast step does the layering. The panel does not scroll yet; a long wizard is
an S6 concern.

The radial menu uses the same language at a different scale: a 0.75 glass torus,
1 px `CHROME_LINE` hairlines, a hollow deadzone, and a **tone arc** on the inner
rim (`HOVER_RIM` / `PUSH_PULL_COLOR` / `SUBTRACT_COLOR`). The destructive slot keeps
a dim red arc at rest, so its position is legible before hover; the hovered wedge
is a 12% `HIGHLIGHT_TINT`, never an opaque fill.

### 1.6 The convention problem (important)

The token tables now live in one leaf crate, but the conventions are still **three**:
the V0 extraction is under way, the normalisation (V0b) is not done.

- `ferrocad_theme::draw` — **linear** RGBA, the draw contract.
  `ferrocad_graphics::theme` re-exports it, so renderer code keeps its `theme::…`
  paths. The gizmo's linear constants are still local.
- `ferrocad_theme::navicube` — the navigation cube's palette, mostly
  **sRGB-normalised** values (`EDGE_COLOR = [0.84, 0.88, 0.94]` is `#D6E0F0 / 255`),
  with exactly one constant (`TURNTABLE_COLOR`) documented as linear. Fed straight into
  `StateSnapshot.color`, so the cube's edges render brighter than their nominal hex.
  `ferrocad_viewport::navicube::theme` re-exports it and keeps the role layer.
- `ferrocad_theme::ui` — packed `u32` sRGB (`0xD8DBE0`), which is what gpui wants;
  `ferrocad_shell_python`, `ferrocad_widgets` and the viewport chrome bind it.

V0b normalises the navicube palette onto the same convention — **linear at the draw
contract, packed sRGB at the gpui boundary** — and extends the `ferrocad_theme`
round-trip tests over it. The audit is still open: the values above are the build
target until it lands.

---

## 2. Typography

| Role | Size / weight | Family | Today |
| --- | --- | --- | --- |
| Status bar, micro-pills | 11 px regular | mono | `CHROME_FONT = 11.0`, `"monospace"` |
| In-situ dimension tag | 12 px semibold | mono, tabular | pill is 11 px, `"monospace"` |
| Face labels (`T, F, R`) | 14 px bold | geometric sans or vector glyphs | navicube labels (producer-defined) |
| UI chrome | 11–13 px | Inter or system sans | gpui default + `"monospace"` where set |

- **Tabular numerals are mandatory** for every geometric number. gpui does not expose
  `font-variant-numeric`, so those runs use a **monospace** family, which is tabular by
  construction. This is why the pill is monospace even though the chrome is not.
- **Fonts are not bundled today.** `font_family("monospace")` resolves through the
  system. Bundling JetBrains Mono (OFL) and falling back to
  `JetBrains Mono, ui-monospace, monospace` is V4; until then the pill is system
  monospace at the correct size and weight.
- Sizes are **logical px**; gpui applies DPR. The renderer's text is a gpui layer, not
  GPU text, so no atlas is involved.

---

## 3. Stroke weight and occlusion

WebGPU lines and points are **1 px**. Anything wider is a **screen-space ribbon**
(triangles), which is how the gizmo (2 px by default), the dress-up arc and the
navicube glow work. A ribbon carries a lateral UV and is drawn by the unlit
`fs_ribbon` stage, which feathers its last pixel so the silhouette is smooth at any
zoom; there is no "line width" knob, weight is carried by **opacity and pairing**.

| Class | How | State |
| --- | --- | --- |
| Front-facing primary edges | 1 px `Lines`, front-edge token | ✅ `theme::EDGE_FRONT` |
| Occluded / back edges | 1 px `Lines`, ghost token | ✅ depth-`Greater`, no write, `theme::EDGE_OCCLUDED` |
| Machined bevels | twin parallel lines, `0.08` model units apart | ▢ geometry-level, deferred (V4) |
| Gizmo / manipulator strokes | 2 px ribbons + `outline` halo; the triad is Always-on-top (no ghost), manipulators 100 % / 20 % occluded | ✅ |
| Dashed rays | runs of short segments | ✓ technique, used by the grid spec |

**The occlusion gap is closed.** The contract was already `DepthState`
(`test`, `write`, `compare`), and the renderer has built per-state pipeline variants
since G4. V1 adds the intent constants and the emitters:

```rust
// ferrocad_stage::shape
pub const GHOST_DEPTH: DepthState = DepthState {
    test: true,
    write: false,
    compare: DepthCompare::Greater,
};
```

`ShapeItem::with_ghost_edges()` emits the front wire (`Less`, writes) and then the
ghost wire (`Greater`, no write, `EDGE_OCCLUDED`, not pickable). The grid triad does
the same with a 10 % alpha copy, so an axis cross behind a solid reads as a ghost
instead of floating over the front face. No new `DepthMode` enum is needed; there is
one draw contract, `StateSnapshot::depth`.

Gizmo ribbons and glass planes use the surface version:

- `with_blended_surface()` sets `BLENDED_DEPTH` (test on, write off). The non-default
  state selects the renderer's blended triangle variant, so a glass plane actually
  blends instead of hitting the opaque scene pipeline's `REPLACE`.
- `with_ghost_surface()` then emits a `Greater` surface pass at `GHOST_SURFACE_ALPHA`
  (35 %) plus a matching wire pass, both unpickable. The visible part is drawn by the
  normal pass; the part behind a solid is drawn at 35 % instead of disappearing.

This is dimming, not dashing: the ghost pass is the same ribbon geometry, so there is no
separate dash pattern to maintain.

---

## 4. Surfaces and lighting

The scene shader is one shaded-surface path with **no back-face culling**. Inks (wires,
points, grids, gizmos, navigation) keep the legacy diffuse rig: three-point
key/fill/rim weights `0.72`/`0.20`/`0.08`, two-sided `abs(dot(normal, light))`,
ambient `0.18`.

Shaded solid surfaces (`StateSnapshot::lit_surface`) use a camera-locked three-point
rig (default `LightRig::Headlamp`): key upper-front-left (`0.65`), cool fill
lower-right (`0.25`) and rim from behind (`0.20`), with wrapped directional
`max(dot(normal, light) + 0.05, 0.0)` lighting instead of `abs(dot)`, so curved
surfaces show a stable highlight-to-core-shadow gradient as the camera orbits. They
add a cool hemisphere ambient, a uniform PBR surface finish driving a GGX specular
lobe from the key and rim, a subtle Fresnel rim (`pow(1 - N·V, 3) * 0.12`,
albedo-tinted), and a soft shoulder above `0.8` so highlights roll off instead of
clipping. A cheap analytical studio-dome reflection (cool sky, darker floor, a key
softbox and an opposing cool fill card) adds the anodized sheen on curved surfaces
without a cubemap; there is no procedural grain or bump noise in the default viewport.

The finish is a two-seat budget (`SceneStyle::finish`, independent of the hidden-edges
toggle):

| Parameter | `Matte` (default) | `Satin` (review) |
| --- | --- | --- |
| `roughness` / `metallic` | `0.54` / `0.08` | `0.40` / `0.20` |
| environment reflection scale | `0.18` | `0.35` |
| hemisphere ambient sky / ground | `0.20` / `0.08` | `0.17` / `0.05` |
| SSAO radius × R / strength | `0.065` / `1.9` | `0.075` / `2.5` |

A third, **hero-only** `Steel` finish is off the `Scene ▾` menu and selected only by
the snapshot/hero path: rough `0.22`, metallic `0.88`, environment scale `0.78`,
Fresnel rim `0.22`, SSAO `0.075 × R` / `2.4`. Metallic shading scales the diffuse term
(and hemisphere ambient) by `1 - metallic`, so the bright steel `F0` reads as studio
reflection instead of painted clay. High-metallic surfaces switch the analytical dome
to a high-contrast studio layout — deep charcoal base, suppressed horizon band, a
broad overhead key strip and an opposing cool fill/rim strip with roughness-dependent
falloff — use ACES fitted tone mapping, and add a subtle `±0.035` object-space brushed
roughness variation. The hero snapshot uses `#ABB7C6` steel and `#1B212A @ 0.45` edge
ink with hidden edges off. (The optional screen-space curvature catchlight is omitted:
`fwidth` spikes on triangulated B-Rep seams and aliases into speckles on the hero
down-sample.)

Wire, point, grid, gizmo and navigation inks leave `lit_surface` false, so their
token colours do not move.

Cast shadows are **opt-in** (`SceneStyle::cast_shadows`, default `false`): a cast shadow
can muddy a small machined part's apron, while the SSAO pass already grounds contact
creases. When enabled, the key casts one cached directional `1024²` depth-only map
(3×3 PCF) that attenuates the key's diffuse and specular terms while leaving fill, rim
and ambient intact; the map is rebuilt only when the light direction or a caster's
mesh/transform changes, so a camera orbit with a fixed light reuses it; inks and
overlays neither cast nor receive.

Hidden (occluded) edges are **opt-in** too (`SceneStyle::ghost_edges`, default `false`):
the default is shaded plus visible 1 px front edges only, so a clean solid does not read
as frosted plastic from rear bores bleeding through. The `Hidden Edges` toggle in
`Scene ▾` (or a contextual reveal on an active edit/selected body) enables the
`Greater` wire pass when hidden geometry is actually the question.

Solid surfaces also receive half-resolution screen-space ambient occlusion: a
half-size depth prepass of the main view's lit surfaces, a reconstructed world
normal and an 8-tap hemisphere kernel written to a half-res AO map and linearly
upsampled. The kernel radius is a tight fraction of the scene's bounding radius
(`0.065` Matte, `0.075` Satin) with a soft falloff, and the sampled result is
contrast-curved (`pow(ao, 1.5)`) so contact darkening stays in creases
(boss-to-plate, gusset roots, bore, bolt holes) without a grey halo across the flat
plate. It darkens the lit base and only lightly the highlight; scenes with no lit
surfaces skip both passes. The AO pass is the one screen-space post-process in this
language (there is still no bloom, outline or second lighting path).

- **V2b** is shipped as the two-tone threshold: the shader keeps the single light and
  selects the glass-top or glass-shade token from the world normal. The
  `a_two_tone_surface_reads_back_as_glass_top_and_shade` readback verifies both
  facets.
- A full **material model** (albedo, roughness, per-face thresholds) remains later. It
  must not become a second lighting path: one light, one shader, tokens in.
- The spec's translucency is deferred (§1.3); the design must look right opaque first.

The canvas gradient carries a 1-LSB triangular interleaved-gradient-noise dither in
encoded sRGB space (converted back to linear before the sRGB target), so the dark
`#0F1218 → #161B22` blend cannot band at 8 bits.

Compile-time bundles that move the canvas, glass, edge and grid tokens **and** the key
light together are specified in [`scene-lighting-presets.md`](scene-lighting-presets.md)
(the `Scene ▾` popover); this section stays the authority for the one light and the
V2b threshold those presets parameterise.

**The rig is camera-locked by default and rotates as one piece.** The shipped look is
`LightRig::Headlamp`: its view-space key/fill/rim offsets ride the inverse view
rotation, so the key stays upper-front-left on screen while the model orbits. The
world-fixed seats (`TopLeft`, `TopRight`) apply the smallest rotation that maps the
shipped world key to the chosen direction and rotate the fill and rim with it, so
their angles to the key never change; `Custom` builds its key from
`x = cos e · cos a`, `y = cos e · sin a`, `z = sin e`. The `AZI`/`ELV` pill is derived
from the world key vector, never stored (with no camera the headlamp offset still
reads `AZI 117° ┆ ELV 29°`). The facet split is one threshold on the same single
light: `0.5` for bi-tone, `1.1` for a uniform surface — no second shader and no second
rig.

---

## 5. State model

```
IDLE      ambient: wireframe 30 %, structural tokens, no labels
  │  pointer within HOVER_RADIUS        (hover-to-arm: built 2026-10-31, tool-loadout §3)
HOVER     full luminosity, rim #48E5FF, crisp labels, no commit
  │  press on a grab target
DRAG      solid handle, amber/cyan hull, tabular pill follows
  │  release (built 2026-10-30: the preview survives, nothing commits)
SESSION_HOLD   [built 2026-10-31] tape and pill stay live
  │  Enter | Esc (rollback) | a context switch is refused while Δ ≠ 0
IDLE
```

**`SESSION_HOLD` is built (U3).** After a release the ghost preview is kept (U1) and the 3-D
tape and the always-on form remain on screen until `Enter`, a context switch or `Esc`,
because they render the session that already survives the release. **Hover-to-arm is built**
(U5, 2026-10-31; tool-loadout §3): with the Move hand equipped and nothing selected, a
trusted body hover materialises the triad in the IDLE ink (30 % opacity); the pointer on
a handle is the `HOVER` transition (the existing bloom), a press promotes the body and
opens the session in the same gesture, and leaving dissolves it. A latched selection
keeps its triad. The preview writes no selection and no session until the press.

The creation pill's post-commit window is **not** this state: it holds zero uncommitted
state, so it is `PILL_HOLD` and gates nothing — see
[`creation-pill-loadout.md`](creation-pill-loadout.md) §3.2.

**The failure hold is `SESSION_HOLD(failure)`.** A rebuild that fails leaves one typed
value on the shell (`ShellModel::status_failure`, `OperationFailure` reduced by
`FailureView`) and holds a sticky card in the toast corner. The card shows the one glyph
`!` in `SUBTRACT_COLOR` and the class's actions: a domain error steers (`Adjust fillet`,
`Use <max> mm`, `Roll back`) and a kernel anomaly offers `Report`. It never parses the
status text to decide the class, and a non-failure status clears the value. The value
arrives from the Rust engine's pre-rollback capture, or from the CPython
`DocumentObject.Failure` property the script provider returns; the browser's read-only
RustPython document takes the Rust engine's path. The radial arc and the 3-D edge badge
are the same value's other two readers; they are not built yet.

| Constant | Value | Notes |
| --- | --- | --- |
| `HOVER_RADIUS` | 12 px | visual bloom only |
| `GRAB_SLOP` | `GizmoStyle::hit_radius_px` | 12 px default, floored at 12 (a 24 px target); the radius that starts a drag |
| Origin proximity | 5 px | the world-origin node's own, smaller radius (`axis-origin-grid.md`) |
| Aurora flash | 120 ms | new snap point |
| Hover in / out | 80 / 120 ms | out is slower, so a pass-over does not strobe |

**Bloom and grab share one radius.** Both default to **12 px**, now expressed as the
style's `hit_radius_px` (floored at 12 so a 2 px stem still has a 24 × 24 px target,
WCAG 2.5.8). A larger grab radius (20 px) is available in the settings but is **not** the
default: it reaches into the triad's interior between the stems and shrinks the *empty
centre passes through to the scene* deadzone. The bloom must match the grab radius,
never exceed it: a handle lights up only when it can be grabbed. If a future touch mode
needs a larger target, grow the **drawn** handle, not the invisible slop. Decision §9.2.

---

## 6. Pass-through indication

When an overlay's interior passes a click through to the model, the hover hint says so
(`clicked through: navicube → Slab`). The mechanism is a small, neutral hover report from
the viewport, not a workbench concept:

```rust
pub struct HoverReport {
    /// What the click would hit in the document.
    pub target: Option<SelectionRef>,
    /// The overlay under the pointer that will not consume the click, if any
    /// (`"gizmo"`, `"dress_up"`, `"navicube"`, …).
    pub through: Option<&'static str>,
}
```

The viewport updates it on every pointer move from the same pick and overlay tests the
click uses (`InventorViewport::hover_report`), and the shell renders it beside the
command's status text. **As built (A4):** `through` is `"navicube"` on the ring's
negative space; a gizmo/manipulator grab target suppresses both fields (the click is
consumed), and those interiors report nothing yet because they have no `contains`
query. A command's `{"status": …}` result and the hover segment share one line.

The Add hand adds the next name, `"creation_pill"`, for the expanded category/tool
flyout. That flyout is gpui chrome, so the *shell* supplies the value; the viewport never
sees it (`creation-pill-loadout.md` §7).

---

## 7. Ownership: one token source

Tokens are currently duplicated with three conventions (§1.6). Add a leaf crate:

```
ferrocad_theme (rlib, no dependencies)
  pub struct Srgb { pub hex: u32, pub a: u8 }     // design form
  pub fn linear(token: Srgb) -> [f32; 4]          // draw contract
  pub fn packed(token: Srgb) -> u32               // gpui 0xRRGGBBAA
  pub mod tokens { /* CANVAS, ACCENT, STRUCTURAL, … */ }
```

- `ferrocad_graphics` (and therefore `stage`, `viewport`, `wgpu`) consume `linear`.
- `ferrocad_widgets` and the shell consume `packed`.
- `navicube::theme` keeps its **role** layer (`NavicubeRole → token`), so producers do
  not change; only the constants underneath do.
- A leaf crate, not a module in `graphics`: `widgets` must not depend on the renderer,
  and the renderer must not depend on gpui.

No kernel, no document, no Python. A workbench may override a surface colour per
object (the toy does) but does not redefine the chrome tokens.

---

## 8. Slice plan

| Slice | Deliverable | Acceptance |
| --- | --- | --- |
| **V0 — tokens** | `ferrocad_theme`; migrate gizmo, navicube theme, shell/chrome, pill; normalise to linear/packed | **partial:** the leaf crate exists — `ferrocad_theme::ui` (packed sRGB), `draw` (linear, re-exported by `ferrocad_graphics::theme`) and `navicube` (the cube's palette) — with hex-conversion tests; the gizmo and remaining shell/widgets migration and the V0b sRGB-vs-linear normalisation (§1.6) are still open |
| **V1 — occlusion** | `GHOST_DEPTH`; entity edge/surface defaults from the tokens; ghost wire + ghost triad | ✅ packet tests assert the front/ghost modes, the ghost is unpickable, and the grid counts include it. A full front-vs-ghost GPU readback is still worth adding alongside the existing depth-bias readback. |
| **V2 — canvas & surfaces** | clear colour `#0F1218`; gradient; glass composites; two-tone threshold | ✅ `the_background_is_the_canvas_gradient` asserts `#0F1218`/`#161B22`; `a_two_tone_surface_reads_back_as_glass_top_and_shade` asserts both facets. V2c (true translucency) remains deferred. |
| **V3 — states** | `HOVER_RADIUS`, in/out timings, rim bloom; `HoverReport` → hover hint | a headless viewport test: at 13 px no bloom, at 11 px bloom; a gizmo-interior click reports `through: gizmo` and still selects the object behind |
| **V4 — type & bevels** | bundle JetBrains Mono + fallback chain; pill 12 px semibold; tabular runs; twin-line bevels | the pill's digits do not change advance width across `0–9`; a chamfer renders two parallel lines in a readback |

V0 is the only cross-cutting slice; V1–V4 are independent afterwards.

---

## 9. Decisions

1. **Alpha semantics.** Ship opaque composites now and defer translucency (§1.3).
   Recommend yes; a transparency pass is a renderer project of its own.
2. **Hover vs grab radius.** Unify at **12 px**, now the floored default of
   `GizmoStyle::hit_radius_px`, so a lit handle is always grabbable. A 20 px bloom is
   offered as a setting but is not the default: it breaks the triad's pass-through
   centre. The pure stage style keeps `hit_radius_px` as the single source; the viewport
   clamps it to `12..=48`.
3. **Font bundling.** JetBrains Mono (OFL) is redistributable; bundling adds ~300 KB and
   makes the pill deterministic across platforms. Recommend bundle, with the system
   fallback.
4. **Canvas gradient.** The viewport is an image/zero-copy target, so the gradient is a
   full-screen quad in the scene pass (V2), not a gpui background behind a transparent
   canvas. Recommend the quad; it also covers the zero-copy path.
5. **Occluded edges.** Depth-`Greater` pass (recommended) vs a stencil/mesh-based
   approach. `Greater` is one pipeline and one packet flag.
6. **Bevel twin lines.** Geometry-level offset curves (recommended; the renderer has no
   outline shader) vs a shader effect. Deferred to V4 either way.
7. **Token crate.** `ferrocad_theme` (recommended) vs `graphics::theme` + a mirror in
   `widgets`. The leaf crate is the only option that keeps both boundaries clean.

---

## 10. Non-goals

- No opaque chrome over the canvas; no modal dialogs as the primary interaction.
- No bloom or outline passes in this language; weight is opacity and pairing. The
  half-resolution ambient-occlusion pass in §4 is the sole screen-space effect.
- No theme editor or user-defined palettes yet; tokens are compile-time.
- No GPU text; labels and pills stay gpui layers.
- No per-workbench redefinition of chrome tokens.
- **Never a "report" affordance for a domain error.** `InvalidGeometry` means the user
  asked for something invalid and is steered to a working input; only a `Kernel`
  failure is reportable. The UI never infers the class from the status text — the typed
  value decides (`operation-failure-modelling.md` §4.1).

---

## 11. Verification

- **Tokens** — `ferrocad_graphics::theme` tests that each constant equals the linear
  form of its hex, and that the edge tokens share RGB and differ only in alpha.
- **Renderer** — `the_background_is_the_canvas_gradient` reads back both canvas
  ends; `a_two_tone_surface_reads_back_as_glass_top_and_shade` reads back the two
  facet colours; the existing depth-bias/state tests cover the `Greater` pipeline. A
  readback of a front wire over a ghost wire is still the missing visual-regression
  check.
- **Viewport** — headless tests for the hover radius, the pass-through report, and the
  pill's size/weight tokens.
- **Typography** — an advance-width test over `0123456789` in the pill's font.
- The overall composition remains a spec: there is no visual-regression harness yet,
  and this note does not invent one.
