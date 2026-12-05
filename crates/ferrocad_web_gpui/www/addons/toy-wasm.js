// The wasm toy bundle, installed into the page's `window.__ferrocadJs`.
//
// `loader.js` instantiates `toy.wasm` and provides the `ferrocad.call` import; this
// module only merges the bundle's commands and display hook into the surface
// `JsScriptHost` already drives. `install()` runs before the wasm host boots (so the
// first `commands()` read includes the bundle) and awaits the module fetch, which is
// why `index.html` awaits it.

import { instantiate } from "./loader.js";

const WASM = new URL("./toy.wasm", import.meta.url);
// The capability the bundle ships with (`run.sh` copies the crate's manifest here).
const MANIFEST = new URL("./toy.json", import.meta.url);

let bundle = null;

/** `read` unless the manifest grants writes; a missing manifest is read-only. */
async function capability() {
  try {
    const response = await fetch(MANIFEST);
    if (!response.ok) return "read";
    const manifest = await response.json();
    return manifest.document === "read-write" || manifest.document === "write"
      ? "read-write"
      : "read";
  } catch {
    return "read";
  }
}

export async function install() {
  const bytes = await (await fetch(WASM)).arrayBuffer();
  const document = await capability();
  bundle = await instantiate(bytes, (request) => {
    // The host installs `window.ferrocad` when it boots; a command cannot run before
    // that, so this is only ever called once the document API exists.
    const api = window.ferrocad;
    return api
      ? api.call(request)
      : JSON.stringify({ ok: false, error: "no document API" });
  }, { document });

  const page = window.__ferrocadJs ?? {};
  const commands = JSON.parse(bundle.commands());
  window.__ferrocadJs = {
    ...page,
    active: () => true,
    commands: () => JSON.stringify([...pageCommands(page), ...commands]),
    evaluate: page.evaluate ?? ((code) => `toy: ${code}`),
    // Log like the JS bundle does: a silently unrun command in a headless capture
    // is otherwise indistinguishable from a command that never reached the bundle.
    runCommand: (id) => {
      const ran = bundle ? bundle.run(id) : false;
      if (ran) console.log(`ferrocad toy (wasm): run ${id}`);
      return ran || (page.runCommand ? page.runCommand(id) : false);
    },
    stageMeshes: (have) => (bundle ? bundle.stageMeshes(have) : "[]"),
    // The optional binary body. `null` means "no binary hook", so the shell falls back
    // to `stageMeshes`; a bundle that exports it is decoded by the shell through the
    // same `StageMesh::from_binary` the desktop host uses.
    stageMeshesBinary: (have) =>
      bundle ? bundle.stageMeshesBinary(have) : null,
    onEvent: page.onEvent ?? (() => {}),
    // The interactive surface, when the bundle exports it. A bundle that does not is a
    // command-only workbench, so the page's own hook (if any) keeps the name; an empty
    // tool declaration means "not mine", which is why it falls through.
    tool: (name) => {
      const answer = bundle ? bundle.tool(name) : null;
      if (answer) return answer;
      return page.tool ? page.tool(name) : undefined;
    },
    toolEvent: (name, request) => {
      const answer = bundle ? bundle.toolEvent(request) : null;
      return answer ?? (page.toolEvent ? page.toolEvent(name, request) : "");
    },
    toolKey: (name, key, ctrl) => {
      const request = JSON.stringify({ name, key, ctrl });
      const answer = bundle ? bundle.toolKey(request) : null;
      if (answer !== null) return answer;
      return page.toolKey ? page.toolKey(name, key, ctrl) : false;
    },
    toolCommand: (name, verb) => {
      const request = JSON.stringify({ name, verb });
      const answer = bundle ? bundle.toolCommand(request) : null;
      return answer ?? (page.toolCommand ? page.toolCommand(name, verb) : "");
    },
    manipulatorSpecs: (request) => {
      const answer = bundle ? bundle.manipulatorSpecs(request) : null;
      return answer ?? (page.manipulatorSpecs ? page.manipulatorSpecs(request) : undefined);
    },
    applyInteraction: (request) => {
      const answer = bundle ? bundle.applyInteraction(request) : null;
      return answer ?? (page.applyInteraction ? page.applyInteraction(request) : undefined);
    },
    manipulatorProbe: (request) => {
      const answer = bundle ? bundle.manipulatorProbe(request) : null;
      return answer ?? (page.manipulatorProbe ? page.manipulatorProbe(request) : undefined);
    },
    onRecompute: (namesJson) => {
      if (page.onRecompute) page.onRecompute(namesJson);
      if (bundle) bundle.onRecompute(namesJson);
    },
    // One line per document event, so a headless capture can assert that the host
    // announced an edit and its recompute. The bundle hears the same event.
    onDocumentEvent: (id, payloadJson) => {
      console.log(`ferrocad toy (wasm): ${id} ${payloadJson}`);
      if (bundle) {
        try {
          bundle.onDocumentEvent(
            JSON.stringify({ id, payload: JSON.parse(payloadJson) }),
          );
        } catch (error) {
          console.log(`ferrocad toy (wasm): event failed ${String(error)}`);
        }
      }
      if (page.onDocumentEvent) page.onDocumentEvent(id, payloadJson);
    },
  };
  console.log("ferrocad toy (wasm): registered", commands.map((command) => command.id).join(", "));
  // Observable in a headless capture: which capability the manifest granted.
  console.log(`ferrocad toy (wasm): document ${document}`);
}

// Merge with a page surface that was already installed (`?js=1`).
function pageCommands(page) {
  if (!page.commands) return [];
  try {
    return JSON.parse(page.commands());
  } catch {
    return [];
  }
}
