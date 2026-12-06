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
        "window": (1600, 1000),
        "box": (10, 46, 548, 34),
        "crop": (8, 44, 552, 38),
        "label_below": True,
    },
    "toolbar-desktop": {
        "source": "xephyr",
        "label": "Toolbar (Desktop)",
        "steps": [],
        "box": (10, 44, 510, 36),
        "crop": (8, 42, 514, 40),
        "label_below": True,
    },
    "action-bar-web": {
        "source": "web",
        "label": "Action bar (Web)",
        "query": "?",
        "window": (1600, 1000),
        "box": (410, 946, 360, 44),
        "crop": (404, 941, 372, 56),
    },
    "action-bar-desktop": {
        "source": "xephyr",
        "label": "Action bar (Desktop)",
        "steps": [],
        "box": (410, 946, 360, 44),
        "crop": (404, 941, 372, 56),
    },
    "loadout-web": {
        "source": "web",
        "label": "Tool loadout (Web)",
        "query": "?",
        "window": (1600, 1000),
        "box": (14, 946, 384, 44),
        "crop": (8, 941, 396, 56),
    },
    "loadout-desktop": {
        "source": "xephyr",
        "label": "Tool loadout (Desktop)",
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
        "query": "?manipulator=transform:apply:Fillet::1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1&select=745,410&runtime=pywasm,js",
        "window": (1600, 1000),
        "box": (519, 360, 180, 178),
        "crop": (506, 354, 214, 194),
    },
    "move-desktop": {
        "source": "xephyr",
        "label": "Move (Desktop)",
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
        "window": (1600, 1000),
        "box": (10, 884, 572, 38),
        "crop": (8, 880, 576, 46),
    },
    "rotate-desktop": {
        "source": "xephyr",
        "label": "Rotate (Desktop)",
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
        "query": "?select=745,410&keys=2;wait:500;press:740,450;move:740,450;wait:500&runtime=pywasm,js",
        "window": (1600, 1000),
        "box": (610, 412, 150, 100),
        "crop": (598, 400, 168, 122),
        "label_side": "right",
    },
    "extrude-desktop": {
        "source": "xephyr",
        "label": "Extrude (Desktop)",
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
        "query": "?select=745,410&keys=3;wait:500;press:760,260;move:760,260;wait:500&runtime=pywasm,js",
        "window": (1600, 1000),
        "box": (706, 292, 168, 84),
        "crop": (696, 284, 188, 100),
    },
    "fillet-desktop": {
        "source": "xephyr",
        "label": "Fillet (Desktop)",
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


def _start_xephyr(parent: str, screen: tuple[int, int], xephyr: str) -> tuple[str, subprocess.Popen]:
    """Start a nested X server on a free display and return it."""
    for number in range(40, 80):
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
    """A minimal whole settings file for a machine with no desktop store yet."""
    return {
        "version": 1,
        "groups": [],
        "values": [
            {
                "root": "User parameter",
                "group": "BaseApp/Preferences/Mods/grid/ferrocad",
                "name": "enabled",
                "kind": "bool",
                "value": True,
            }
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
        [str(app), *(f"--addons={mod}" for mod in CAPTURE_MODS)],
        {"FERROCAD_PARAM_FILE": str(parameters)},
    )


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


def _capture_xephyr(spec: dict, args, raw: Path, settings: Path) -> None:
    app = _app_binary(Path(args.app_bin))
    parent = args.parent_display or os.environ.get("DISPLAY")
    if not parent:
        raise RuntimeError("no parent X display; set DISPLAY or pass --parent-display")
    display, xephyr = _start_xephyr(parent, args.screen, args.xephyr)
    workspace = None
    app_proc = None
    try:
        workspace, app_args, capture_env = desktop_capture_config(app, settings)
        env = dict(os.environ)
        env["DISPLAY"] = display
        env["WAYLAND_DISPLAY"] = ""
        env["XDG_SESSION_TYPE"] = "x11"
        env.update(capture_env)
        app_proc = subprocess.Popen(
            app_args,
            cwd=REPO,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        window = shot._wait_for_window(display, "FerroCAD", args.wait, app_proc, Path("/tmp/ui-shots.log"))
        wid, name, *_ = window
        time.sleep(1.0)
        shot._resize_window(display, wid, list(args.window))
        time.sleep(2.0)
        window = shot._find_window(display, name) or window
        wid, name, width, height, x, y = window
        if (width, height) != tuple(args.window):
            raise RuntimeError(
                f"the app window is {width}x{height}, expected {args.window[0]}x{args.window[1]}; "
                "increase --screen or lower --window"
            )

        from Xlib import X, display as xdisplay

        xdisplay_obj = xdisplay.Display(display)
        root = xdisplay_obj.screen().root
        win = xdisplay_obj.create_resource_object("window", int(wid, 16))
        win.set_input_focus(X.RevertToParent, X.CurrentTime)
        xdisplay_obj.sync()

        for step in spec["steps"]:
            if "key" in step:
                _send_key(xdisplay_obj, step["key"])
            elif "click" in step:
                cx, cy = step["click"]
                _send_click(xdisplay_obj, root, x + cx, y + cy)
                time.sleep(0.5)
            elif "move" in step:
                mx, my = step["move"]
                root.warp_pointer(x + mx, y + my)
                xdisplay_obj.sync()
                time.sleep(0.2)
            elif "wait" in step:
                time.sleep(step["wait"])
            else:  # pragma: no cover - a malformed SECTIONS entry
                raise RuntimeError(f"unknown step {step!r}")
        xdisplay_obj.close()
        shot._capture_window(display, wid, raw, None)
    finally:
        if app_proc is not None:
            app_proc.terminate()
            try:
                app_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app_proc.kill()
                app_proc.wait(timeout=5)
        xephyr.terminate()
        try:
            xephyr.wait(timeout=5)
        except subprocess.TimeoutExpired:
            xephyr.kill()
        # After the app has stopped: it writes the parameter file on exit.
        if workspace is not None:
            workspace.cleanup()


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
            "--use-angle=swiftshader",
            "--enable-unsafe-swiftshader",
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

        data = send("Page.captureScreenshot", format="png")["data"]
        raw.write_bytes(base64.b64decode(data))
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


def capture(section: str, args, settings: Path) -> tuple[Path, Path]:
    spec = SECTIONS[section]
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    full_out = out_dir / f"ui-{section}-window.png"
    close_out = out_dir / f"ui-{section}.png"
    with tempfile.TemporaryDirectory(prefix="ferrocad-ui-shots-") as tmp:
        raw = Path(tmp) / "raw.png"
        if spec["source"] == "web":
            _capture_web(spec, args, raw, settings)
        else:
            _capture_xephyr(spec, args, raw, settings)
        _write_figures(raw, full_out, close_out, spec)
    return full_out, close_out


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

    try:
        for section in sections:
            full, close = capture(section, args, settings)
            print(f"wrote {full}")
            print(f"wrote {close}")
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    finally:
        if settings_workspace is not None:
            settings_workspace.cleanup()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
