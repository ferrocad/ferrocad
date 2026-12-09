#!/usr/bin/env python3
"""Capture short animated GIFs of the desktop shell's pointer interactions.

The still figures in :mod:`ui_shots` show a control at rest. These GIFs show the
gesture: a tool switch, a Body/Face/Edge pick, an action-bar Create Box, a Move, a
pending Move and rollback, a Push/Pull drag, a Fillet scrub and a wheel flick. They
run the Parametric app in a private Xephyr server, synthesise the pointer with XTEST,
capture the window with ``xwd`` between events, and draw a synthetic cursor and a
caption on each frame.

A Web GIF is driven through the Chrome DevTools Protocol instead: one headless page
stays alive, the capture dispatches the same ``PointerEvent``s the page's own harness
uses, and it asks for a PNG between moves. Currently the shared Move gesture is the
Web section (``move-web``); the browser still lacks the Part push/pull and fillet
manipulators those other GIFs show. See ``docs/developer/workbenches/screenshot-tool.md``.

Usage::

    python3 tools/ui_gifs.py                       # every GIF
    python3 tools/ui_gifs.py --section pushpull fillet
    python3 tools/ui_gifs.py --section move move-web
    python3 tools/ui_gifs.py --section tools --keep-frames
    python3 tools/ui_gifs.py --out-dir docs/user/images

The output is ``ui-<section>.gif``. Frames are manual artefacts, like the
highlighted stills: they depend on the app, the X server and the font stack, so
they are not pinned by ``userdocs.py --check``.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import screenshot as shot
import ui_shots as stills

REPO = Path(__file__).resolve().parents[1]
DEFAULT_APP = REPO / "target" / "debug" / "ferrocad_parametric"
DEFAULT_WINDOW = (1600, 1000)
DEFAULT_SCREEN = (1800, 1200)

#: One entry per GIF.
#:
#: * ``source`` is ``"web"`` for a CDP-driven browser capture (default: Xephyr).
#: * ``crop`` is the region of the 1600×1000 window to keep.
#: * ``scale`` resizes the crop (the Fillet close-up is enlarged 2×).
#: * ``fps`` is the default frame duration.
#: * ``steps`` is the action list. Each action captures one frame:
#:   ``wait``, ``key``, ``combo`` (a real chord, ``("shift", "2")``),
#:   ``click``, ``right_click``, ``right_press``, ``right_release``, ``move``,
#:   ``press``, ``release`` and ``drag`` (a list of points while the button is
#:   held). ``wait`` is the post-action settle before the frame, so an action
#:   that starts an animation (a camera fit, a dialog opening) gets the settled
#:   frame; ``caption`` is carried forward to later frames.
GIFS = {
    "tools": {
        "crop": (0, 250, 1360, 730),
        "scale": 0.6,
        "fps": 5,
        "steps": [
            {"caption": "1 · Move", "click": (900, 450), "wait": 0.7, "duration": 1.0},
            {"caption": "1 · Rotate (press 1 again)", "key": "1", "wait": 0.6, "duration": 0.9},
            {"caption": "2 · Push/Pull", "key": "2", "wait": 0.4, "duration": 0.4},
            {"click": (1080, 400), "wait": 0.7, "duration": 1.0},
            {"caption": "3 · Fillet", "key": "3", "wait": 0.4, "duration": 0.4},
            {"click": (960, 340), "wait": 0.7, "duration": 1.0},
            {"caption": "0 · Inspect", "key": "0", "wait": 0.4, "duration": 0.4},
            {"click": (900, 450), "wait": 0.7, "duration": 1.0},
        ],
    },
    "pick": {
        "crop": (0, 0, 1300, 1000),
        "scale": 0.55,
        "fps": 5,
        "steps": [
            {"caption": "Inspect · Body", "key": "0", "wait": 0.4, "duration": 0.4},
            {"click": (900, 450), "wait": 0.7, "duration": 1.1},
            {"caption": "Inspect · Face", "click": (405, 57), "wait": 0.5, "duration": 0.7},
            {"click": (520, 148), "wait": 0.5, "duration": 0.5},
            {"click": (1080, 400), "wait": 0.7, "duration": 1.1},
            {"caption": "Inspect · Edge", "click": (405, 57), "wait": 0.5, "duration": 0.7},
            {"click": (520, 174), "wait": 0.5, "duration": 0.5},
            {"click": (960, 340), "wait": 0.7, "duration": 1.1},
        ],
    },

    "create": {
        "mutates": True,
        "crop": (0, 0, 1600, 1000),
        "scale": 0.5,
        "fps": 4,
        "steps": [
            {"caption": "Click the ⊕ Box pill", "click": (660, 968), "snap": "chrome", "wait": 0.8, "duration": 1.2},
            {"caption": "Box001 is in the document", "key": "Return", "wait": 0.9, "duration": 1.5},
        ],
    },
    "box-cut": {
        "mutates": True,
        "crop": (0, 0, 1600, 1000),
        "scale": 0.5,
        "fps": 4,
        "steps": [
            {"caption": "⊕ Box, then click a face", "click": (660, 968), "snap": "chrome", "wait": 0.6, "duration": 1.0},
            {"move": (880, 400), "wait": 0.4, "duration": 0.7},
            {"click": (880, 400), "wait": 0.8, "duration": 1.2},
            {"caption": "Size it 4 mm", "click": (120, 925), "anchor": "chrome:tool-field-w", "wait": 0.2, "duration": 0.4},
            {"key": "4", "wait": 0.3, "duration": 0.3},
            {"click": (230, 925), "anchor": "chrome:tool-field-l", "wait": 0.2, "duration": 0.3},
            {"key": "4", "wait": 0.3, "duration": 0.3},
            {"click": (340, 925), "anchor": "chrome:tool-field-h", "wait": 0.2, "duration": 0.3},
            {"key": "4", "wait": 0.4, "duration": 0.6},
            {"caption": "Choose ⊖ Cut", "click": (142, 927), "wait": 0.4, "duration": 1.0},
            {"wait": 0.4, "duration": 1.4},
            {"caption": "Cut preview", "wait": 0.4, "duration": 1.2},
            {"caption": "Enter pockets the body", "key": "Return", "wait": 3.0, "duration": 0.8},
            {"key": "Return", "wait": 0.6, "duration": 0.8},
            {"caption": "⊖ 4 mm pocket, one undo", "click": (250, 760), "wait": 1.2, "duration": 2.4},
        ],
    },
    "pending": {
        "crop": (0, 300, 1200, 700),
        "scale": 0.6,
        "fps": 5,
        "steps": [
            {"caption": "Move · drag an arrow", "click": (900, 450), "wait": 0.7, "duration": 0.9},
            {"caption": "Grab the X arrow", "move": (874, 548), "snap": "handle", "wait": 0.3, "duration": 0.5},
            {"press": (874, 548), "snap": "handle", "duration": 0.4},
            {"drag": [(890, 556), (906, 564), (922, 572)]},
            {"caption": "Pending: ✓ commits, Esc rolls back", "release": (922, 572), "wait": 0.7, "duration": 1.2},
            {"caption": "Esc rolls back", "key": "Escape", "wait": 0.7, "duration": 1.4},
        ],
    },
    "move": {
        "mutates": True,
        "crop": (430, 140, 940, 780),
        "scale": 0.65,
        "fps": 6,
        "steps": [
            {"caption": "Move · select the filleted body", "click": (900, 450), "wait": 0.7, "duration": 0.9},
            {"caption": "Grab the X arrow", "move": (874, 548), "snap": "handle", "wait": 0.3, "duration": 0.5},
            {"press": (874, 548), "snap": "handle", "duration": 0.3},
            {"drag": [(890, 556), (906, 564), (922, 572)]},
            {"caption": "Release leaves it pending", "release": (922, 572), "wait": 0.7, "duration": 1.0},
            {"move": (823, 561), "wait": 0.3, "duration": 0.4},
            {"caption": "Click ✓ to accept", "click": (823, 561), "wait": 0.8, "duration": 1.4},
        ],
    },
    "move-web": {
        "source": "web",
        "crop": (120, 60, 1080, 900),
        "scale": 0.6,
        "fps": 6,
        "steps": [
            {"caption": "Move · select the filleted body", "click": (745, 410), "wait": 0.8, "duration": 0.9},
            {"caption": "Grab the X arrow", "move": (640, 452), "snap": "handle", "wait": 0.3, "duration": 0.5},
            {"press": (640, 452), "snap": "handle", "duration": 0.3},
            {"drag": [(655, 460), (670, 468), (685, 476), (690, 482)]},
            {"caption": "Release leaves it pending", "release": (690, 482), "wait": 0.7, "duration": 1.0},
            {"move": (628, 482), "wait": 0.3, "duration": 0.4},
            {"caption": "Click ✓ to accept", "click": (628, 482), "wait": 0.8, "duration": 1.4},
        ],
    },
    "pushpull": {
        "mutates": True,
        "crop": (700, 160, 620, 500),
        "fps": 6,
        "steps": [
            {"caption": "Push/Pull · click a face", "key": "2", "wait": 0.5, "duration": 0.5},
            {"click": (1080, 400), "wait": 0.7, "duration": 0.9},
            {"caption": "Drag the amber stem", "move": (1080, 465), "snap": "handle", "wait": 0.3, "duration": 0.4},
            {"press": (1080, 465), "snap": "handle", "duration": 0.4},
            {"drag": [(1095, 473), (1110, 481), (1125, 489), (1140, 497), (1155, 505)]},
            {"caption": "Release to commit", "release": (1155, 505), "wait": 0.9, "duration": 1.5},
        ],
    },
    "fillet": {
        "mutates": True,
        "crop": (980, 260, 300, 200),
        "scale": 2.0,
        "fps": 6,
        "steps": [
            {"caption": "Fillet · select the top-right edge", "key": "3", "wait": 0.5, "duration": 0.5},
            {"click": (1062, 340), "wait": 0.7, "duration": 0.9},
            {"caption": "Drag the radius arc", "move": (1080, 357), "snap": "handle", "wait": 0.3, "duration": 0.4},
            {"press": (1080, 357), "snap": "handle", "duration": 0.4},
            {"drag": [(1086, 362), (1092, 367), (1098, 372), (1104, 377)]},
            {"caption": "Release to commit", "release": (1104, 377), "wait": 0.9, "duration": 1.5},
        ],
    },
    "chamfer": {
        "mutates": True,
        "crop": (0, 0, 1600, 1000),
        "scale": 0.5,
        "fps": 4,
        "steps": [
            {"caption": "3 · select the chamfer band", "key": "3", "wait": 0.4, "duration": 0.6},
            {"click": (405, 57), "wait": 0.3, "duration": 0.4},
            {"click": (520, 174), "wait": 0.3, "duration": 0.4},
            {"click": (1062, 340), "wait": 1.0, "duration": 1.6},
            {"caption": "D1 / D2 seeded from the feature", "wait": 0.6, "duration": 1.4},
            {"caption": "Drag to edit", "move": (1080, 357), "snap": "handle", "wait": 0.3, "duration": 0.5},
            {"press": (1080, 357), "snap": "handle", "duration": 0.4},
            {"drag": [(1086, 362), (1092, 367), (1098, 372)]},
            {"caption": "Pending: ✓ applies · ✗ discards", "release": (1098, 372), "wait": 1.0, "duration": 2.0},
            {"move": (1170, 444), "wait": 0.4, "duration": 0.6},
            {"caption": "Click ✓ to apply", "click": (1170, 444), "wait": 3.0, "duration": 1.4},
            {"key": "4", "wait": 0.6, "duration": 0.6},
            {"caption": "Chamfer applied", "click": (300, 760), "wait": 1.2, "duration": 2.4},
        ],
    },
    "wheel": {
        "crop": (620, 260, 480, 380),
        "scale": 1.5,
        "fps": 5,
        "steps": [
            {"caption": "Right-press for the object verbs", "click": (900, 450), "wait": 0.6, "duration": 0.7},
            {"right_press": (900, 450), "wait": 0.5, "duration": 0.9},
            {"caption": "Flick to a wedge", "move": (972, 410), "wait": 0.6, "duration": 0.8},
            {"caption": "Release on Rotate", "right_release": (972, 410), "wait": 0.6, "duration": 0.8},
            {"caption": "Click the body to re-arm the rings", "click": (900, 450), "wait": 0.8, "duration": 1.4},
        ],
    },

    # --- Sculpt (run with `--app-bin target/debug/ferrocad_sculpt`) -------------
    "cage-add": {
        "mutates": True,
        "crop": (0, 0, 1600, 1000),
        "scale": 0.5,
        "fps": 4,
        "steps": [
            {"caption": "Click Mesh: Create Cage", "click": (786, 970), "anchor": "chrome:creation-pill-2", "wait": 0.6, "duration": 1.4},
            {"caption": "Enter creates the cage", "key": "Return", "wait": 1.2, "duration": 1.8},
            {"caption": "Esc leaves it where it was made", "key": "Escape", "wait": 0.8, "duration": 1.6},
            {"caption": "A new cage, beside the sample", "wait": 0.5, "duration": 2.0},
        ],
    },
    "cage-edit": {
        "mutates": True,
        "crop": (780, 330, 600, 460),
        "fps": 5,
        "steps": [
            {"caption": "2 · Push/Pull, then pick the cage", "key": "2", "wait": 0.4, "duration": 0.6},
            {"click": (1050, 500), "wait": 0.8, "duration": 1.2},
            {"caption": "Drag a control point", "move": (948, 601), "anchor": "handle:manipulator:cage_point:Point0", "wait": 0.4, "duration": 0.6},
            {"press": (948, 601), "anchor": "handle:manipulator:cage_point:Point0", "duration": 0.4},
            {"drag": [(936, 613), (924, 625), (912, 637), (898, 651)]},
            {"caption": "The hull follows the drag", "release": (898, 651), "wait": 0.9, "duration": 1.6},
            {"caption": "✓ applies the edit, ✗ or Esc discards", "wait": 0.5, "duration": 2.6},
        ],
    },

    # --- Sculpt from an empty document -----------------------------------------
    #
    # `document: "empty"` starts the session on a saved document with no objects
    # instead of the packaged sample, so the figure shows the whole story: a blank
    # viewport, the cage the tool builds at the origin, and the view framed on it.
    # The cage is 40 × 30 × 20 mm, so the startup camera (a 2-unit sample) sits
    # **inside** it until `Fit` runs; that step is part of the demo.
    "cage-place": {
        "document": "empty",
        "mutates": True,
        "crop": (600, 240, 800, 560),
        "scale": 0.75,
        "fps": 4,
        "steps": [
            {"caption": "An empty document", "wait": 0.6, "duration": 1.8},
            {"caption": "Mesh: Create Cage", "click": (786, 970), "anchor": "chrome:creation-pill-2", "wait": 1.2, "duration": 1.6},
            {"caption": "Fit brings the new cage into view", "move": (1519, 200), "wait": 0.4, "duration": 0.6},
            {"click": (1519, 200), "duration": 0.3},
            {"wait": 1.4, "duration": 1.6},
            {"caption": "A 40 × 30 × 20 cage and its preview", "wait": 0.6, "duration": 2.4},
        ],
    },
    "cage-points": {
        "document": "empty",
        "mutates": True,
        "crop": (700, 280, 620, 440),
        "scale": 1.0,
        "fps": 5,
        "steps": [
            {"caption": "Create the cage on an empty document", "click": (786, 970), "anchor": "chrome:creation-pill-2", "wait": 1.2, "duration": 1.0},
            {"move": (1519, 200), "wait": 0.3, "duration": 0.3},
            {"click": (1519, 200), "wait": 1.4, "duration": 1.0},
            {"caption": "2 · Push/Pull arms the grip", "key": "2", "wait": 0.4, "duration": 0.8},
            {"click": (960, 470), "wait": 0.9, "duration": 1.0},
            {"caption": "Drag a control point", "move": (1171, 546), "anchor": "handle:manipulator:cage_point:Point2", "wait": 0.4, "duration": 0.6},
            {"press": (1171, 546), "anchor": "handle:manipulator:cage_point:Point2", "duration": 0.4},
            {"drag": [(1191, 537), (1211, 528), (1231, 519), (1251, 510)]},
            {"caption": "The hull and preview follow the drag", "release": (1251, 510), "wait": 0.9, "duration": 1.6},
            {"caption": "Enter applies, Esc puts it back", "wait": 0.5, "duration": 2.0},
            {"key": "Return", "wait": 1.2, "duration": 0.4},
            {"caption": "The point is committed", "wait": 2.0, "duration": 2.4},
        ],
    },
    "cage-fullness": {
        "document": "empty",
        "mutates": True,
        "crop": (620, 280, 760, 440),
        "scale": 1.0,
        "fps": 4,
        "steps": [
            {"caption": "Create the cage on an empty document", "click": (786, 970), "anchor": "chrome:creation-pill-2", "wait": 1.2, "duration": 1.0},
            {"move": (1519, 200), "wait": 0.3, "duration": 0.3},
            {"click": (1519, 200), "wait": 1.4, "duration": 1.0},
            {"caption": "7 · the Mesh pill, then Shift+2 for Edit Cage", "key": "7", "wait": 0.5, "duration": 0.6},
            {"combo": ("shift", "2"), "wait": 1.2, "duration": 1.4},
            {"caption": "Levels and Fullness", "move": (1120, 447), "wait": 0.4, "duration": 0.6},
            {"click": (1120, 447), "wait": 0.5, "duration": 0.8},
            {"key": "BackSpace", "wait": 0.2, "duration": 0.2},
            {"key": "BackSpace", "wait": 0.2, "duration": 0.2},
            {"key": "BackSpace", "wait": 0.2, "duration": 0.2},
            {"caption": "Fullness 0.3", "key": "0", "wait": 0.2, "duration": 0.3},
            {"key": "period", "wait": 0.2, "duration": 0.3},
            {"key": "3", "wait": 0.5, "duration": 0.8},
            {"caption": "Enter applies", "key": "Return", "wait": 1.6, "duration": 0.4},
            {"caption": "Fullness 0.3: the surface follows the cage", "wait": 2.0, "duration": 3.0},
        ],
    },
}


#: The native serializer's shape for a document with no objects.
#:
#: A saved `.ferrocad` is JSON (see `Sculpt`'s persistence note), so an empty document
#: is this and nothing else: no interpreter, no app boot, no hidden objects.
def empty_document(path: Path) -> Path:
    """Write an empty native document and return its path."""
    path.write_text(
        json.dumps(
            {"format": "ferrocad", "version": 1, "name": "CageDemo", "objects": []}
        ),
        encoding="utf-8",
    )
    return path


def _launch(
    display: str, args, settings: Path
) -> tuple[subprocess.Popen, str, int, int, tempfile.TemporaryDirectory]:
    """Start the app on ``display`` and return its process, window and origin.

    The returned workspace holds the throwaway parameter file (a copy of
    ``settings``) and empty mod set from
    :func:`ui_shots.desktop_capture_config`; the caller cleans it up after the
    app exits.
    """
    app = stills._app_binary(Path(args.app_bin))
    workspace, app_args, capture_env = stills.desktop_capture_config(app, settings)
    proc = None
    try:
        env = dict(os.environ)
        env["DISPLAY"] = display
        env["WAYLAND_DISPLAY"] = ""
        env["XDG_SESSION_TYPE"] = "x11"
        env.update(capture_env)
        proc = subprocess.Popen(
            app_args,
            cwd=REPO,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        window = shot._wait_for_window(
            display, "FerroCAD", args.wait, proc, Path("/tmp/ui-gifs.log")
        )
        wid, name, *_ = window
        time.sleep(1.0)
        shot._resize_window(display, wid, list(args.window))
        time.sleep(2.0)
        window = shot._find_window(display, name) or window
        wid, name, width, height, x, y = window
        if (width, height) != tuple(args.window):
            raise RuntimeError(
                f"the app window is {width}x{height}, expected "
                f"{args.window[0]}x{args.window[1]}; increase --screen"
            )
        return proc, wid, x, y, workspace
    except Exception:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        workspace.cleanup()
        raise


def _focus(display: str, wid: str):
    from Xlib import X, display as xdisplay

    xd = xdisplay.Display(display)
    win = xd.create_resource_object("window", int(wid, 16))
    win.set_input_focus(X.RevertToParent, X.CurrentTime)
    xd.sync()
    return xd, win


def _button(display, root, x: int, y: int, button: int, press: bool) -> None:
    from Xlib import X
    from Xlib.ext import xtest

    root.warp_pointer(x, y)
    display.sync()
    time.sleep(0.12)
    kind = X.ButtonPress if press else X.ButtonRelease
    xtest.fake_input(display, kind, button)
    display.sync()


def _cursor(draw, x: float, y: float, pressed: bool) -> None:
    points = [
        (x, y),
        (x, y + 19),
        (x + 5, y + 14),
        (x + 9, y + 22),
        (x + 13, y + 20),
        (x + 9, y + 12),
        (x + 16, y + 12),
    ]
    fill = (255, 96, 96) if pressed else (250, 250, 250)
    draw.polygon(points, fill=fill, outline=(0, 0, 0))
    if pressed:
        draw.ellipse((x - 7, y - 7, x + 7, y + 7), outline=(72, 229, 255), width=2)


def _caption(draw, text: str) -> None:
    font = stills._font(20)
    width = draw.textlength(text, font=font)
    draw.rounded_rectangle(
        (12, 12, 12 + width + 24, 12 + 36), radius=8, fill=(15, 20, 28, 235)
    )
    draw.text((24, 18), text, fill=(72, 229, 255), font=font)


def _render(
    raw: Path,
    spec: dict,
    pointer: tuple[int, int] | None,
    pressed: bool,
    caption: str | None,
):
    from PIL import Image, ImageDraw

    with Image.open(raw) as opened:
        image = opened.convert("RGB")
    x, y, width, height = spec["crop"]
    image = image.crop((x, y, x + width, y + height))
    scale = spec.get("scale", 1.0)
    if scale != 1.0:
        image = image.resize(
            (round(width * scale), round(height * scale)),
            Image.Resampling.LANCZOS,
        )
    draw = ImageDraw.Draw(image)
    if pointer is not None:
        px = (pointer[0] - x) * scale
        py = (pointer[1] - y) * scale
        _cursor(draw, px, py, pressed)
    if caption:
        _caption(draw, caption)
    return image


def _save(frames: list, durations: list[int], out: Path) -> None:
    from PIL import Image

    # A 128-colour palette built from the resting first frame is all grey and black
    # (the tool GIF's first frame has no handle yet), so every later frame's accent
    # (the cyan scrubber, the amber stem, the green Y badge) collapses to grey. Build
    # the palette from a composite of every frame instead and give it the GIF maximum
    # of 256 colours, so a colour that appears only mid-gesture still has an entry.
    composite = Image.new(
        "RGB",
        (sum(frame.width for frame in frames), max(frame.height for frame in frames)),
    )
    offset = 0
    for frame in frames:
        composite.paste(frame, (offset, 0))
        offset += frame.width
    palette = composite.quantize(colors=256, method=Image.Quantize.MEDIANCUT)
    indexed = [
        frame.quantize(palette=palette, dither=Image.Dither.NONE) for frame in frames
    ]
    out.parent.mkdir(parents=True, exist_ok=True)
    indexed[0].save(
        out,
        save_all=True,
        append_images=indexed[1:],
        duration=durations,
        loop=0,
        optimize=True,
        disposal=2,
    )


def _web_pointer(action: str, x: int, y: int, buttons: int) -> str:
    """A PointerEvent on the page's canvas, the way the harness dispatches it."""
    return (
        "(() => { const c = document.querySelector('canvas'); if (!c) return false; "
        "c.dispatchEvent(new PointerEvent('%s', { pointerId: 1, pointerType: 'mouse', "
        "isPrimary: true, clientX: %d, clientY: %d, buttons: %d, "
        "bubbles: true, cancelable: true })); return true; })()"
        % (action, x, y, buttons)
    )


def _point(step: dict, key: str, report: dict | None) -> tuple[int, int]:
    """A step's window point: its ``anchor``/``snap`` from the report, else its literal.

    A capture resolves a control or handle through the shell's inspect report when
    the step asks for it (``anchor`` names a selector or handle; ``snap`` snaps a
    guessed point to the nearest chrome rect or handle stroke). When the report is
    missing or nothing is near, the authored coordinate is used unchanged.
    """
    literal = step[key]
    anchor = step.get("anchor")
    if anchor:
        point = stills.anchor_point(report, anchor)
        if point:
            return point
    kind = step.get("snap")
    if kind:
        point = stills.snap_point(report, kind, literal)
        if point:
            return point
    return (int(literal[0]), int(literal[1]))


def _shifted(point, offset) -> tuple[int, int]:
    """A relative drag point, moved by the gesture's anchor offset."""
    return (int(point[0]) + offset[0], int(point[1]) + offset[1])


def _anchored(step: dict, key: str, report: dict | None, offset: list) -> tuple[int, int]:
    """Resolve a press/hover and record its offset for the rest of the gesture."""
    literal = step[key]
    point = _point(step, key, report)
    offset[0] = point[0] - int(literal[0])
    offset[1] = point[1] - int(literal[1])
    return point


def _moved(step: dict, report: dict | None, offset: list) -> tuple[int, int]:
    """A hover: snap it when asked (and re-anchor), else shift by the gesture offset."""
    if step.get("anchor") or step.get("snap"):
        return _anchored(step, "move", report, offset)
    return _shifted(step["move"], offset)


def capture_web(section: str, spec: dict, args, settings: Path) -> Path:
    """Record a Web gesture by driving the page through the Chrome DevTools Protocol.

    The still capture can use Chrome's one-shot `--screenshot`; a GIF needs frames
    between pointer moves, so this keeps one headless page alive and asks it for a
    PNG after each synthetic `PointerEvent`. The page's own harness dispatches the
    same events on its canvas (see `www/index.html`), so this is the browser's real
    input path, not a reimplementation of the shell.
    """
    try:
        import requests
        import websocket
    except ImportError as exc:  # pragma: no cover - environment dependent
        raise RuntimeError(
            "Web GIFs need `requests` and `websocket-client` "
            "(`pip install requests websocket-client`)"
        ) from exc

    web_dir = Path(args.web_dir)
    if not (web_dir / "pkg").is_dir():
        raise RuntimeError(
            f"{web_dir}/pkg is missing; build it with "
            "`crates/ferrocad_web_gpui/run.sh --build-only`"
        )
    chrome = stills._find_chrome(args.chrome)
    port = stills._free_port()
    served = web_dir / f"capture-gif-settings-{port}.json"
    shutil.copyfile(settings, served)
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
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    stills._wait_for_port(port)

    debug = stills._free_port()
    profile = tempfile.TemporaryDirectory(
        prefix="ferrocad-gif-chrome-", ignore_cleanup_errors=True
    )
    # The doc figures (and this GIF's gesture coordinates) are authored against
    # the open inspector column, which the browser shell closes by default; and
    # the `settings_file` seed keeps the grid and gizmo values in step with the
    # stills. Both mirror `ui_shots._capture_web`.
    parts = [
        part
        for part in spec.get("query", "runtime=pywasm,js").lstrip("?").split("&")
        if part
    ]
    if not any(part.startswith("panels=") for part in parts):
        parts.append("panels=1")
    # The inspect probe publishes the chrome rects and projected handles to
    # `window.__ferrocadInspect`, so a gesture resolves its targets with the same
    # report the desktop writes to `FERROCAD_INSPECT_OUT`.
    if not any(part.startswith("inspect=") for part in parts):
        parts.append("inspect=1")
    parts.append(f"settings_file={served.name}")
    url = f"http://127.0.0.1:{port}/?{'&'.join(parts)}"
    chrome_proc = subprocess.Popen(
        [
            chrome,
            "--headless=new",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--enable-gpu",
            "--window-size=1600,1000",
            f"--remote-debugging-port={debug}",
            f"--user-data-dir={profile.name}",
            "--no-first-run",
            "--no-default-browser-check",
            "--no-proxy-server",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    stills._wait_for_port(debug)

    ws = None
    try:
        target = None
        for _ in range(100):
            for item in requests.get(
                f"http://127.0.0.1:{debug}/json", timeout=2
            ).json():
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
        lines: list[str] = []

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

        def cdp(method: str, **params):
            nonlocal sequence
            sequence += 1
            # A screenshot or navigation can take longer than the readiness
            # poll's short timeout.
            ws.settimeout(30)
            ws.send(json.dumps({"id": sequence, "method": method, "params": params}))
            while True:
                message = json.loads(ws.recv())
                if message.get("id") == sequence:
                    if "error" in message:
                        raise RuntimeError(message["error"])
                    return message.get("result", {})
                absorb(message)

        def evaluate(expression: str):
            answer = cdp(
                "Runtime.evaluate",
                expression=expression,
                returnByValue=True,
                awaitPromise=True,
            )
            return answer.get("result", {}).get("value")

        cdp("Page.enable")
        cdp("Runtime.enable")
        cdp("Log.enable")
        # Without an explicit metrics override the page can lay out at Chrome's
        # default viewport while `Page.captureScreenshot` uses another, which is
        # what produced the black band and the upward shift in the old GIF.
        width, height = spec.get("window", stills.DEFAULT_WINDOW)
        cdp(
            "Emulation.setDeviceMetricsOverride",
            width=width,
            height=height,
            deviceScaleFactor=1,
            mobile=False,
        )
        cdp("Page.navigate", url=url)

        # Wait for the shell's own readiness lines (the document drawn and the
        # query harness finished), exactly as the still capture does. The old
        # fixed 2 s sleep could fire while GPUI was still laying out, capturing
        # a short canvas and the black band below it.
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

        frames: list = []
        durations: list[int] = []
        pointer: tuple[int, int] | None = None
        pressed = False
        caption: str | None = None
        default = int(1000 / spec.get("fps", 6))
        offset = [0, 0]

        def report():
            raw = evaluate("window.__ferrocadInspect || null")
            if not raw:
                return None
            try:
                return json.loads(raw)
            except (TypeError, ValueError):
                return None

        with tempfile.TemporaryDirectory(prefix="ferrocad-gif-web-") as tmp:
            tmp_path = Path(tmp)
            frame_dir = Path(args.frames_dir) / section if args.keep_frames else None
            if frame_dir:
                frame_dir.mkdir(parents=True, exist_ok=True)

            def snap(hold: float | None = None) -> None:
                raw = tmp_path / f"frame-{len(frames):03d}.png"
                data = cdp("Page.captureScreenshot", format="png")["data"]
                raw.write_bytes(base64.b64decode(data))
                image = _render(raw, spec, pointer, pressed, caption)
                frames.append(image)
                durations.append(int(hold * 1000) if hold else default)
                if frame_dir:
                    image.save(frame_dir / f"{len(frames) - 1:03d}.png")

            if spec.get("intro", True):
                snap(hold=0.8)
            for step in spec["steps"]:
                if step.get("caption"):
                    caption = step["caption"]
                if "click" in step:
                    x, y = _point(step, "click", report())
                    pointer = (x, y)
                    evaluate(_web_pointer("pointerdown", x, y, 1))
                    evaluate(_web_pointer("pointerup", x, y, 0))
                    time.sleep(step.get("wait", 0.5))
                elif "move" in step:
                    x, y = _moved(step, report(), offset)
                    pointer = (x, y)
                    evaluate(_web_pointer("pointermove", x, y, 0))
                    time.sleep(step.get("wait", 0.3))
                elif "press" in step:
                    x, y = _anchored(step, "press", report(), offset)
                    pointer = (x, y)
                    evaluate(_web_pointer("pointerdown", x, y, 1))
                    pressed = True
                    time.sleep(step.get("wait", 0.2))
                elif "drag" in step:
                    for raw in step["drag"]:
                        x, y = _shifted(raw, offset)
                        pointer = (x, y)
                        evaluate(_web_pointer("pointermove", x, y, 1))
                        time.sleep(0.15)
                        snap(hold=0.12)
                    continue
                elif "release" in step:
                    x, y = _shifted(step["release"], offset)
                    pointer = (x, y)
                    evaluate(_web_pointer("pointerup", x, y, 0))
                    pressed = False
                    offset[0] = offset[1] = 0
                    time.sleep(step.get("wait", 0.8))
                elif "wait" in step:
                    time.sleep(step["wait"])
                else:
                    raise RuntimeError(f"unknown Web step {step!r}")
                snap(hold=step.get("duration"))

        out = Path(args.out_dir) / f"ui-{section}.gif"
        _save(frames, durations, out)
        return out
    finally:
        if ws is not None:
            ws.close()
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
        served.unlink(missing_ok=True)
        profile.cleanup()


def capture_session(section: str, spec: dict, args, session) -> Path:
    """Record one desktop gesture on the shared session, frame by frame.

    Frames are gated on the render counter (`wait_render`/`wait_settle`) instead of
    fixed sleeps, and the app is reused across gestures that do not mutate the
    document; the caller restarts it only for the mutating ones.
    """
    frames: list = []
    durations: list[int] = []
    pointer: tuple[int, int] | None = None
    pressed = False
    caption: str | None = None
    default = int(1000 / spec.get("fps", 6))
    offset = [0, 0]

    with tempfile.TemporaryDirectory(prefix="ferrocad-gif-") as tmp:
        tmp_path = Path(tmp)
        frame_dir = Path(args.frames_dir) / section if args.keep_frames else None
        if frame_dir:
            frame_dir.mkdir(parents=True, exist_ok=True)

        def snap(hold: float | None = None) -> None:
            raw = tmp_path / f"frame-{len(frames):03d}.png"
            shot._capture_window(session.display, session.wid, raw, None)
            # `xwd` can move the input focus to the root; restore it before the next
            # synthetic key or button event.
            from Xlib import X

            win = session.xd.create_resource_object("window", int(session.wid, 16))
            win.set_input_focus(X.RevertToParent, X.CurrentTime)
            session.xd.sync()
            image = _render(raw, spec, pointer, pressed, caption)
            frames.append(image)
            durations.append(int(hold * 1000) if hold else default)
            if frame_dir:
                image.save(frame_dir / f"{len(frames) - 1:03d}.png")

        if spec.get("intro", True):
            session._move_to(args.window[0] // 2, args.window[1] // 2)
            session.wait_settle(0.25)
            snap(hold=0.8)
        for step in spec["steps"]:
            report = stills.read_inspect(session.inspect)
            if step.get("caption"):
                caption = step["caption"]
            if "key" in step:
                session._tap_key(step["key"])
            elif "click" in step:
                px, py = _point(step, "click", report)
                pointer = (px, py)
                session._click(px, py, 1)
            elif "right_click" in step:
                px, py = _point(step, "right_click", report)
                pointer = (px, py)
                session._click(px, py, 3)
            elif "right_press" in step:
                px, py = _anchored(step, "right_press", report, offset)
                pointer = (px, py)
                session._move_to(px, py)
                session._button(3, True)
                pressed = True
            elif "right_release" in step:
                px, py = _shifted(step["right_release"], offset)
                pointer = (px, py)
                session._button(3, False)
                pressed = False
                offset[0] = offset[1] = 0
            elif "move" in step:
                px, py = _moved(step, report, offset)
                pointer = (px, py)
                session._move_to(px, py)
            elif "press" in step:
                px, py = _anchored(step, "press", report, offset)
                pointer = (px, py)
                session._move_to(px, py)
                session._button(1, True)
                pressed = True
            elif "release" in step:
                px, py = _shifted(step["release"], offset)
                pointer = (px, py)
                session._button(1, False)
                pressed = False
                offset[0] = offset[1] = 0
            elif "drag" in step:
                for raw_point in step["drag"]:
                    px, py = _shifted(raw_point, offset)
                    pointer = (px, py)
                    session._move_to(px, py)
                    snap(hold=0.12)
                continue
            elif "combo" in step:
                modifier, name = step["combo"]
                stills._send_combo(session.xd, modifier, name)
                session.last_rev = session.wait_render(session.last_rev)
            elif "wait" in step:
                session.wait_settle(step["wait"])
            else:  # pragma: no cover - a malformed GIFS entry
                raise RuntimeError(f"unknown step {step!r}")
            # A key or a click can start an animation (a camera fit, a dialog opening or
            # closing, a mesh recompute); its frame has to be the settled one, or the
            # snapshot shows the pre-action state and the GIF loses the beat. The
            # explicit `wait` step does the same thing, so this only covers the actions
            # that carry their own settle time.
            if step.get("wait") and "wait" not in step:
                session.wait_settle(step["wait"])
            snap(hold=step.get("duration"))

    out = Path(args.out_dir) / f"ui-{section}.gif"
    _save(frames, durations, out)
    return out


def capture(section: str, spec: dict, args, display: str, settings: Path) -> Path:
    from Xlib import X

    proc, wid, x, y, workspace = _launch(display, args, settings)
    xd, win = _focus(display, wid)
    root = xd.screen().root
    # The shell publishes its inspect report here; a step may resolve a control or
    # handle through it instead of a hard-coded pixel. `offset` carries a snapped
    # press into the following drag points of the same gesture.
    inspect = stills.inspect_path(workspace)
    offset = [0, 0]
    frames: list = []
    durations: list[int] = []
    pointer: tuple[int, int] | None = None
    pressed = False
    caption: str | None = None
    default = int(1000 / spec.get("fps", 6))

    with tempfile.TemporaryDirectory(prefix="ferrocad-gif-") as tmp:
        tmp_path = Path(tmp)
        frame_dir = Path(args.frames_dir) / section if args.keep_frames else None
        if frame_dir:
            frame_dir.mkdir(parents=True, exist_ok=True)

        def snap(hold: float | None = None) -> None:
            raw = tmp_path / f"frame-{len(frames):03d}.png"
            shot._capture_window(display, wid, raw, None)
            # `xwd` can move the input focus back to the root, so restore it
            # before the next synthetic key or button event.
            win.set_input_focus(X.RevertToParent, X.CurrentTime)
            xd.sync()
            image = _render(raw, spec, pointer, pressed, caption)
            frames.append(image)
            durations.append(int(hold * 1000) if hold else default)
            if frame_dir:
                image.save(frame_dir / f"{len(frames) - 1:03d}.png")

        try:
            if spec.get("intro", True):
                # Wake the viewport after the resize so its camera fit matches
                # the 1600×1000 session; without an input event the first frame
                # can keep the fit from the smaller startup window.
                root.warp_pointer(
                    x + args.window[0] // 2, y + args.window[1] // 2
                )
                xd.sync()
                time.sleep(0.8)
                snap(hold=0.8)
            for step in spec["steps"]:
                report = stills.read_inspect(inspect)
                if step.get("caption"):
                    caption = step["caption"]
                if "key" in step:
                    stills._send_key(xd, step["key"])
                    time.sleep(step.get("wait", 0.35))
                elif "click" in step:
                    px, py = _point(step, "click", report)
                    pointer = (px, py)
                    stills._send_click(xd, root, x + px, y + py)
                    time.sleep(step.get("wait", 0.5))
                elif "right_click" in step:
                    px, py = _point(step, "right_click", report)
                    pointer = (px, py)
                    _button(xd, root, x + px, y + py, 3, True)
                    time.sleep(0.05)
                    _button(xd, root, x + px, y + py, 3, False)
                    time.sleep(step.get("wait", 0.5))
                elif "right_press" in step:
                    px, py = _anchored(step, "right_press", report, offset)
                    pointer = (px, py)
                    _button(xd, root, x + px, y + py, 3, True)
                    pressed = True
                    time.sleep(step.get("wait", 0.4))
                elif "right_release" in step:
                    px, py = _shifted(step["right_release"], offset)
                    pointer = (px, py)
                    _button(xd, root, x + px, y + py, 3, False)
                    pressed = False
                    offset[0] = offset[1] = 0
                    time.sleep(step.get("wait", 0.8))
                elif "move" in step:
                    px, py = _moved(step, report, offset)
                    pointer = (px, py)
                    root.warp_pointer(x + px, y + py)
                    xd.sync()
                    time.sleep(step.get("wait", 0.3))
                elif "press" in step:
                    px, py = _anchored(step, "press", report, offset)
                    pointer = (px, py)
                    _button(xd, root, x + px, y + py, 1, True)
                    pressed = True
                    time.sleep(step.get("wait", 0.2))
                elif "release" in step:
                    px, py = _shifted(step["release"], offset)
                    pointer = (px, py)
                    _button(xd, root, x + px, y + py, 1, False)
                    pressed = False
                    offset[0] = offset[1] = 0
                    time.sleep(step.get("wait", 0.8))
                elif "drag" in step:
                    for raw in step["drag"]:
                        px, py = _shifted(raw, offset)
                        pointer = (px, py)
                        root.warp_pointer(x + px, y + py)
                        xd.sync()
                        time.sleep(0.2)
                        snap(hold=0.12)
                    continue
                elif "wait" in step:
                    time.sleep(step["wait"])
                else:
                    raise RuntimeError(f"unknown step {step!r}")
                snap(hold=step.get("duration"))
        finally:
            xd.close()
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
            # After the app has stopped: it writes the parameter file on exit.
            workspace.cleanup()

    out = Path(args.out_dir) / f"ui-{section}.gif"
    _save(frames, durations, out)
    return out


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--section",
        nargs="+",
        choices=("all", *GIFS),
        default=["all"],
        help="which GIFs to capture",
    )
    parser.add_argument("--out-dir", default="docs/user/images")
    parser.add_argument(
        "--open-doc",
        default="",
        help="open a saved document at boot instead of the packaged sample",
    )
    parser.add_argument("--app-bin", default=str(DEFAULT_APP))
    parser.add_argument("--window", type=int, nargs=2, default=DEFAULT_WINDOW)
    parser.add_argument("--screen", type=int, nargs=2, default=DEFAULT_SCREEN)
    parser.add_argument("--xephyr", default="Xephyr")
    parser.add_argument("--parent-display", default=os.environ.get("DISPLAY"))
    parser.add_argument("--chrome", default="", help="the Chrome/Chromium executable")
    parser.add_argument(
        "--web-dir",
        default=str(stills.WEB_DIR),
        help="the built browser shell directory",
    )
    parser.add_argument("--wait", type=float, default=20.0)
    parser.add_argument(
        "--settings",
        default="",
        help=(
            "whole settings file applied to the app (default: the desktop's "
            "~/.config/ferrocad/parameters.json, or a temporary seed)"
        ),
    )
    parser.add_argument(
        "--frames-dir",
        default="target/gif-frames",
        help="where --keep-frames writes the processed frames",
    )
    parser.add_argument(
        "--keep-frames",
        action="store_true",
        help="also write the cropped frames under --frames-dir",
    )
    args = parser.parse_args(argv)

    if not args.parent_display:
        print("error: no parent X display; set DISPLAY", file=sys.stderr)
        return 1
    if not Path(args.app_bin).is_file():
        print(
            f"error: {args.app_bin} is not built; run `cargo build -p "
            "ferrocad_parametric`",
            file=sys.stderr,
        )
        return 1
    if shutil.which(args.xephyr) is None:
        print(f"error: {args.xephyr} is not on PATH", file=sys.stderr)
        return 1

    sections = list(GIFS) if "all" in args.section else args.section
    desktop_sections = [section for section in sections if GIFS[section].get("source") != "web"]
    web_sections = [section for section in sections if GIFS[section].get("source") == "web"]
    if desktop_sections:
        if not args.parent_display:
            print("error: no parent X display; set DISPLAY", file=sys.stderr)
            return 1
        if not Path(args.app_bin).is_file():
            print(
                f"error: {args.app_bin} is not built; run `cargo build -p "
                "ferrocad_parametric`",
                file=sys.stderr,
            )
            return 1
        if shutil.which(args.xephyr) is None:
            print(f"error: {args.xephyr} is not on PATH", file=sys.stderr)
            return 1
    try:
        settings, settings_workspace = stills.resolve_capture_settings(
            args.settings or None
        )
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    display = xephyr = None
    try:
        if desktop_sections:
            # Non-mutating gestures first, so they share one app; a gesture that
            # commits a document edit marks the app dirty and the next one restarts it
            # (there is no revert-to-sample command). One X server serves them all.
            ordered = sorted(
                desktop_sections, key=lambda name: bool(GIFS[name].get("mutates"))
            )
            session = stills._DesktopSession(args, settings)
            try:
                dirty = False
                # The session boots on the `--open-doc` (or the packaged sample); a section
                # that asks for a different start restarts it before its gesture runs.
                cli_document = getattr(args, "open_doc", "")
                current = cli_document
                empty = Path(settings_workspace.name) / "empty.ferrocad"
                for section in ordered:
                    spec = GIFS[section]
                    wanted = (
                        str(empty_document(empty))
                        if spec.get("document") == "empty"
                        else cli_document
                    )
                    args.open_doc = wanted
                    if wanted != current or dirty:
                        session.restart()
                        dirty = False
                        current = wanted
                    else:
                        session.reset()
                    out = capture_session(section, spec, args, session)
                    print(f"wrote {out}")
                    if spec.get("mutates"):
                        dirty = True
            finally:
                session.close()
        for section in web_sections:
            out = capture_web(section, GIFS[section], args, settings)
            print(f"wrote {out}")
    finally:
        if settings_workspace is not None:
            settings_workspace.cleanup()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
