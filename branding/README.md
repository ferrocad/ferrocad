# FerroCAD logo pack

![FerroCAD logo pack preview](preview/logo-pack-sheet.png)

The FerroCAD identity is a forged-copper 12-tooth gear with a chamfered bevel,
a gunmetal steel ring and a dark slate disc. The centre holds a geometric `Fe`
ligature drawn from exact arcs and stems, with `#38BDF8` CAD dimensions: the
`2` beneath the ligature and the `Ø3` leader at the upper right. Together they
read as **Fe₂O₃** — iron oxide — a quiet nod to the forged-copper palette and to
the iron in FerroCAD's name.

The marks use the [`ferrocad_theme`](../crates/ferrocad_theme/src/) tokens:
`#0F1218` canvas void, `#161B22` canvas far / slate, `#94A3B8` grid ink,
`#38BDF8` active axis cyan and `#D8DBE0` foreground text.

## Palette

| Role | Hex | Notes |
| --- | --- | --- |
| Forged copper (base) | `#C8683A` | Gear face; rim gradient `#EA9B6E` → `#C8683A` → `#7A3617` |
| Copper face gradient | `#DA7C4D` → `#A64F27` | Matte top-left key light on the gear face |
| Gunmetal steel | `#94A3B8` | Steel ring; gradient `#8B96A4` → `#5E6875` → `#3C444F` |
| Dark slate | `#161B22` / `#0F1218` | Disc and dark viewport canvas |
| Satin Fe | `#D8DBE0` | Flat mark; shaded face `#E6ECF3` → `#D2DAE3` → `#B7C2CF` |
| Active CAD cyan | `#38BDF8` | `2` and `Ø3` dimension lines; wordmark `CAD` on dark |
| Wordmark on dark | `Ferro` `#D8DBE0`, `CAD` `#38BDF8` | `ferrocad-wordmark-dark.svg`, `ferrocad-wordmark-viewport.svg` |
| Wordmark on light | `Ferro` `#0F1218`, `CAD` `#0284C7` | `ferrocad-wordmark-light.svg`; outer `Ø3` also `#0284C7` |
| Wordmark mono | `currentColor`, CAD at 72% opacity | `ferrocad-mono-wordmark.svg` |

## Files

### Vector sources — `svg/`

| File | Use |
| --- | --- |
| `ferrocad-logo.svg` | Primary shaded emblem with dimensions; transparent 1000×1000, for dark surfaces |
| `ferrocad-logo-dark.svg` | Shaded emblem on the opaque `#0F1218 → #161B22` viewport grid, 1000×1000 |
| `ferrocad-icon.svg` | Flat emblem without dimensions; transparent 1000×1000, scales to 16 px |
| `ferrocad-mono.svg` | Single-ink emblem: punched gear ring + Fe via `currentColor` (default `#161B22`) |
| `ferrocad-mono-white.svg` | Single-ink emblem in `#FFFFFF` for dark surfaces |
| `ferrocad-wordmark-dark.svg` | 1550×480 transparent lockup for dark backgrounds: shaded emblem + dimensions, `Ferro` `#D8DBE0`, `CAD` `#38BDF8` |
| `ferrocad-wordmark-light.svg` | 1550×480 transparent lockup for light backgrounds: shaded emblem + dimensions, `Ferro` `#0F1218`, `CAD` `#0284C7` |
| `ferrocad-wordmark-viewport.svg` | 1550×480 lockup on the opaque dark viewport grid |
| `ferrocad-mono-wordmark.svg` | 1550×480 single-ink horizontal lockup via `currentColor` (CAD at 72% opacity) |
| `ferrocad-app-icon.svg` | Rounded-square dark tile with the flat emblem, for launchers and avatars |
| `og-image.svg` | 1200×630 social card with the lockup and tagline |

`currentColor` follows the SVG `color` property when the SVG is inlined in HTML
or referenced from CSS; as an `<img>` it uses the default ink. Use the `-white`
variants (or edit the `color` attribute) for dark backgrounds.

### Raster exports — `png/`

| Files | Notes |
| --- | --- |
| `ferrocad-logo-{128,256,512,1024}.png` | Primary shaded emblem, transparent |
| `ferrocad-logo-dark-{128,256,512,1024}.png` | Dark viewport grid edition, opaque |
| `ferrocad-icon-{16,32,48,64,128,256,512,1024}.png` | Flat emblem, transparent |
| `ferrocad-mono-black-512.png`, `ferrocad-mono-white-512.png` | Single-ink emblems, transparent |
| `ferrocad-app-icon-{16,32,48,64,128,256,512,1024}.png` | Rounded app tile |
| `ferrocad-wordmark-dark-1550.png` | Transparent lockup for dark backgrounds |
| `ferrocad-wordmark-light-1550.png` | Transparent lockup for light backgrounds |
| `ferrocad-wordmark-viewport-1550.png` | Opaque dark viewport lockup |
| `ferrocad-mono-wordmark-1550.png` | Single-ink horizontal lockup |
| `og-image-1200x630.png` | Social / Open Graph card |

### Web assets — `web/`

`favicon.svg`, `favicon.ico` (16/32/48), `favicon-16x16.png`,
`favicon-32x32.png`, `favicon-48x48.png`, `apple-touch-icon.png` (180×180,
full-bleed), `android-chrome-192x192.png`, `android-chrome-512x512.png` and
`site.webmanifest`.

```html
<link rel="icon" href="/favicon.ico" sizes="any">
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<link rel="manifest" href="/site.webmanifest">
```

### Preview — `preview/`

`logo-pack-sheet.svg` and `logo-pack-sheet.png` show the primary, dark,
flat, dark/light/mono lockups, monochrome mark and app icon together.

## Usage rules

- **Clear space:** leave at least 10% of the mark's height on all sides; on the
  full lockup, use the icon's height as the clear-space unit.
- **Minimum sizes:** flat icon 16 px, monochrome mark 24 px, full emblem with
  dimensions 64 px (20 mm in print), wordmark 180 px wide. Below those sizes,
  drop the dimensions and use `ferrocad-icon.svg` or `ferrocad-mono.svg`.
- **Backgrounds:** on dark surfaces use `ferrocad-logo.svg`,
  `ferrocad-wordmark-dark.svg` or `ferrocad-wordmark-viewport.svg`; on light
  surfaces use `ferrocad-icon.svg`, `ferrocad-wordmark-light.svg` or the
  monochrome marks. `ferrocad-logo-dark.svg` is the opaque dark viewport
  edition for avatars and splash screens.
- **Do not** recolour individual pieces of the shaded emblem, stretch the
  lockup, add effects beyond the supplied shading, or place the dark-surface
  wordmark on a light background.

## Regenerating

```sh
python3 branding/generate.py            # SVGs + PNGs + favicon.ico + preview
python3 branding/generate.py --svg-only # vector sources only
```

The SVGs are generated from pure Python maths and need no third-party
packages. Rasterisation uses `inkscape`, falling back to `rsvg-convert` or
ImageMagick `magick`/`convert`; `favicon.ico` additionally needs Pillow. If no
rasteriser is installed the SVGs are still written and the script reports what
was skipped.

The wordmark (`Ferro` in Noto Sans Display Bold, `CAD` in Noto Sans Display
Regular) and the social-card tagline are stored as outlines in
[`text_outlines.py`](text_outlines.py), extracted once from the Noto Sans
Display faces (Copyright 2010, 2012-2020 Google Inc.; SIL Open Font License
1.1, see [`LICENSE-Noto-OFL.txt`](LICENSE-Noto-OFL.txt)). They are kept as paths
so the pack has no font dependency; edit `text_outlines.py` only if the wordmark
itself changes.

## Brand notice

The FerroCAD name, the FerroCAD logo, the gear mark and the wordmark are project
brand identifiers. The repository's software licences do not grant permission to
use them as trademarks or to imply endorsement. The Noto-derived outlines are
covered by the SIL Open Font License 1.1 notice in this directory.
