# Scene and lighting presets: the `Scene ▾` bundle, the light rig and the readout

Status: design (2026-11-13). Companion to [`visual-language.md`](visual-language.md)
(canvas §1.1, surface glass §1.3, chrome §1.5, lighting §4, non-goals §10) and
[`axis-origin-grid.md`](axis-origin-grid.md) (the Z-up frame the light and the grid
share).

This note specifies the compile-time **Scene & Lighting presets** and the `Scene ▾`
viewport popover. It preserves the core constraints of `visual-language.md`: **no
user-defined colour pickers, no second lighting path, no bloom/outline post-processing,
and no runtime transparency pass** (V2c remains deferred); the half-resolution ambient
occlusion pass in `visual-language.md` §4 is the sole screen-space effect.

---

## 0. Principles

1. **Compile-time bundles, not colour pickers.** Because `GLASS_TOP` and
   `GLASS_SHADE` are opaque composites over the canvas void (`visual-language.md`
   §1.3), changing the background in isolation breaks the dielectric illusion. A theme
   is a locked tuple of
   `(canvas_void, canvas_far, glass_top, glass_shade, edge_front, edge_occluded)`.
2. **One light, one shader.** Lighting controls manipulate the parameters of the
   existing directional rig and the V2b normal threshold (`visual-language.md` §4). No
   point lights, MatCaps or secondary shaders are introduced.
3. **Zero-modality segmented chrome.** The `Scene ▾` popover uses the same
   `ui::WHEEL_GLASS` (`rgba(15, 18, 24, 0.75)`), `ui::DOCK_BORDER` (`#FFFFFF1F`) and
   1 px `ui::CHROME_LINE` (`#FFFFFF14`) segmented strips as the `PERSP ┆ ORTHO` bar
   (`visual-language.md` §1.5).

The whole slice is one small flow: a preset id selects a token table, a rig id selects
the key vector, and both are pushed down to the renderer.

```
Scene ▾ ─┬─▶ ScenePresetId ──▶ ScenePresetTokens ─┬─▶ background.wgsl   (void, far)
         │                                         ├─▶ surface ink      (top, shade)
         │                                         ├─▶ edge ink         (front, ghost)
         │                                         └─▶ grid alpha scale
         └─▶ LightRig ────────▶ Globals           (key vector, threshold, ghost flag)
```

---

## 1. Scene preset tokens (`ferrocad_theme`)

Each `ScenePreset` defines the sRGB source tokens and exposes linear `[f32; 4]` at the
`ferrocad_theme::draw` boundary, exactly as the existing constants do. A packed
`0xRRGGBBAA` view belongs in `ferrocad_theme::ui` if the chrome ever needs to place a
sample of the token in the popover.

| Token role | `VoidGradient` (default) | `FlatVoid` | `Inspection` (high glare) |
| --- | --- | --- | --- |
| `canvas_void` (top) | `#0F1218` | `#0F1218` | `#1A202C` |
| `canvas_far` (bottom) | `#161B22` | `#0F1218` | `#2D3748` |
| `glass_top` (opaque composite) | `#555C67` | `#555C67` | `#647082` |
| `glass_shade` (opaque composite) | `#151A24` | `#151A24` | `#232B3A` |
| `edge_front` | `#2B313A` @ 0.74 | `#2B313A` @ 0.74 | `#38BDF8` @ 0.90 |
| `edge_occluded` | `#2B313A` @ 0.13 | `#2B313A` @ 0.13 | `#38BDF8` @ 0.22 |
| `grid_major_alpha_scale` | `1.0` | `1.0` | `1.35` |

The first two presets reproduce today's tokens verbatim, so `VoidGradient` is the
default and the current readbacks keep their expected values. `FlatVoid` differs only
in `canvas_far`: it removes the vertical falloff, which is what makes a flat backdrop
read as paper rather than as a room.

### Why `Inspection` replaces a traditional "light theme"

In high-glare environments (shop floors, tablets under overhead bay lighting), the
default `#0F1218` void suffers from specular screen reflections, while a white paper
background washes out `#38BDF8` selection highlights and turns opaque glass composites
into muddy dark blocks. `Inspection` raises the canvas luminance floor to slate
(`#1A202C → #2D3748`), re-composites the dielectric facets over that brighter floor
(`#647082` / `#232B3A`), and shifts `edge_front` to high-contrast cyan
(`#38BDF8` @ 0.90) so silhouette edges remain razor-sharp through glare.

The bundle is deliberately **not** a user-switchable background: a paper canvas with
the default glass composites is the failure mode this design avoids.

---

## 2. Lighting and diagnostic state (`ferrocad_graphics` / `ferrocad_stage`)

The scene shader (`visual-language.md` §4) consumes one `SceneLightingUniform` per
view, updated from the viewport's view state.

### 2.1 Light direction rig

The ink path keeps the world-fixed base key `normalize(vec3(0.4, 0.6, 0.8))` and is
two-sided (`abs(dot(normal, light))`); there is no back-face culling. Lit solid surfaces
use a lower-contrast wrapper (`max(dot + 0.05, 0)`) and the same rig rotated to the
selected seat.

| `LightRig` | Key vector | Readout |
| --- | --- | --- |
| `Headlamp` (default) | view-space three-point offset (`key` upper-front-left) transformed by the inverse view rotation, so the key stays locked to the camera frustum while orbiting | the world azimuth/elevation of the view-space key |
| `TopLeft` | world `normalize(0.4, 0.6, 0.8)` | `AZI 056° ┆ ELV 48°` |
| `TopRight` | a quarter turn about Z: `normalize(0.6, -0.4, 0.8)` | `AZI 326° ┆ ELV 48°` |
| `Custom { azimuth_deg, elevation_deg }` | spherical → cartesian about Z-up, azimuth stepped in `15°` increments | `AZI {:03}° ┆ ELV {:02}°` |

The readout is a fixed tabular monospace pill at `11 px` so the digits never jump
(`visual-language.md` §0.4, §2). It is **derived** from the key vector, never a
literal: `x = cos e · cos a`, `y = cos e · sin a`, `z = sin e` (azimuth from `+X` toward
`+Y`, elevation from the `XY` plane toward `+Z`), and `TopLeft`/`TopRight` read whatever
that function says (§5.2).

### 2.2 Surface and occlusion toggles

**Cast shadows (`cast_shadows: bool`).**

- `false` — the default. The cached directional shadow map is skipped entirely (no depth
  pass, no cache rebuild); half-resolution SSAO supplies the contact darkening.
- `true` — the key light casts a cached `1024²` depth map (3×3 PCF) that attenuates the
  key's diffuse and specular terms.

**Surface finish (`finish: SurfaceFinish`).** Independent of the hidden-edges toggle.

- `Matte` (default) — dielectric, low-glare modeling budget: `roughness 0.54`,
  `metallic 0.08`, environment reflection scale `0.18`, hemisphere ambient sky/ground
  `0.20`/`0.08`, SSAO radius `0.065 × R` and strength `1.9`.
- `Satin` (review preset) — stronger satin sheen and deeper contact AO:
  `roughness 0.40`, `metallic 0.20`, environment reflection scale `0.35`, hemisphere
  ambient sky/ground `0.17`/`0.05`, SSAO radius `0.075 × R` and strength `2.5`.
- `Steel` (machined preset, also the snapshot/hero finish) — machined steel: `roughness 0.22`
  (modulated `±0.035` by a subtle object-space brushed variation), `metallic 0.88`,
  environment reflection scale `0.78`, Fresnel rim `0.22`, SSAO radius `0.075 × R` and
  strength `2.4`, ACES fitted tone mapping, and `#ABB7C6` steel with `#1B212A @ 0.45`
  visible edges. High-metallic surfaces swap the soft dome for a studio light-card
  layout: deep charcoal base, suppressed horizon band, a broad key strip and an
  opposing cool fill/rim strip with roughness-dependent falloff. Diffuse and hemisphere
  ambient are scaled by `1 - metallic`.

**Facet split (`bi_tone: bool`).**

- `true` — **Bi-Tone V2b**, the default. The fragment shader selects `glass_top` when
  `dot(normal, vec3(0.0, 0.0, 1.0)) > threshold`, else `glass_shade`, with
  `threshold = 0.5`.
- `false` — **Uniform V2a**. The same shader runs with `threshold = 1.1`, which no
  normal can exceed, so every facet takes `glass_shade` and only
  `abs(dot(normal, light))` produces intra-facet gradation.

Passing a threshold rather than branching keeps one fragment stage and one pipeline
for both modes.

**Hidden edges (`ghost_edges: bool`).**

- `false` — the default. Suppress the `Greater` wire pass on document shapes, leaving
  one clean exterior silhouette; hidden rear holes and back bore rings must not read as
  translucency or double a front crease.
- `true` — opt-in. Emit the `GHOST_DEPTH` (`DepthCompare::Greater`, write-off)
  wire packet for document `ShapeItem`s, inked with `edge_occluded` (`13 %` in the void
  presets, `22 %` in `Inspection`), for wall-thickness and alignment checks. Overlay and
  gizmo packets are unaffected: they never opted into the ghost pass in the first place.

  A contextual reveal (a live boolean, a through-all pocket, or a selected body in a
  multi-body scene) can opt in without changing the default.

  **Whose ink is whose.** An object's own colour (`ShapeColor`) is its **surface fill**;
  the wire and the occluded wire are **scene ink**, taken from the preset's `edge_front`
  and `edge_occluded`. That split is what lets `Inspection` be a view mode of the same
  document rather than a document edit: a coloured solid keeps its fill and takes cyan
  wires. The display half therefore carries the preset's inks on the packets and re-inks
  the stage when the preset changes (it carries colours, not a preset id).

---

## 3. Chrome layout (`ferrocad_shell_core::ui::chrome`)

1. **Top-left trigger.** Append `Scene ▾` to the ambient toolbar immediately after
   `Snap`, inside `chrome::viewport_header`. It is a **selector**, not a capability:
   like `Select ▾` the label carries a value instead of running a command, and both
   the label and the caret open the popover. The trigger is the same glass pill as its
   neighbours (`ui::GLASS` body, 1 px `ui::CHROME_LINE`, `text_xs`).
2. **Popover container.** Anchored below `Scene ▾`, `280 px` wide, and the **shared
   panel** (`ferrocad_widgets::panel`): `ui::POPOVER_BG` (`#1D2026` @ 0.95) body, 1 px
   `ui::POPOVER_BORDER` (`#FFFFFF26`), `rounded_md`, `p_1`, no drop shadow and no
   backdrop (`visual-language.md` §1.5). A press inside stops at the panel; a press
   outside dismisses it without swallowing the click, so the canvas still receives it.
   This is the same body every menu uses — a settings panel must not invent a second
   popover glass.
3. **Sections**, separated by 1 px `ui::CHROME_LINE`:
   - `THEME` (`text_xs` `ui::MUTED` header): a three-cell segmented bar
     `[ Void Gradient ┆ Flat Void ┆ Inspection ]`.
   - `FINISH`: a three-cell segmented bar `[ Matte ┆ Satin ┆ Machined Steel ]`;
     `Matte` is the default, `Satin` the review preset, and `Machined Steel` the
     machined-metal finish.
   - `LIGHT DIRECTION`: a four-cell segmented bar
     `[ Headlamp ┆ Top-Left ┆ Top-Right ┆ Custom ]`, with the 11 px tabular monospace
     readout `AZI 056° ┆ ELV 48°` beneath it and a `15°` stepper on each pair.
   - `OCCLUSION / EDGES`: two `setting_row`s, `Hidden Edges` and
     `Facet Split: Bi-Tone (V2b)`, using the cyan pill switch
     (`ferrocad_widgets::toggle`, `ui::ACTIVE_ACCENT` when checked). The hidden-edge
     label follows the active preset: `Hidden Edges` under the void presets,
     `High Contrast` under `Inspection`. Hidden edges are off by default and remain an
     independent toggle, not a consequence of the finish.
4. **Status bar feedback.** A preset change calls `Shell::set_status` with a one-line
   message, e.g. `"Inspection viewport applied"`, matching the existing
   command-status toast. The trigger's own label stays `Scene`; the state lives in the
   popover and the status toast, never as a colour swatch.

The segmented bar is a **panel-internal** control and follows the menu tab bar, not the
navicube's outer pill: equal cells, `text_size(11.0)`, `px_1 py_1`, and the active cell
in `ui::ACTIVE_ACCENT` ink over a `ui::ROW_HOVER` wash. There is no per-cell border and
no divider between cells — the panel supplies the only frame, and state is ink plus an
additive background (`visual-language.md` §1.5: no nested boxes). The navicube's
`PERSP ┆ ORTHO` bar keeps its own 18 px hairline pill because it floats over the scene
rather than inside a panel; the two share the ink and the active wash.

Both shared pieces live in `ferrocad_widgets`: [`panel`] (body, hairline, section header
and setting row, used by `menu` too) and `strip` (the segmented bar). The toggle is the
existing `ferrocad_widgets::toggle`.

[`panel`]: https://docs.rs/ferrocad_widgets/latest/ferrocad_widgets/panel/index.html

---

## 4. What the code now does

| Piece | Before | Now |
| --- | --- | --- |
| Theme tokens | `ferrocad_theme::draw` held single constants (`CANVAS_VOID`, `CANVAS_FAR`, `GLASS_TOP`, `GLASS_SHADE`, `EDGE_FRONT`, `EDGE_OCCLUDED`); `ferrocad_theme::ui` holds the chrome palette | `ScenePresetId` and `ScenePresetTokens` exist; `VoidGradient` re-exports the existing constants, so the default look does not move, and `Inspection` adds its own linear table |
| Background | `background.wgsl` hard-coded both linear colours and the pipeline bound no group | the full-screen triangle reads the two canvas ends from the per-view scene-style block (group 0); the pass clear follows the same tokens |
| Lighting | `scene.wgsl` was a three-point rig: key `0.72`, fill `0.20`, rim `0.08`, ambient `0.18`, all authored in the Z-up frame. The uniform (`UniformData`) is per draw | the per-view scene-style block (group 3) carries the whole rig and the threshold; `LightRig` rotates the rig as one piece, and `Custom`/`Headlamp` resolve through the one spherical helper |
| Facet split | `Globals.two_tone` was `u32::from(shade.a > 0.0)` and `two_tone == 0` meant *single colour* | the threshold is per view (`0.5` bi-tone, `1.1` uniform); `two_tone` now only says "this packet has a shade ink", and the polarity flip is documented in the shader |
| Ghost edges | `ShapeItem::with_ghost_edges()` opts a packet in and `emit` always drew the `Greater` pass once set | the viewport gates the `Greater` pass at scene compile (a `recompile()` like `set_grid`), leaving the packet flag as the document opt-in |
| Toolbar | Grid, Axes, WP, Gizmo, Select and Snap were built in `ferrocad_shell_core::ui::chrome::viewport_header` | `Scene ▾` joins that row after `Snap`; the popover is a shell control, shared by desktop and web |
| Status line | `Shell::set_status` | a preset, light or toggle change writes the one-line message there |

The viewport already owns this kind of state: `InventorView::set_grid`,
`set_grid_alpha` and `set_axis_cross` are session settings that rebuild the scene
(`recompile()` directly, or `sync_grid()` for the axis cross). `SceneStyle` sits beside
them as `set_scene_style` / `scene_style`, and the host pushes it to the renderer every
frame (`InventorView::set_scene_style`, forwarded by a zero-copy presenter).

**Surface lighting (phases 2–4).** Shaded solid surfaces (`StateSnapshot::lit_surface`,
set by document display and transient previews) use the camera-locked three-point rig
(key/fill/rim `0.65`/`0.25`/`0.20`, wrapped `max(dot, 0)` diffuse), a cool hemisphere
ambient, a uniform PBR finish (`SurfaceFinish::Matte` default `0.54`/`0.08`,
`SurfaceFinish::Satin` `0.40`/`0.20`, `SurfaceFinish::Steel` `0.22`/`0.88`) driving
a GGX key/rim specular with `F0` blended from dielectric towards the base colour, a
subtle analytical sky/ground + key softbox
reflection, and a soft highlight shoulder above `0.8`. There is no procedural grain or
bump noise. A cached directional shadow map is available but `cast_shadows` defaults
off; a half-resolution SSAO map (radius `0.065·R` Matte / `0.075·R` Satin, contrast
`pow(ao, 1.4)`) darkens contact creases. The per-view scene-style block carries the
finish's roughness, metallic, environment scale, Fresnel rim and ambient ends, plus the
camera eye, orthographic view direction, light-space shadow matrix and inverse
view-projection for the AO pass. The canvas gradient carries a 1-LSB triangular IGN
dither in encoded sRGB so it cannot band at 8 bits. Wires, points, grids, gizmos and
navigation overlays leave `lit_surface` false and keep the legacy diffuse path, so
their token inks are unchanged.

---

## 5. Decisions (settled by the implementation)

1. **The whole three-point rig rotates.** `SceneStyle::rig()` takes the shipped world
   key, fill and rim and applies the **smallest rotation** that maps the shipped key to
   the selected one, so `TopLeft` is exactly the old look, `TopRight` is exactly the
   quarter turn, and a custom key keeps the fill and rim at their angles to the key.
   `Headlamp` (the default) instead transforms its view-space key/fill/rim offsets by
   the inverse view rotation. `AZI`/`ELV` describe the key only. §4 and
   `visual-language.md` §4 say the same thing.
2. **The readout is derived, and the design's old samples were decorative.**
   `key_from_azimuth_elevation` / `azimuth_elevation_from_key` are the one convention
   (`x = cos e · cos a`, `y = cos e · sin a`, `z = sin e`; azimuth from `+X` toward
   `+Y`, elevation toward `+Z`), with a round-trip test. `TopLeft` therefore reads
   `AZI 056° ┆ ELV 48°`, not the old `315 / 35` sample.
3. **`Custom` has a real editor.** The popover's readout has a `15°` stepper on each of
   `AZI` and `ELV`; selecting the `Custom` seat starts from the pair already on screen,
   so the seat can always change its numbers.
4. **The grid scale is major-only.** `sync_grid` multiplies the major level of the world,
   bound and hover-preview styles by `grid_major_alpha_scale`; the minor dots are not
   touched.
5. **The state is session state.** It lives in the shell's `ViewState` (which mirrors to
   `FerroCADGui.ViewState` for scripts) and on the viewport, is pushed down every frame,
   and writes no document field, no undo entry and no `.FCStd` value. `ShapeItem` stays
   preset-free (it carries the inks); a preset switch re-inks the stage by rebuilding it
   from the same meshes and then repaints.

---

## 6. Coding agent prompt (copy-paste ready)

> Historical brief, kept for the shape of the slice. Where it disagrees with §4/§5 —
> the `315°/35°` samples, and the claim that a preset switch repaints without rebuilding
> the stage — the settled decisions win.

```markdown
Implement the Viewport Scene & Lighting Presets slice across `ferrocad_theme`,
`ferrocad_graphics`, `ferrocad_stage`, `ferrocad_viewport` and
`ferrocad_shell_core`, strictly adhering to `visual-language.md`.

### Constraints (from `visual-language.md`)
- NO colour pickers, NO user palettes, NO post-processing (SSAO/bloom), NO second
  shader, NO second light rig.
- All tokens are compile-time sRGB values in `ferrocad_theme`, converted with
  `linear_from_srgb_hex` for wgpu (`draw`) and packed `0xRRGGBBAA` for gpui (`ui`).
- Numbers in the UI (`AZI` / `ELV`) use `"monospace"` at `11.0` px, so advance widths
  never jump.

### Step 1 — `ferrocad_theme` (`ScenePreset` tokens)
1. Define `pub enum ScenePresetId { VoidGradient, FlatVoid, Inspection }` with
   `Default = VoidGradient`.
2. Define `pub struct ScenePresetTokens` holding `canvas_void`, `canvas_far`,
   `glass_top`, `glass_shade`, `edge_front`, `edge_occluded` and
   `grid_major_alpha_scale`, plus `ScenePresetId::tokens()`.
3. Populate the three tables:
   - `VoidGradient`: void `#0F1218`, far `#161B22`, top `#555C67`, shade `#151A24`,
     front `#2B313A` @ 0.74, ghost `#2B313A` @ 0.13, grid 1.0.
   - `FlatVoid`: identical except `canvas_far = #0F1218`.
   - `Inspection`: void `#1A202C`, far `#2D3748`, top `#647082`, shade `#232B3A`,
     front `#38BDF8` @ 0.90, ghost `#38BDF8` @ 0.22, grid 1.35.
4. Re-export the `VoidGradient` values as the existing constants so every current
   call site reads the default preset.
5. Unit tests: each preset round-trips linear ↔ sRGB, and each edge token keeps its
   RGB while alpha differs.

### Step 2 — `ferrocad_graphics` / `ferrocad_stage` / `ferrocad_wgpu`
1. Add `LightRig { Headlamp, TopLeft, TopRight, Custom { azimuth_deg: u16,
   elevation_deg: u16 } }` and a `SceneStyle { preset, light, bi_tone, ghost_edges }`
   to the viewport view state. Publish a derived `key_vector()` and an
   `azimuth_elevation()` pair from one spherical ↔ cartesian helper, with a
   round-trip test.
2. Add the key vector, the V2b threshold and the ghost flag to the renderer's
   **per-view** uniform. `UniformData` in `uniforms.rs` is per draw (dynamic offset)
   and its layout is shared with `pick.wgsl`, so either grow that block and its stride
   in both shaders, or add a small per-view block so a preset switch is one write
   rather than every packet. `scene.wgsl` keeps one fragment stage: it selects
   `glass_top` when `dot(normal, up) > threshold`, else `glass_shade`, and keeps the
   two-sided `abs(dot(normal, light))` gradation. Pass `0.5` for `bi_tone` and `1.1`
   for uniform (V2a).
3. Give `background.wgsl` a small uniform with `void` and `far` from the active
   preset (the pipeline currently binds no group).
4. Gate the `GHOST_DEPTH` (`DepthCompare::Greater`, write-off) wire emission on
   `SceneStyle::ghost_edges` at scene compile, and take `edge_front` /
   `edge_occluded` from the active preset. `ShapeItem::with_ghost_edges()` stays the
   document opt-in; overlays and gizmos still never opt in.
5. `Headlamp` transforms the base offset by the inverse view rotation; `TopRight`
   applies the pinned quarter-turn about Z; `Custom` builds its vector from the
   spherical helper.
6. Apply `grid_major_alpha_scale` to the major grid level only.

### Step 3 — `ferrocad_shell_core::ui::chrome` (`Scene ▾` popover)
1. Add a `Scene ▾` selector button to `viewport_header`, immediately after `Snap`
   (`select_button` is the shape: a value label plus a caret, both opening the
   popover). Use a distinct popover key, e.g. `"scene"`.
2. Render a `280 px` popover in `ui::WHEEL_GLASS` with a 1 px `ui::DOCK_BORDER` and
   1 px `ui::CHROME_LINE` dividers, containing:
   - `THEME`: a three-segment strip (`Void Gradient`, `Flat Void`, `Inspection`) with
     `ui::CHROME_ACTIVE_BG` fill, `ui::CHROME_ACTIVE` ink and a 1 px
     `ui::ACTIVE_ACCENT` border on the active segment.
   - `LIGHT DIRECTION`: a four-segment strip (`Headlamp`, `Top-Left`, `Top-Right`,
     `Custom`) plus the right-aligned 11 px `"monospace"` pill
     `AZI {:03}° ┆ ELV {:02}°`, derived from the key vector.
   - `OCCLUSION / EDGES`: `ferrocad_widgets::toggle` rows for `Hidden Edges`
     (off by default, labelled `Hidden Edges`, or `High Contrast` under `Inspection`)
     and `Facet Split: Bi-Tone (V2b)`.
3. Lift the segmented strip into `ferrocad_widgets` (or generalise
   `ferrocad_widgets::decision`) so the `PERSP ┆ ORTHO` bar and this popover share one
   implementation.
4. Call `Shell::set_status` on a preset change, e.g.
   `"High Contrast Viewport applied"`, and push the preset and rig down through the
   viewport's `set_*` + `recompile()` path (the model for this is `set_grid`).

### Step 4 — Verification
- Keep `the_background_is_the_canvas_gradient` and
  `a_two_tone_surface_reads_back_as_glass_top_and_shade` passing under the default
  `VoidGradient` + bi-tone state.
- Add a headless GPU readback asserting that `FlatVoid` produces `#0F1218` at both the
  top and bottom canvas pixels.
- Add a readback asserting that `bi_tone: false` renders an upward-facing facet in
  `glass_shade`.
- Add an `Inspection` readback: both facet composites over the slate floor, plus the
  cyan edge tokens.
- Add chrome tests for the 3- and 4-segment strips, the active-segment tokens, the
  toggle rows, the status message, and the advance width of `0123456789` in the
  readout font.
```

---

## 7. Verification (implemented)

- **Theme** — `the_default_preset_is_the_existing_draw_table`,
  `every_preset_round_trips_its_tokens_to_srgb`,
  `flat_void_differs_from_void_gradient_only_in_the_far_canvas`,
  `a_presets_edge_tokens_share_rgb_and_differ_only_in_alpha` and
  `only_inspection_scales_the_major_grid_level` (`ferrocad_theme`).
- **Background** — `the_background_is_the_canvas_gradient` still reads `#0F1218` /
  `#161B22` under the default; `a_flat_void_preset_removes_the_canvas_gradient` reads
  `#0F1218` at both ends; `the_inspection_preset_lifts_the_canvas_floor` reads
  `#1A202C` / `#2D3748` (`ferrocad_wgpu`).
- **Surfaces** — `a_two_tone_surface_reads_back_as_glass_top_and_shade` under
  `VoidGradient` + bi-tone; `a_uniform_split_takes_the_shade_ink_on_an_up_facing_facet`
  proves V2a (`ferrocad_wgpu`).
- **Lighting** — `the_spherical_helper_round_trips`,
  `top_right_is_a_quarter_turn_about_z`, `the_rig_rotates_as_one_piece` and
  `the_headlamp_locks_the_key_to_the_camera` (`ferrocad_graphics`);
  `a_custom_light_moves_the_shading` readback (`ferrocad_wgpu`).
- **Edges** — `the_ghost_gate_controls_the_document_wire_pass` counts the `Greater`
  packets with the gate off and on (`ferrocad_viewport`); the ghost ink follows the
  preset through `DisplaySync::build_with` (`ferrocad_shell_core`).
- **Chrome** — `the_scene_selector_switches_the_look` (`ferrocad_shell_core`) covers the
  trigger position after `Snap`, the 3- and 4-segment strips, both toggle rows, the
  stepper pair, the fixed monospace readout width, and the status text on each change.
- There is still no visual-regression harness; this note does not invent one.

---

## 8. Non-goals

- No user colour pickers, theme editor or per-object scene overrides.
- No bloom/outline post-processing and no second shader or light rig; the half-res
  ambient occlusion in `visual-language.md` §4 is the one screen-space effect.
- No runtime transparency pass; V2c stays deferred (`visual-language.md` §1.3).
- No time-of-day, animated or environment light.
- No document persistence of a preset and no undo entry: it is view state, like the
  grid switches.
