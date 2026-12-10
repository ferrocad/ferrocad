//! The document, as JSON calls: the one document API a script runtime shares.
//!
//! `ferrocad_core` owns the document and `ferrocad_part` gives its shapes geometry.
//! Neither can be linked into a script runtime: a second copy is a second document
//! (and, for Part, a second kernel). So this crate is the **wrapper**: it implements
//! [`DocumentApi`] over the process-wide registry — the same document
//! `DocumentBackend` answers the model tree from — and every runtime that is not Rust
//! reaches the document through it:
//!
//! ```text
//! JS addon ──▶ window.ferrocad.call(request) ──▶ DocApi ──▶ registry ──▶ core
//! wasm addon ─▶ import "ferrocad" "call"       ──▶  (same)             └▶ part (registered by the host)
//! ```
//!
//! **Part arrives by registration, not by linkage.** [`DocApi`] depends on
//! `ferrocad_core` only; a `Part::Box` created through it recomputes because the host
//! called `ferrocad_part::register` (the browser backend and every edition do). A
//! build with no Part registered still creates and edits properties — there is just no
//! shape behind them, which is what a kernel-free host wants.
//!
//! # The protocol
//!
//! Every request is one JSON object with a `call` name and its arguments. A request may
//! also name a `namespace`; without one it means `"doc"` (the verbs below). A module
//! registers its own namespace — `ferrocad_part` registers `"part"` when it is composed
//! with a kernel — and the doorway dispatches to it, so a script has one entry point and
//! a host has one policy point ([`namespace`]). Every
//! response is `{"ok": true, "version": 1, "result": …}` or
//! `{"ok": false, "version": 1, "error": "…"}` — a failure is a *response*, so a
//! script reports it and keeps running.
//!
//! | `call` | arguments | `result` |
//! | --- | --- | --- |
//! | `document` | — | the payload in [`payload`], or `null` when nothing is open |
//! | `object` | `object`, optional `properties` (`false` omits the rows) | that object's row: label, type, rows, state and status |
//! | `names` | — | `{names: [names]}` in dependency order, without the property rows |
//! | `properties` | `object` | that object's property rows |
//! | `get` | `object`, `property` | `{object, property, value}` (a typed value) |
//! | `create` | `type`, optional `name`, optional `properties` | `{name, properties, recomputed}` |
//! | `set` | `object`, `property`, `value` (editor text **or** a typed JSON value) | `{object, property, value, [recompute]}` |
//! | `declare` | `object`, `type`, `name`, optional `group`, `doc`, `status` | `{object, property}` |
//! | `delete` | `object` | `{deleted, [recompute]}` |
//! | `recompute` | — | `{recomputed: [names]}` |
//!
//! Every verb that touches a document also takes an optional `"document": name`.
//! Without it the request means the **active** document (what a script started from
//! `ActiveDocument` expects); with it, the named one, so a handle can keep working
//! after another document has been activated. A name that is not open is a refusal —
//! except for `document` with no name at all, which answers `null` when nothing is open.
//!
//! A `create` property value is **either** editor text (set a property the type already
//! has) **or** a declaration, so a workbench can define its own object the way
//! `obj.addProperty(...)` does in Python:
//!
//! ```json
//! { "call": "create", "name": "Toy", "type": "App::FeaturePython",
//!   "properties": {
//!     "Height": { "type": "App::PropertyLength", "value": "20 mm", "group": "Base" },
//!     "Label": "Toy"
//!   } }
//! ```
//!
//! Writes are one named transaction each and recompute before returning, so a
//! command's outcome is visible to the next call (and the shell's `refresh` +
//! `sync_stage` draws it). Values are **editor text**, coerced by
//! `ferrocad_core::present` — the same rules the property pane uses, so `"25"` on a
//! length keeps its unit and `"fast"` is refused if `Fast` is the enumeration entry.
//! `Label` is the one non-property write: it is the object's user-visible name, so
//! `set` routes it to the document's label setter and announces an edit without a
//! recompute.
//!
//! # What this is not
//!
//! No selection (the shell owns it), no transactions the script can hold open, no
//! undo control, and no per-frame calls: this is human-speed work, like a workbench
//! command. A static-link addon (`ferrocad_toy` compiled into the host) does not need
//! this crate at all — it calls `ferrocad_core` directly and is the same process.

use ferrocad_protocol::{DocumentApi, DocumentEvent, DocumentEventSink};
use serde_json::{Value, json};

thread_local! {
    /// Depth of nested `suspend_recompute` scopes (a proxy may write several
    /// outputs in one `execute`).
    static RECOMPUTE_SUSPENDED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Run `f` without letting a property `set` start a recompute.
///
/// The browser's shared facade writes a Python proxy's `Shape`/`Mesh` through the
/// `set` verb while the proxy is already running inside a recompute; a nested
/// recompute would re-request that proxy and never converge. Foreground edits (a
/// script assigning a property outside `execute`) keep the normal behaviour.
pub fn suspend_recompute<T>(f: impl FnOnce() -> T) -> T {
    RECOMPUTE_SUSPENDED.with(|depth| depth.set(depth.get() + 1));
    let result = f();
    RECOMPUTE_SUSPENDED.with(|depth| depth.set(depth.get().saturating_sub(1)));
    result
}

fn recompute_suspended() -> bool {
    RECOMPUTE_SUSPENDED.with(|depth| depth.get() > 0)
}

pub mod base64;
pub mod handles;
pub mod namespace;
pub mod payload;
pub mod schema;
pub mod transaction;
pub mod value;
mod verbs;
mod doc_groups;
/// The document mutations, written once for every runtime that edits the document.
///
/// Re-exported from `ferrocad_core`, which both the JSON doorway and the desktop's PyO3
/// binding already depend on: the doorway's verbs and the desktop's `Document` methods
/// call the same functions, so an add/remove/set cannot mean two different things. The
/// JSON `$`-tag layer above them lives in [`value`].
pub use ferrocad_core::ops;

/// The protocol version a loader may check (the seam's, so both agree).
pub const VERSION: u32 = ferrocad_protocol::PROTOCOL_VERSION;

/// The most passes a **scripted** recompute may take before it is refused.
///
/// The Python halves bound their own loops at the same 64, so a script that keeps
/// touching its objects fails identically on every runtime.
const RECOMPUTE_ROUNDS: usize = 64;

/// Runs the script callbacks one recompute pass requested, outside the document lock.
///
/// The host installs one (the JS page's `onRecompute`, a bundle's
/// `ferrocad_on_recompute`); it may write straight back through this doorway, which is
/// exactly why it is called with no lock held. Re-exported from the protocol, so a host
/// that holds only the trait can name it too.
pub use ferrocad_protocol::PendingRunner;

/// Register the script-feature object types a JS workbench can create.
///
/// `Part::FeaturePython` and `Part::Part2DObjectPython` are the types the Python
/// browser registers: their `execute` only records a request
/// ([`Document::mark_python_pending`](ferrocad_core::Document::mark_python_pending))
/// and the host runs the callback after the dependency walk. Their defaults come from
/// `Part::Feature` when it is registered, looked up by type id so this crate never
/// names the kernel. A type another half already registered keeps that behaviour.
pub fn register_script_features() {
    use ferrocad_core::object_registry::{self, ObjectType};

    struct ScriptFeature;

    impl ObjectType for ScriptFeature {
        fn default_properties(&self) -> Vec<(String, ferrocad_core::Property, u32)> {
            object_registry::get("Part::Feature")
                .map(|behavior| behavior.default_properties())
                .unwrap_or_default()
        }

        fn execute(&self, document: &mut ferrocad_core::Document, id: ferrocad_core::ObjectId) {
            document.mark_python_pending(id);
        }

        fn is_python_feature(&self) -> bool {
            true
        }
    }

    for type_id in ["Part::FeaturePython", "Part::Part2DObjectPython"] {
        if object_registry::get(type_id).is_none() {
            object_registry::register(type_id, std::sync::Arc::new(ScriptFeature));
        }
    }
}

/// The JSON API over the process-wide document registry.
pub struct DocApi {
    /// Where committed edits are announced, when the host installed a sink.
    events: Option<std::sync::Arc<dyn DocumentEventSink>>,
    /// The script's recompute callbacks, when the host installed a runner.
    ///
    /// A mutex, not an `Option` field: a host may build the doorway before the script
    /// half that owns the callbacks exists (a wasm bundle is loaded *with* the document),
    /// and [`DocumentApi::set_pending_runner`] fills it in afterwards.
    pending: std::sync::Mutex<Option<PendingRunner>>,
}

impl DocApi {
    /// A document API that announces nothing: reads work, writes are not observed.
    pub fn new() -> Self {
        Self {
            events: None,
            pending: std::sync::Mutex::new(None),
        }
    }

    /// The JSON protocol entry point, callable without importing [`DocumentApi`].
    ///
    /// The shared Python API reaches the document through this (`ferrocad.call`), so a
    /// host that only has the extension does not need the trait in scope.
    pub fn call(&self, request: &str) -> String {
        <Self as DocumentApi>::call(self, request)
    }

    /// The protocol over values: what [`call`](Self::call) wraps, without the text.
    ///
    /// A host whose boundary is a JSON string (the JS half, the wasm export) uses `call`;
    /// a Python binding has no reason to serialize a dict to text and parse it back, so
    /// it converts the request to a [`Value`], calls this, and converts the answer back.
    /// The dispatch, the envelope and the events are shared with `call`, so the two
    /// routes cannot answer differently.
    pub fn handle(&self, request: Value) -> Value {
        let document = request_document(&request);
        let mut response = self.dispatch_and_announce(&request, document.as_deref());
        // Cloned out of the slot: the loop below may re-enter this doorway (the runner
        // writes), so the lock cannot be held across it.
        let runner = self
            .pending
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let Some(runner) = runner else {
            return response;
        };
        if !is_recompute_request(&request) || in_scripted_recompute() {
            return response;
        }
        // The loop the Python halves run inside their own `recompute()`: a feature's
        // `execute` only *requests* its proxy, so the host runs the request and then
        // recomputes again, so dependents see the new output. The lock is released
        // between passes — the runner writes through this doorway.
        let _guard = ScriptedRecompute::enter();
        for _ in 0..RECOMPUTE_ROUNDS {
            let pending = take_pending(&request);
            if pending.is_empty() {
                return response;
            }
            runner(&pending);
            response = self.dispatch_and_announce(&request, document.as_deref());
        }
        envelope(
            false,
            Value::String(
                "recompute did not converge: the script keeps touching its objects".to_string(),
            ),
        )
    }

    /// One dispatch, with its events announced after the document lock is released.
    ///
    /// A sink is the host's callback and may reach back into the document, so the
    /// announcement cannot happen while a verb holds the lock.
    fn dispatch_and_announce(&self, request: &Value, document: Option<&str>) -> Value {
        let (response, events) = match dispatch(request.clone()) {
            Ok((result, events)) => (envelope(true, result), events),
            Err(error) => (envelope(false, Value::String(error)), Vec::new()),
        };
        if !events.is_empty() {
            let buffered = document
                .is_some_and(|name| transaction::absorb(name, &events));
            if !buffered {
                if let Some(sink) = &self.events {
                    for event in &events {
                        sink.document_event(event);
                    }
                }
            }
        }
        response
    }

    /// A document API that announces every committed edit and successful recompute.
    ///
    /// The browser host gives it the page's sink, so an addon's own `create`/`set`
    /// reaches `onDocumentEvent` exactly like an edit the shell performed.
    pub fn with_events(events: std::sync::Arc<dyn DocumentEventSink>) -> Self {
        Self {
            events: Some(events),
            pending: std::sync::Mutex::new(None),
        }
    }

    /// A doorway whose recompute also runs the script's own callbacks.
    ///
    /// `runner` receives the objects a pass asked for and runs their callbacks; the
    /// doorway recomputes again, bounded at [`RECOMPUTE_ROUNDS`]. This is the loop the
    /// Python halves run inside their own `recompute()` — a JS page or a wasm bundle has
    /// no core access, so the doorway drives it here. The registration of the
    /// script-feature types is part of the same deal: without it a feature's `execute`
    /// never records a request.
    pub fn with_script_recompute(
        events: Option<std::sync::Arc<dyn DocumentEventSink>>,
        runner: PendingRunner,
    ) -> Self {
        register_script_features();
        Self {
            events,
            pending: std::sync::Mutex::new(Some(runner)),
        }
    }
}

impl Default for DocApi {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentApi for DocApi {
    /// The value form: no text is built or parsed on the caller's side.
    fn dispatch(&self, request: Value) -> Value {
        self.handle(request)
    }

    /// Fill the runner after construction: a host that loads its script half with the
    /// document (a wasm bundle) cannot pass one to the constructor.
    fn set_pending_runner(&self, runner: PendingRunner) {
        if let Ok(mut slot) = self.pending.lock() {
            *slot = Some(runner);
        }
    }

    /// The doorway owns the object registry in this process, so it is the half that can
    /// register the script-feature types.
    fn register_script_features(&self) {
        register_script_features();
    }

    fn call(&self, request: &str) -> String {
        match serde_json::from_str::<Value>(request) {
            Ok(request) => self.handle(request).to_string(),
            Err(error) => envelope(
                false,
                Value::String(format!("request is not JSON: {error}")),
            )
            .to_string(),
        }
    }
}

/// The response envelope: `{"ok", "version", "result"|"error"}`.
fn envelope(ok: bool, body: Value) -> Value {
    let mut response = serde_json::Map::new();
    response.insert("ok".to_string(), Value::Bool(ok));
    response.insert("version".to_string(), json!(VERSION));
    response.insert(if ok { "result" } else { "error" }.to_string(), body);
    Value::Object(response)
}

/// A failure response in the doorway's envelope.
///
/// For a caller that could not form a request at all (invalid JSON, a namespace it
/// injected and could not use) but still owes the script an envelope.
pub fn error_response(error: impl Into<String>) -> String {
    envelope(false, Value::String(error.into())).to_string()
}

/// Dispatch one request: to the namespace it names, or to the document verbs.
fn dispatch(request: Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let namespace = request
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or(namespace::DOC);
    if namespace == namespace::DOC {
        return dispatch_doc(request);
    }
    let handler = namespace::get(namespace).ok_or_else(|| {
        format!(
            "unknown namespace {namespace:?}; known namespaces: {}",
            namespace::known().join(", ")
        )
    })?;
    // A namespace answers its own values and announces no document events: a verb that
    // edits the document belongs in the document namespace.
    handler
        .handle(&request)
        .map(|result| (result, Vec::new()))
}

/// The document a request targets: its own name, else the active document's.
///
/// Used only to find the transaction group's event buffer; a request that names a
/// missing document simply has no group and fails in `document_for` as before.
fn request_document(request: &Value) -> Option<String> {
    if let Some(name) = request.get("document").and_then(Value::as_str) {
        return Some(name.to_string());
    }
    payload::active().map(|(name, _)| name)
}

/// Whether `request` is the document namespace's `recompute` verb.
fn is_recompute_request(request: &Value) -> bool {
    let namespace = request
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("doc");
    namespace == "doc" && request.get("call").and_then(Value::as_str) == Some("recompute")
}

/// The objects the last pass asked its script to rebuild, with the request cleared.
///
/// Taking (not reading) is deliberate: the host promises to run each callback, and a
/// later pass must see only what *that* pass requested.
fn take_pending(request: &Value) -> Vec<String> {
    let Ok((_, handle)) = document_for(request) else {
        return Vec::new();
    };
    let mut document = payload::lock(&handle);
    let ids = document.take_python_pending();
    ops::names(&document, &ids)
}

thread_local! {
    /// Whether this thread is already driving a scripted recompute.
    ///
    /// A callback that calls `recompute()` itself must not start a second loop: the
    /// outer one owns the passes, and nesting would double both the work and the bound.
    static SCRIPTED_RECOMPUTE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn in_scripted_recompute() -> bool {
    SCRIPTED_RECOMPUTE.with(|state| state.get())
}

/// Clears the thread flag when the loop ends, including on an early return.
struct ScriptedRecompute;

impl ScriptedRecompute {
    fn enter() -> Self {
        SCRIPTED_RECOMPUTE.with(|state| state.set(true));
        Self
    }
}

impl Drop for ScriptedRecompute {
    fn drop(&mut self) {
        SCRIPTED_RECOMPUTE.with(|state| state.set(false));
    }
}

/// The document verbs.
pub(crate) fn dispatch_doc(request: Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let call = request
        .get("call")
        .and_then(Value::as_str)
        .ok_or_else(|| "request has no `call` name".to_string())?;
    if let Some(result) = crate::doc_groups::handle(call, &request) {
        return result;
    }
    Err(format!(
        "unknown call {call:?}; expected {}",
        doc_expected_verbs()
    ))
}

/// The verbs a caller may name, from the schema, as the refusal lists them.
fn doc_expected_verbs() -> String {
    let names: Vec<&str> = crate::schema::doc()
        .verbs
        .iter()
        .map(|spec| spec.name)
        .collect();
    match names.split_last() {
        Some((last, rest)) if rest.is_empty() => (*last).to_string(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The document a request targets: the named one, else the active one.
///
/// A shared `Document` holds its name, so it can operate on a document that is not the
/// active one (a desktop session can hold several). Without a `document` field the
/// request means the active document, as before.
fn document_for(request: &Value) -> Result<(String, ferrocad_core::DocumentHandle), String> {
    if let Some(name) = request.get("document").and_then(Value::as_str) {
        return payload::named(name).ok_or_else(|| format!("no document {name:?}"));
    }
    payload::active().ok_or_else(|| "no active document".to_string())
}

/// The targeted document's payload, in [`payload`]'s shape.
///
/// A named document that is not open is a refusal, but *no* document asked for means
/// "what is active?", which is a question with a `null` answer — the browser runs
/// scripts before a document exists.
pub(crate) fn document_value(request: &Value) -> Result<Value, String> {
    // `objects: false` answers the header alone: a history or drawable read must not
    // render every object's property rows to throw them away.
    let with_objects = request
        .get("objects")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Some(name) = request.get("document").and_then(Value::as_str) {
        let (name, handle) = payload::named(name).ok_or_else(|| format!("no document {name:?}"))?;
        let document = payload::lock(&handle);
        return Ok(if with_objects {
            payload::value(&name, &document)
        } else {
            payload::header(&name, &document)
        });
    }
    let Some((name, handle)) = payload::active() else {
        return Ok(Value::Null);
    };
    let document = payload::lock(&handle);
    Ok(if with_objects {
        payload::value(&name, &document)
    } else {
        payload::header(&name, &document)
    })
}

/// The document's object names, in dependency order.
pub(crate) fn names_call(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let (_, handle) = document_for(request)?;
    let document = payload::lock(&handle);
    Ok((json!({ "names": payload::names(&document) }), Vec::new()))
}

/// One object's row: the entry `document` would list for it, state included.
///
/// The shared surface reads `Label`, `TypeId`, `State` and `getStatusString` from
/// here, so an object handle does not pay for the whole document payload each time.
pub(crate) fn object_call(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let name = text(request, "object")?;
    // `properties: false` asks for the header only; the rows are the expensive half.
    let with_rows = request
        .get("properties")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let (_, handle) = document_for(request)?;
    let document = payload::lock(&handle);
    let id = document
        .get_by_name(&name)
        .ok_or_else(|| format!("no object {name:?}"))?;
    let object = document
        .object(id)
        .ok_or_else(|| format!("no object {name:?}"))?;
    let value = if with_rows {
        payload::object_value(object)
    } else {
        payload::object_header(object)
    };
    Ok((value, Vec::new()))
}

/// One object's property rows, in [`payload`]'s shape.
pub(crate) fn properties(request: &Value) -> Result<Value, String> {
    let name = text(request, "object")?;
    let (_, handle) = document_for(request)?;
    let document = payload::lock(&handle);
    let id = document
        .get_by_name(&name)
        .ok_or_else(|| format!("no object {name:?}"))?;
    let object = document
        .object(id)
        .ok_or_else(|| format!("no object {name:?}"))?;
    Ok(Value::Array(payload::property_rows(object)))
}

/// One property's typed value, for a reader that wants the value rather than the row text.
pub(crate) fn get(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object = text(request, "object")?;
    let property = text(request, "property")?;
    let (_, handle) = document_for(request)?;
    let document = payload::lock(&handle);
    let id = document
        .get_by_name(&object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    let value = document
        .object(id)
        .and_then(|row| row.properties.get(&property))
        .cloned()
        .ok_or_else(|| format!("{object} has no property {property:?}"))?;
    Ok((
        json!({
            "object": object,
            "property": property,
            "value": value::property_to_handle_value(&value),
        }),
        Vec::new(),
    ))
}

/// Add an existing object to a group or body (`DocumentObject.addObject`).
///
/// This is the shared facade's path for `body.addObject(skin)`: the browser has no
/// `ferrocad_part_py` wrapper, so the membership rules and the body's Tip/BaseFeature
/// bookkeeping run here instead of in the binding.
pub(crate) fn group_add(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let group = text(request, "object")?;
    let member = text(request, "member")?;
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let group_id = document
        .get_by_name(&group)
        .ok_or_else(|| format!("no object {group:?}"))?;
    let member_id = document
        .get_by_name(&member)
        .ok_or_else(|| format!("no object {member:?}"))?;
    if group_id == member_id {
        return Err("a group cannot contain itself".to_string());
    }
    let type_id = document
        .object(group_id)
        .map(|object| object.type_id.clone())
        .unwrap_or_default();
    let link_group = matches!(type_id.as_str(), "App::LinkGroup" | "App::LinkList");
    if !document.is_group_like(group_id) && !link_group {
        return Err(format!(
            "'{type_id}' is not a group; add a group extension first"
        ));
    }
    let body_role = if ferrocad_core::Document::is_body_type(&type_id) {
        Some(document.body_add_check(group_id, member_id)?)
    } else {
        None
    };
    // A member has one parent; a rejected add leaves both objects as they were.
    document.unlink_from_groups(member_id);
    let mut links = match document
        .object(group_id)
        .and_then(|object| object.properties.get("Group"))
    {
        Some(ferrocad_core::Property::LinkList(links)) => links.clone(),
        _ => Vec::new(),
    };
    if !links.contains(&member) {
        links.push(member.clone());
    }
    document.set_property(
        group_id,
        "Group",
        ferrocad_core::Property::LinkList(links),
    )?;
    // A feature becomes the `Tip`, a base solid the `BaseFeature`; a support member
    // changes neither (upstream `Body::addObject`).
    match body_role {
        Some(ferrocad_core::object_registry::BodyMembership::Feature) => document
            .set_property(
                group_id,
                "Tip",
                ferrocad_core::Property::Link(member.clone()),
            )?,
        Some(ferrocad_core::object_registry::BodyMembership::Base) => document.set_property(
            group_id,
            "BaseFeature",
            ferrocad_core::Property::Link(member.clone()),
        )?,
        _ => {}
    }
    if link_group {
        document.add_dependency(group_id, member_id);
    }
    Ok((
        json!({ "object": group, "member": member }),
        Vec::new(),
    ))
}

pub(crate) fn create(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let type_id = text(request, "type")?;
    // An empty name asks `add_object` for FreeCAD's default (`Box`, `Box001`, …).
    let name = request
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let wanted = wanted_properties(request)?;

    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let label = if name.is_empty() {
        type_id.clone()
    } else {
        name.clone()
    };
    let transaction = format!("Create {label}");
    // A script-opened transaction owns the undo step; the verb joins it instead of
    // wrapping its own.
    let grouped = document.is_in_transaction();
    if !grouped {
        document.open_transaction_named(&transaction);
    }
    match ops::create(&mut document, &type_id, &name, false, &wanted) {
        Ok((name, applied)) => {
            if !grouped {
                document.commit_transaction();
            }
            let executed = document.recompute().map_err(|error| {
                format!("{name} was created, but the recompute failed: {error}")
            })?;
            let executed = ops::names(&document, &executed);
            let events = vec![
                DocumentEvent::edited(&transaction, std::slice::from_ref(&name)),
                DocumentEvent::recomputed(&executed),
            ];
            Ok((
                json!({
                    "name": name,
                    "properties": applied,
                    "recomputed": executed.len(),
                }),
                events,
            ))
        }
        Err(error) => {
            // A failed verb does not commit; the group stays open, as it does in
            // FreeCAD, so the caller's error path decides (every command in the shell
            // and the editions aborts). The verbs validate before they mutate, so a
            // failure leaves no change behind.
            if !grouped {
                document.abort_transaction();
            }
            Err(error)
        }
    }
}

pub(crate) fn set(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object_name = text(request, "object")?;
    let property = text(request, "property")?;
    // The value is whatever the caller sent: a string is editor text, an array or a
    // tagged object is a typed value. `ops` is the one place that interprets it.
    let value = request
        .get("value")
        .ok_or_else(|| "request has no `value`".to_string())?;

    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    // `Label` is a document-object field, not a property row: the property pane
    // synthesizes it (`python/ferrocad_shell.properties`), and a rename recomputes
    // nothing. Every facade can write it, so the doorway can too.
    let rename = property == ops::LABEL;
    let transaction = if rename {
        format!("Rename {object_name}")
    } else {
        format!("Set {object_name}.{property}")
    };
    let grouped = document.is_in_transaction();
    if !grouped {
        document.open_transaction_named(&transaction);
    }
    let shown = match value::set_property_value(&mut document, &object_name, &property, value) {
        Ok(shown) => shown,
        Err(error) => {
            // The group stays open (the caller may still abort); a non-grouped verb
            // unwinds the transaction it opened.
            if !grouped {
                document.abort_transaction();
            }
            return Err(error);
        }
    };
    if !grouped {
        document.commit_transaction();
    }
    let mut result = json!({ "object": object_name, "property": property, "value": shown });
    let mut events = vec![DocumentEvent::edited(
        &transaction,
        std::slice::from_ref(&object_name),
    )];
    // The edit is committed; a failing recompute is reported beside it rather than
    // rolled back, because the value is what the user asked for. Only a successful
    // recompute is announced.
    //
    // A Python proxy writing its own output during `execute` suspends this: the
    // browser's shared facade sends `obj.Shape = …` through this verb, and a nested
    // recompute would re-request the proxy that is already running.
    if !rename && !recompute_suspended() {
        match document.recompute() {
            Ok(executed) => {
                events.push(DocumentEvent::recomputed(&ops::names(&document, &executed)))
            }
            Err(error) => result["recompute"] = json!(format!("failed: {error}")),
        }
    }
    Ok((result, events))
}

/// Add a property to an existing object (`obj.addProperty(...)`), inside one undoable
/// transaction. Declaring does not recompute: no existing value depends on a new row.
pub(crate) fn declare(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object = text(request, "object")?;
    let type_id = text(request, "type")?;
    let name = text(request, "name")?;
    let group = request.get("group").map(text_of).unwrap_or_default();
    let doc = request.get("doc").map(text_of).unwrap_or_default();
    let status = request.get("status").and_then(Value::as_u64).unwrap_or(0) as u32;
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let transaction = format!("Declare {object}.{name}");
    let grouped = document.is_in_transaction();
    if !grouped {
        document.open_transaction_named(&transaction);
    }
    if let Err(error) = ops::declare_property(
        &mut document,
        &object,
        &type_id,
        &name,
        &group,
        &doc,
        status,
    ) {
        if !grouped {
            document.abort_transaction();
        }
        return Err(error);
    }
    if !grouped {
        document.commit_transaction();
    }
    Ok((
        json!({ "object": object, "property": name }),
        vec![DocumentEvent::edited(
            &transaction,
            std::slice::from_ref(&object),
        )],
    ))
}

/// Remove one object as its own undoable transaction, then recompute.
///
/// The name is the FreeCAD `Document.removeObject` argument: an absent object is an
/// error, because a script that deletes by name is asking whether the name existed.
pub(crate) fn delete(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object_name = text(request, "object")?;
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let transaction = format!("Delete {object_name}");
    let grouped = document.is_in_transaction();
    if !grouped {
        document.open_transaction_named(&transaction);
    }
    if let Err(error) = ops::remove_object(&mut document, &object_name) {
        if !grouped {
            document.abort_transaction();
        }
        return Err(error);
    }
    if !grouped {
        document.commit_transaction();
    }
    let mut result = json!({ "deleted": object_name });
    let mut events = vec![DocumentEvent::edited(
        &transaction,
        std::slice::from_ref(&object_name),
    )];
    // The removal is committed; a failing recompute is reported beside it rather than
    // rolled back, exactly as `set` does.
    match document.recompute() {
        Ok(executed) => events.push(DocumentEvent::recomputed(&ops::names(&document, &executed))),
        Err(error) => result["recompute"] = json!(format!("failed: {error}")),
    }
    Ok((result, events))
}

pub(crate) fn recompute(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let executed = document.recompute()?;
    let names = ops::names(&document, &executed);
    Ok((
        json!({ "recomputed": names }),
        vec![DocumentEvent::recomputed(&names)],
    ))
}

/// Open a grouped transaction (`Doc.openTransaction`).
pub(crate) fn open_transaction(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let name = request.get("name").and_then(Value::as_str).unwrap_or_default();
    let (document_name, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    transaction::open(&mut document, &document_name, name)?;
    Ok((json!({ "transaction": name, "open": true }), Vec::new()))
}

/// Commit the open group as one undo step (`Doc.commitTransaction`).
pub(crate) fn commit_transaction(
    request: &Value,
) -> Result<(Value, Vec<DocumentEvent>), String> {
    let (document_name, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let (committed, events) = transaction::commit(&mut document, &document_name);
    Ok((json!({ "committed": committed }), events))
}

/// Abort the open group and revert its edits (`Doc.abortTransaction`).
pub(crate) fn abort_transaction(
    request: &Value,
) -> Result<(Value, Vec<DocumentEvent>), String> {
    let (document_name, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    match transaction::abort(&mut document, &document_name) {
        Some(events) => Ok((json!({ "aborted": true }), events)),
        None => Ok((json!({ "aborted": false }), Vec::new())),
    }
}

/// Undo the newest transaction (`Doc.undo`).
pub(crate) fn undo(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    rewind(request, true)
}

/// Redo the newest undone transaction (`Doc.redo`).
pub(crate) fn redo(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    rewind(request, false)
}

/// Undo or redo, refusing while a group is open (its edits are not a step yet).
fn rewind(request: &Value, backward: bool) -> Result<(Value, Vec<DocumentEvent>), String> {
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    if document.is_in_transaction() {
        return Err("a transaction is open; commit or abort it before undo/redo".to_string());
    }
    let changed = if backward {
        document.undo()
    } else {
        document.redo()
    };
    let events = if changed {
        vec![DocumentEvent::recomputed(&payload::names(&document))]
    } else {
        Vec::new()
    };
    if backward {
        Ok((json!({ "undone": changed }), events))
    } else {
        Ok((json!({ "redone": changed }), events))
    }
}

/// The object's DAG neighbours (`obj.InList` / `obj.OutList`), as names.
///
/// `in` is the objects that reference this one; `out` the ones it references. Both come
/// from the core's dependency edges, so a `Link`, `LinkList`, `LinkSub` or an expression
/// counts the same way it does in the recompute order.
pub(crate) fn links(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object = text(request, "object")?;
    let (_, handle) = document_for(request)?;
    let document = payload::lock(&handle);
    let id = document
        .get_by_name(&object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    let incoming = ops::names(&document, &document.dependents(id));
    let outgoing = ops::names(&document, &document.dependencies(id));
    Ok((json!({ "in": incoming, "out": outgoing }), Vec::new()))
}

/// Mark one object touched (`obj.touch()`), optionally without scheduling a rebuild.
///
/// The flag is document state but not an undoable change, so it opens no transaction;
/// `no_recompute` mirrors `obj.touch("")` in the CPython binding (`touch(None)` and a
/// named property both schedule the rebuild).
pub(crate) fn touch(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object = text(request, "object")?;
    let no_recompute = request
        .get("no_recompute")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let id = document
        .get_by_name(&object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    document.touch(id, no_recompute);
    Ok((json!({ "touched": true }), Vec::new()))
}

/// Clear the touched/execute flags without recomputing (`obj.purgeTouched()`).
pub(crate) fn purge_touched(request: &Value) -> Result<(Value, Vec<DocumentEvent>), String> {
    let object = text(request, "object")?;
    let (_, handle) = document_for(request)?;
    let mut document = payload::lock(&handle);
    let id = document
        .get_by_name(&object)
        .ok_or_else(|| format!("no object {object:?}"))?;
    document.purge_touched(id);
    Ok((json!({ "purged": true }), Vec::new()))
}

/// The `properties` argument, as `(name, request)` pairs.
fn text(request: &Value, key: &str) -> Result<String, String> {
    request
        .get(key)
        .map(text_of)
        .ok_or_else(|| format!("request has no `{key}`"))
}

/// A JSON scalar as the text an editor would have typed.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The `properties` argument, as `(name, request)` pairs.
fn wanted_properties(request: &Value) -> Result<Vec<(String, ops::Wanted)>, String> {
    let Some(value) = request.get("properties") else {
        return Ok(Vec::new());
    };
    let Some(map) = value.as_object() else {
        if value.is_null() {
            return Ok(Vec::new());
        }
        return Err("`properties` must be an object of name → value".to_string());
    };
    map.iter()
        .map(|(name, value)| wanted(name, value))
        .collect()
}

fn wanted(name: &str, value: &Value) -> Result<(String, ops::Wanted), String> {
    let Value::Object(fields) = value else {
        return Ok((name.to_string(), ops::Wanted::Set(text_of(value))));
    };
    // An object is a declaration; anything else is the text an editor would type.
    let type_id = fields
        .get("type")
        .map(text_of)
        .ok_or_else(|| format!("property {name:?}: a declaration needs a `type`"))?;
    Ok((
        name.to_string(),
        ops::Wanted::Declare {
            type_id,
            value: fields.get("value").map(text_of),
            group: fields
                .get("group")
                .map(text_of)
                .unwrap_or_else(|| "Base".to_string()),
            doc: fields.get("doc").map(text_of).unwrap_or_default(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use ferrocad_protocol::document_api::{is_read, is_write};

    /// Keep the seam's capability list in step with the dispatch above.
    ///
    /// A new *mutating* arm that is not in `is_write` would make a read-only document API
    /// writable, which is exactly what the sandbox must not do.
    #[test]
    fn the_document_api_verbs_are_classified() {
        for call in ["create", "set", "declare", "delete", "recompute"] {
            assert!(is_write(call), "`{call}` mutates the document");
        }
        for call in ["document", "properties"] {
            assert!(is_read(call), "`{call}` only reads");
            assert!(!is_write(call), "`{call}` must not count as a write");
        }
    }

    /// The dispatched arms and the schema name the same verbs.
    ///
    /// Both directions matter: a described verb that dispatches nothing would generate a
    /// facade that fails at run time, and a dispatched verb the schema omits would be
    /// missing from the manifest and every generated stub.
    #[test]
    fn the_dispatch_and_the_schema_agree() {
        use super::schema;

        // Every described verb reaches an arm rather than the unknown-call refusal.
        for verb in schema::doc().verbs {
            let error = super::dispatch_doc(serde_json::json!({ "call": verb.name }))
                .err()
                .unwrap_or_default();
            assert!(
                !error.contains("unknown call"),
                "`{}` is described but not dispatched",
                verb.name
            );
        }

        // The refusal's verb list is exactly the schema's, so a new arm cannot be added
        // without appearing in the schema (and the manifest).
        let refusal = super::dispatch_doc(serde_json::json!({ "call": "teleport" }))
            .unwrap_err();
        let clause = refusal
            .split("expected ")
            .nth(1)
            .expect("the refusal lists the verbs");
        let mut listed: Vec<&str> = clause
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty() && *word != "or")
            .collect();
        let mut described: Vec<&str> = schema::doc().verbs.iter().map(|verb| verb.name).collect();
        listed.sort_unstable();
        described.sort_unstable();
        assert_eq!(listed, described, "the refusal and the schema differ");
    }
}
