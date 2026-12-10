#!/usr/bin/env python3
"""Regenerate every Sculpt explanation figure in one run.

The Sculpt page (`docs/user/explanation/sculpt.md`) needs four desktop artefacts
and a browser still:

* `sculpt-edition-window.png` — the cold-start window (title bar over an empty
  viewport);
* `ui-cage-add.gif` — place a cage from scratch;
* `ui-cage-edit.gif` — drag one control point of the cage that *cage-add* just
  built (the recording continues from the same document);
* `ui-cage-fullness.gif` — sweep `Fullness` across its range;
* `sculpt-edition-web.png` — the same edition in the browser (`?edition=sculpt`).

The still and the first two GIFs share **one** app boot, so the cage `cage-add`
creates is the cage `cage-edit` immediately edits. `cage-fullness` restarts once
onto an empty saved document. The browser still is a separate headless Chrome
page.

This replaces the Sculpt entries that used to live in `ui_gifs.py`/`ui_shots.py`;
those remain for the other workbenches. The output names match what the page
already links, so no copying or renaming is needed.

Usage::

    python3 tools/sculpt_docs.py
    python3 tools/sculpt_docs.py --keep-frames
    python3 tools/sculpt_docs.py --only cage-fullness
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile
import time
from pathlib import Path

import ui_gifs as gifs
import ui_shots as stills

REPO = Path(__file__).resolve().parents[1]
DEFAULT_APP = REPO / "target" / "debug" / "ferrocad_sculpt"
OUT_DIR = REPO / "docs" / "user" / "images"


# --------------------------------------------------------------------------- #
# Desktop figures
# --------------------------------------------------------------------------- #

#: The intro still. Cold start (`LAUNCH_HOLD` over an empty `Untitled`); the click
#: dismisses the Samples card so the shot is the bare window. A tight top-left crop
#: keeps the 11 px chrome text legible when the page renders it near 1:1.
STILL = {
    "plain": True,
    "reset": False,
    "crop": (0, 0, 760, 470),
    "scale": 1.0,
    "steps": [
        {"move": (900, 700)},
        {"click": (900, 700)},
        {"wait": 0.6},
    ],
}

#: Place a cage from scratch. The corner is chosen so `cage-edit` can pick it at a
#: known screen point and its crop covers the hull.
CAGE_ADD = {
    "crop": (0, 0, 1600, 1000),
    "scale": 0.5,
    "fps": 4,
    "steps": [
        {"caption": "An empty document", "wait": 0.4, "duration": 1.0},
        {
            "caption": "Click Mesh: Create Cage",
            "click": (786, 970),
            "wait": 0.6,
            "duration": 1.4,
        },
        {
            "caption": "Move over the grid: the hull follows",
            "move": (800, 600),
            "wait": 0.5,
            "duration": 1.3,
        },
        {
            "caption": "Click to place the corner",
            "click": (800, 600),
            "wait": 0.6,
            "duration": 1.3,
        },
        {
            "caption": "Enter creates the cage",
            "key": "Return",
            "wait": 1.2,
            "duration": 1.8,
        },
        {
            "caption": "A 40 × 30 × 20 mm cage and its preview",
            "wait": 0.6,
            "duration": 2.0,
        },
    ],
}

#: Edit the cage `cage-add` just left in the document. Push/Pull (slot 2) picks it,
#: and the control-point grip is resolved through the inspect report so the drag
#: follows the placed hull rather than a hard-coded pixel.
CAGE_EDIT = {
    "crop": (500, 300, 600, 460),
    "fps": 5,
    "steps": [
        {
            "caption": "2 · Push/Pull, then pick the cage",
            "key": "2",
            "wait": 0.4,
            "duration": 0.8,
        },
        {"click": (800, 600), "wait": 0.8, "duration": 1.2},
        {
            "caption": "Drag a control point",
            "move": (948, 601),
            "anchor": "handle:manipulator:cage_point:Point0",
            "wait": 0.4,
            "duration": 0.6,
        },
        {
            "press": (948, 601),
            "anchor": "handle:manipulator:cage_point:Point0",
            "duration": 0.4,
        },
        {"drag": [(936, 613), (924, 625), (912, 637), (898, 651)]},
        {
            "caption": "The hull follows the drag",
            "release": (898, 651),
            "wait": 0.9,
            "duration": 1.6,
        },
        {
            "caption": "✓ applies the edit, ✗ or Esc discards",
            "wait": 0.5,
            "duration": 2.6,
        },
    ],
}


def _fullness_steps() -> list[dict]:
    """Show the default `Fullness 0.0`, then apply `1.0`.

    The new cage is already at `0.0`, so the range is the two endpoints: the smooth
    Catmull-Clark surface first, then the cage surface (each point is that fraction of
    the distance from the smooth mesh to the cage). Reopening the form after an apply is
    unreliable through the keyboard routes (the Mesh pill re-arms Create Cage and leaves
    its placement ghost), so the story uses one apply rather than two.

    The dialog moves as the surface changes, so the field is clicked by its published
    rectangle (`dialog-field-1` is Fullness; Levels is `0`).
    """
    return [
        {
            "caption": "Create the cage from scratch",
            "click": (786, 970),
            "wait": 0.6,
            "duration": 0.8,
        },
        {"move": (1000, 500), "wait": 0.4, "duration": 0.4},
        {"click": (1000, 500), "wait": 0.4, "duration": 0.4},
        {"key": "Return", "wait": 1.2, "duration": 0.8},
        {
            "caption": "Fullness 0.0: plain Catmull-Clark, shrunk inside the cage",
            "wait": 1.2,
            "duration": 2.4,
        },
        {
            "caption": "7 · the Mesh pill, then Shift+2 for Edit Cage",
            "key": "7",
            "wait": 0.5,
            "duration": 0.6,
        },
        {"combo": ("shift", "2"), "wait": 1.2, "duration": 1.4},
        {
            "caption": "Set Fullness to 1.0",
            "move": (1120, 447),
            "anchor": "chrome:dialog-field-1",
            "wait": 0.3,
            "duration": 0.3,
        },
        {
            "click": (1120, 447),
            "anchor": "chrome:dialog-field-1",
            "wait": 0.4,
            "duration": 0.4,
        },
        *[{"key": "BackSpace", "wait": 0.12, "duration": 0.12}] * 5,
        {"key": "1", "wait": 0.18, "duration": 0.18},
        {"key": "period", "wait": 0.18, "duration": 0.18},
        {"key": "0", "wait": 0.18, "duration": 0.18},
        {"caption": "Enter applies", "key": "Return", "wait": 1.4, "duration": 0.4},
        {
            "caption": "Fullness 1.0: the surface is the cage",
            "wait": 1.0,
            "duration": 3.0,
        },
    ]


CAGE_FULLNESS = {
    # Full window: the docked Edit Cage form sits above the pill bar (bottom-left),
    # far from the cage, so a tight crop cannot show both.
    "crop": (0, 0, 1600, 1000),
    "scale": 0.5,
    "fps": 4,
    "steps": _fullness_steps(),
}


# --------------------------------------------------------------------------- #
# Browser still
# --------------------------------------------------------------------------- #

#: `?edition=sculpt` boots the bundle; two `Esc` presses dissolve the launch card.
#: The crop matches the desktop still so the two tabs read alike.
WEB_STILL = {
    "plain": True,
    "source": "web",
    "query": "?edition=sculpt&keys=escape;escape&runtime=pywasm,js",
    "window": (1600, 1000),
    "crop": (0, 0, 760, 470),
    "scale": 1.0,
}


# --------------------------------------------------------------------------- #
# Driver
# --------------------------------------------------------------------------- #


def _namespace(args) -> argparse.Namespace:
    """The attribute set `ui_shots`/`ui_gifs` read, built from this CLI."""
    return argparse.Namespace(
        out_dir=str(args.out_dir),
        frames_dir=str(args.frames_dir),
        keep_frames=args.keep_frames,
        app_bin=str(args.app_bin),
        window=tuple(args.window),
        screen=tuple(args.screen),
        wait=args.wait,
        xephyr=args.xephyr,
        xephyr_base=args.xephyr_base,
        parent_display=args.parent_display,
        open_doc="",
        chrome=args.chrome,
        web_dir=str(args.web_dir),
        port=0,
    )


def _capture_desktop(args, settings: Path, ns: argparse.Namespace, wanted: set[str]) -> None:
    def want(name: str) -> bool:
        return not wanted or name in wanted

    # `cage-edit` edits the cage `cage-add` places, so asking for it implies the add.
    do_still = want("still")
    do_edit = want("cage-edit")
    do_add = want("cage-add") or do_edit
    do_fullness = want("cage-fullness")
    shared = do_still or do_add

    empty_dir = tempfile.TemporaryDirectory(prefix="ferrocad-sculpt-empty-")
    empty = gifs.empty_document(Path(empty_dir.name) / "empty.ferrocad")
    if not shared:
        # Only the fullness story: boot straight onto the empty saved document.
        ns.open_doc = str(empty)
    session = stills._DesktopSession(ns, settings)
    try:
        if do_still:
            with tempfile.TemporaryDirectory(prefix="ferrocad-sculpt-") as tmp:
                raw = Path(tmp) / "still.png"
                session.capture(STILL, raw)
                out = Path(args.out_dir) / "sculpt-edition-window.png"
                stills._write_plain(raw, out, STILL)
                print(f"wrote {out}")
        if do_add:
            print(f"wrote {gifs.capture_session('cage-add', CAGE_ADD, ns, session)}")
        if do_edit:
            print(f"wrote {gifs.capture_session('cage-edit', CAGE_EDIT, ns, session)}")
        if do_fullness:
            # A separate story: restart on the saved empty document so the recording
            # starts clean (and skips the launch card).
            ns.open_doc = str(empty)
            session.restart()
            print(f"wrote {gifs.capture_session('cage-fullness', CAGE_FULLNESS, ns, session)}")
    finally:
        session.close()
        empty_dir.cleanup()


def _capture_web(args, settings: Path, ns: argparse.Namespace) -> None:
    with tempfile.TemporaryDirectory(prefix="ferrocad-sculpt-web-") as tmp:
        raw = Path(tmp) / "web.png"
        report = stills._capture_web(WEB_STILL, ns, raw, settings)
        # The browser bundle is checked in as a prebuilt wasm and can lag the shell.
        # The Samples pill is part of the current chrome; without it the page is an
        # older parametric build that ignores `?edition=sculpt`, so refuse to write
        # a misleading picture.
        chrome = (report or {}).get("chrome") or {}
        if "samples-pill" not in chrome:
            print(
                "warning: the browser build predates the current shell (no Samples "
                "pill; `?edition=sculpt` ignored) — rebuild it with "
                "`crates/ferrocad_web_gpui/run.sh --build-only`, then re-run "
                "`--only web`. Skipping the web still.",
                file=sys.stderr,
            )
            return
        out = Path(args.out_dir) / "sculpt-edition-web.png"
        stills._write_plain(raw, out, WEB_STILL)
        print(f"wrote {out}")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--only", nargs="+", default=["all"],
                        choices=("all", "still", "cage-add", "cage-edit", "cage-fullness", "web"),
                        help="capture only these figures")
    parser.add_argument("--out-dir", default=str(OUT_DIR))
    parser.add_argument("--frames-dir", default="target/gif-frames")
    parser.add_argument("--keep-frames", action="store_true")
    parser.add_argument("--app-bin", default=str(DEFAULT_APP))
    parser.add_argument("--window", type=int, nargs=2, default=(1600, 1000))
    parser.add_argument("--screen", type=int, nargs=2, default=(1800, 1200))
    parser.add_argument("--xephyr", default="Xephyr")
    parser.add_argument("--xephyr-base", type=int, default=60)
    parser.add_argument("--parent-display", default=os.environ.get("DISPLAY"))
    parser.add_argument("--chrome", default="")
    parser.add_argument("--web-dir", default=str(stills.WEB_DIR))
    parser.add_argument("--settings", default="")
    parser.add_argument("--wait", type=float, default=60.0)
    args = parser.parse_args(argv)

    if not Path(args.app_bin).is_file():
        print(f"error: {args.app_bin} is not built; run `cargo build -p ferrocad_sculpt`",
              file=sys.stderr)
        return 1
    if shutil.which(args.xephyr) is None:
        print(f"error: {args.xephyr} is not on PATH", file=sys.stderr)
        return 1
    if not args.parent_display:
        print("error: no parent X display; set DISPLAY", file=sys.stderr)
        return 1

    wanted = set() if "all" in args.only else set(args.only)
    desktop = {"still", "cage-add", "cage-edit", "cage-fullness"}
    capture_web = not wanted or "web" in wanted

    try:
        settings, workspace = stills.resolve_capture_settings(args.settings or None)
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    ns = _namespace(args)
    try:
        if not wanted or wanted & desktop:
            _capture_desktop(args, settings, ns, wanted)
        if capture_web:
            _capture_web(args, settings, ns)
    finally:
        workspace.cleanup()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
