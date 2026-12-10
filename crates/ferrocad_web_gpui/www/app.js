// `--target web` glue. `init` instantiates the module, which runs the
// `#[wasm_bindgen(start)]` entry point (log setup, then GPUI's application).
import init, { ferrocad_open } from "./pkg/ferrocad_web_gpui.js";
import {
  installBrotliFetch,
  loadWasmBytes,
  probeWasmSize,
  wasmResponse,
} from "./wasm-loader.js";

const boot = document.getElementById("boot");
const bootStatus = document.getElementById("boot-status");
const bootBar = document.getElementById("boot-bar");
const bootMeter = document.getElementById("boot-meter");
const bootPercent = document.getElementById("boot-count");
const bootTotal = document.getElementById("boot-total");
const bootCurrent = document.getElementById("boot-current");
const bootUnpack = document.getElementById("boot-unpack");
const bootUnpackLabel = document.getElementById("boot-unpack-label");
const bootUnpackBar = document.getElementById("boot-unpack-bar");
const bootUnpackMeter = document.getElementById("boot-unpack-meter");
const bootUnpackCount = document.getElementById("boot-unpack-count");

// Every boot transfer the page can account for: the engine wasm (streamed
// below), the static import glue (measured from resource timing), and the
// workbench/settings files (recorded when their fetch or import finishes).
const bootFiles = new Map();

const formatBytes = (bytes) => {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(2)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(1)} MB`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(1)} KB`;
  return `${Math.round(bytes)} B`;
};

const renderBoot = () => {
  if (!boot) return;
  let loaded = 0;
  let total = 0;
  let unknown = false;
  let active = null;
  for (const file of bootFiles.values()) {
    loaded += file.loaded;
    if (file.total > 0) total += file.total;
    else if (!file.done) unknown = true;
    if (!file.done && (!active || file.total > active.total)) active = file;
  }
  // A stream without `content-length` cannot produce an honest percentage;
  // the bar scans until its total is known.
  const percent = total > 0 && !unknown
    ? Math.round(Math.min(1, loaded / total) * 100)
    : null;
  bootBar.style.width = percent === null ? "" : `${percent}%`;
  boot.classList.toggle("indeterminate", percent === null);
  bootMeter?.setAttribute("aria-valuenow", percent === null ? "0" : String(percent));
  bootPercent.textContent = percent === null ? "—" : `${percent}%`;
  bootTotal.textContent = percent === null
    ? `${formatBytes(loaded)} loaded`
    : `${formatBytes(loaded)} / ${formatBytes(total)} total`;
  if (bootCurrent) {
    bootCurrent.hidden = !active;
    if (active) {
      const progress = active.total > 0
        ? `${formatBytes(active.loaded)} / ${formatBytes(active.total)}`
        : `${formatBytes(active.loaded)} loaded`;
      bootCurrent.textContent = `${active.label} · ${progress}`;
    }
  }
  renderUnpack();
};

// The Brotli modules are unpacked into memory after their download. Keep that
// second, decoded size separate from the transfer totals above, so a finished
// 15 MB download does not jump to the 48 MB in-memory image in the same readout.
const renderUnpack = () => {
  if (!boot || !bootUnpack) return;
  let active = null;
  for (const file of bootFiles.values()) {
    if (file.unpacking) {
      active = file;
      break;
    }
  }
  if (!active) {
    for (const file of bootFiles.values()) {
      if (file.unpackTotal > 0) active = file;
    }
  }
  if (!active) {
    bootUnpack.hidden = true;
    return;
  }
  bootUnpack.hidden = false;
  const percent = active.unpackTotal > 0
    ? Math.round(Math.min(1, active.unpacked / active.unpackTotal) * 100)
    : null;
  bootUnpack.classList.toggle("indeterminate", percent === null);
  bootUnpackBar.style.width = percent === null ? "" : `${percent}%`;
  bootUnpackMeter?.setAttribute(
    "aria-valuenow",
    percent === null ? "0" : String(percent),
  );
  if (bootUnpackLabel) {
    bootUnpackLabel.textContent = `Unpacking ${active.label}`;
  }
  bootUnpackCount.textContent = percent === null
    ? "unpacking…"
    : `${formatBytes(active.unpacked)} in memory`;
};

const bootAdd = (url, label, total = 0, loaded = 0, done = false) => {
  const key = String(url);
  const file = bootFiles.get(key) ??
    { url: key, label, total: 0, loaded: 0, done: false,
      unpacked: 0, unpackTotal: 0, unpacking: false };
  file.label = label;
  if (total > 0) file.total = total;
  file.loaded = Math.max(file.loaded, loaded);
  file.done = done;
  bootFiles.set(key, file);
  renderBoot();
  return file;
};

// A file the browser loaded through `import()` or an untracked `fetch()`: its
// bytes are only visible after the fact, so add it as already complete.
const recordBootFile = (url, label) => {
  const href = String(url instanceof URL ? url : new URL(url, location.href));
  if (bootFiles.has(href)) return;
  const timing = performance.getEntriesByName(href).at(-1);
  const bytes = timing
    ? (timing.transferSize || timing.encodedBodySize || timing.decodedBodySize || 0)
    : 0;
  if (bytes > 0) bootAdd(href, label, bytes, bytes, true);
};

const recordBootText = (url, label, text) => {
  const href = String(url instanceof URL ? url : new URL(url, location.href));
  if (bootFiles.has(href)) return;
  const bytes = new TextEncoder().encode(text).length;
  bootAdd(href, label, bytes, bytes, true);
};

// A static import has no progress hook; resource timing is the normal source,
// but a cache/opaque entry can report zero. Ask the server once as a fallback.
const seedBootFile = async (url, label) => {
  const href = String(url);
  if (bootFiles.has(href)) return;
  try {
    const response = await fetch(href, { method: "HEAD" });
    const bytes = Number(response.headers.get("content-length")) || 0;
    if (bytes > 0) bootAdd(href, label, bytes, bytes, true);
  } catch {
    // A server without HEAD simply leaves the file out of the aggregate.
  }
};

// Learn a transfer's size before its progress hook exists. The shell reports its own
// first byte immediately, but the geometry kernel is fetched later by the jco bridge,
// so without this the aggregate total would grow when that fetch starts.
const seedBootSize = (url, file) => {
  if (!file) return;
  probeWasmSize(url).then((bytes) => {
    if (bytes > 0 && file.total === 0) {
      file.total = bytes;
      renderBoot();
    }
  });
};

const setBootStage = (text) => {
  if (boot) bootStatus.textContent = text;
};

const failBoot = (error) => {
  if (!boot) return;
  boot.classList.remove("indeterminate");
  boot.classList.add("failed");
  bootStatus.textContent = `Failed to start FerroCAD: ${error}`;
  bootMeter?.setAttribute("aria-valuenow", "0");
};
const hideBoot = () => {
  if (!boot) return;
  boot.classList.add("hidden");
  setTimeout(() => boot.remove(), 300);
};

// Fetch the wasm ourselves so the overlay can show real progress; `init`
// accepts the finished Response and still uses `instantiateStreaming` on it.
// `wasm-loader.js` prefers a Brotli `.br` sibling and falls back to the raw
// module.
const loadWasm = async (url, label) => {
  const file = bootAdd(url, label);
  try {
    const bytes = await loadWasmBytes(url, {
      onProgress: (loaded, total) => {
        if (total > 0) file.total = total;
        // A host that already decoded the `.wasm` can report more bytes than
        // `content-length`; keep the transfer readout at the advertised size.
        file.loaded = total > 0 ? Math.min(loaded, total) : loaded;
        renderBoot();
      },
      onUnpack: (loaded, total) => {
        if (total > 0) {
          file.unpackTotal = total;
          file.unpacked = loaded;
          file.unpacking = false;
        } else {
          file.unpacking = true;
          file.unpacked = 0;
        }
        renderBoot();
      },
      onStage: () => setBootStage(`unpacking ${label} into memory`),
    });
    file.done = true;
    renderBoot();
    return wasmResponse(bytes);
  } catch (error) {
    // A half-read transfer should not leave a bogus total in the aggregate.
    file.total = 0;
    file.loaded = 0;
    file.done = false;
    file.unpacking = false;
    file.unpackTotal = 0;
    file.unpacked = 0;
    renderBoot();
    throw error;
  }
};
const wasmUrl = new URL("./pkg/ferrocad_web_gpui_bg.wasm", import.meta.url);
const wasm = loadWasm(wasmUrl, "ferrocad_web_gpui_bg.wasm");
seedBootSize(wasmUrl, bootFiles.get(String(wasmUrl)));

// The geometry kernel is the other large transfer. Its URL is registered now, so
// the total includes it from the first paint; the bridge below fetches it.
const kernelUrl = new URL(
  "./kernel-wit/generated/ferrocad_geometry.core.wasm",
  import.meta.url,
);
const kernelFile = bootAdd(kernelUrl, "ferrocad_geometry.core.wasm");
seedBootSize(kernelUrl, kernelFile);

// The glue is a static import, so it finished before this module ran. Add its
// transfer to the total from the resource-timing entry; that is also why the
// loader can show a real byte total rather than just the wasm.
const glueUrl = new URL("./pkg/ferrocad_web_gpui.js", import.meta.url);
const glueTiming = performance
  .getEntriesByType("resource")
  .find((entry) => entry.name === glueUrl.href);
const glueBytes = glueTiming
  ? (glueTiming.transferSize ||
     glueTiming.encodedBodySize ||
     glueTiming.decodedBodySize ||
     0)
  : 0;
if (glueBytes > 0) bootAdd(glueUrl, "ferrocad_web_gpui.js", glueBytes, glueBytes, true);
else seedBootFile(glueUrl, "ferrocad_web_gpui.js");
renderBoot();

// The page fetches mods/settings before `init`; keep a rejection from surfacing
// as unhandled until it is awaited below.
wasm.catch(() => {});

const params = new URLSearchParams(location.search);

// The loader's half of the host kernel. `JsScriptHost::with_kernel` calls this once
// at boot with the document API in both forms (`call` takes and returns JSON text,
// `dispatch` takes and returns a value, so an addon does not stringify per call),
// the program-overlay channel, and the two presentation queues (a `{"view": …}`
// request and a dialog spec). Each sink answers `""` on success or the reason it refused. A page without
// this line still renders the shell; only an addon that uses the kernel is missing.
window.__ferrocadInstallKernel = (call, overlay, view, dialog, dispatch) => {
  const checked = (sink) => (text) => {
    const error = sink(text);
    if (error) throw new Error(error);
  };
  window.ferrocad = {
    call,
    dispatch,
    overlay: checked(overlay),
    view: checked(view),
    dialog: checked(dialog),
  };
};
// `?reopen=1` captures the next save instead of downloading it, then opens those
// bytes again -- the save/open round trip through the real commands.
const captureSave = params.has("reopen");
let saved = null;

// The page owns what Rust cannot do: the file picker and the download. The host
// calls these two; `ferrocad_open` (the wasm export) hands a chosen file back.
const fileInput = document.createElement("input");
fileInput.type = "file";
fileInput.accept = ".FCStd,.fcstd";
fileInput.style.display = "none";
document.body.appendChild(fileInput);

const fileName = (name) =>
  /\.fcstd$/i.test(name) ? name : `${name}.FCStd`;

const openFile = async (file) => {
  const bytes = new Uint8Array(await file.arrayBuffer());
  try {
    const status = ferrocad_open(file.name, bytes);
    console.log("ferrocad harness: open ->", status);
  } catch (error) {
    console.log("ferrocad harness: open failed:", String(error));
  }
};

window.__ferrocad = {
  requestOpen() {
    console.log("ferrocad harness: open requested");
    fileInput.click();
  },
  switchEdition(edition) {
    // The browser has one interpreter and one document per page, so an edition
    // switch is a reload with a different `?edition=` rather than an in-place
    // swap. Keep every other query parameter (capture harness, runtime, mods).
    const url = new URL(window.location.href);
    if (edition) url.searchParams.set("edition", edition);
    else url.searchParams.delete("edition");
    console.log("ferrocad harness: switch edition", edition);
    window.location.assign(url.toString());
  },
  download(name, bytes) {
    console.log("ferrocad harness: save", name, bytes.length);
    if (captureSave) {
      // Rust passes `&[u8]` to JS as a view into wasm memory, valid only for
      // this call; copy before keeping it.
      saved = { name, bytes: new Uint8Array(bytes) };
      return;
    }
    const blob = new Blob([bytes], { type: "application/octet-stream" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = fileName(name);
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  },
};

fileInput.addEventListener("change", async () => {
  const file = fileInput.files?.[0];
  // Clearing the value lets the same file be chosen twice.
  fileInput.value = "";
  if (file) await openFile(file);
});

// A dropped `.FCStd` opens it, the way a desktop app accepts a dragged document.
document.addEventListener("dragover", (event) => event.preventDefault());
document.addEventListener("drop", async (event) => {
  event.preventDefault();
  const file = event.dataTransfer?.files?.[0];
  if (file) await openFile(file);
});

// The default chain is `pywasm,js`, so the page installs its JS module unless
// the URL names a runtime that does not include it. An explicit `runtime=` wins
// (matching the host's `from_query`); otherwise `?js=1` selects it and a bare
// `?pywasm=1` stays Python-only.
const runtime = params.get("runtime");
const runsJs = runtime !== null
  ? runtime.split(",").some((name) => name.trim() === "js")
  : (params.has("js") || !params.has("pywasm"));
if (runsJs) {
  const jsDemoUrl = new URL("./js-demo.js", import.meta.url);
  const { install } = await import(jsDemoUrl.href);
  recordBootFile(jsDemoUrl, "js-demo.js");
  install();

  // JS workbenches travel beside the Python packs: `tools/mods_pack.py` copies
  // each `mods/<Name>/InitGui.js` to `mods/<Name>.js` and names it in the index's
  // `js` list. The page imports them before the module boots, so their commands
  // are part of the first `commands()` read and `window.ferrocad` is installed
  // by then (their commands use it lazily). `?mods=0` switches both halves off.
  const modsParam = params.get("mods");
  const off = ["0", "off", "no", "none", "false"];
  const on = ["", "1", "on", "yes", "true"];
  const normal = (modsParam ?? "").trim().toLowerCase();
  if (!off.includes(normal)) {
    const indexUrl = on.includes(normal) ? "mods/index.json" : modsParam;
    const indexHref = new URL(indexUrl, location.href);
    try {
      const response = await fetch(indexHref);
      if (response.ok) {
        const text = await response.text();
        recordBootText(indexHref, "mods/index.json", text);
        const index = JSON.parse(text);
        for (const entry of index.js ?? []) {
          try {
            const moduleUrl = new URL(entry.module, indexHref);
            const module = await import(moduleUrl.href);
            recordBootFile(moduleUrl, entry.module);
            module.install();
            console.log("ferrocad js: installed", entry.name);
          } catch (error) {
            console.log("ferrocad js: mod failed", entry.name, String(error));
          }
        }
      }
    } catch (error) {
      console.log("ferrocad js: mod index failed", String(error));
    }
  }
}

// `?addons=1` loads the JS workbench bundle and `?addons=wasm` the wasm one. Both
// register before the module boots, so their commands are part of the first
// `commands()` read, and both reach the document through `window.ferrocad.call`
// (installed from the host's doorway).
const addons = params.get("addons");
if (addons === "wasm") {
  const loaderUrl = new URL("./addons/toy-wasm.js", import.meta.url);
  const { install } = await import(loaderUrl.href);
  recordBootFile(loaderUrl, "toy-wasm.js");
  await install();
  recordBootFile(new URL("./addons/toy.wasm", import.meta.url), "toy.wasm");
} else if (params.has("addons")) {
  const toyUrl = new URL("./addons/toy.js", import.meta.url);
  const { install } = await import(toyUrl.href);
  recordBootFile(toyUrl, "toy.js");
  install();
}

// `?settings_file=<url>` applies a whole settings file before the module boots.
// The capture tools pass the desktop's own `parameters.json`, so the browser and
// the desktop read the same values. Both shapes are accepted:
//
// * the desktop parameter file (`{version, values: [{root, group, name, kind,
//   value}]}`), which `FreeCAD.ParamGet` writes; and
// * the browser store's group map (`{"Mods/grid/ferrocad": {"enabled":
//   {"Bool": true}}}`).
//
// Existing `ferrocad.settings.*` keys are cleared first: this is a whole-settings
// import, not a merge.
const settingsUrl = params.get("settings_file");
if (settingsUrl) {
  try {
    const settingsHref = new URL(settingsUrl, location.href);
    const response = await fetch(settingsHref);
    if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
    const text = await response.text();
    recordBootText(settingsHref, "settings", text);
    const data = JSON.parse(text);
    const kinds = { bool: "Bool", int: "Int", float: "Float", string: "String" };
    const groups = {};
    if (Array.isArray(data.values)) {
      for (const entry of data.values) {
        if (!entry || entry.root !== "User parameter") continue;
        const group = String(entry.group ?? "").replace(/^BaseApp\/Preferences\//, "");
        const kind = kinds[entry.kind];
        if (!group || !kind || typeof entry.name !== "string") continue;
        (groups[group] ??= {})[entry.name] = { [kind]: entry.value };
      }
    } else {
      for (const [group, values] of Object.entries(data)) {
        if (values && typeof values === "object") groups[group] = values;
      }
    }
    for (let index = localStorage.length - 1; index >= 0; index -= 1) {
      const key = localStorage.key(index);
      if (key && key.startsWith("ferrocad.settings.")) localStorage.removeItem(key);
    }
    for (const [group, values] of Object.entries(groups)) {
      localStorage.setItem(`ferrocad.settings.${group}`, JSON.stringify(values));
    }
    console.log(
      "ferrocad harness: settings",
      settingsUrl,
      `${Object.keys(groups).length} group(s)`,
    );
  } catch (error) {
    console.log("ferrocad harness: settings failed:", String(error));
  }
}

// WIT is the browser default. The bridge owns the jco component (and its
// 30 MB core wasm); it is optional, so a tree without
// `kernel-wit/generated/` falls back to linked OCCT instead of failing boot.
// `kernelUrl`/`kernelFile` are registered above, beside the shell, so the boot
// total is complete before either download starts.
try {
  setBootStage("Loading the WIT geometry lane");
  // The jco glue fetches its core wasm with a plain `fetch`; route that
  // through the shared loader so Pages gets the smaller `.br` (it only gzips
  // the `.wasm`). Scoped to the generated tree so it never touches the shell.
  installBrotliFetch(new URL("./kernel-wit/generated/", import.meta.url).pathname, {
    onProgress: (loaded, total) => {
      if (total > 0) kernelFile.total = total;
      kernelFile.loaded = total > 0 ? Math.min(loaded, total) : loaded;
      renderBoot();
    },
    onUnpack: (loaded, total) => {
      if (total > 0) {
        kernelFile.unpackTotal = total;
        kernelFile.unpacked = loaded;
        kernelFile.unpacking = false;
      } else {
        kernelFile.unpacking = true;
        kernelFile.unpacked = 0;
      }
      renderBoot();
    },
    onStage: () => setBootStage("Unpacking the WIT geometry kernel into memory"),
  });
  globalThis.__ferrocadWit = await import("./kernel-wit/wit-bridge.js");
} catch (error) {
  console.warn("ferrocad: WIT geometry lane unavailable:", String(error));
} finally {
  kernelFile.done = true;
  renderBoot();
}

try {
  const bytes = await wasm;
  setBootStage("Starting the shell");
  await init({ module_or_path: bytes });
  hideBoot();
} catch (error) {
  console.error("ferrocad: boot failed", error);
  failBoot(error);
  throw error;
}

// `?select=x,y` clicks a row, then `?keys=` and `?type=` drive the keyboard.
// Together they let a headless capture exercise the editing path: select an
// object, run an accelerated command, type a value into a field, commit with
// Enter. GPUI's web backend takes keyboard input through a hidden IME mirror
// (`body > textarea`), which is where these events go.
if (params.has("select") || params.has("keys") || params.has("type") || params.has("save") || params.has("reopen") || params.has("probe") || params.has("panels")) {
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const canvas = document.querySelector("canvas");
  const mirror = document.querySelector("body > textarea");
  if (canvas && mirror) {
    const press = (x, y, buttons) =>
      ["pointerdown", "pointerup"].forEach((type, index) =>
        canvas.dispatchEvent(
          new PointerEvent(type, {
            pointerId: 1,
            pointerType: "mouse",
            isPrimary: true,
            clientX: x,
            clientY: y,
            buttons: index === 0 ? buttons : 0,
            bubbles: true,
            cancelable: true,
          }),
        ),
      );
    // A held-button drag, one pointer per call: the scrub handles and the
    // viewport read moves only while `buttons` reports the press.
    const drag = async (x1, y1, x2, y2) => {
      const fire = (type, x, y, buttons) =>
        canvas.dispatchEvent(
          new PointerEvent(type, {
            pointerId: 1,
            pointerType: "mouse",
            isPrimary: true,
            clientX: x,
            clientY: y,
            buttons,
            bubbles: true,
            cancelable: true,
          }),
        );
      fire("pointerdown", x1, y1, 1);
      for (let step = 1; step <= 8; step += 1) {
        fire("pointermove", x1 + ((x2 - x1) * step) / 8, y1 + ((y2 - y1) * step) / 8, 1);
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      fire("pointerup", x2, y2, 0);
    };
    // `ctrl-shift-m`, `space`, `enter`, `backspace` or one character.
    const key = (spec) => {
      const parts = spec.split("-");
      const name = parts.pop();
      const named = {
        space: " ",
        enter: "Enter",
        escape: "Escape",
        tab: "Tab",
        backspace: "Backspace",
        delete: "Delete",
      };
      mirror.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: named[name] ?? name,
          ctrlKey: parts.includes("ctrl"),
          shiftKey: parts.includes("shift"),
          altKey: parts.includes("alt"),
          bubbles: true,
          cancelable: true,
        }),
      );
    };
    // `?panels=1` opens the in-window inspector column. The browser shell
    // closes it by default (`Dev_ToggleTools`, Ctrl+Shift+D), but the
    // documentation captures are authored against the open layout.
    if (params.has("panels")) {
      key("ctrl-shift-d");
      await new Promise((resolve) => setTimeout(resolve, 800));
    }
    if (params.has("select")) {
      const [x, y] = params.get("select").split(",").map(Number);
      press(x, y, 1);
      // Selecting an object builds the property rows on the next frames. The
      // hit test a click uses is computed from the *rendered* frame, so give the
      // pane time to lay out before any later press targets a row.
      await new Promise((resolve) => setTimeout(resolve, 900));
    }
    if (params.has("keys")) {
      // Steps are `;`-separated so a `move:x,y` step keeps its comma:
      // `keys=space;move:600,384;space` is "open the wheel, hover Hide, commit".
      for (const spec of params.get("keys").split(";")) {
        if (spec.startsWith("press:")) {
          const [x, y] = spec.slice(6).split(",").map(Number);
          press(x, y, 1);
        } else if (spec.startsWith("wait:")) {
          await new Promise((resolve) => setTimeout(resolve, Number(spec.slice(5))));
        } else if (spec.startsWith("move:")) {
          const [x, y] = spec.slice(5).split(",").map(Number);
          canvas.dispatchEvent(
            new PointerEvent("pointermove", {
              pointerId: 1,
              pointerType: "mouse",
              isPrimary: true,
              clientX: x,
              clientY: y,
              buttons: 0,
              bubbles: true,
              cancelable: true,
            }),
          );
        } else if (spec.startsWith("wheel:")) {
          const [x, y] = spec.slice(6).split(",").map(Number);
          canvas.dispatchEvent(
            new WheelEvent("wheel", {
              deltaY: 240,
              clientX: x,
              clientY: y,
              bubbles: true,
              cancelable: true,
            }),
          );
        } else if (spec.startsWith("drag:")) {
          const [x1, y1, x2, y2] = spec.slice(5).split(",").map(Number);
          await drag(x1, y1, x2, y2);
        } else {
          key(spec);
        }
        await new Promise((resolve) => setTimeout(resolve, 80));
      }
    }
    if (params.has("type")) {
      const [x, y, text] = params.get("type").split(",");
      // A real pointer hovers before it presses; the field's hitbox only claims
      // the press once the move has made it the hovered element. The move is sent
      // twice: the first may land before the pane has laid out, and the hit test
      // is taken from the rendered frame of the preceding move.
      const hover = () =>
        canvas.dispatchEvent(
          new PointerEvent("pointermove", {
            pointerId: 1,
            pointerType: "mouse",
            isPrimary: true,
            clientX: Number(x),
            clientY: Number(y),
            buttons: 0,
            bubbles: true,
            cancelable: true,
          }),
        );
      hover();
      await new Promise((resolve) => setTimeout(resolve, 400));
      hover();
      await new Promise((resolve) => setTimeout(resolve, 400));
      press(Number(x), Number(y), 1);
      await new Promise((resolve) => setTimeout(resolve, 300));
      // The field keeps its old value on focus, so clear it first. Every key
      // goes through the same `keydown` path a real browser sends; GPUI inserts
      // printable characters into the focused input handler from there.
      for (let i = 0; i < 12; i += 1) key("backspace");
      await new Promise((resolve) => setTimeout(resolve, 50));
      for (const character of text) {
        key(character);
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      await new Promise((resolve) => setTimeout(resolve, 50));
      key("enter");
    }

    // `?probe=1` reads the document back through the doorway once the synthetic
    // input has settled. The shell draws its tree into the canvas, so the DOM
    // cannot show a new object; the doorway's own JSON is the honest probe.
    if (params.has("probe")) {
      await new Promise((resolve) => setTimeout(resolve, 300));
      if (window.ferrocad) {
        console.log(
          "ferrocad harness: document",
          window.ferrocad.call('{"call":"document"}'),
        );
      } else {
        console.log("ferrocad harness: document unavailable (no doorway)");
      }
    }

    // `?save=1` runs Save through the shell's accelerator; the page logs the
    // bytes it is asked to download. `?reopen=1` captures those bytes and opens
    // them again, so the same run proves save and open.
    if (params.has("save") || params.has("reopen")) {
      key("ctrl-s");
      await new Promise((resolve) => setTimeout(resolve, 200));
      if (params.has("reopen")) {
        if (saved) {
          try {
            const status = ferrocad_open("reopened.FCStd", saved.bytes);
            console.log("ferrocad harness: reopened ->", status);
          } catch (error) {
            console.log("ferrocad harness: reopen failed:", String(error));
          }
        } else {
          console.log("ferrocad harness: reopen captured no bytes");
        }
      }
    }
  }
}

// `?click=x,y` fires one pointer press/release at a client coordinate, so a
// headless capture can drive the shell (select a tree row, run a header command).
if (new URLSearchParams(location.search).has("click")) {
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const canvas = document.querySelector("canvas");
  const [x, y] = new URLSearchParams(location.search)
    .get("click")
    .split(",")
    .map(Number);
  if (canvas) {
    const fire = (type, buttons) =>
      canvas.dispatchEvent(
        new PointerEvent(type, {
          pointerId: 1,
          pointerType: "mouse",
          isPrimary: true,
          clientX: x,
          clientY: y,
          buttons,
          bubbles: true,
          cancelable: true,
        }),
      );
    fire("pointerdown", 1);
    fire("pointerup", 0);
  }
}

// `?drag=1` synthesises one pointer drag across the canvas, so a headless
// screenshot can show that `surface_input` drives the camera. Real pointer
// input needs none of this.
if (new URLSearchParams(location.search).has("drag")) {
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const canvas = document.querySelector("canvas");
  if (canvas) {
    const rect = canvas.getBoundingClientRect();
    const x = rect.left + rect.width * 0.3;
    const y = rect.top + rect.height * 0.3;
    const fire = (type, dx, dy, buttons) =>
      canvas.dispatchEvent(
        new PointerEvent(type, {
          pointerId: 1,
          pointerType: "mouse",
          isPrimary: true,
          clientX: x + dx,
          clientY: y + dy,
          buttons,
          bubbles: true,
          cancelable: true,
        }),
      );
    fire("pointerdown", 0, 0, 1);
    for (let i = 1; i <= 12; i += 1) fire("pointermove", i * 8, i * 3, 1);
    fire("pointerup", 96, 36, 0);
  }
}

// `?wheel=1` synthesises one scroll notch, for the zoom handler.
if (new URLSearchParams(location.search).has("wheel")) {
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const canvas = document.querySelector("canvas");
  if (canvas) {
    const rect = canvas.getBoundingClientRect();
    canvas.dispatchEvent(
      new WheelEvent("wheel", {
        deltaY: 240,
        clientX: rect.left + rect.width / 2,
        clientY: rect.top + rect.height / 2,
        bubbles: true,
        cancelable: true,
      }),
    );
  }
}

// `?dblclick=1` drags and then double-clicks: the second down must carry a
// click count of 2, which recentres the camera on the demo pose.
if (new URLSearchParams(location.search).has("dblclick")) {
  await new Promise((resolve) => setTimeout(resolve, 1500));
  const canvas = document.querySelector("canvas");
  if (canvas) {
    const rect = canvas.getBoundingClientRect();
    const x = rect.left + rect.width / 2;
    const y = rect.top + rect.height / 2;
    const fire = (type, cx, cy, buttons) =>
      canvas.dispatchEvent(
        new PointerEvent(type, {
          pointerId: 1,
          pointerType: "mouse",
          isPrimary: true,
          clientX: cx,
          clientY: cy,
          buttons,
          bubbles: true,
          cancelable: true,
        }),
      );
    // A drag first, so the recentre is visible.
    fire("pointerdown", x, y, 1);
    for (let i = 1; i <= 12; i += 1) fire("pointermove", x + i * 8, y + i * 3, 1);
    fire("pointerup", x + 96, y + 36, 0);
    // Then two clicks in quick succession at one spot.
    for (let i = 0; i < 2; i += 1) {
      fire("pointerdown", x, y, 1);
      fire("pointerup", x, y, 0);
    }
  }
}
// A runtime harness so a capture tool can drive several figures on **one loaded
// page**: the shell wasm is ~56 MB and V8 recompiles it on every reload, which was
// the capture's dominant cost. `apply(spec)` dispatches the same pointer/key events
// the boot harness does and resolves once they are sent, so the tool can screenshot
// between figures without navigating again.
{
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const canvasOf = () => document.querySelector("canvas");
  const mirrorOf = () => document.querySelector("body > textarea");
  const fire = (canvas, type, x, y, buttons) =>
    canvas.dispatchEvent(
      new PointerEvent(type, {
        pointerId: 1,
        pointerType: "mouse",
        isPrimary: true,
        clientX: x,
        clientY: y,
        buttons,
        bubbles: true,
        cancelable: true,
      }),
    );
  const press = (canvas, x, y, buttons) => {
    fire(canvas, "pointerdown", x, y, buttons);
    fire(canvas, "pointerup", x, y, 0);
  };
  const key = (mirror, spec) => {
    const parts = spec.split("-");
    const name = parts.pop();
    const named = {
      space: " ",
      enter: "Enter",
      escape: "Escape",
      tab: "Tab",
      backspace: "Backspace",
      delete: "Delete",
    };
    mirror.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: named[name] ?? name,
        ctrlKey: parts.includes("ctrl"),
        shiftKey: parts.includes("shift"),
        altKey: parts.includes("alt"),
        bubbles: true,
        cancelable: true,
      }),
    );
  };
  const apply = async (spec = {}) => {
    const canvas = canvasOf();
    const mirror = mirrorOf();
    if (!canvas || !mirror) return false;
    // Back to a neutral state: close popovers/gestures, then deselect.
    if (spec.reset) {
      key(mirror, "escape");
      key(mirror, "escape");
      await sleep(40);
      press(canvas, 300, 650, 1);
      await sleep(80);
    }
    if (spec.select) {
      press(canvas, spec.select[0], spec.select[1], 1);
      await sleep(400);
    }
    if (spec.click) {
      press(canvas, spec.click[0], spec.click[1], 1);
      await sleep(250);
    }
    if (spec.move) {
      fire(canvas, "pointermove", spec.move[0], spec.move[1], 0);
      await sleep(120);
    }
    for (const step of spec.keys ?? []) {
      if (step.startsWith("press:")) {
        const [x, y] = step.slice(6).split(",").map(Number);
        press(canvas, x, y, 1);
      } else if (step.startsWith("move:")) {
        const [x, y] = step.slice(5).split(",").map(Number);
        fire(canvas, "pointermove", x, y, 0);
      } else if (step.startsWith("wait:")) {
        await sleep(Number(step.slice(5)));
      } else if (step.startsWith("wheel:")) {
        const [x, y] = step.slice(6).split(",").map(Number);
        canvas.dispatchEvent(
          new WheelEvent("wheel", {
            deltaY: 240,
            clientX: x,
            clientY: y,
            bubbles: true,
            cancelable: true,
          }),
        );
      } else if (step.startsWith("drag:")) {
        const [x1, y1, x2, y2] = step.slice(5).split(",").map(Number);
        fire(canvas, "pointerdown", x1, y1, 1);
        for (let i = 1; i <= 8; i += 1) {
          fire(canvas, "pointermove", x1 + ((x2 - x1) * i) / 8, y1 + ((y2 - y1) * i) / 8, 1);
          await sleep(5);
        }
        fire(canvas, "pointerup", x2, y2, 0);
      } else {
        key(mirror, step);
      }
      await sleep(80);
    }
    return true;
  };
  window.__ferrocadHarness = { apply };
}

// A capture driver waits for this line after the query harness has applied its
// steps, so it never has to guess with a virtual-time budget.
console.log("ferrocad harness: settled");
