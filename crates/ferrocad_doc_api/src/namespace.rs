//! The namespace router: one doorway, more than one domain.
//!
//! The document verbs are the `"doc"` namespace, served by this crate. A module
//! registers its own verbs under a name — `ferrocad_part` registers `"part"` when it is
//! composed with a kernel — and the doorway dispatches to it. This crate never depends
//! on the module: the dependency points the other way, exactly as it does for object
//! types.
//!
//! ```text
//! {"call": "document"}                            -> the document verbs ("doc")
//! {"namespace": "part", "call": "makeBox", ...}   -> ferrocad_part::geometry
//! ```
//!
//! A request without a `namespace` means `"doc"`, so every request written before the
//! router existed keeps its meaning. The response envelope, the version and refusal
//! shape are the doorway's, not the namespace's.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};

use serde_json::Value;

/// The document namespace, served by the doorway itself.
pub const DOC: &str = "doc";

/// A verb a namespace serves, and whether it changes the document.
///
/// The sandbox consults this: a read-only host refuses a write verb and admits a read
/// one. A geometry verb writes nothing (it parks a handle), so it is declared here
/// instead of being guessed from a hard-coded list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verb {
    /// The verb's name, as it appears in a request's `call`.
    pub name: &'static str,
    /// Whether it changes the document. A read-only host refuses these.
    pub writes: bool,
}

/// One domain's verbs, behind the doorway.
pub trait NamespaceHandler: Send + Sync {
    /// Run one request (which already names this namespace) and answer its result.
    ///
    /// A failure is the error string; the doorway wraps it in the envelope.
    fn handle(&self, request: &Value) -> Result<Value, String>;
    /// The verbs this namespace serves.
    fn verbs(&self) -> &'static [Verb];
}

type Table = BTreeMap<&'static str, Arc<dyn NamespaceHandler>>;

fn table() -> &'static RwLock<Table> {
    static TABLE: OnceLock<RwLock<Table>> = OnceLock::new();
    TABLE.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn read() -> std::sync::RwLockReadGuard<'static, Table> {
    table().read().unwrap_or_else(|error| error.into_inner())
}

/// Register `handler` under `name`.
///
/// Idempotent: the first registration wins, so a host that composes a module twice does
/// not replace the handler it already has. Names are `'static` because they are chosen
/// at startup, beside the object-type names.
pub fn register(name: &'static str, handler: Arc<dyn NamespaceHandler>) {
    let mut table = table().write().unwrap_or_else(|error| error.into_inner());
    table.entry(name).or_insert(handler);
}

/// The handler registered under `name`, if any.
pub fn get(name: &str) -> Option<Arc<dyn NamespaceHandler>> {
    read().get(name).cloned()
}

/// The registered namespace names, in order (`"doc"` excluded: it is always served).
pub fn names() -> Vec<&'static str> {
    read().keys().copied().collect()
}

/// Every namespace a request may name, `"doc"` included.
pub fn known() -> Vec<&'static str> {
    let mut known = vec![DOC];
    known.extend(names());
    known
}

/// Whether `verb` in `namespace` changes the document.
///
/// The document's own list stays where it was (`ferrocad_shell_api`'s, which the wasm
/// host also consults); a module declares its own. An unknown namespace or verb is not a
/// write — the request will be refused as unknown before it runs.
pub fn is_write(namespace: &str, verb: &str) -> bool {
    if namespace == DOC {
        return ferrocad_shell_api::document_api::is_write(verb);
    }
    get(namespace)
        .map(|handler| {
            handler
                .verbs()
                .iter()
                .any(|known| known.name == verb && known.writes)
        })
        .unwrap_or(false)
}
