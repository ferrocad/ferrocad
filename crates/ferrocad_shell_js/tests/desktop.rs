//! The desktop page: a workbench module, an embedded QuickJS, no browser.
//!
//! The module here is written the way `www/js-demo.js` is — it defines
//! `window.__ferrocadJs` from `install()` — so what these tests prove is that the
//! *same* script runs on the desktop, over the same document API, through the same
//! `JsScriptHost`.

#![cfg(feature = "desktop")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ferrocad_shell_api::DocumentApi;
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_api::events::DocumentEvent;
use ferrocad_shell_js::desktop::{EnginePage, js_modules};
use ferrocad_shell_js::{JsScriptHost, Page};

/// A workbench that registers two commands, answers the console, and reports what the
/// document told it.
const WORKBENCH: &str = r#"
const commands = [
  { id: "Toy_JS", label: "Create Slab", tooltip: "Add a slab" },
  { id: "Toy_Noop" },
];

const seen = [];

export function install() {
  // `window` is the bootstrap's alias for the global object, exactly as a page has it.
  window.__ferrocadJs = {
    active: () => true,
    commands: () => JSON.stringify(commands),
    evaluate(code) {
      if (code === "api") {
        return window.ferrocad.call('{"op":"ping"}');
      }
      // The ordering proof for a queued event: this answer is produced after it.
      if (code === "events") {
        return seen.join("|");
      }
      return `js: ${code}`;
    },
    runCommand: (id) => id === "Toy_JS",
    stageMeshes: (have) => JSON.stringify([]),
    onDocumentEvent(id, payload) {
      seen.push(`${id}:${payload}`);
    },
  };
}
"#;

/// A workbench directory laid out the way the Python side lays out `InitGui.py`.
fn workbench(dir: &str, source: &str) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("a temporary directory");
    let mods = temp.path().join("mods");
    let entry = mods.join(dir).join("InitGui.js");
    std::fs::create_dir_all(entry.parent().unwrap()).expect("the workbench directory");
    std::fs::write(&entry, source).expect("the workbench module");
    (temp, entry)
}

/// The host's document, as the document API sees it.
#[derive(Default)]
struct FakeDocument {
    requests: Mutex<Vec<String>>,
}

impl DocumentApi for FakeDocument {
    fn call(&self, request: &str) -> String {
        self.requests.lock().unwrap().push(request.to_string());
        r#"{"ok":true,"op":"ping"}"#.to_string()
    }
}

fn page(entry: PathBuf) -> Arc<dyn Page> {
    Arc::new(EnginePage::new(vec![entry]).expect("the workbench boots"))
}

#[test]
fn a_workbench_module_registers_the_pages_commands() {
    let (_temp, entry) = workbench("Toy", WORKBENCH);
    let host = JsScriptHost::new(page(entry));

    let rows = host.commands();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "Toy_JS");
    assert_eq!(rows[0].menu, "Create Slab");
    assert_eq!(rows[1].menu, "Toy_Noop", "a row with no label uses its id");
}

#[test]
fn the_console_runs_in_the_module() {
    let (_temp, entry) = workbench("Toy", WORKBENCH);
    let host = JsScriptHost::new(page(entry));

    let answer = host.evaluate("6 * 7").expect("the console runs");
    assert!(answer.ok);
    assert_eq!(answer.output, "js: 6 * 7");

    let ran = host.run_command("Toy_JS").expect("a listed command");
    assert!(ran.ok);
    let refused = host.run_command("Toy_Noop").expect("still listed");
    assert!(!refused.ok, "the module answers false for its second id");
}

#[test]
fn the_document_api_is_ferrocad_call() {
    let (_temp, entry) = workbench("Toy", WORKBENCH);
    let document = Arc::new(FakeDocument::default());
    let host = JsScriptHost::with_kernel(page(entry), Arc::clone(&document) as Arc<dyn DocumentApi>);

    let answer = host.evaluate("api").expect("the console runs");
    assert!(answer.ok, "{}", answer.output);
    assert!(answer.output.contains("\"op\":\"ping\""), "{}", answer.output);
    assert_eq!(
        document.requests.lock().unwrap().as_slice(),
        [r#"{"op":"ping"}"#],
        "the module's call reached the host's document"
    );
}

#[test]
fn a_document_event_reaches_the_module() {
    let (_temp, entry) = workbench("Toy", WORKBENCH);
    let host = JsScriptHost::new(page(entry));

    // The event is queued, so the console line behind it is the ordering proof: the
    // engine answers jobs in order, and this one only runs once `events` has been set.
    host.on_document_event(&DocumentEvent::edited("Move", &["Box".to_string()]));
    let answer = host.evaluate("events").expect("the console runs");

    assert!(answer.ok, "{}", answer.output);
    assert!(answer.output.contains("document.edited"), "{}", answer.output);
    assert!(answer.output.contains("\"transaction\":\"Move\""), "{}", answer.output);
}

#[test]
fn a_module_that_throws_names_the_file() {
    let (_temp, entry) = workbench(
        "Broken",
        r#"export function install() { throw new Error("no commands here"); }"#,
    );

    let error = EnginePage::new(vec![entry]).err().expect("the boot fails");
    assert!(error.contains("InitGui.js"), "{error}");
    assert!(error.contains("no commands here"), "{error}");
}

#[test]
fn a_module_without_install_is_an_error() {
    let (_temp, entry) = workbench("Empty", "export const nothing = 1;");

    let error = EnginePage::new(vec![entry]).err().expect("the boot fails");
    assert!(error.contains("install"), "{error}");
}

#[test]
fn a_page_with_no_workbench_is_not_available() {
    let page = Arc::new(EnginePage::empty().expect("an empty engine"));
    assert!(!ferrocad_shell_js::available(&*page));

    let host = JsScriptHost::new(page);
    assert!(host.commands().is_empty());
}

#[test]
fn the_workbenches_are_the_ones_with_an_entry_file_in_name_order() {
    let temp = tempfile::tempdir().expect("a temporary directory");
    let mods = temp.path().join("mods");
    for name in ["Zeta", "Alpha"] {
        let entry = mods.join(name).join("InitGui.js");
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, WORKBENCH).unwrap();
    }
    // A workbench with no entry file is not a JS workbench.
    std::fs::create_dir_all(mods.join("PythonOnly")).unwrap();
    std::fs::write(mods.join("PythonOnly").join("InitGui.py"), "").unwrap();

    let found = js_modules(&[mods]);
    let names: Vec<String> = found
        .iter()
        .map(|path| path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["Alpha", "Zeta"]);

    // And the page loads them in that order.
    let page = EnginePage::new(found.clone()).expect("both boot");
    assert_eq!(page.modules().len(), 2);
}

/// `--addons mods/Alpha` names one workbench, and every scanner has to read it that way.
#[test]
fn a_workbench_directory_is_the_selection() {
    let temp = tempfile::tempdir().expect("a temporary directory");
    let mods = temp.path().join("mods");
    for name in ["Zeta", "Alpha"] {
        let entry = mods.join(name).join("InitGui.js");
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, WORKBENCH).unwrap();
    }

    // The package directory itself, not the directory of packages: one module, and the
    // page boots it alone.
    let selected = js_modules(&[mods.join("Alpha")]);
    assert_eq!(selected, [mods.join("Alpha").join("InitGui.js")]);
    let page = EnginePage::new(selected).expect("the selected module boots");
    assert_eq!(page.modules().len(), 1);
}

/// A workbench whose `evaluate` is the console: the tests type JS, the page runs it.
const CONSOLE: &str = r#"
export function install() {
  window.__ferrocadJs = {
    active: () => true,
    commands: () => "[]",
    evaluate: (code) => String(eval(code)),
    runCommand: () => false,
  };
}
"#;

/// A document that answers every call with its own request, so what the facade sent is
/// what the page gets back.
#[derive(Default)]
struct Echo {
    requests: Mutex<Vec<serde_json::Value>>,
}

impl DocumentApi for Echo {
    fn call(&self, request: &str) -> String {
        let request: serde_json::Value = serde_json::from_str(request).expect("JSON in");
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(request.clone());
        serde_json::json!({ "ok": true, "result": request }).to_string()
    }
}

#[test]
fn the_facade_turns_a_page_call_into_one_doorway_request() {
    let (_temp, entry) = workbench("Toy", CONSOLE);
    let document = Arc::new(Echo::default());
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::clone(&document) as Arc<dyn DocumentApi>,
    );

    let answer = host
        .evaluate(r#"JSON.stringify(ferrocad.Part.makeBox(2, 3, 4))"#)
        .expect("the console runs");
    assert!(answer.ok, "{}", answer.output);

    let sent: serde_json::Value = serde_json::from_str(&answer.output).expect("JSON out");
    assert_eq!(sent["namespace"], "part");
    assert_eq!(sent["call"], "makeBox");
    assert_eq!(sent["length"], 2);
    assert_eq!(sent["width"], 3);
    assert_eq!(sent["height"], 4);

    // One call, one request: the facade adds no round trip of its own.
    let requests = document
        .requests
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0], sent);
}

#[test]
fn the_facade_throws_the_hosts_refusal() {
    /// A document that refuses every write, as a read-only host does.
    struct Refusing;

    impl DocumentApi for Refusing {
        fn call(&self, _request: &str) -> String {
            r#"{"ok":false,"error":"this host is read-only"}"#.to_string()
        }
    }

    let (_temp, entry) = workbench("Toy", CONSOLE);
    let host = JsScriptHost::with_kernel(page(entry), Arc::new(Refusing) as Arc<dyn DocumentApi>);

    let answer = host
        .evaluate(
            r#"(function () {
                 try { ferrocad.doc.set("Box", "Length", 40); return "no throw"; }
                 catch (error) { return error.message; }
               })()"#,
        )
        .expect("the console runs");
    assert!(answer.ok, "{}", answer.output);
    assert_eq!(answer.output, "this host is read-only");
}

/// A workbench that owns a manipulator: it declares one handle for `Box`, applies the
/// commit through the page, and reports a bound.
const INTERACTION: &str = r#"
const commits = [];

export function install() {
  window.__ferrocadJs = {
    active: () => true,
    commands: () => "[]",
    evaluate: (code) => String(eval(code)),
    runCommand: () => false,
    manipulatorSpecs(request) {
      const { object, element } = JSON.parse(request);
      if (object !== "Box") return JSON.stringify({ specs: [] });
      return JSON.stringify({
        specs: [
          { id: "toy.height", action: "set", element: element, target: 7, axis: "z", value: 10 },
        ],
      });
    },
    applyInteraction(request) {
      const commit = JSON.parse(request);
      commits.push(commit);
      if (commit.manipulator !== "toy.height") {
        return JSON.stringify({ ok: false, error: "not mine" });
      }
      return JSON.stringify({ ok: true, error: "" });
    },
    manipulatorProbe(request) {
      const { manipulator } = JSON.parse(request);
      const answer =
        manipulator === "toy.height"
          ? { min: 1, max: 100, note: "declared", values: [] }
          : null;
      return JSON.stringify(answer);
    },
  };
}
"#;

#[test]
fn a_page_owns_a_manipulator_end_to_end() {
    use ferrocad_stage::InteractionCommit;

    let (_temp, entry) = workbench("Toy", INTERACTION);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );

    // A declaration reaches the shell in the wire form a Python mod's does.
    let specs = host
        .manipulator_specs("Box", Some("Face3"))
        .expect("the page owns interaction");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0]["id"], "toy.height");
    assert_eq!(specs[0]["element"], "Face3");
    assert_eq!(
        host.manipulator_specs("Note", None),
        Some(Vec::new()),
        "a page that owns the hook may own nothing for one object"
    );

    // The commit travels whole, and the page answers whether its edit worked.
    let mut commit = InteractionCommit::new("toy.height", 7, "set");
    commit.element = Some("Face3".to_string());
    commit.values = vec![12.5];
    let applied = host
        .apply_interaction(&commit, "Box")
        .expect("the page owns the commit");
    assert!(applied.ok, "{}", applied.error);

    let seen = host
        .evaluate("JSON.stringify(commits[0])")
        .expect("the console runs");
    let seen: serde_json::Value = serde_json::from_str(&seen.output).expect("JSON");
    assert_eq!(seen["object"], "Box");
    assert_eq!(seen["manipulator"], "toy.height");
    assert_eq!(seen["element"], "Face3");
    assert_eq!(seen["values"], serde_json::json!([12.5]));
    assert_eq!(seen["creates"], false);

    let probe = host
        .manipulator_probe("Box", None, "toy.height")
        .expect("the page answers")
        .expect("a probe")
        .expect("a bound");
    assert_eq!(probe.min, Some(1.0));
    assert_eq!(probe.max, Some(100.0));
}

#[test]
fn a_page_without_interaction_hooks_owns_nothing() {
    use ferrocad_stage::InteractionCommit;

    let (_temp, entry) = workbench("Toy", CONSOLE);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );

    assert_eq!(host.manipulator_specs("Box", None), None);
    assert!(
        host.apply_interaction(&InteractionCommit::new("toy.height", 7, "set"), "Box")
            .is_none(),
        "no hook hands the commit back to the document half"
    );
    assert_eq!(host.manipulator_probe("Box", None, "toy.height"), None);
}

/// A workbench with a drawing tool: clicks become a polyline, ctrl+Z drops the last
/// point, and the strip reports the count.
const PAGE_TOOL: &str = r#"
const placed = [];

export function install() {
  window.__ferrocadJs = {
    active: () => true,
    commands: () => "[]",
    evaluate: (code) => String(eval(code)),
    runCommand: () => false,
    tool(name) {
      if (name !== "polyline") throw new Error("no such tool " + name);
      return JSON.stringify({
        picksWorkplane: true,
        status: { label: "Polyline JS", hint: "Click points" },
      });
    },
    toolEvent(name, request) {
      const { event, snap } = JSON.parse(request);
      if (event.kind === "down") {
        placed.push(snap ? snap.point : (event.world ?? [0, 0, 0]));
      }
      return JSON.stringify({
        items:
          placed.length === 0
            ? []
            : [
                {
                  positions: placed,
                  edges: placed.length > 1 ? [0, 1] : [],
                  mode: "wireframe",
                  color: [0.2, 0.6, 1.0, 1.0],
                },
              ],
        status: {
          label: "Polyline JS",
          points: placed.length,
          hint: placed.length > 0 ? "Enter to finish" : "Click points",
        },
        completed: false,
      });
    },
    toolKey(name, key, ctrl) {
      if (key === "z" && ctrl) {
        placed.pop();
        return true;
      }
      return false;
    },
    toolCommand(name, verb) {
      if (verb === "cancel") {
        placed.length = 0;
        return JSON.stringify({ cancelled: true, items: [] });
      }
      return JSON.stringify({ finished: true });
    },
  };
}
"#;

#[test]
fn a_page_tool_receives_pointer_events_and_drives_the_strip() {
    use ferrocad_stage::{MouseButton, PointerEvent, PointerKind, Snap, SnapKind};

    let (_temp, entry) = workbench("Toy", PAGE_TOOL);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );

    let mut tool = host.tool("polyline").expect("the page declares the tool");
    assert!(tool.picks_workplane(), "the declaration reached the stage");
    assert_eq!(tool.status().label, "Polyline JS");
    assert!(tool.status().active, "a resolved tool is active");
    assert!(tool.items().is_empty());

    let press = |x: i32, y: i32| PointerEvent {
        kind: PointerKind::Down,
        position: [x, y],
        button: Some(MouseButton::Left),
        hit: None,
        projection: None,
    };
    let snap = Snap {
        point: [10.0, 0.0, 0.0],
        kind: SnapKind::Grid,
        local: Some([10.0, 0.0]),
        major: false,
    };

    tool.on_event(&press(100, 100), Some(snap));
    assert_eq!(tool.items().len(), 1, "one preview item");
    assert_eq!(tool.items()[0].draw_mode(), ferrocad_stage::DrawMode::Wireframe);
    assert_eq!(tool.items()[0].surface_color(), [0.2, 0.6, 1.0, 1.0]);
    assert!(!tool.items()[0].selectable(), "a preview cannot be picked");
    assert_eq!(tool.status().points, 1);
    assert_eq!(tool.status().hint, "Enter to finish");

    // The second click comes from the pointer's world point, not a snap.
    tool.on_event(&press(200, 120), None);
    assert_eq!(tool.status().points, 2);

    // An editing key the page consumed, and one it left to the host.
    assert!(tool.on_key("z", true));
    assert!(!tool.on_key("x", false));

    // Ending the session clears the visuals from the page's own answer.
    assert!(tool.cancel());
    assert!(tool.items().is_empty());
    assert!(host.tool_command("polyline", "finish"), "the page finishes");
}

#[test]
fn a_tool_the_page_does_not_declare_is_refused() {
    let (_temp, entry) = workbench("Toy", PAGE_TOOL);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );
    assert!(host.tool("fillet").is_err());
}

#[test]
fn a_page_without_tool_hooks_has_no_tools() {
    let (_temp, entry) = workbench("Toy", CONSOLE);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );
    assert!(host.tool("polyline").is_err());
    assert!(!host.tool_command("polyline", "cancel"));
}

/// A workbench whose command starts its own tool, the way a `Draft` command does.
const TOOL_COMMAND: &str = r#"
export function install() {
  window.__ferrocadJs = {
    active: () => true,
    commands: () => JSON.stringify([{ id: "Toy_Line", label: "Line" }]),
    evaluate: (code) => String(eval(code)),
    runCommand: (id) =>
      id === "Toy_Line"
        ? JSON.stringify({ ok: true, tool: "js:polyline", status: "line started" })
        : false,
    tool: (name) => JSON.stringify({ status: { label: "Polyline JS" } }),
  };
}
"#;

#[test]
fn a_page_command_can_start_its_own_tool() {
    let (_temp, entry) = workbench("Toy", TOOL_COMMAND);
    let host = JsScriptHost::with_kernel(
        page(entry),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );

    let outcome = host.run_command("Toy_Line").expect("a listed command");
    assert!(outcome.ok, "{}", outcome.error);
    assert_eq!(outcome.tool.as_deref(), Some("js:polyline"));
    assert_eq!(outcome.status, "line started");

    // The id the outcome named resolves through the same bridge the shell uses.
    assert!(host.tool("polyline").is_ok());
}

/// A workbench whose feature rebuilds itself when the doorway asks it to.
const REBUILD: &str = r#"
const rebuilt = [];

export function install() {
  window.__ferrocadJs = {
    active: () => true,
    commands: () => "[]",
    evaluate: (code) => String(eval(code)),
    runCommand: () => false,
    onRecompute(names) {
      rebuilt.push(JSON.parse(names));
    },
  };
}
"#;

#[test]
fn the_recompute_runner_reaches_the_pages_callbacks() {
    let (_temp, entry) = workbench("Toy", REBUILD);
    let page = page(entry);
    let host = JsScriptHost::with_kernel(
        Arc::clone(&page),
        Arc::new(Echo::default()) as Arc<dyn DocumentApi>,
    );

    // What a `DocApi::with_script_recompute` runner does for one pass.
    let runner = JsScriptHost::recompute_runner(&page);
    runner(&["Spring".to_string()]);

    let seen = host
        .evaluate("JSON.stringify(rebuilt)")
        .expect("the console runs");
    assert_eq!(seen.output, r#"[["Spring"]]"#);
}

#[test]
fn a_page_without_an_on_recompute_hook_is_silent() {
    let (_temp, entry) = workbench("Toy", CONSOLE);
    let page = page(entry);
    // The runner is infallible: a page with no hook simply receives nothing.
    let runner = JsScriptHost::recompute_runner(&page);
    runner(&["Spring".to_string()]);
}
