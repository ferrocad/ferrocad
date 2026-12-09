#!/usr/bin/env python3
"""Capture highlighted screenshots of the app's UI controls.

Each figure is a pair:

* a full window capture with the control marked by a cyan box and a label;
* a clean close-up cropped around the same control, scaled 2×.

Two sources feed the table:

* **web** — `ferrocad_web_gpui` in headless Chrome. The page's query harness drives
  the shell; this needs no display server and supplies the Web tab of every figure.
* **xephyr** — the Parametric app inside a private Xephyr server. Synthetic X input
  is local to that server; this supplies the Desktop tab, where the transform gizmo
  and the Part manipulators (Extrude and Fillet) are drawn.

The images are manual artefacts for the user docs. They are deliberately not in
`docs/user/images/manifest.json`: the app's window manager, GPU and font stack make
them non-deterministic, and `tools/userdocs.py --check` only pins the generated
viewport images.

Usage::

    python3 tools/ui_shots.py                    # every section (default: all)
    python3 tools/ui_shots.py --section move-desktop
    python3 tools/ui_shots.py --section wheel-menu
    python3 tools/ui_shots.py --section move-web rotate-web
    python3 tools/ui_shots.py --out-dir docs/user/images
    python3 tools/ui_shots.py --settings ~/.config/ferrocad/parameters.json

Both sources receive the same whole settings file (the desktop's `parameters.json`
by default), so the Web and Desktop tabs cannot disagree on the grid, axis or gizmo
values.
"""

from __future__ import annotations

import argparse
import base64
import fnmatch
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import screenshot as shot

REPO = Path(__file__).resolve().parents[1]
WEB_DIR = REPO / "crates" / "ferrocad_web_gpui" / "www"
DEFAULT_APP = REPO / "target" / "debug" / "ferrocad_parametric"
DEFAULT_WINDOW = (1600, 1000)
DEFAULT_SCREEN = (1800, 1200)

#: The file the desktop writes its ``Inspect_Dump`` report to while capturing.
#:
#: The shell publishes the report on every render when ``FERROCAD_INSPECT_OUT`` is
#: set; `desktop_capture_config` points it at this name under the throwaway
#: workspace. The report gives the pixel rectangles of the loadout slots and create
#: pills (``chrome``) and the projected origins/rects/strokes of the gizmo and
#: manipulator handles (``handles``), all in window logical pixels with a top-left
#: origin, so a capture resolves a control instead of guessing it from a screenshot.
INSPECT_FILE = "inspect.json"

#: One entry per figure.
#:
#: The two sources load the same workbenches: the Web from the fetched
#: `www/mods/index.json` pack, the Desktop from `CAPTURE_MODS`, which derives from
#: that same index. Both keep the user's provider choices (the Coin grid and axis
#: included), so the tabs draw the same grid. Both sources also receive the same
#: whole settings file: the Desktop reads it as its parameter store and every Web
#: section passes it as `settings_file=<url>`, so the grid, axis and gizmo values
#: cannot drift between the tabs.
#:
#: * `source` is `web` or `xephyr`.
#: * `query` is the page harness URL (web only).
#: * `steps` is the X11 action list (xephyr only): `{"key": ...}`,
#:   `{"click": (x, y)}`, `{"move": (x, y)}` or `{"wait": seconds}`.
#: * `box` is the cyan highlight, `crop` the close-up, both window-relative.
SECTIONS = {
    "chrome-web": {
        "source": "web",
        "label": "Window chrome (Web)",
        "query": "?click=27,16",
        "harness": {"reset": True, "click": [27, 16]},
        "window": (1600, 1000),
        "box": (10, 4, 230, 210),
        "crop": (6, 0, 238, 218),
        "label_side": "right",
    },
    "chrome-desktop": {
        "source": "xephyr",
        "label": "Window chrome (Desktop)",
        "steps": [
            {"click": (27, 16)},
            {"wait": 0.4},
        ],
        "box": (10, 4, 230, 210),
        "crop": (6, 0, 238, 218),
        "label_side": "right",
    },
    "wheel-menu-web": {
        "source": "web",
        "label": "Wheel menu (Web)",
        "query": "?keys=move:600,384;space",
        "harness": {"reset": True, "keys": ["move:600,384", "space"]},
        "window": (1600, 1000),
        "box": (480, 264, 240, 240),
        "crop": (470, 254, 260, 260),
    },
    "wheel-menu": {
        "source": "xephyr",
        "label": "Wheel menu",
        "steps": [
            {"click": (768, 450)},
            {"move": (450, 600)},
            {"key": "space"},
            {"wait": 1.0},
        ],
        "box": (320, 470, 260, 260),
        "crop": (310, 460, 280, 280),
    },
    "toolbar-web": {
        "source": "web",
        "label": "Toolbar (Web)",
        "query": "?",
        "harness": {"reset": True},
        "window": (1600, 1000),
        "box": (10, 46, 548, 34),
        "crop": (8, 44, 552, 38),
        "label_below": True,
    },
    "toolbar-desktop": {
        "source": "xephyr",
        "label": "Toolbar (Desktop)",
        "steps": [],
        "box": (10, 44, 610, 34),
        "crop": (8, 42, 614, 38),
        "label_below": True,
    },
    "scene-desktop": {
        "source": "xephyr",
        "label": "Scene presets (Desktop)",
        "steps": [
            {"move": (584, 56)},
            {"click": (584, 56)},
            {"wait": 0.6},
        ],
        "box": (578, 68, 292, 268),
        "crop": (572, 62, 304, 276),
        "label_side": "right",
    },
    "scene-void-gradient": {
        "source": "xephyr",
        "plain": True,
        "scale": 0.6,
        "crop": (0, 36, 1200, 860),
        "steps": [
            {"move": (584, 56)},
            {"click": (584, 56)},
            {"wait": 0.4},
            {"click": (638, 112)},
            {"wait": 1.6},
        ],
    },
    "scene-flat-void": {
        "source": "xephyr",
        "plain": True,
        "scale": 0.6,
        "crop": (0, 36, 1200, 860),
        "steps": [
            {"move": (584, 56)},
            {"click": (584, 56)},
            {"wait": 0.4},
            {"click": (727, 112)},
            {"wait": 1.6},
        ],
    },
    "scene-inspection": {
        "source": "xephyr",
        "plain": True,
        "scale": 0.6,
        "crop": (0, 36, 1200, 860),
        "steps": [
            {"move": (584, 56)},
            {"click": (584, 56)},
            {"wait": 0.4},
            {"click": (816, 112)},
            {"wait": 1.6},
        ],
    },
    # The Sculpt edition's intro still and its GIFs are in `tools/sculpt_docs.py`,
    # which shares one app boot between them.
    "action-bar-web": {
        "source": "web",
        "label": "Action bar (Web)",
        "anchors": ["chrome:creation-pill-*"],
        "query": "?",
        "harness": {"reset": True},
        "window": (1600, 1000),
        "box": (410, 946, 360, 44),
        "crop": (404, 941, 372, 56),
    },
    "action-bar-desktop": {
        "source": "xephyr",
        "label": "Action bar (Desktop)",
        "anchors": ["chrome:creation-pill-*"],
        "steps": [],
        "box": (410, 946, 360, 44),
        "crop": (404, 941, 372, 56),
    },
    "loadout-web": {
        "source": "web",
        "label": "Tool loadout (Web)",
        "anchors": ["chrome:loadout-*"],
        "query": "?",
        "harness": {"reset": True},
        "window": (1600, 1000),
        "box": (14, 946, 384, 44),
        "crop": (8, 941, 396, 56),
    },
    "loadout-desktop": {
        "source": "xephyr",
        "label": "Tool loadout (Desktop)",
        "anchors": ["chrome:loadout-*"],
        "steps": [],
        "box": (14, 946, 384, 44),
        "crop": (8, 941, 396, 56),
    },
    # The capture arms the transform on the visible Fillet, with an identity matrix:
    # the triad then sits at the feature's own origin (0, 0, 0), which is the box's
    # corner in this sample, as it does after the desktop's click. Targeting `Box`
    # here used to apply a +5 mm translation and move the body away from the triad.
    "move-web": {
        "source": "web",
        "label": "Move (Web)",
        "anchors": ["handle:gizmo:*:*"],
        "anchor_max_area": 20000,
        "query": "?manipulator=transform:apply:Fillet::1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1&select=745,410&runtime=pywasm,js",
        "harness": {"reset": True, "select": [745, 410]},
        "window": (1600, 1000),
        "box": (519, 360, 180, 178),
        "crop": (506, 354, 214, 194),
    },
    "move-desktop": {
        "source": "xephyr",
        "label": "Move (Desktop)",
        "anchors": ["handle:gizmo:*:*"],
        "anchor_max_area": 20000,
        "steps": [
            {"click": (900, 450)},
            {"move": (900, 450)},
            {"wait": 0.7},
        ],
        "box": (735, 372, 180, 178),
        "crop": (722, 366, 214, 194),
    },
    "rotate-web": {
        "source": "web",
        "label": "Rotate (Web)",
        "query": "?select=745,410&keys=ctrl-shift-r",
        "harness": {"reset": True, "select": [745, 410], "keys": ["ctrl-shift-r"]},
        "window": (1600, 1000),
        "box": (10, 884, 572, 38),
        "crop": (8, 880, 576, 46),
    },
    "rotate-desktop": {
        "source": "xephyr",
        "label": "Rotate (Desktop)",
        "anchors": ["handle:gizmo:*:*"],
        "steps": [
            {"click": (900, 450)},
            {"wait": 0.5},
            {"key": "1"},
            {"move": (900, 450)},
            {"wait": 0.7},
        ],
        "box": (660, 380, 250, 240),
        "crop": (650, 375, 260, 250),
    },
    # Both script halves plus the Part contribution draw the same stem the desktop
    # shows: select the visible body, arm Slot 2, then press the face the stem leaves.
    "extrude-web": {
        "source": "web",
        "label": "Extrude (Web)",
        "anchors": ["handle:manipulator:*:*"],
        "query": "?select=745,410&keys=2;wait:500;press:740,450;move:740,450;wait:500&runtime=pywasm,js",
        "harness": {
            "reset": True,
            "select": [745, 410],
            "keys": ["2", "wait:400", "press:740,450", "move:740,450"],
        },
        "window": (1600, 1000),
        "box": (610, 412, 150, 100),
        "crop": (598, 400, 168, 122),
        "label_side": "right",
    },
    "extrude-desktop": {
        "source": "xephyr",
        "label": "Extrude (Desktop)",
        "anchors": ["handle:manipulator:*:*"],
        "steps": [
            {"key": "2"},
            {"click": (1080, 400)},
            {"move": (1080, 400)},
            {"wait": 0.6},
        ],
        "box": (1020, 435, 250, 65),
        "crop": (1010, 425, 270, 85),
    },
    # The dress-up handle is contributed by the same Part factory as the edition's, so
    # the browser's figure shows the radius scrubber on the edge it selected.
    "fillet-web": {
        "source": "web",
        "label": "Fillet (Web)",
        "anchors": ["handle:manipulator:*:*"],
        "query": "?select=745,410&keys=3;wait:500;press:760,260;move:760,260;wait:500&runtime=pywasm,js",
        "harness": {
            "reset": True,
            "select": [745, 410],
            "keys": ["3", "wait:400", "press:760,260", "move:760,260"],
        },
        "window": (1600, 1000),
        "box": (706, 292, 168, 84),
        "crop": (696, 284, 188, 100),
    },
    "fillet-desktop": {
        "source": "xephyr",
        "label": "Fillet (Desktop)",
        "anchors": ["handle:manipulator:*:*"],
        "steps": [
            {"key": "3"},
            {"click": (1062, 340)},
            {"move": (1080, 347)},
            {"wait": 0.6},
        ],
        "box": (1060, 315, 105, 50),
        "crop": (1050, 308, 130, 70),
    },
}


def _start_xephyr(
    parent: str, screen: tuple[int, int], xephyr: str, base: int = 40
) -> tuple[str, subprocess.Popen]:
    """Start a nested X server on a free display and return it.

    ``base`` biases the display search so parallel capture workers do not race for
    the same number (each worker gets its own range).
    """
    for number in range(base, base + 10):
        display = f":{number}"
        if os.path.exists(f"/tmp/.X11-unix/X{number}"):
            continue
        if shot._display_works(display):
            continue
        env = dict(os.environ)
        env["DISPLAY"] = parent
        proc = subprocess.Popen(
            [
                xephyr,
                display,
                "-screen",
                f"{screen[0]}x{screen[1]}x24",
                "-ac",
                "-br",
                "-noreset",
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                break
            if shot._display_works(display):
                return display, proc
            time.sleep(0.1)
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
    raise RuntimeError("could not start Xephyr on a free display")


def _app_binary(path: Path) -> Path:
    if path.is_file():
        return path
    raise RuntimeError(
        f"{path} is not built; run `cargo build -p ferrocad_parametric` "
        "or pass --app-bin"
    )


#: The desktop's own parameter store. `FreeCAD.ParamGet` writes this file in a GUI
#: session, and it is the source both capture sources use unless `--settings` names
#: another file.
DESKTOP_SETTINGS = Path.home() / ".config" / "ferrocad" / "parameters.json"


def _capture_mods() -> tuple[str, ...]:
    """The workbenches the page's `www/mods/index.json` carries, in its order.

    The desktop is given the same explicit list, so the two tabs load the same
    providers and cards. It includes the JS modules: the desktop composes its
    QuickJS page, so `--addons mods/AxisOverlayJs` loads the same axis backend the
    browser loads. A selection the other half lacks would make one tab fall back
    silently.
    """
    index = json.loads((WEB_DIR / "mods" / "index.json").read_text(encoding="utf-8"))
    names = [entry["name"] for entry in index.get("mods", [])]
    names += [entry["name"] for entry in index.get("js", [])]
    return tuple(f"mods/{name}" for name in names)


CAPTURE_MODS = _capture_mods()


def _seed_settings() -> dict:
    """A minimal whole settings file for a machine with no desktop store yet.

    It pins the documentation's providers — the Coin grid (minor level as dots, the
    app default) and the JS axis — and the grid's ink, so a capture on any machine
    reproduces the published look instead of the native defaults (the native grid is
    priority 10 and the JS axis 0). The axis colours are the shared `FerroCAD.Axis`
    defaults (X red, Y green, Z blue); leaving them out keeps the three distinct.
    """
    values = [
        ("BaseApp/Preferences/Mods/grid/ferrocad", "enabled", "bool", True),
        ("BaseApp/Preferences/Mods/grid/ferrocad", "color", "string", "#ff8000"),
        ("BaseApp/Preferences/Mods/grid/ferrocad", "minor_style", "string", "dots"),
        ("BaseApp/Preferences/Mods/Providers", "grid", "string", "coin"),
        ("BaseApp/Preferences/Mods/Providers", "axis", "string", "js"),
    ]
    return {
        "version": 1,
        "groups": [],
        "values": [
            {
                "root": "User parameter",
                "group": group,
                "name": name,
                "kind": kind,
                "value": value,
            }
            for group, name, kind, value in values
        ],
    }


def resolve_capture_settings(
    explicit: str | None,
) -> tuple[Path, tempfile.TemporaryDirectory]:
    """A snapshot of the whole settings file both capture sources apply.

    ``--settings`` wins; otherwise the desktop's own `parameters.json` is used, so
    the Web tab is captured with the values the Desktop tab already has. When that
    file does not exist (a fresh machine), the seed turns the native grid on. The
    snapshot is taken once per run, so a live write from another process cannot
    make one section use different values than the next. Every app launch gets its
    own copy of the snapshot, so the app's shutdown write never touches it or the
    user's store. The provider choice and every appearance value stay the
    desktop's own, so the Coin grid and axis are captured as the user runs them.
    """
    if explicit:
        source = Path(explicit).expanduser()
        if not source.is_file():
            raise RuntimeError(f"{source} is not a settings file")
    elif DESKTOP_SETTINGS.is_file():
        source = DESKTOP_SETTINGS
    else:
        source = None

    workspace = tempfile.TemporaryDirectory(prefix="ferrocad-settings-")
    path = Path(workspace.name) / "parameters.json"
    if source is None:
        data = _seed_settings()
    else:
        data = json.loads(source.read_text(encoding="utf-8"))
    path.write_text(json.dumps(data), encoding="utf-8")
    return path, workspace


def desktop_capture_config(
    app: Path,
    settings: Path,
) -> tuple[tempfile.TemporaryDirectory, list[str], dict[str, str]]:
    """A throwaway desktop configuration shared by the still and GIF tools.

    The app is launched with [`CAPTURE_MODS`], the same workbenches the page's
    pack index carries (the Python packs and the JS modules), so the two tabs have
    the same settings cards and provider registry. The settings file is copied into
    the workspace and becomes the app's parameter file; its provider choices and
    appearance values are the user's own, and the copy means the app's shutdown
    write cannot modify the source.
    """
    workspace = tempfile.TemporaryDirectory(prefix="ferrocad-capture-")
    parameters = Path(workspace.name) / "parameters.json"
    shutil.copyfile(settings, parameters)
    return (
        workspace,
        [
            str(app),
            # Skip the WIT component's boot-time compile: the capture only needs the
            # same geometry, and the WIT and native kernels draw identically here.
            "--geometry-backend=native",
            *(f"--addons={mod}" for mod in CAPTURE_MODS),
        ],
        {
            "FERROCAD_PARAM_FILE": str(parameters),
            # The shell publishes its programmatic UI snapshot here for the
            # capture to resolve control and handle positions instead of
            # hard-coding pixels (see `INSPECT_FILE`).
            "FERROCAD_INSPECT_OUT": str(inspect_path(workspace)),
        },
    )


def inspect_path(workspace: tempfile.TemporaryDirectory) -> Path:
    """The inspect report's path for a capture workspace."""
    return Path(workspace.name) / INSPECT_FILE


def read_inspect(path: Path) -> dict | None:
    """Read a published inspect report, or ``None`` when it is not there yet."""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def _chrome_rect(report: dict | None, selector: str):
    """``(x, y, width, height)`` of a recorded chrome selector, or ``None``."""
    if not report:
        return None
    rect = (report.get("chrome") or {}).get(selector)
    if not isinstance(rect, dict):
        return None
    try:
        return (
            float(rect["x"]),
            float(rect["y"]),
            float(rect["width"]),
            float(rect["height"]),
        )
    except (KeyError, TypeError, ValueError):
        return None


def _centre(rect) -> tuple[int, int]:
    x, y, width, height = rect
    return (int(round(x + width / 2.0)), int(round(y + height / 2.0)))


def _contains(rect, px: float, py: float) -> bool:
    x, y, width, height = rect
    return x <= px <= x + width and y <= py <= y + height


def _handles(report: dict | None) -> list:
    handles = (report or {}).get("handles")
    return handles if isinstance(handles, list) else []


def _stroke_points(handle: dict) -> list[tuple[float, float]]:
    """The projected stroke vertices a line-like handle reports (no shared origin)."""
    points: list[tuple[float, float]] = []
    for pair in handle.get("points") or []:
        if isinstance(pair, (list, tuple)) and len(pair) >= 2:
            points.append((float(pair[0]), float(pair[1])))
    return points


def _handle_points(handle: dict) -> list[tuple[float, float]]:
    """The stroke points a handle offers, plus its origin and rect centre."""
    points = _stroke_points(handle)
    if not points:
        rect = handle.get("rect")
        if isinstance(rect, (list, tuple)) and len(rect) >= 4:
            points.append(
                (
                    float(rect[0]) + float(rect[2]) / 2.0,
                    float(rect[1]) + float(rect[3]) / 2.0,
                )
            )
    origin = handle.get("origin")
    if isinstance(origin, (list, tuple)) and len(origin) >= 2:
        points.append((float(origin[0]), float(origin[1])))
    return points


def chrome_rect(report: dict | None, selector: str):
    """A chrome selector's window rectangle, for a still's highlight box."""
    return _chrome_rect(report, selector)


def _handle_rect(handle: dict):
    """A handle's window ``(x, y, width, height)``, from its rect or its stroke points."""
    rect = handle.get("rect")
    if (
        isinstance(rect, (list, tuple))
        and len(rect) >= 4
        and all(isinstance(value, (int, float)) for value in rect[:4])
    ):
        return (float(rect[0]), float(rect[1]), float(rect[2]), float(rect[3]))
    points = _stroke_points(handle)
    if not points:
        return None
    xs = [point[0] for point in points]
    ys = [point[1] for point in points]
    return (min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys))


def anchor_rects(report: dict | None, patterns: list) -> list:
    """The rectangles the ``handle:<id-glob>`` / ``chrome:<sel-glob>`` patterns match.

    A pattern may use ``*`` (``handle:gizmo:*:*`` for the whole transform triad,
    ``chrome:loadout-*`` for the loadout slots), so a section names a control by
    kind instead of hard-coding a pixel box.
    """
    if not report:
        return []
    rects: list = []
    chrome = report.get("chrome") or {}
    for pattern in patterns:
        kind, _, glob = pattern.partition(":")
        if kind == "chrome":
            for selector, rect in chrome.items():
                if fnmatch.fnmatchcase(selector, glob) and isinstance(rect, dict):
                    rects.append(
                        (
                            float(rect.get("x", 0.0)),
                            float(rect.get("y", 0.0)),
                            float(rect.get("width", 0.0)),
                            float(rect.get("height", 0.0)),
                        )
                    )
        elif kind == "handle":
            for handle in _handles(report):
                if fnmatch.fnmatchcase(str(handle.get("id", "")), glob):
                    rect = _handle_rect(handle)
                    if rect:
                        rects.append(rect)
    return rects


def anchored_spec(spec: dict, report: dict | None) -> dict:
    """A section spec whose ``box``/``crop`` follow the declared anchors.

    When a section names ``anchors`` and the report matched them, the highlight box
    is the union of those rectangles (grown by ``anchor_margin``) and the close-up
    crop is that box grown by ``crop_margin``. A section without anchors, or one
    whose anchors did not appear, keeps its authored box/crop.
    """
    patterns = spec.get("anchors")
    if not patterns or not report:
        return spec
    rects = anchor_rects(report, patterns)
    # A gizmo set reports every item, including the rotation rings a Move mode does
    # not draw. `anchor_max_area` drops those oversized rects so the box hugs the
    # arrows rather than the empty circle around them; if every rect is larger, the
    # authored box is kept.
    max_area = spec.get("anchor_max_area")
    if max_area is not None and rects:
        kept = [rect for rect in rects if rect[2] * rect[3] <= max_area]
        if kept:
            rects = kept
    if not rects:
        return spec
    left = min(rect[0] for rect in rects)
    top = min(rect[1] for rect in rects)
    right = max(rect[0] + rect[2] for rect in rects)
    bottom = max(rect[1] + rect[3] for rect in rects)
    margin = spec.get("anchor_margin", 10)
    box = (
        int(round(left - margin)),
        int(round(top - margin)),
        int(round(right - left + 2 * margin)),
        int(round(bottom - top + 2 * margin)),
    )
    crop_margin = spec.get("crop_margin", margin + 6)
    crop = (
        box[0] - crop_margin,
        box[1] - crop_margin,
        box[2] + 2 * crop_margin,
        box[3] + 2 * crop_margin,
    )
    updated = dict(spec)
    updated["box"] = box
    updated["crop"] = crop
    return updated


def anchor_point(report: dict | None, anchor: str):
    """Resolve ``chrome:<selector>`` or ``handle:<id>`` to a window point."""
    if not isinstance(anchor, str):
        return None
    kind, _, key = anchor.partition(":")
    if kind == "chrome":
        rect = _chrome_rect(report, key)
        return _centre(rect) if rect else None
    if kind == "handle":
        for handle in _handles(report):
            if handle.get("id") == key:
                rect = _handle_rect(handle)
                if rect:
                    return _centre(rect)
        return None
    return None


def snap_point(report: dict | None, kind: str, point, limit: float = 60.0):
    """Snap a guessed window point to the nearest chrome rect or handle stroke.

    ``kind`` is ``"chrome"`` (loadout slots and create pills) or ``"handle"``
    (gizmo/manipulator items). Returns the snapped point, or ``None`` when no
    anchor is within ``limit`` pixels, so a caller keeps its authored coordinate.
    """
    if not report:
        return None
    px, py = float(point[0]), float(point[1])
    if kind == "chrome":
        rects = [
            (
                float(rect.get("x", 0.0)),
                float(rect.get("y", 0.0)),
                float(rect.get("width", 0.0)),
                float(rect.get("height", 0.0)),
            )
            for rect in (report.get("chrome") or {}).values()
            if isinstance(rect, dict)
        ]
        for rect in rects:
            if _contains(rect, px, py):
                return _centre(rect)
        best = None
        for rect in rects:
            cx, cy = _centre(rect)
            distance = ((cx - px) ** 2 + (cy - py) ** 2) ** 0.5
            if distance <= limit and (best is None or distance < best[0]):
                best = (distance, (cx, cy))
        return best[1] if best else None
    if kind == "handle":
        # Prefer the smallest handle whose rect contains the point. The gizmo and
        # manipulator items share one origin, so a nearest-point pick can land on a
        # rotation-ring vertex when the intended target is the translation arrow;
        # the smallest containing rect is the specific item under the pixel.
        containing = []
        for handle in _handles(report):
            rect = _handle_rect(handle)
            if rect and _contains(rect, px, py):
                containing.append((rect[2] * rect[3], handle, rect))
        if containing:
            containing.sort(key=lambda item: item[0])
            _, handle, rect = containing[0]
            strokes = _stroke_points(handle)
            if strokes:
                nearest = min(
                    strokes, key=lambda p: (p[0] - px) ** 2 + (p[1] - py) ** 2
                )
                return (int(round(nearest[0])), int(round(nearest[1])))
            return _centre(rect)
        best = None
        for handle in _handles(report):
            rect = _handle_rect(handle)
            if not rect:
                continue
            cx, cy = _centre(rect)
            distance = ((cx - px) ** 2 + (cy - py) ** 2) ** 0.5
            if distance <= limit and (best is None or distance < best[0]):
                best = (distance, (cx, cy))
        return best[1] if best else None
    return None


def _find_chrome(explicit: str) -> str:
    if explicit:
        if Path(explicit).is_file() or shutil.which(explicit):
            return explicit
        raise RuntimeError(f"--chrome={explicit} is not executable")
    for name in ("google-chrome", "google-chrome-stable", "chromium"):
        if shutil.which(name):
            return name
    raise RuntimeError("no Chrome/Chromium found; pass --chrome")


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _wait_for_port(port: int) -> None:
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), 0.2):
                return
        except OSError:
            time.sleep(0.1)
    raise RuntimeError(f"the web server did not start on port {port}")


def _font(size: int = 18):
    from PIL import ImageFont

    for candidate in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ):
        if Path(candidate).is_file():
            return ImageFont.truetype(candidate, size)
    try:
        return ImageFont.load_default(size=size)
    except TypeError:
        return ImageFont.load_default()


def _send_click(display, root, x: int, y: int, button: int = 1, pause: float = 0.05) -> None:
    from Xlib import X
    from Xlib.ext import xtest

    root.warp_pointer(x, y)
    display.sync()
    time.sleep(0.2)
    xtest.fake_input(display, X.ButtonPress, button)
    display.sync()
    time.sleep(pause)
    xtest.fake_input(display, X.ButtonRelease, button)
    display.sync()


def _send_key(display, name: str) -> None:
    from Xlib import X, XK
    from Xlib.ext import xtest

    code = display.keysym_to_keycode(XK.string_to_keysym(name))
    xtest.fake_input(display, X.KeyPress, code)
    display.sync()
    time.sleep(0.05)
    xtest.fake_input(display, X.KeyRelease, code)
    display.sync()
    time.sleep(0.4)


def _send_combo(display, modifier: str, name: str) -> None:
    """Send ``modifier``+``name`` (e.g. ``shift``+``1``) as a real chord.

    The shell reads a shifted digit from the typed character, not the base key, so a
    deterministic slot-tool pick needs the actual ``Shift`` press around it.
    """
    from Xlib import X, XK
    from Xlib.ext import xtest

    mods = {"shift": "Shift_L", "ctrl": "Control_L", "alt": "Alt_L"}
    mod_code = display.keysym_to_keycode(XK.string_to_keysym(mods[modifier]))
    code = display.keysym_to_keycode(XK.string_to_keysym(name))
    xtest.fake_input(display, X.KeyPress, mod_code)
    display.sync()
    time.sleep(0.02)
    xtest.fake_input(display, X.KeyPress, code)
    display.sync()
    time.sleep(0.02)
    xtest.fake_input(display, X.KeyRelease, code)
    display.sync()
    time.sleep(0.02)
    xtest.fake_input(display, X.KeyRelease, mod_code)
    display.sync()
    time.sleep(0.04)


class _DesktopSession:
    """One Xephyr display and one app process, reused across the desktop figures.

    Starting an X server and a Python-booting app per figure was the bulk of the
    capture time. The stills never commit a document edit, so a single app serves
    every still; [`reset`](Self::reset) deterministically returns it to the default
    Move/Translate hand and an empty selection before each figure, using the shell's
    own primitives: `1` equips Slot 1, `Shift`+`1` **picks** Move (Shift+digit is an
    absolute slot-tool pick, not a toggle), `Esc` cancels a pending gesture, and a
    click on empty space deselects.
    """

    def __init__(self, args, settings):
        self.args = args
        self.settings = settings
        parent = args.parent_display or os.environ.get("DISPLAY")
        if not parent:
            raise RuntimeError("no parent X display; set DISPLAY or pass --parent-display")
        self.display, self.xephyr = _start_xephyr(
            parent, args.screen, args.xephyr, getattr(args, "xephyr_base", 40)
        )
        try:
            self._boot(settings)
        except Exception:
            self._stop_server()
            raise

    def _boot(self, settings):
        app = _app_binary(Path(self.args.app_bin))
        self.workspace, app_args, capture_env = desktop_capture_config(app, settings)
        open_doc = getattr(self.args, "open_doc", "")
        if open_doc:
            app_args = [app_args[0], "--open", open_doc, *app_args[1:]]
        env = dict(os.environ)
        env["DISPLAY"] = self.display
        env["WAYLAND_DISPLAY"] = ""
        env["XDG_SESSION_TYPE"] = "x11"
        env.update(capture_env)
        self.proc = subprocess.Popen(
            app_args,
            cwd=REPO,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        window = shot._wait_for_window(
            self.display, "FerroCAD", self.args.wait, self.proc, Path("/tmp/ui-shots.log")
        )
        wid, name, *_ = window
        time.sleep(0.4)
        shot._resize_window(self.display, wid, list(self.args.window))
        self.inspect = inspect_path(self.workspace)
        deadline = time.monotonic() + 6.0
        while time.monotonic() < deadline and read_inspect(self.inspect) is None:
            time.sleep(0.05)
        time.sleep(0.4)
        window = shot._find_window(self.display, name) or window
        self.wid, self.name, self.width, self.height, self.x, self.y = window
        if (self.width, self.height) != tuple(self.args.window):
            raise RuntimeError(
                f"the app window is {self.width}x{self.height}, expected "
                f"{self.args.window[0]}x{self.args.window[1]}; increase --screen or lower --window"
            )

        from Xlib import X, display as xdisplay

        self.xd = xdisplay.Display(self.display)
        self.root = self.xd.screen().root
        win = self.xd.create_resource_object("window", int(self.wid, 16))
        win.set_input_focus(X.RevertToParent, X.CurrentTime)
        self.xd.sync()
        # Wake the viewport so its initial camera fit matches the target size.
        self.root.warp_pointer(
            self.x + self.args.window[0] // 2, self.y + self.args.window[1] // 2
        )
        self.xd.sync()
        time.sleep(0.3)
        self.last_rev = self._rev()

    def restart(self) -> None:
        """Relaunch the app (keeping the X server) to restore the startup sample.

        A gesture that commits a document edit changes the sample, and there is no
        revert-to-sample command, so relaunching is the deterministic reset. The X
        server, the slow part to start, is kept.
        """
        try:
            self.xd.close()
        except Exception:  # noqa: BLE001 - best effort on teardown
            pass
        self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
        self.workspace.cleanup()
        self._boot(self.settings)

    def _move_to(self, cx: int, cy: int) -> None:
        self.root.warp_pointer(self.x + cx, self.y + cy)
        self.xd.sync()
        self.last_rev = self.wait_render(self.last_rev, 0.12)

    def _button(self, button: int, pressed: bool) -> None:
        from Xlib import X
        from Xlib.ext import xtest

        xtest.fake_input(self.xd, X.ButtonPress if pressed else X.ButtonRelease, button)
        self.xd.sync()
        self.last_rev = self.wait_render(self.last_rev, 0.15)

    def _rev(self) -> int:
        return int((read_inspect(self.inspect) or {}).get("rev", 0))

    def wait_render(self, last: int, cap: float = 0.25) -> int:
        """Wait for the next rendered frame, returning the new revision.

        The shell bumps a render counter every frame and publishes it in the inspect
        report, so an action that changes the UI advances it within a frame or two.
        A `cap` bounds the wait for an action that changes nothing (a click on empty
        space), so it is never slower than a fixed sleep.
        """
        deadline = time.monotonic() + cap
        while time.monotonic() < deadline:
            rev = self._rev()
            if rev != last:
                return rev
            time.sleep(0.015)
        return self._rev()

    def wait_settle(self, cap: float) -> None:
        """Wait until the UI stops rendering (an animation finished), up to ``cap``.

        A static state returns after a short quiet period instead of sleeping the
        whole authored ``wait``; an animation returns when its last frame lands.
        """
        quiet = 0.06
        deadline = time.monotonic() + max(cap, 0.1) + 0.3
        last = self._rev()
        stable_since = time.monotonic()
        while time.monotonic() < deadline:
            time.sleep(0.015)
            rev = self._rev()
            if rev != last:
                last = rev
                stable_since = time.monotonic()
            elif time.monotonic() - stable_since >= quiet:
                break
        self.last_rev = last

    def _tap_key(self, name: str) -> None:
        from Xlib import X, XK
        from Xlib.ext import xtest

        code = self.xd.keysym_to_keycode(XK.string_to_keysym(name))
        xtest.fake_input(self.xd, X.KeyPress, code)
        self.xd.sync()
        time.sleep(0.02)
        xtest.fake_input(self.xd, X.KeyRelease, code)
        self.xd.sync()
        self.last_rev = self.wait_render(self.last_rev)

    def _click(self, cx: int, cy: int, button: int = 1) -> None:
        from Xlib import X
        from Xlib.ext import xtest

        self.root.warp_pointer(self.x + cx, self.y + cy)
        self.xd.sync()
        # The hit test is taken from the rendered frame of the preceding move.
        self.last_rev = self.wait_render(self.last_rev, 0.2)
        xtest.fake_input(self.xd, X.ButtonPress, button)
        self.xd.sync()
        time.sleep(0.02)
        xtest.fake_input(self.xd, X.ButtonRelease, button)
        self.xd.sync()
        self.last_rev = self.wait_render(self.last_rev)

    def reset(self) -> None:
        """Return to Move/Translate with nothing selected or pending.

        `1` equips Slot 1, then `Shift`+`1` **picks** Move (an absolute slot-tool
        pick, not a toggle), so the hand is deterministic regardless of what the
        previous figure left armed.
        """
        self._tap_key("escape")
        self._tap_key("1")
        _send_combo(self.xd, "shift", "1")
        self.last_rev = self.wait_render(self.last_rev, 0.12)
        # A click on empty viewport space deselects; `Esc` closes any popover.
        self._click(300, 650)
        self._tap_key("escape")

    def run(self, spec: dict) -> None:
        for step in spec["steps"]:
            if "key" in step:
                self._tap_key(step["key"])
            elif "click" in step:
                cx, cy = step["click"]
                self._click(cx, cy)
            elif "move" in step:
                mx, my = step["move"]
                self.root.warp_pointer(self.x + mx, self.y + my)
                self.xd.sync()
                self.last_rev = self.wait_render(self.last_rev, 0.2)
            elif "wait" in step:
                self.wait_settle(step["wait"])
            else:  # pragma: no cover - a malformed SECTIONS entry
                raise RuntimeError(f"unknown step {step!r}")

    def capture(self, spec: dict, raw: Path, reset: bool = True) -> dict | None:
        # A cold-start figure (the Sculpt window) wants the boot state, not the
        # reset's slot/hand gestures, so a section can opt out.
        if reset and spec.get("reset", True):
            self.reset()
        self.run(spec)
        # Let the last action's frame settle, then capture the state the report now
        # describes, so the anchored box and the pixels agree.
        self.last_rev = self.wait_render(self.last_rev, 0.2)
        time.sleep(0.03)
        shot._capture_window(self.display, self.wid, raw, None)
        return read_inspect(self.inspect)

    def _stop_server(self) -> None:
        self.xephyr.terminate()
        try:
            self.xephyr.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.xephyr.kill()

    def close(self) -> None:
        try:
            self.xd.close()
        except Exception:  # noqa: BLE001 - best effort on teardown
            pass
        self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
        # After the app has stopped: it writes the parameter file on exit.
        self.workspace.cleanup()
        self._stop_server()


def _capture_xephyr(spec: dict, args, raw: Path, settings: Path, session=None) -> dict | None:
    """Capture one desktop figure, reusing ``session`` or making a throwaway one."""
    if session is not None:
        return session.capture(spec, raw)
    session = _DesktopSession(args, settings)
    try:
        return session.capture(spec, raw)
    finally:
        session.close()


class _WebSession:
    """One Chrome page that serves every web figure.

    Each figure used to reload the page, and V8 recompiles the ~56 MB shell wasm on
    every load (the manual Blob instantiation defeats the wasm code cache), so the
    reload was the capture's dominant cost. This loads the page once and drives each
    figure through ``window.__ferrocadHarness.apply(...)``.
    """

    def __init__(self, args, settings):
        try:
            import requests
            import websocket
        except ImportError as exc:  # pragma: no cover - environment dependent
            raise RuntimeError(
                "Web captures need `requests` and `websocket-client` "
                "(`pip install requests websocket-client`)"
            ) from exc
        self.requests = requests
        self.websocket = websocket
        self.args = args
        self.width, self.height = args.window
        self.port = args.port or _free_port()
        self.debug = _free_port()
        web_dir = Path(args.web_dir)
        if not (web_dir / "pkg").is_dir():
            raise RuntimeError(
                f"{web_dir}/pkg is missing; build it with "
                "`crates/ferrocad_web_gpui/run.sh --build-only`"
            )
        self.settings_name = f"capture-settings-{self.port}.json"
        self.served = web_dir / self.settings_name
        shutil.copyfile(settings, self.served)
        self.server = subprocess.Popen(
            [sys.executable, "-m", "http.server", str(self.port), "--bind", "127.0.0.1", "--directory", str(web_dir)],
            cwd=REPO,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.profile = tempfile.TemporaryDirectory(
            prefix="ferrocad-chrome-cdp-", ignore_cleanup_errors=True
        )
        chrome = _find_chrome(args.chrome)
        self.chrome = subprocess.Popen(
            [
                chrome,
                "--headless=new",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                "--enable-gpu",
                "--force-device-scale-factor=1",
                "--hide-scrollbars",
                f"--window-size={self.width},{self.height}",
                f"--remote-debugging-port={self.debug}",
                f"--user-data-dir={self.profile.name}",
                "--no-first-run",
                "--no-default-browser-check",
                "--no-proxy-server",
                "about:blank",
            ],
            cwd=REPO,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.lines: list[str] = []
        self.sequence = 0
        self.ws = None
        try:
            _wait_for_port(self.port)
            _wait_for_port(self.debug)
            target = None
            for _ in range(200):
                for item in self.requests.get(
                    f"http://127.0.0.1:{self.debug}/json", timeout=2
                ).json():
                    if item.get("type") == "page":
                        target = item
                        break
                if target:
                    break
                time.sleep(0.1)
            if target is None:
                raise RuntimeError("headless Chrome exposed no page target")
            self.ws = self.websocket.create_connection(
                target["webSocketDebuggerUrl"], timeout=30, suppress_origin=True
            )
            self._send("Page.enable")
            self._send("Runtime.enable")
            self._send("Log.enable")
            self._send(
                "Emulation.setDeviceMetricsOverride",
                width=self.width,
                height=self.height,
                deviceScaleFactor=1,
                mobile=False,
            )
            url = (
                f"http://127.0.0.1:{self.port}/index.html"
                f"?panels=1&settings_file={self.settings_name}"
            )
            self._send("Page.navigate", url=url)
            self._wait_settled()
        except Exception:
            self.close()
            raise

    def _absorb(self, message: dict) -> None:
        method = message.get("method")
        params = message.get("params", {})
        if method == "Runtime.consoleAPICalled":
            parts = []
            for arg in params.get("args", []):
                value = arg.get("value")
                if isinstance(value, str):
                    parts.append(value)
                elif value is not None:
                    parts.append(str(value))
                elif arg.get("description"):
                    parts.append(arg["description"])
            self.lines.append(" ".join(parts))
        elif method == "Log.entryAdded":
            self.lines.append(params.get("entry", {}).get("text", ""))

    def _send(self, method: str, **params):
        self.sequence += 1
        self.ws.settimeout(60)
        self.ws.send(json.dumps({"id": self.sequence, "method": method, "params": params}))
        while True:
            message = json.loads(self.ws.recv())
            if message.get("id") == self.sequence:
                if "error" in message:
                    raise RuntimeError(message["error"])
                return message.get("result", {})
            self._absorb(message)

    def _wait_settled(self) -> None:
        deadline = time.monotonic() + max(self.args.wait, 60.0)
        self.ws.settimeout(0.5)
        while time.monotonic() < deadline:
            drew = any("ferrocad: stage draws" in line for line in self.lines)
            settled = any("ferrocad harness: settled" in line for line in self.lines)
            if drew and settled:
                return
            try:
                self._absorb(json.loads(self.ws.recv()))
            except self.websocket.WebSocketTimeoutException:
                pass
        raise RuntimeError("the Web shell never settled")

    def capture(self, spec: dict, raw: Path):
        harness = spec.get("harness") or {}
        expression = (
            "window.__ferrocadHarness ? window.__ferrocadHarness.apply(%s) : false"
            % json.dumps(harness)
        )
        self._send(
            "Runtime.evaluate",
            expression=expression,
            awaitPromise=True,
            returnByValue=True,
        )
        time.sleep(0.1)
        # `optimizeForSpeed` keeps a backed readback fast; hardware GL makes the
        # composited capture ~0.15 s (software GL was ~3.4 s per figure).
        data = self._send(
            "Page.captureScreenshot", format="png", optimizeForSpeed=True
        )["data"]
        raw.write_bytes(base64.b64decode(data))
        return None

    def close(self) -> None:
        if self.ws is not None:
            try:
                self.ws.close()
            except Exception:  # noqa: BLE001 - best effort on teardown
                pass
        self.chrome.terminate()
        try:
            self.chrome.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.chrome.kill()
        self.server.terminate()
        try:
            self.server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.server.kill()
        self.served.unlink(missing_ok=True)
        self.profile.cleanup()


def _capture_web(spec: dict, args, raw: Path, settings: Path) -> None:
    """Capture one Web still through the page's DevTools protocol.

    The old path ran Chrome once with `--screenshot` and a fixed
    `--virtual-time-budget`; it always burned the budget and could fire before
    the mods and settings settled (the partial, inspector-less frames). This
    keeps a page alive, drives it through the page harness, and waits for the
    shell's own readiness lines before capturing.
    """
    try:
        import requests
        import websocket
    except ImportError as exc:  # pragma: no cover - environment dependent
        raise RuntimeError(
            "Web captures need `requests` and `websocket-client` "
            "(`pip install requests websocket-client`)"
        ) from exc

    chrome = _find_chrome(args.chrome)
    web_dir = Path(args.web_dir)
    if not (web_dir / "pkg").is_dir():
        raise RuntimeError(
            f"{web_dir}/pkg is missing; build it with "
            "`crates/ferrocad_web_gpui/run.sh --build-only`"
        )
    width, height = spec.get("window", args.window)
    port = args.port or _free_port()
    debug = _free_port()
    settings_name = f"capture-settings-{port}.json"
    served_settings = web_dir / settings_name
    shutil.copyfile(settings, served_settings)
    # The browser shell closes the in-window inspector by default; the doc
    # figures and their coordinates were authored against the open column.
    query = spec["query"]
    if "panels=" not in query:
        query += ("&" if query != "?" else "") + "panels=1"
    # The inspect probe publishes the chrome rects and projected handles to
    # `window.__ferrocadInspect`, so a section's anchors compute its box.
    if "inspect=" not in query:
        query += ("&" if query != "?" else "") + "inspect=1"
    query += ("&" if query != "?" else "") + f"settings_file={settings_name}"
    url = f"http://127.0.0.1:{port}/{query}"

    server = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "http.server",
            str(port),
            "--bind",
            "127.0.0.1",
            "--directory",
            str(web_dir),
        ],
        cwd=REPO,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    # Chrome may still be flushing its profile when we terminate it; don't turn a
    # benign `Directory not empty` race into a capture failure.
    profile = tempfile.TemporaryDirectory(
        prefix="ferrocad-chrome-cdp-", ignore_cleanup_errors=True
    )
    chrome_proc = subprocess.Popen(
        [
            chrome,
            "--headless=new",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--enable-gpu",
            "--force-device-scale-factor=1",
            "--hide-scrollbars",
            f"--window-size={width},{height}",
            f"--remote-debugging-port={debug}",
            f"--user-data-dir={profile.name}",
            "--no-first-run",
            "--no-default-browser-check",
            "--no-proxy-server",
            "about:blank",
        ],
        cwd=REPO,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    lines: list[str] = []
    report = None
    try:
        _wait_for_port(port)
        _wait_for_port(debug)
        target = None
        for _ in range(200):
            for item in requests.get(f"http://127.0.0.1:{debug}/json", timeout=2).json():
                if item.get("type") == "page":
                    target = item
                    break
            if target:
                break
            time.sleep(0.1)
        if target is None:
            raise RuntimeError("headless Chrome exposed no page target")

        ws = websocket.create_connection(
            target["webSocketDebuggerUrl"], timeout=30, suppress_origin=True
        )
        sequence = 0

        def absorb(message: dict) -> None:
            method = message.get("method")
            params = message.get("params", {})
            if method == "Runtime.consoleAPICalled":
                parts = []
                for arg in params.get("args", []):
                    value = arg.get("value")
                    if isinstance(value, str):
                        parts.append(value)
                    elif value is not None:
                        parts.append(str(value))
                    elif arg.get("description"):
                        parts.append(arg["description"])
                lines.append(" ".join(parts))
            elif method == "Log.entryAdded":
                lines.append(params.get("entry", {}).get("text", ""))

        def send(method: str, **params):
            nonlocal sequence
            sequence += 1
            # The readiness loop polls with a short timeout; a command response
            # (a screenshot, a navigation) can take longer than that.
            ws.settimeout(30)
            ws.send(json.dumps({"id": sequence, "method": method, "params": params}))
            while True:
                message = json.loads(ws.recv())
                if message.get("id") == sequence:
                    if "error" in message:
                        raise RuntimeError(message["error"])
                    return message.get("result", {})
                absorb(message)

        send("Page.enable")
        send("Runtime.enable")
        send("Log.enable")
        send(
            "Emulation.setDeviceMetricsOverride",
            width=width,
            height=height,
            deviceScaleFactor=1,
            mobile=False,
        )
        send("Page.navigate", url=url)

        # Wait for the shell's own signals: the document drawn, and the query
        # harness finished applying its steps. No virtual-time guesswork.
        deadline = time.monotonic() + max(args.wait, 60.0)
        ws.settimeout(0.5)
        while time.monotonic() < deadline:
            drew = any("ferrocad: stage draws" in line for line in lines)
            settled = any("ferrocad harness: settled" in line for line in lines)
            if drew and settled:
                break
            try:
                absorb(json.loads(ws.recv()))
            except websocket.WebSocketTimeoutException:
                pass
        else:
            tail = "\n".join(lines[-20:])
            raise RuntimeError(f"the Web shell never settled for {url}\n{tail}")

        ws.settimeout(30)

        # `optimizeForSpeed` encodes the PNG in ~0.2 s instead of ~3.4 s under
        # software GL (the bytes are larger; the docs are recompressed by PIL).
        data = send("Page.captureScreenshot", format="png", optimizeForSpeed=True)[
            "data"
        ]
        raw.write_bytes(base64.b64decode(data))
        try:
            answer = send(
                "Runtime.evaluate",
                expression="window.__ferrocadInspect || null",
                returnByValue=True,
            )
            value = answer.get("result", {}).get("value")
            report = json.loads(value) if value else None
        except (TypeError, ValueError):
            report = None
        ws.close()
    finally:
        chrome_proc.terminate()
        try:
            chrome_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            chrome_proc.kill()
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
        served_settings.unlink(missing_ok=True)
        profile.cleanup()
    return report


def _write_figures(raw: Path, full_out: Path, close_out: Path, spec: dict) -> None:
    try:
        from PIL import Image, ImageDraw
    except ImportError as exc:
        raise RuntimeError("UI shots need Pillow (`pip install pillow`)") from exc

    with Image.open(raw) as opened:
        image = opened.convert("RGB")

    x, y, width, height = spec["crop"]
    close = image.crop((x, y, x + width, y + height))
    close = close.resize((width * 2, height * 2), Image.Resampling.LANCZOS)
    close.save(close_out)

    draw = ImageDraw.Draw(image, "RGBA")
    bx, by, bw, bh = spec["box"]
    accent = (72, 229, 255, 255)
    draw.rounded_rectangle((bx, by, bx + bw, by + bh), radius=12, outline=accent, width=4)
    label = spec["label"]
    font = _font(18)
    tw = draw.textlength(label, font=font)
    if spec.get("label_side") == "right":
        lx = bx + bw + 10
        ly = by
    else:
        lx = bx
        if spec.get("label_below") or by < 34:
            ly = by + bh + 8
        else:
            ly = by - 34
    draw.rounded_rectangle((lx, ly, lx + tw + 22, ly + 30), radius=7, fill=(15, 20, 28, 235))
    draw.text((lx + 11, ly + 6), label, fill=accent, font=font)
    image.save(full_out)


def _write_plain(raw: Path, out: Path, spec: dict) -> None:
    """Write a capture with no highlight box and no label.

    A **plain** figure is a screenshot, not a callout: the `Scene ▾` preset
    comparison shows the canvas and the popover as the user sees them. `crop` is
    window-relative and `scale` resizes the result (default 1.0).
    """
    try:
        from PIL import Image
    except ImportError as exc:
        raise RuntimeError("UI shots need Pillow (`pip install pillow`)") from exc

    with Image.open(raw) as opened:
        image = opened.convert("RGB")
    x, y, width, height = spec["crop"]
    image = image.crop((x, y, x + width, y + height))
    scale = spec.get("scale", 1.0)
    if scale != 1.0:
        image = image.resize(
            (max(1, int(round(width * scale))), max(1, int(round(height * scale)))),
            Image.Resampling.LANCZOS,
        )
    image.save(out)


def capture(section: str, args, settings: Path, session=None, web_session=None) -> tuple[Path, Path]:
    spec = SECTIONS[section]
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    full_out = out_dir / f"ui-{section}-window.png"
    close_out = out_dir / f"ui-{section}.png"
    with tempfile.TemporaryDirectory(prefix="ferrocad-ui-shots-") as tmp:
        raw = Path(tmp) / "raw.png"
        if spec["source"] == "web":
            if web_session is not None:
                report = web_session.capture(spec, raw)
            else:
                report = _capture_web(spec, args, raw, settings)
        else:
            report = _capture_xephyr(spec, args, raw, settings, session)
        if spec.get("plain"):
            _write_plain(raw, close_out, spec)
            # A plain figure has no separate highlighted window image; drop a stale
            # one so the docs cannot keep an old box around a control that moved.
            full_out.unlink(missing_ok=True)
        else:
            _write_figures(raw, full_out, close_out, anchored_spec(spec, report))
    return full_out, close_out


def _run_parallel(sections: list, args, settings: Path) -> int:
    """Capture ``sections`` in parallel, each in its own process, X server and app.

    Software rendering is CPU-bound, so a few workers use the cores instead of
    serialising every boot; each worker gets a distinct Xephyr display range so the
    servers never race for a number. Returns the failure count.
    """
    import concurrent.futures

    def run(index: int, section: str):
        cmd = [
            sys.executable,
            str(Path(__file__)),
            "--section",
            section,
            "--jobs",
            "1",
            "--xephyr-base",
            str(40 + index * 10),
            "--settings",
            str(settings),
            "--out-dir",
            args.out_dir,
            "--app-bin",
            args.app_bin,
            "--chrome",
            args.chrome,
            "--web-dir",
            args.web_dir,
            "--wait",
            str(args.wait),
            "--window",
            f"{args.window[0]}x{args.window[1]}",
            "--screen",
            f"{args.screen[0]}x{args.screen[1]}",
            "--xephyr",
            args.xephyr,
        ]
        if args.parent_display:
            cmd += ["--parent-display", args.parent_display]
        proc = subprocess.run(cmd, cwd=REPO, capture_output=True, text=True)
        return section, proc.returncode, (proc.stdout + proc.stderr).strip()

    failures = 0
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=min(args.jobs, len(sections))
    ) as pool:
        futures = [pool.submit(run, index, section) for index, section in enumerate(sections)]
        for future in concurrent.futures.as_completed(futures):
            section, code, output = future.result()
            if code == 0:
                for line in output.splitlines():
                    if line.startswith("wrote "):
                        print(line)
            else:
                failures += 1
                print(f"error: {section} failed\n{output}", file=sys.stderr)
    return failures


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--section",
        nargs="+",
        choices=("all", *SECTIONS),
        default=["all"],
        help="which control(s) to capture (default: all)",
    )
    parser.add_argument(
        "--out-dir",
        default=str(REPO / "docs" / "user" / "images"),
        help="where to write ui-<section>-window.png and ui-<section>.png",
    )
    parser.add_argument("--app-bin", default=str(DEFAULT_APP), help="the Parametric app binary")
    parser.add_argument(
        "--parent-display",
        default="",
        help="the X display Xephyr nests inside (default: $DISPLAY)",
    )
    parser.add_argument(
        "--window",
        type=shot.parse_size,
        default=list(DEFAULT_WINDOW),
        help=f"app window size (default: {DEFAULT_WINDOW[0]}x{DEFAULT_WINDOW[1]})",
    )
    parser.add_argument(
        "--screen",
        type=shot.parse_size,
        default=list(DEFAULT_SCREEN),
        help=f"Xephyr screen size (default: {DEFAULT_SCREEN[0]}x{DEFAULT_SCREEN[1]})",
    )
    parser.add_argument("--xephyr", default="Xephyr", help="the Xephyr executable")
    parser.add_argument("--chrome", default="", help="the Chrome/Chromium executable")
    parser.add_argument(
        "--web-dir",
        default=str(WEB_DIR),
        help="the built browser shell directory (default: crates/ferrocad_web_gpui/www)",
    )
    parser.add_argument("--port", type=int, default=0, help="web server port (default: pick one)")
    parser.add_argument("--wait", type=float, default=30.0, help="seconds to wait for the app window")
    parser.add_argument(
        "--jobs",
        type=int,
        default=1,
        help="capture this many sections in parallel (each with its own X server/app)",
    )
    parser.add_argument("--xephyr-base", type=int, default=40, help=argparse.SUPPRESS)
    parser.add_argument(
        "--settings",
        default="",
        help=(
            "whole settings file applied to both sources (default: the desktop's "
            "~/.config/ferrocad/parameters.json, or a temporary seed)"
        ),
    )
    args = parser.parse_args(argv)

    sections = list(SECTIONS) if "all" in args.section else args.section
    if any(SECTIONS[section]["source"] == "xephyr" for section in sections):
        if not (Path(args.xephyr).is_file() or shutil.which(args.xephyr)):
            print(f"error: {args.xephyr} is not installed", file=sys.stderr)
            return 1
        shot._require_x11_tools()
    if any(SECTIONS[section]["source"] == "web" for section in sections):
        try:
            _find_chrome(args.chrome)
        except RuntimeError as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1

    try:
        settings, settings_workspace = resolve_capture_settings(args.settings or None)
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if args.jobs > 1 and len(sections) > 1:
        try:
            failures = _run_parallel(sections, args, settings)
        finally:
            settings_workspace.cleanup()
        return 0 if failures == 0 else 1

    try:
        desktop_sections = [s for s in sections if SECTIONS[s]["source"] != "web"]
        web_sections = [s for s in sections if SECTIONS[s]["source"] == "web"]
        session = None
        web_session = None
        try:
            # One X server + one app for the desktop figures, one Chrome page for the
            # web figures: the reloads/boots were the bulk of the capture time.
            if desktop_sections:
                session = _DesktopSession(args, settings)
            if web_sections:
                web_session = _WebSession(args, settings)
            for section in sections:
                full, close = capture(section, args, settings, session, web_session)
                print(f"wrote {full}")
                print(f"wrote {close}")
        finally:
            if session is not None:
                session.close()
            if web_session is not None:
                web_session.close()
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    finally:
        if settings_workspace is not None:
            settings_workspace.cleanup()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
