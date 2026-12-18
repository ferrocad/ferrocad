#!/usr/bin/env python3
"""Generate the FerroCAD logo pack.

Writes pure-vector SVGs to ``svg/``, raster exports to ``png/``, web-ready icons
and manifest to ``web/``, and a contact sheet to ``preview/``. Rasterisation
uses ``inkscape`` (preferred), ``rsvg-convert`` or ImageMagick ``magick``; the
SVGs themselves need no external tools or fonts.

Usage::

    python3 branding/generate.py            # SVG + PNG + ICO + preview
    python3 branding/generate.py --svg-only # only the vector sources
"""

from __future__ import annotations

import argparse
import json
import math
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from text_outlines import (
    TAGLINE_BOUNDS,
    TAGLINE_PATH,
    WORDMARK_CAD_PATH,
    WORDMARK_FERRO_PATH,
    WORDMARK_VIEW_H,
    WORDMARK_VIEW_W,
)

ROOT = Path(__file__).resolve().parent
SVG_DIR = ROOT / "svg"
PNG_DIR = ROOT / "png"
WEB_DIR = ROOT / "web"
PREVIEW_DIR = ROOT / "preview"

# ---------------------------------------------------------------------------
# Geometry and palette (aligned with ferrocad_theme tokens)
# ---------------------------------------------------------------------------

CX = CY = 500.0
N_TEETH = 12
R_TIP = 446.0
R_ROOT = 368.0
HB_DEG = 8.8
HT_DEG = 5.4
R_STEEL_OUT = 334.0
R_DISC = 302.0

COPPER = "#C8683A"
STEEL = "#94A3B8"
SLATE = "#161B22"
FG = "#D8DBE0"
ACTIVE = "#38BDF8"


def gear_svg_path(
    cx, cy, n_teeth, r_root, r_tip, half_base_deg, half_tip_deg, start_deg=-90.0
):
    """Build a crisp gear contour with true circular root arcs."""
    step = 360.0 / n_teeth
    cmds = []
    for k in range(n_teeth):
        a0 = start_deg + k * step
        a_b1 = math.radians(a0 - half_base_deg)
        a_t1 = math.radians(a0 - half_tip_deg)
        a_t2 = math.radians(a0 + half_tip_deg)
        a_b2 = math.radians(a0 + half_base_deg)
        p_b1 = (cx + r_root * math.cos(a_b1), cy + r_root * math.sin(a_b1))
        p_t1 = (cx + r_tip * math.cos(a_t1), cy + r_tip * math.sin(a_t1))
        p_t2 = (cx + r_tip * math.cos(a_t2), cy + r_tip * math.sin(a_t2))
        p_b2 = (cx + r_root * math.cos(a_b2), cy + r_root * math.sin(a_b2))
        if k == 0:
            cmds.append(f"M {p_b1[0]:.2f} {p_b1[1]:.2f}")
        else:
            cmds.append(
                f"A {r_root:.2f} {r_root:.2f} 0 0 1 {p_b1[0]:.2f} {p_b1[1]:.2f}"
            )
        cmds.append(f"L {p_t1[0]:.2f} {p_t1[1]:.2f}")
        cmds.append(f"L {p_t2[0]:.2f} {p_t2[1]:.2f}")
        cmds.append(f"L {p_b2[0]:.2f} {p_b2[1]:.2f}")
    a_first = math.radians(start_deg - half_base_deg)
    p_first = (cx + r_root * math.cos(a_first), cy + r_root * math.sin(a_first))
    cmds.append(
        f"A {r_root:.2f} {r_root:.2f} 0 0 1 {p_first[0]:.2f} {p_first[1]:.2f} Z"
    )
    return " ".join(cmds)


def gear_bevel_facets(
    cx, cy, n_teeth, r_root, r_tip, half_base_deg, half_tip_deg, bevel=9.0, start_deg=-90.0
):
    """Per-tooth chamfer quads lit from the top-left (-135 deg)."""
    step = 360.0 / n_teeth
    lx, ly = -0.7071, -0.7071
    facets_svg = []
    r_tip_in = r_tip - bevel
    r_root_in = r_root - bevel * 0.72
    hb_in = half_base_deg - math.degrees(bevel / r_root) * 0.90
    ht_in = half_tip_deg - math.degrees(bevel / r_tip) * 0.90

    def shade_color(nx, ny):
        d = nx * lx + ny * ly
        if d >= 0:
            t = min(1.0, d)
            r = int(202 + (242 - 202) * t)
            g = int(106 + (164 - 106) * t)
            b = int(58 + (116 - 58) * t)
        else:
            t = min(1.0, -d)
            r = int(202 + (116 - 202) * t)
            g = int(106 + (50 - 106) * t)
            b = int(58 + (22 - 58) * t)
        return f"#{r:02X}{g:02X}{b:02X}"

    for k in range(n_teeth):
        a0 = start_deg + k * step
        outer = [
            (a0 - half_base_deg, r_root),
            (a0 - half_tip_deg, r_tip),
            (a0 + half_tip_deg, r_tip),
            (a0 + half_base_deg, r_root),
        ]
        inner = [
            (a0 - hb_in, r_root_in),
            (a0 - ht_in, r_tip_in),
            (a0 + ht_in, r_tip_in),
            (a0 + hb_in, r_root_in),
        ]
        op = [
            (cx + r * math.cos(math.radians(a)), cy + r * math.sin(math.radians(a)))
            for a, r in outer
        ]
        ip = [
            (cx + r * math.cos(math.radians(a)), cy + r * math.sin(math.radians(a)))
            for a, r in inner
        ]
        for i in range(3):
            p0, p1 = op[i], op[i + 1]
            q1, q0 = ip[i + 1], ip[i]
            dx, dy = p1[0] - p0[0], p1[1] - p0[1]
            length = math.hypot(dx, dy)
            nx, ny = dy / length, -dx / length
            col = shade_color(nx, ny)
            d_str = (
                f"M {p0[0]:.2f} {p0[1]:.2f} L {p1[0]:.2f} {p1[1]:.2f} "
                f"L {q1[0]:.2f} {q1[1]:.2f} L {q0[0]:.2f} {q0[1]:.2f} Z"
            )
            facets_svg.append(f'<path d="{d_str}" fill="{col}"/>')
    return "\n    ".join(facets_svg)


def fe_ligature_path():
    """Exact geometric 'Fe' ligature with a unified even-odd contour."""
    x_left = 318.0
    x_stem_r = 378.0
    y_top = 294.0
    y_top_bot = 352.0
    y_bot = 642.0

    ex, ey = 552.0, 512.0
    R_out = 130.0
    R_in = 72.0
    y_bar_t = 486.0
    y_bar_b = 540.0
    x_right = ex + R_out  # 682.0

    dx_out_t = math.sqrt(R_out**2 - (y_bar_t - ey) ** 2)
    dx_out_b = math.sqrt(R_out**2 - (y_bar_b - ey) ** 2)
    p_e_tl = (ex - dx_out_t, y_bar_t)
    p_e_bl = (ex - dx_out_b, y_bar_b)
    p_e_top = (ex, ey - R_out)
    p_e_rmid = (x_right, ey)
    p_e_rbot = (x_right, y_bar_b)

    dx_in_t = math.sqrt(R_in**2 - (y_bar_t - ey) ** 2)
    p_in_tl = (ex - dx_in_t, y_bar_t)
    p_in_tr = (ex + dx_in_t, y_bar_t)

    dx_in_b = math.sqrt(R_in**2 - (y_bar_b - ey) ** 2)
    p_in_bl = (ex - dx_in_b, y_bar_b)

    cut_rad = math.radians(34.0)
    p_cut_in = (ex + R_in * math.cos(cut_rad), ey + R_in * math.sin(cut_rad))
    p_cut_out = (ex + R_out * math.cos(cut_rad), ey + R_out * math.sin(cut_rad))

    outer = (
        f"M {x_left:.2f} {y_top:.2f} "
        f"L {x_right:.2f} {y_top:.2f} "
        f"L {x_right:.2f} {y_top_bot:.2f} "
        f"L {x_stem_r:.2f} {y_top_bot:.2f} "
        f"L {x_stem_r:.2f} {y_bar_t:.2f} "
        f"L {p_e_tl[0]:.2f} {p_e_tl[1]:.2f} "
        f"A {R_out:.2f} {R_out:.2f} 0 0 1 {p_e_top[0]:.2f} {p_e_top[1]:.2f} "
        f"A {R_out:.2f} {R_out:.2f} 0 0 1 {p_e_rmid[0]:.2f} {p_e_rmid[1]:.2f} "
        f"L {p_e_rbot[0]:.2f} {p_e_rbot[1]:.2f} "
        f"L {p_in_bl[0]:.2f} {p_in_bl[1]:.2f} "
        f"A {R_in:.2f} {R_in:.2f} 0 0 0 {p_cut_in[0]:.2f} {p_cut_in[1]:.2f} "
        f"L {p_cut_out[0]:.2f} {p_cut_out[1]:.2f} "
        f"A {R_out:.2f} {R_out:.2f} 0 0 1 {p_e_bl[0]:.2f} {p_e_bl[1]:.2f} "
        f"L {x_stem_r:.2f} {y_bar_b:.2f} "
        f"L {x_stem_r:.2f} {y_bot:.2f} "
        f"L {x_left:.2f} {y_bot:.2f} Z"
    )
    hole = (
        f"M {p_in_tr[0]:.2f} {p_in_tr[1]:.2f} "
        f"A {R_in:.2f} {R_in:.2f} 0 0 0 {p_in_tl[0]:.2f} {p_in_tl[1]:.2f} "
        f"L {p_in_tr[0]:.2f} {p_in_tr[1]:.2f} Z"
    )
    return outer + " " + hole, (x_left, x_right, y_bot, y_bar_b)


def digit_2_path(cx, cy, color=ACTIVE, h=64.0, sw=11.0):
    """Crisp geometric CAD '2' with a balanced circular arch."""
    w = h * 0.64
    x0 = cx - w / 2.0
    x1 = cx + w / 2.0
    y0 = cy - h / 2.0 + sw / 2.0
    y1 = cy + h / 2.0 - sw / 2.0
    r = w / 2.0
    ay = y0 + r * 0.88
    return (
        f'<path d="M {x0 + 1:.2f} {ay - 2:.2f} '
        f'C {x0 + 1:.2f} {y0 - 3:.2f}, {x1:.2f} {y0 - 3:.2f}, {x1:.2f} {ay:.2f} '
        f'C {x1:.2f} {ay + r*0.72:.2f}, {x0 + w*0.25:.2f} {y1 - h*0.22:.2f}, {x0:.2f} {y1:.2f} '
        f'L {x1 + 2:.2f} {y1:.2f}" '
        f'fill="none" stroke="{color}" stroke-width="{sw:.1f}" '
        f'stroke-linecap="butt" stroke-linejoin="miter"/>'
    )


def diameter_3_paths(x_start, y_baseline, color=ACTIVE, h=64.0, sw=10.5):
    """Crisp geometric CAD 'Ø3' with clean engineering proportions."""
    oy = y_baseline - h / 2.0
    r_o = h * 0.35
    ox = x_start + r_o + 4.0
    sdx = r_o * 1.24 * math.cos(math.radians(52))
    sdy = r_o * 1.24 * math.sin(math.radians(52))
    phi_svg = (
        f'<circle cx="{ox:.2f}" cy="{oy:.2f}" r="{r_o:.2f}" fill="none" '
        f'stroke="{color}" stroke-width="{sw:.1f}"/>\n'
        f'    <line x1="{ox - sdx:.2f}" y1="{oy + sdy:.2f}" x2="{ox + sdx:.2f}" '
        f'y2="{oy - sdy:.2f}" stroke="{color}" stroke-width="{sw*0.86:.1f}" '
        f'stroke-linecap="butt"/>'
    )
    w3 = h * 0.56
    x3_l = ox + r_o + 18.0
    x3_r = x3_l + w3
    y_t = y_baseline - h + sw / 2.0
    y_m = oy - 1.0
    y_b = y_baseline - sw / 2.0
    three_svg = (
        f'<path d="M {x3_l + 2:.2f} {y_t + h*0.18:.2f} '
        f'C {x3_l + 4:.2f} {y_t - 2:.2f}, {x3_r - 1:.2f} {y_t - 2:.2f}, {x3_r - 1:.2f} {y_t + h*0.21:.2f} '
        f'C {x3_r - 1:.2f} {y_m - 1:.2f}, {x3_l + w3*0.56:.2f} {y_m:.2f}, {x3_l + w3*0.36:.2f} {y_m:.2f} '
        f'L {x3_l + w3*0.46:.2f} {y_m:.2f} '
        f'C {x3_r + 1:.2f} {y_m:.2f}, {x3_r + 1:.2f} {y_m + h*0.12:.2f}, {x3_r + 1:.2f} {y_b - h*0.22:.2f} '
        f'C {x3_r + 1:.2f} {y_b + 2:.2f}, {x3_l + 2:.2f} {y_b + 2:.2f}, {x3_l:.2f} {y_b - h*0.18:.2f}" '
        f'fill="none" stroke="{color}" stroke-width="{sw:.1f}" '
        f'stroke-linecap="butt" stroke-linejoin="miter"/>'
    )
    return phi_svg + "\n    " + three_svg, x3_r + 4.0


def dimensions_svg(
    x_left,
    x_right,
    y_bot,
    y_bar_b,
    r_steel_outer,
    cx=500.0,
    cy=500.0,
    ids="",
    color_in=ACTIVE,
    color_out=ACTIVE,
):
    """CAD callouts: horizontal '2' under Fe and upper-right Ø3 leader."""
    y_dim = 714.0
    y_wit_l_start = y_bot + 14.0
    y_wit_r_start = y_bar_b + 14.0
    y_wit_end = 742.0
    gap_half = 42.0
    ah_len = 26.0
    ah_half = 12.0
    sw_line = 7.0

    dim2 = f"""  <g id="dimension-2{ids}">
    <line x1="{x_left:.2f}" y1="{y_wit_l_start:.2f}" x2="{x_left:.2f}" y2="{y_wit_end:.2f}" stroke="{color_in}" stroke-width="{sw_line:.1f}"/>
    <line x1="{x_right:.2f}" y1="{y_wit_r_start:.2f}" x2="{x_right:.2f}" y2="{y_wit_end:.2f}" stroke="{color_in}" stroke-width="{sw_line:.1f}"/>
    <line x1="{x_left + ah_len - 2:.2f}" y1="{y_dim:.2f}" x2="{cx - gap_half:.2f}" y2="{y_dim:.2f}" stroke="{color_in}" stroke-width="{sw_line:.1f}"/>
    <line x1="{cx + gap_half:.2f}" y1="{y_dim:.2f}" x2="{x_right - ah_len + 2:.2f}" y2="{y_dim:.2f}" stroke="{color_in}" stroke-width="{sw_line:.1f}"/>
    <polygon points="{x_left + 2:.2f},{y_dim:.2f} {x_left + ah_len + 2:.2f},{y_dim - ah_half:.2f} {x_left + ah_len + 2:.2f},{y_dim + ah_half:.2f}" fill="{color_in}"/>
    <polygon points="{x_right - 2:.2f},{y_dim:.2f} {x_right - ah_len - 2:.2f},{y_dim - ah_half:.2f} {x_right - ah_len - 2:.2f},{y_dim + ah_half:.2f}" fill="{color_in}"/>
    {digit_2_path(cx, y_dim, color=color_in, h=62.0, sw=10.5)}
  </g>"""

    ang = math.radians(-45.0)
    tip_x = cx + (r_steel_outer + 2.0) * math.cos(ang)
    tip_y = cy + (r_steel_outer + 2.0) * math.sin(ang)
    r_elbow = 456.0
    elbow_x = cx + r_elbow * math.cos(ang)
    elbow_y = cy + r_elbow * math.sin(ang)
    ux, uy = math.cos(ang), math.sin(ang)
    px, py = -uy, ux
    base_x = tip_x + 28.0 * ux
    base_y = tip_y + 28.0 * uy
    a1x, a1y = base_x + 13.0 * px, base_y + 13.0 * py
    a2x, a2y = base_x - 13.0 * px, base_y - 13.0 * py

    phi3_paths, shelf_end_x = diameter_3_paths(
        elbow_x + 6.0, elbow_y - 14.0, color=color_out, h=64.0, sw=10.0
    )
    shelf_end_x = min(960.0, max(shelf_end_x + 6.0, elbow_x + 124.0))

    dim3 = f"""  <g id="dimension-phi3{ids}">
    <polyline points="{base_x - 4*ux:.2f},{base_y - 4*uy:.2f} {elbow_x:.2f},{elbow_y:.2f} {shelf_end_x:.2f},{elbow_y:.2f}" fill="none" stroke="{color_out}" stroke-width="{sw_line:.1f}" stroke-linejoin="miter"/>
    <polygon points="{tip_x:.2f},{tip_y:.2f} {a1x:.2f},{a1y:.2f} {a2x:.2f},{a2y:.2f}" fill="{color_out}"/>
    {phi3_paths}
  </g>"""
    return dim2 + "\n" + dim3


GEAR_OUTER_D = gear_svg_path(CX, CY, N_TEETH, R_ROOT, R_TIP, HB_DEG, HT_DEG)
GEAR_INNER_D = gear_svg_path(
    CX, CY, N_TEETH, R_ROOT - 6.5, R_TIP - 9.0, HB_DEG - 1.25, HT_DEG - 1.05
)
FACETS_SVG = gear_bevel_facets(CX, CY, N_TEETH, R_ROOT, R_TIP, HB_DEG, HT_DEG, bevel=9.0)
FE_D, (FE_XL, FE_XR, FE_YB, FE_YBB) = fe_ligature_path()


# ---------------------------------------------------------------------------
# SVG building blocks
# ---------------------------------------------------------------------------

SHADED_DEF_CONTENT = """    <!-- Forged copper bevel rim gradient -->
    <linearGradient id="copperBevelRim" x1="15%" y1="15%" x2="85%" y2="85%">
      <stop offset="0%" stop-color="#EA9B6E"/>
      <stop offset="48%" stop-color="#C8683A"/>
      <stop offset="100%" stop-color="#7A3617"/>
    </linearGradient>
    <!-- Matte forged copper face (top-left key light) -->
    <linearGradient id="copperFace" x1="15%" y1="10%" x2="85%" y2="90%">
      <stop offset="0%" stop-color="#DA7C4D"/>
      <stop offset="52%" stop-color="#C8683A"/>
      <stop offset="100%" stop-color="#A64F27"/>
    </linearGradient>
    <!-- Gunmetal steel ring gradient -->
    <linearGradient id="steelRing" x1="18%" y1="12%" x2="82%" y2="88%">
      <stop offset="0%" stop-color="#8B96A4"/>
      <stop offset="48%" stop-color="#5E6875"/>
      <stop offset="100%" stop-color="#3C444F"/>
    </linearGradient>
    <!-- Recessed inner rim highlight -->
    <linearGradient id="innerRim" x1="18%" y1="12%" x2="82%" y2="88%">
      <stop offset="0%" stop-color="#272E38"/>
      <stop offset="50%" stop-color="#4A5462"/>
      <stop offset="100%" stop-color="#8E9AA8"/>
    </linearGradient>
    <!-- Matte dark slate disc -->
    <radialGradient id="slateDisc" cx="36%" cy="32%" r="72%">
      <stop offset="0%" stop-color="#2D3541"/>
      <stop offset="55%" stop-color="#1F252F"/>
      <stop offset="100%" stop-color="#151920"/>
    </radialGradient>
    <!-- Satin cool-grey Fe face -->
    <linearGradient id="feFace" x1="20%" y1="10%" x2="80%" y2="90%">
      <stop offset="0%" stop-color="#E6ECF3"/>
      <stop offset="55%" stop-color="#D2DAE3"/>
      <stop offset="100%" stop-color="#B7C2CF"/>
    </linearGradient>
    <!-- SVG 1.1 drop shadows (works in browsers and Inkscape) -->
    <filter id="feShadow" x="-10%" y="-10%" width="125%" height="125%" color-interpolation-filters="sRGB">
      <feGaussianBlur in="SourceAlpha" stdDeviation="6" result="blur"/>
      <feOffset in="blur" dx="4" dy="7" result="offsetBlur"/>
      <feFlood flood-color="#090C10" flood-opacity="0.65" result="shadowColor"/>
      <feComposite in="shadowColor" in2="offsetBlur" operator="in" result="shadow"/>
      <feMerge>
        <feMergeNode in="shadow"/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>
    <filter id="gearShadow" x="-8%" y="-8%" width="120%" height="120%" color-interpolation-filters="sRGB">
      <feGaussianBlur in="SourceAlpha" stdDeviation="12" result="blur"/>
      <feOffset in="blur" dx="0" dy="10" result="offsetBlur"/>
      <feFlood flood-color="#05070A" flood-opacity="0.50" result="shadowColor"/>
      <feComposite in="shadowColor" in2="offsetBlur" operator="in" result="shadow"/>
      <feMerge>
        <feMergeNode in="shadow"/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>"""

CANVAS_DEF_CONTENT = """    <linearGradient id="canvasVoid" x1="0%" y1="0%" x2="0%" y2="100%">
      <stop offset="0%" stop-color="#0F1218"/>
      <stop offset="100%" stop-color="#161B22"/>
    </linearGradient>"""

APP_ICON_DEF_CONTENT = """    <linearGradient id="appTile" x1="12%" y1="0%" x2="88%" y2="100%">
      <stop offset="0%" stop-color="#1F252F"/>
      <stop offset="52%" stop-color="#161B22"/>
      <stop offset="100%" stop-color="#0F1218"/>
    </linearGradient>
    <radialGradient id="appGlow" cx="34%" cy="24%" r="78%">
      <stop offset="0%" stop-color="#38BDF8" stop-opacity="0.10"/>
      <stop offset="60%" stop-color="#38BDF8" stop-opacity="0"/>
    </radialGradient>"""


def defs_block(*contents: str) -> str:
    inner = "\n".join(c for c in contents if c)
    return f"  <defs>\n{inner}\n  </defs>"


def grid_lines_block(width: float, height: float, step: int = 50) -> str:
    lines = []
    for g in range(step, int(width), step):
        op = "0.14" if g % 100 == 0 else "0.06"
        lines.append(
            f'<line x1="{g}" y1="0" x2="{g}" y2="{height:g}" '
            f'stroke="#94A3B8" stroke-opacity="{op}" stroke-width="1"/>'
        )
    for g in range(step, int(height), step):
        op = "0.14" if g % 100 == 0 else "0.06"
        lines.append(
            f'<line x1="0" y1="{g}" x2="{width:g}" y2="{g}" '
            f'stroke="#94A3B8" stroke-opacity="{op}" stroke-width="1"/>'
        )
    return "\n    ".join(lines)


def shaded_emblem_body(
    ids: str = "",
    with_dims: bool = True,
    color_in: str = ACTIVE,
    color_out: str = ACTIVE,
) -> str:
    if not with_dims:
        dims = ""
    else:
        dims = "\n" + dimensions_svg(
            FE_XL,
            FE_XR,
            FE_YB,
            FE_YBB,
            R_STEEL_OUT,
            CX,
            CY,
            ids=ids,
            color_in=color_in,
            color_out=color_out,
        )
    return f"""  <!-- 12-tooth chamfered forged-copper gear -->
  <g id="{ids}gear" filter="url(#gearShadow)">
    <path d="{GEAR_OUTER_D}" fill="url(#copperBevelRim)"/>
    {FACETS_SVG}
    <path d="{GEAR_INNER_D}" fill="url(#copperFace)"/>
    <circle cx="500" cy="500" r="{R_STEEL_OUT + 10:.1f}" fill="#14181F" fill-opacity="0.42"/>
  </g>

  <!-- Beveled gunmetal steel ring -->
  <g id="{ids}steel-ring">
    <circle cx="500" cy="500" r="{R_STEEL_OUT:.1f}" fill="url(#steelRing)" stroke="#D6E0F0" stroke-opacity="0.28" stroke-width="2.5"/>
    <circle cx="500" cy="500" r="{R_DISC + 12:.1f}" fill="none" stroke="url(#innerRim)" stroke-width="7"/>
    <circle cx="500" cy="500" r="{R_DISC:.1f}" fill="url(#slateDisc)" stroke="#0D1016" stroke-width="4"/>
  </g>

  <!-- Raised Fe ligature -->
  <g id="{ids}fe-ligature" filter="url(#feShadow)">
    <path d="{FE_D}" fill-rule="evenodd" fill="url(#feFace)" stroke="#F4F7FB" stroke-opacity="0.55" stroke-width="3" stroke-linejoin="miter"/>
  </g>{dims}"""


def solid_icon_body(ids: str = "") -> str:
    return f"""  <!-- 12-tooth forged copper gear -->
  <path d="{GEAR_OUTER_D}" fill="{COPPER}"/>
  <!-- Structural steel ring -->
  <circle cx="500" cy="500" r="{R_STEEL_OUT:.1f}" fill="{STEEL}"/>
  <!-- Dark slate canvas disc -->
  <circle cx="500" cy="500" r="{R_DISC:.1f}" fill="{SLATE}"/>
  <!-- Optically centered Fe ligature -->
  <g transform="translate(0, 32)">
    <path d="{FE_D}" fill-rule="evenodd" fill="{FG}"/>
  </g>"""


def circle_ccw_path(cx: float, cy: float, r: float) -> str:
    """Counter-clockwise circle path for clean even-odd punching."""
    return (
        f"M {cx + r:.2f} {cy:.2f} "
        f"A {r:.2f} {r:.2f} 0 1 0 {cx - r:.2f} {cy:.2f} "
        f"A {r:.2f} {r:.2f} 0 1 0 {cx + r:.2f} {cy:.2f} Z"
    )


MONO_GEAR_RING_D = GEAR_OUTER_D + " " + circle_ccw_path(CX, CY, 322.0)


def mono_emblem_body() -> str:
    """Single-ink mark: punched gear ring and optically centered Fe ligature."""
    return f"""  <!-- Single-ink mark: punched gear ring plus optically centered Fe ligature -->
  <path d="{MONO_GEAR_RING_D}" fill="currentColor" fill-rule="evenodd"/>
  <path d="{FE_D}" fill="currentColor" fill-rule="evenodd" transform="translate(0, 32)"/>"""


# Wordmark layout (canonical 1550 x 480 lockup) -----------------------------

WM_VIEW_W = WORDMARK_VIEW_W
WM_VIEW_H = WORDMARK_VIEW_H
WM_EMBLEM_SCALE = 0.44
WM_EMBLEM_TX = 20.0
WM_EMBLEM_TY = 20.0
WM_DARK_FERRO = "#D8DBE0"
WM_DARK_CAD = "#38BDF8"
WM_LIGHT_FERRO = "#0F1218"
WM_LIGHT_CAD = "#0284C7"


def wordmark_lockup_markup(mode: str = "dark", ids: str = "") -> str:
    """Inner markup of the horizontal lockup (no defs/background)."""
    if mode == "mono":
        return f"""    <g id="{ids}emblem" transform="translate({WM_EMBLEM_TX:.1f}, {WM_EMBLEM_TY:.1f}) scale({WM_EMBLEM_SCALE})">
{mono_emblem_body()}
    </g>
    <g id="{ids}wordmark">
      <path id="{ids}wordmark-ferro" d="{WORDMARK_FERRO_PATH}" fill="currentColor"/>
      <path id="{ids}wordmark-cad" d="{WORDMARK_CAD_PATH}" fill="currentColor" opacity="0.72"/>
    </g>"""
    if mode == "light":
        ferro_col = WM_LIGHT_FERRO
        cad_col = WM_LIGHT_CAD
        color_out = WM_LIGHT_CAD
    else:
        ferro_col = WM_DARK_FERRO
        cad_col = WM_DARK_CAD
        color_out = ACTIVE
    return f"""    <g id="{ids}emblem" transform="translate({WM_EMBLEM_TX:.1f}, {WM_EMBLEM_TY:.1f}) scale({WM_EMBLEM_SCALE})">
{shaded_emblem_body(ids=ids, color_in=ACTIVE, color_out=color_out)}
    </g>
    <g id="{ids}wordmark">
      <path id="{ids}wordmark-ferro" d="{WORDMARK_FERRO_PATH}" fill="{ferro_col}"/>
      <path id="{ids}wordmark-cad" d="{WORDMARK_CAD_PATH}" fill="{cad_col}"/>
    </g>"""


# ---------------------------------------------------------------------------
# SVG files
# ---------------------------------------------------------------------------


def logo_svg(dark: bool = False) -> str:
    defs = defs_block(CANVAS_DEF_CONTENT, SHADED_DEF_CONTENT) if dark else defs_block(SHADED_DEF_CONTENT)
    if dark:
        backdrop = f"""  <!-- FerroCAD canvas void gradient + viewport grid -->
  <rect width="1000" height="1000" fill="url(#canvasVoid)"/>
  <g id="viewport-grid">
    {grid_lines_block(1000, 1000)}
  </g>

"""
        aria = "FerroCAD logo on the dark viewport grid"
    else:
        backdrop = ""
        aria = "FerroCAD logo"
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000" width="1000" height="1000" role="img" aria-label="{aria}">
{defs}

{backdrop}{shaded_emblem_body()}
</svg>
"""


def icon_svg() -> str:
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000" width="1000" height="1000" role="img" aria-label="FerroCAD icon">
{solid_icon_body()}
</svg>
"""


def mono_svg(color: str, aria: str) -> str:
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000" width="1000" height="1000" color="{color}" role="img" aria-label="{aria}">
{mono_emblem_body()}
</svg>
"""


def wordmark_svg(
    mode: str = "dark",
    dark_bg: bool = False,
    color_attr: str | None = None,
    aria: str = "FerroCAD horizontal logo lockup",
) -> str:
    defs_parts = []
    if dark_bg:
        defs_parts.append(CANVAS_DEF_CONTENT)
    if mode != "mono":
        defs_parts.append(SHADED_DEF_CONTENT)
    defs = defs_block(*defs_parts) if defs_parts else ""
    backdrop = ""
    if dark_bg:
        backdrop = f"""  <rect width="{WM_VIEW_W:g}" height="{WM_VIEW_H:g}" fill="url(#canvasVoid)"/>
  <g id="viewport-grid">
    {grid_lines_block(WM_VIEW_W, WM_VIEW_H)}
  </g>

"""
    color = f' color="{color_attr}"' if color_attr else ""
    markup = wordmark_lockup_markup(mode)
    defs_line = f"\n{defs}\n" if defs else "\n"
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WM_VIEW_W:g} {WM_VIEW_H:g}" width="{WM_VIEW_W:g}" height="{WM_VIEW_H:g}"{color} role="img" aria-label="{aria}">{defs_line}
{backdrop}{markup}
</svg>
"""


def app_icon_svg(
    rounded: bool = True,
    width: int = 1024,
    height: int = 1024,
    emblem_scale: float = 0.82,
) -> str:
    offset = (1024.0 - 1000.0 * emblem_scale) / 2.0
    if rounded:
        tile = (
            '<rect x="32" y="32" width="960" height="960" rx="224" fill="url(#appTile)"/>\n'
            '  <rect x="32" y="32" width="960" height="960" rx="224" fill="url(#appGlow)" '
            'stroke="#D6E0F0" stroke-opacity="0.12" stroke-width="4"/>'
        )
    else:
        tile = (
            '<rect width="1024" height="1024" fill="url(#appTile)"/>\n'
            '  <rect width="1024" height="1024" fill="url(#appGlow)"/>'
        )
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="{width}" height="{height}" role="img" aria-label="FerroCAD app icon">
{defs_block(APP_ICON_DEF_CONTENT)}
  {tile}
  <g transform="translate({offset:.1f} {offset:.1f}) scale({emblem_scale:g})">
{solid_icon_body()}
  </g>
</svg>
"""


def social_card_svg() -> str:
    scale = 0.62
    tx = (1200.0 - WM_VIEW_W * scale) / 2.0
    ty = 110.0
    markup = wordmark_lockup_markup("dark")
    xmin, ymin, xmax, ymax = TAGLINE_BOUNDS
    tag_width = xmax - xmin
    tag_x = (1200.0 - tag_width) / 2.0 - xmin
    tag_center_y = 470.0
    tag_y = tag_center_y - (ymin + ymax) / 2.0
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 630" width="1200" height="630" role="img" aria-label="FerroCAD social card">
{defs_block(CANVAS_DEF_CONTENT, SHADED_DEF_CONTENT)}
  <rect width="1200" height="630" fill="url(#canvasVoid)"/>
  <g id="viewport-grid">
    {grid_lines_block(1200, 630)}
  </g>
  <g transform="translate({tx:.2f} {ty:.2f}) scale({scale:g})">
{markup}
  </g>
  <rect x="552" y="424" width="96" height="4" rx="2" fill="{ACTIVE}" fill-opacity="0.9"/>
  <path transform="translate({tag_x:.2f} {tag_y:.2f})" d="{TAGLINE_PATH}" fill="#94A3B8"/>
</svg>
"""


def preview_svg() -> str:
    dark_h = 1160
    light_y = dark_h
    light_h = 760
    total_h = dark_h + light_h

    def scaled_logo(x, y, scale, ids, dark_tile=False):
        if dark_tile:
            return f"""    <g transform="translate({x} {y}) scale({scale})">
      <rect width="1000" height="1000" fill="url(#canvasVoid)"/>
      <g>
        {grid_lines_block(1000, 1000)}
      </g>
{shaded_emblem_body(ids=ids)}
    </g>"""
        return f"""    <g transform="translate({x} {y}) scale({scale})">
{shaded_emblem_body(ids=ids)}
    </g>"""

    return f"""<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 {total_h}" width="1600" height="{total_h}" role="img" aria-label="FerroCAD logo pack preview">
{defs_block(CANVAS_DEF_CONTENT, SHADED_DEF_CONTENT, APP_ICON_DEF_CONTENT)}
  <rect width="1600" height="{dark_h}" fill="url(#canvasVoid)"/>
  <g id="preview-grid">
    {grid_lines_block(1600, dark_h)}
  </g>
  <!-- Primary logo, dark viewport logo, flat icon -->
{scaled_logo(80, 80, 0.44, "p-")}
{scaled_logo(560, 80, 0.44, "d-", dark_tile=True)}
    <g transform="translate(1040 80) scale(0.44)">
{solid_icon_body()}
    </g>
  <!-- Dark-surface wordmark lockup -->
    <g transform="translate(80 600) scale(0.929032)">
{wordmark_lockup_markup("dark", ids="pv-dark-")}
    </g>
  <!-- Light panel: light lockup, mono lockup, mono mark, app icon -->
  <rect y="{light_y}" width="1600" height="{light_h}" fill="#F4F6F8"/>
    <g transform="translate(80 1180) scale(0.85)">
{wordmark_lockup_markup("light", ids="pv-light-")}
    </g>
    <g transform="translate(80 1600) scale(0.60)">
{wordmark_lockup_markup("mono", ids="pv-mono-")}
    </g>
    <g transform="translate(1070 1620) scale(0.24)" color="#161B22">
{mono_emblem_body()}
    </g>
    <g transform="translate(1320 1600) scale(0.25)">
      <rect x="32" y="32" width="960" height="960" rx="224" fill="url(#appTile)"/>
      <rect x="32" y="32" width="960" height="960" rx="224" fill="url(#appGlow)" stroke="#D6E0F0" stroke-opacity="0.12" stroke-width="4"/>
      <g transform="translate(102 102) scale(0.82)">
{solid_icon_body()}
      </g>
    </g>
</svg>
"""


# ---------------------------------------------------------------------------
# Rasterisation
# ---------------------------------------------------------------------------


def find_renderer() -> str | None:
    for name in ("inkscape", "rsvg-convert", "magick", "convert"):
        if shutil.which(name):
            return name
    return None


def render_png(svg_path: Path, png_path: Path, width: int, height: int, renderer: str):
    png_path.parent.mkdir(parents=True, exist_ok=True)
    if renderer == "inkscape":
        cmd = [
            "inkscape",
            str(svg_path),
            "--export-type=png",
            f"--export-filename={png_path}",
            f"--export-width={width}",
            f"--export-height={height}",
            "--export-background-opacity=0",
        ]
    elif renderer == "rsvg-convert":
        cmd = [
            "rsvg-convert",
            "-w",
            str(width),
            "-h",
            str(height),
            "-o",
            str(png_path),
            str(svg_path),
        ]
    else:
        cmd = [
            renderer,
            "-background",
            "none",
            "-density",
            "192",
            str(svg_path),
            "-resize",
            f"{width}x{height}!",
            str(png_path),
        ]
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if not png_path.exists() or png_path.stat().st_size == 0:
        raise RuntimeError(f"renderer produced no output for {svg_path}")


def make_ico(png_sizes: list[Path], out_path: Path):
    try:
        from PIL import Image
    except ImportError as exc:  # pragma: no cover - depends on host tooling
        raise RuntimeError("Pillow is required to build favicon.ico") from exc
    # Pillow's ICO writer resamples from the largest source image.
    largest = max(png_sizes, key=lambda p: Image.open(p).size[0])
    image = Image.open(largest).convert("RGBA")
    sizes = sorted({Image.open(p).size[0] for p in png_sizes})
    image.save(out_path, format="ICO", sizes=[(s, s) for s in sizes])


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------


def write_svgs() -> None:
    SVG_DIR.mkdir(parents=True, exist_ok=True)
    WEB_DIR.mkdir(parents=True, exist_ok=True)
    PREVIEW_DIR.mkdir(parents=True, exist_ok=True)

    files = {
        SVG_DIR / "ferrocad-logo.svg": logo_svg(dark=False),
        SVG_DIR / "ferrocad-logo-dark.svg": logo_svg(dark=True),
        SVG_DIR / "ferrocad-icon.svg": icon_svg(),
        SVG_DIR / "ferrocad-mono.svg": mono_svg(
            "#161B22", "FerroCAD monochrome mark"
        ),
        SVG_DIR / "ferrocad-mono-white.svg": mono_svg(
            "#FFFFFF", "FerroCAD monochrome mark on dark"
        ),
        SVG_DIR / "ferrocad-wordmark-dark.svg": wordmark_svg(
            "dark", aria="FerroCAD horizontal logo lockup (dark background)"
        ),
        SVG_DIR / "ferrocad-wordmark-light.svg": wordmark_svg(
            "light", aria="FerroCAD horizontal logo lockup (light background)"
        ),
        SVG_DIR / "ferrocad-wordmark-viewport.svg": wordmark_svg(
            "dark",
            dark_bg=True,
            aria="FerroCAD wordmark on the dark viewport grid",
        ),
        SVG_DIR / "ferrocad-mono-wordmark.svg": wordmark_svg(
            "mono",
            color_attr="#161B22",
            aria="FerroCAD monochrome horizontal lockup",
        ),
        SVG_DIR / "ferrocad-app-icon.svg": app_icon_svg(rounded=True),
        WEB_DIR / "favicon.svg": app_icon_svg(rounded=True, width=64, height=64),
        SVG_DIR / "og-image.svg": social_card_svg(),
        PREVIEW_DIR / "logo-pack-sheet.svg": preview_svg(),
    }
    for path, content in files.items():
        path.write_text(content, encoding="utf-8")
        print(f"  svg  {path.relative_to(ROOT)}  ({len(content.encode())} B)")

    manifest = {
        "name": "FerroCAD",
        "short_name": "FerroCAD",
        "description": "Parametric 3D CAD, built in Rust.",
        "start_url": "/",
        "display": "standalone",
        "background_color": "#0F1218",
        "theme_color": "#0F1218",
        "icons": [
            {"src": "/favicon.svg", "sizes": "any", "type": "image/svg+xml"},
            {
                "src": "/android-chrome-192x192.png",
                "sizes": "192x192",
                "type": "image/png",
            },
            {
                "src": "/android-chrome-512x512.png",
                "sizes": "512x512",
                "type": "image/png",
            },
            {
                "src": "/apple-touch-icon.png",
                "sizes": "180x180",
                "type": "image/png",
            },
        ],
    }
    (WEB_DIR / "site.webmanifest").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )
    print(f"  web  {WEB_DIR.relative_to(ROOT)}/site.webmanifest")


def write_rasters() -> None:
    renderer = find_renderer()
    if renderer is None:
        print(
            "no SVG rasteriser found (install inkscape, librsvg or ImageMagick); "
            "SVG sources were written, skipping PNG/ICO exports",
            file=sys.stderr,
        )
        return
    print(f"  rasterising with {renderer}")

    def render(svg_name: str, out_name: str, width: int, height: int):
        render_png(
            SVG_DIR / svg_name if (SVG_DIR / svg_name).exists() else ROOT / svg_name,
            PNG_DIR / out_name,
            width,
            height,
            renderer,
        )
        print(f"  png  png/{out_name} ({width}x{height})")

    # Primary / dark logo (square).
    for size in (128, 256, 512, 1024):
        render("ferrocad-logo.svg", f"ferrocad-logo-{size}.png", size, size)
    for size in (128, 256, 512, 1024):
        render("ferrocad-logo-dark.svg", f"ferrocad-logo-dark-{size}.png", size, size)

    # Flat icon, transparent.
    for size in (16, 32, 48, 64, 128, 256, 512, 1024):
        render("ferrocad-icon.svg", f"ferrocad-icon-{size}.png", size, size)

    # Monochrome exports on transparency.
    for name, svg_name in (
        ("ferrocad-mono-black-512.png", "ferrocad-mono.svg"),
        ("ferrocad-mono-white-512.png", "ferrocad-mono-white.svg"),
    ):
        render(svg_name, name, 512, 512)

    # App icon tile.
    for size in (16, 32, 48, 64, 128, 256, 512, 1024):
        render("ferrocad-app-icon.svg", f"ferrocad-app-icon-{size}.png", size, size)

    # Wordmark lockups.
    for out_name, svg_name in (
        ("ferrocad-wordmark-dark-1550.png", "ferrocad-wordmark-dark.svg"),
        ("ferrocad-wordmark-light-1550.png", "ferrocad-wordmark-light.svg"),
        ("ferrocad-wordmark-viewport-1550.png", "ferrocad-wordmark-viewport.svg"),
        ("ferrocad-mono-wordmark-1550.png", "ferrocad-mono-wordmark.svg"),
    ):
        render(svg_name, out_name, int(WM_VIEW_W), int(WM_VIEW_H))

    # Social card.
    render("og-image.svg", "og-image-1200x630.png", 1200, 630)

    # Preview sheet.
    preview_png = PREVIEW_DIR / "logo-pack-sheet.png"
    render_png(PREVIEW_DIR / "logo-pack-sheet.svg", preview_png, 1600, 1920, renderer)
    print("  png  preview/logo-pack-sheet.png (1600x1920)")

    # Web icons + favicon.ico.
    web_jobs = [
        ("ferrocad-app-icon.svg", "favicon-16x16.png", 16, 16),
        ("ferrocad-app-icon.svg", "favicon-32x32.png", 32, 32),
        ("ferrocad-app-icon.svg", "favicon-48x48.png", 48, 48),
        ("ferrocad-app-icon.svg", "android-chrome-192x192.png", 192, 192),
        ("ferrocad-app-icon.svg", "android-chrome-512x512.png", 512, 512),
    ]
    for svg_name, out_name, width, height in web_jobs:
        render_png(SVG_DIR / svg_name, WEB_DIR / out_name, width, height, renderer)
        print(f"  png  web/{out_name} ({width}x{height})")

    # Full-bleed apple touch icon (iOS applies its own mask).
    with tempfile.TemporaryDirectory() as tmp:
        tmp_svg = Path(tmp) / "apple-touch-icon.svg"
        tmp_svg.write_text(
            app_icon_svg(rounded=False, width=180, height=180, emblem_scale=0.78),
            encoding="utf-8",
        )
        render_png(tmp_svg, WEB_DIR / "apple-touch-icon.png", 180, 180, renderer)
    print("  png  web/apple-touch-icon.png (180x180, full-bleed)")

    # favicon.ico from the rendered PNG sizes.
    ico_sources = [
        PNG_DIR / f"ferrocad-app-icon-{s}.png" for s in (16, 32, 48)
    ]
    make_ico(ico_sources, WEB_DIR / "favicon.ico")
    print("  ico  web/favicon.ico (16, 32, 48)")

    # Sanity-check the raster sizes.
    try:
        from PIL import Image

        for name in (
            "ferrocad-logo-1024.png",
            "ferrocad-logo-dark-1024.png",
            "ferrocad-icon-1024.png",
            "ferrocad-wordmark-dark-1550.png",
            "og-image-1200x630.png",
        ):
            path = PNG_DIR / name
            if path.exists():
                with Image.open(path) as im:
                    if im.width == 0 or im.height == 0:
                        raise RuntimeError(f"empty raster {name}")
    except ImportError:  # pragma: no cover
        pass


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate the FerroCAD logo pack")
    parser.add_argument(
        "--svg-only", action="store_true", help="write vector sources only"
    )
    args = parser.parse_args()

    print("FerroCAD logo pack")
    write_svgs()
    if not args.svg_only:
        write_rasters()
    print("done")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
