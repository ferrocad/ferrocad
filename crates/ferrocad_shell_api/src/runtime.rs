//! Which scripting configuration a host installs.
//!
//! Two axes live here. [`Runtime`] is the *switch* vocabulary — the name a URL or a command
//! line uses — and it names a language and an engine at once (`cpython` is Python with the
//! embedded CPython, `pywasm` is Python with RustPython). [`Language`] is the durable half:
//! what a workbench author targets, with [`Platform`] choosing which engine implements it
//! on each host (B8). `plain` is "no language host installed", not a fourth language.
//!
//! The names are the same everywhere — `plain`, `cpython`, `pywasm`, `js` — and so is
//! the parsing, so the browser's `?runtime=` and the desktop's `--script-host=` /
//! `FERROCAD_SCRIPT_HOST` cannot drift. The *composition* stays with the host, because
//! only the host knows what it linked; this module is only the vocabulary.
//!
//! `python` is the Python *this host* has: CPython natively, RustPython in the browser.
//! The canonical names are never ambiguous. A browser compiles this crate for the host
//! when it tests its own switch, so its parser folds `python` to `pywasm` itself rather
//! than relying on the target: the browser has exactly one Python, and that is the one a
//! page means.

use std::fmt;

use crate::capability::DocumentGrant;

/// One scripting half a host can install.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Runtime {
    /// The document half alone: no interpreter, no page. Every host has this one.
    Plain,
    /// The embedded CPython (`ferrocad_shell_python`). Native only: the bindings are a
    /// PyO3 C-ABI extension.
    Cpython,
    /// RustPython (`ferrocad_shell_pywasm`). Plain Rust, so both hosts can serve it.
    Pywasm,
    /// The page's ES module (`ferrocad_shell_js`): the browser's `window.__ferrocadJs`,
    /// or a desktop page over an embedded engine.
    Js,
}

impl Runtime {
    /// Every name, in the order a help line should list them.
    pub const ALL: [Runtime; 4] = [Runtime::Plain, Runtime::Cpython, Runtime::Pywasm, Runtime::Js];

    /// The name the switch uses and the host logs.
    pub fn id(self) -> &'static str {
        match self {
            Runtime::Plain => "plain",
            Runtime::Cpython => "cpython",
            Runtime::Pywasm => "pywasm",
            Runtime::Js => "js",
        }
    }

    /// Whether a host on this target can serve it at all.
    ///
    /// Only CPython is target-gated: `ferrocad_py` is a native C-ABI extension, so no
    /// wasm build can link it. The other three are a question of what a host chose to
    /// link, which is not something this module can answer.
    pub fn on_this_target(self) -> bool {
        match self {
            Runtime::Cpython => !cfg!(target_family = "wasm"),
            _ => true,
        }
    }

    /// A name from a switch (`?runtime=js`, `--script-host=js`), with the aliases a
    /// hand-written URL or command line tends to use.
    pub fn from_name(name: &str) -> Result<Self, String> {
        let runtime = match name {
            "plain" | "none" | "rust" => Runtime::Plain,
            "cpython" => Runtime::Cpython,
            // `python` is the Python this host has, so the browser's name for
            // RustPython is the one a page would use.
            "python" | "py" if cfg!(target_family = "wasm") => Runtime::Pywasm,
            "python" | "py" => Runtime::Cpython,
            "pywasm" | "rustpython" => Runtime::Pywasm,
            "js" | "javascript" => Runtime::Js,
            other => {
                return Err(format!(
                    "unknown runtime {other:?}; expected plain, cpython, pywasm or js"
                ));
            }
        };
        Ok(runtime)
    }

    /// The list named by `FERROCAD_SCRIPT_HOST`, if it is set.
    ///
    /// The desktop's switch is a flag (`--script-host=`), but an environment variable is
    /// what a test harness or a wrapper script can set without rewriting a command line.
    pub fn from_env_list() -> Result<Option<Vec<Self>>, String> {
        match std::env::var("FERROCAD_SCRIPT_HOST") {
            Ok(names) if !names.trim().is_empty() => Self::parse_list(&names).map(Some),
            _ => Ok(None),
        }
    }

    /// Parse a switch value that may name **several** hosts: `cpython,js`.
    ///
    /// The first name is the primary: it owns the console, the document lifecycle and the
    /// tools, and the rest answer commands, the display hook and the document's events.
    /// A list names at most one host per [`Language`] — `cpython,pywasm` is two engines for
    /// one language, not two hosts — and `plain` cannot be combined, because it is the
    /// absence of a host rather than one.
    pub fn parse_list(names: &str) -> Result<Vec<Self>, String> {
        let names = names.trim();
        if names.is_empty() {
            return Err("no runtime named; expected plain, cpython, pywasm or js".to_string());
        }
        let mut runtimes = Vec::new();
        for name in names.split(',') {
            runtimes.push(Self::from_name(name.trim())?);
        }
        Self::validate_list(&runtimes)?;
        Ok(runtimes)
    }

    /// The rule [`parse_list`](Self::parse_list) applies, for a list assembled elsewhere.
    pub fn validate_list(runtimes: &[Self]) -> Result<(), String> {
        if runtimes.len() > 1 && runtimes.contains(&Runtime::Plain) {
            return Err(
                "plain is the document half alone; it cannot be combined with a host".to_string(),
            );
        }
        let mut seen: Vec<(Language, Self)> = Vec::new();
        for runtime in runtimes {
            let Some(language) = Language::of(*runtime) else {
                continue;
            };
            if let Some((_, first)) = seen.iter().find(|(seen, _)| *seen == language) {
                return Err(format!(
                    "{first} and {runtime} are both {}; install one host per language",
                    language.id()
                ));
            }
            seen.push((language, *runtime));
        }
        Ok(())
    }
}

/// Which geometry kernel a host installs (`--geometry-backend=`).
///
/// The browser has no command line: it installs the WIT component by default and
/// falls back to linked OCCT, so this switch names a desktop choice. It lives
/// beside [`Runtime`] because both are *host* vocabulary: a name a command line
/// (or a wrapper's environment) uses, parsed the same way everywhere, with the
/// composition left to the host that knows what it linked.
///
/// [`GeometryKernel::Wit`] is the default: the same OCCT in the
/// `ferrocad:geometry` component, behind the product-shaped WIT boundary. That
/// boundary wires a subset of the trait today, so an op it does not expose keeps
/// its `UnsupportedOperation` default. A run with no component falls back to
/// [`GeometryKernel::Native`] rather than booting without a kernel.
///
/// The raw `alloc`/`invoke` sandbox (Door 2) is retired as a runtime and survives
/// only in the conformance/bench harness. [`GeometryKernel::Wasm`] is still
/// parsed for compatibility, but selecting it installs the WIT component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GeometryKernel {
    /// The retired raw sandbox. Accepted for compatibility; selecting it installs
    /// the WIT component (the same OCCT behind the product boundary).
    Wasm,
    /// OCCT linked into this process (the pre-sandbox path).
    Native,
    /// OCCT through the `ferrocad:geometry` WIT component on Wasmtime
    /// (`ferrocad_geom_wasm_host`), the product-shaped boundary. **The default.**
    #[default]
    Wit,
}

impl GeometryKernel {
    /// Every choice, in the order a help line should list them.
    pub const ALL: [GeometryKernel; 3] = [
        GeometryKernel::Wit,
        GeometryKernel::Wasm,
        GeometryKernel::Native,
    ];

    /// The name the switch uses and the host logs.
    pub fn id(self) -> &'static str {
        match self {
            GeometryKernel::Wasm => "wasm",
            GeometryKernel::Native => "native",
            GeometryKernel::Wit => "wit",
        }
    }

    /// A name from a switch (`--geometry-backend=native`, `FERROCAD_GEOMETRY_BACKEND`).
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name.trim() {
            "wasm" | "sandbox" => Ok(GeometryKernel::Wasm),
            "native" | "linked" => Ok(GeometryKernel::Native),
            "wit" | "component" | "component-model" => Ok(GeometryKernel::Wit),
            other => Err(format!(
                "unknown geometry backend {other:?}; expected wasm, wit or native"
            )),
        }
    }

    /// The choice named by `FERROCAD_GEOMETRY_BACKEND` or its alias
    /// `FERROCAD_KERNEL_BACKEND`, if either is set.
    ///
    /// The command line is the desktop's switch; the environment variable is what a
    /// harness or a wrapper can set without rewriting one.
    pub fn from_env() -> Result<Option<Self>, String> {
        for variable in ["FERROCAD_GEOMETRY_BACKEND", "FERROCAD_KERNEL_BACKEND"] {
            match std::env::var(variable) {
                Ok(name) if !name.trim().is_empty() => return Self::from_name(&name).map(Some),
                _ => {}
            }
        }
        Ok(None)
    }
}

/// What a mod package declares by its entry file.
///
/// B9: a mod directory says what it needs — `InitGui.py`, `InitGui.js` or `addon.wasm` —
/// so a host set can be derived instead of typed. The names are the ones each loader
/// already looks for, not a new manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryKind {
    /// `Init.py`/`InitGui.py`: a Python workbench.
    Python,
    /// `InitGui.js`: the page's module.
    JavaScript,
    /// `addon.wasm`: a sandboxed bundle.
    Wasm,
}

impl EntryKind {
    /// Every kind, in the order a host set derives them.
    pub const ALL: [EntryKind; 3] = [EntryKind::Python, EntryKind::JavaScript, EntryKind::Wasm];

    /// The kind an entry file name declares, if any.
    pub fn of_file_name(name: &str) -> Option<Self> {
        match name {
            "Init.py" | "InitGui.py" => Some(EntryKind::Python),
            "InitGui.js" => Some(EntryKind::JavaScript),
            "addon.wasm" => Some(EntryKind::Wasm),
            _ => None,
        }
    }

    /// The name a host logs.
    pub fn id(self) -> &'static str {
        match self {
            EntryKind::Python => "python",
            EntryKind::JavaScript => "javascript",
            EntryKind::Wasm => "wasm",
        }
    }
}

impl Runtime {
    /// The document grant this configuration *expects* to have.
    ///
    /// The authoritative value is the installed host's own
    /// [`document_grant`](crate::ScriptHost::document_grant); this is the same table in the
    /// configuration's terms, for a check that runs before any host exists — a manifest that
    /// asks for more than the configuration can give is worth saying at boot.
    ///
    /// `Pywasm` is `ReadWrite` because the host that installs it owns the registry (the
    /// browser's `live()` composition, and the desktop preview's), and its native module
    /// writes through `ferrocad_doc_api` (B18b item 5). A fixed-payload host is a test
    /// fixture, not a configuration.
    pub fn document_grant(self) -> DocumentGrant {
        match self {
            Runtime::Plain => DocumentGrant::Read,
            Runtime::Cpython | Runtime::Js | Runtime::Pywasm => DocumentGrant::ReadWrite,
        }
    }

    /// The script hosts `entries` need on `platform`, primary first.
    ///
    /// Python is the primary when it is present: it is the FreeCAD-shaped reference and
    /// owns a finer surface than the page. A wasm bundle asks for the page half only in the
    /// browser, where `loader.js` is driven by it — on the desktop `wasmi` needs no script
    /// half at all, so a wasm-only mod set derives nothing here and the bundles ride beside
    /// whatever else was chosen.
    pub fn hosts_for(entries: &[EntryKind], platform: Platform) -> Vec<Self> {
        let has = |kind: EntryKind| entries.contains(&kind);
        let mut hosts = Vec::new();
        if has(EntryKind::Python) {
            hosts.push(match platform {
                Platform::Desktop => Runtime::Cpython,
                Platform::Browser => Runtime::Pywasm,
            });
        }
        if has(EntryKind::JavaScript)
            || (platform == Platform::Browser && has(EntryKind::Wasm))
        {
            hosts.push(Runtime::Js);
        }
        hosts
    }
}

impl fmt::Display for Runtime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.id())
    }
}

/// One scripting language a host can run.
///
/// A mod author targets a *language*; the host picks the engine (D10). Pyodide is the test
/// case for the split: it is a second engine for [`Language::Python`] on the browser, not a
/// fifth [`Runtime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    /// CPython or RustPython, whichever the host linked.
    Python,
    /// The page's own module (browser) or QuickJS (desktop).
    JavaScript,
    /// A sandboxed bundle: `wasmi` on the desktop, `WebAssembly` in the page.
    Wasm,
}

impl Language {
    /// Every language, in the order a help line should list them.
    pub const ALL: [Language; 3] = [Language::Python, Language::JavaScript, Language::Wasm];

    /// The name a host logs and a mod directory is described by.
    pub fn id(self) -> &'static str {
        match self {
            Language::Python => "python",
            Language::JavaScript => "javascript",
            Language::Wasm => "wasm",
        }
    }

    /// The language `runtime` installs; `None` for [`Runtime::Plain`], which installs none.
    pub fn of(runtime: Runtime) -> Option<Self> {
        match runtime {
            Runtime::Plain => None,
            Runtime::Cpython | Runtime::Pywasm => Some(Language::Python),
            Runtime::Js => Some(Language::JavaScript),
        }
    }

    /// The language a mod entry is written in.
    pub fn of_kind(kind: EntryKind) -> Self {
        match kind {
            EntryKind::Python => Language::Python,
            EntryKind::JavaScript => Language::JavaScript,
            EntryKind::Wasm => Language::Wasm,
        }
    }

    /// The switch values that install this language on `platform`, in preference order.
    ///
    /// The match is exhaustive over the cell, so a new [`Language`] or [`Platform`] does
    /// not compile until it is answered here. [`Language::Wasm`] has no value on either
    /// platform: a bundle rides *beside* the script half (`--addons` / `?addons=`) rather
    /// than replacing it, which is the B7e decision — wasm is a package format, not a
    /// runtime.
    pub fn runtimes(self, platform: Platform) -> &'static [Runtime] {
        use Language::{JavaScript, Python, Wasm};
        use Platform::{Browser, Desktop};
        match (self, platform) {
            (Python, Desktop) => &[Runtime::Cpython, Runtime::Pywasm],
            (Python, Browser) => &[Runtime::Pywasm],
            (JavaScript, Desktop) => &[Runtime::Js],
            (JavaScript, Browser) => &[Runtime::Js],
            (Wasm, Desktop) => &[],
            (Wasm, Browser) => &[],
        }
    }
}

/// The two hosts a language can run in.
///
/// Not a target list: CPython is native-only and Pyodide would be browser-only, so the
/// `(Language, Platform)` cell is what decides an engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    /// The native window (`ferrocad_parametric`, `ferrocad_toy`).
    Desktop,
    /// The browser module (`ferrocad_web_gpui`).
    Browser,
}

impl Platform {
    /// Both hosts, in the order a figure draws them.
    pub const ALL: [Platform; 2] = [Platform::Desktop, Platform::Browser];

    /// The name a host logs.
    pub fn id(self) -> &'static str {
        match self {
            Platform::Desktop => "desktop",
            Platform::Browser => "browser",
        }
    }

    /// The platform this build is for — the same test the hosts already make.
    pub fn current() -> Self {
        if cfg!(target_family = "wasm") {
            Platform::Browser
        } else {
            Platform::Desktop
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GeometryKernel;

    #[test]
    fn the_geometry_backend_names_match_the_switch() {
        assert_eq!(GeometryKernel::from_name("wasm"), Ok(GeometryKernel::Wasm));
        assert_eq!(GeometryKernel::from_name(" native "), Ok(GeometryKernel::Native));
        assert_eq!(GeometryKernel::from_name("wit"), Ok(GeometryKernel::Wit));
        assert_eq!(
            GeometryKernel::from_name("component"),
            Ok(GeometryKernel::Wit)
        );
        assert_eq!(GeometryKernel::Wasm.id(), "wasm");
        assert_eq!(GeometryKernel::Native.id(), "native");
        assert_eq!(GeometryKernel::Wit.id(), "wit");
        // The default is the WIT component: a flag that says nothing installs it.
        assert_eq!(GeometryKernel::default(), GeometryKernel::Wit);
    }

    #[test]
    fn an_unknown_geometry_backend_is_refused() {
        let error = GeometryKernel::from_name("occt").unwrap_err();
        assert!(error.contains("wasm, wit or native"), "{error}");
    }
}
