//! Script-level grouped transactions: one undo step across several doorway writes.
//!
//! FreeCAD's `Document.openTransaction`/`commitTransaction` group edits into one undo
//! entry. `ferrocad_core` already owns the transaction (booked/active, undo/redo); the
//! doorway only has to do two things the core cannot:
//!
//! 1. **Stop the per-verb transaction.** Every write verb normally wraps its edit in its
//!    own named transaction. While a group is open, `Document::is_in_transaction()` is
//!    true and the handlers leave the wrapping to the caller, so the edits join one
//!    transaction rather than each becoming a separate undo step.
//! 2. **Hold the events until commit.** A sink must not hear about an edit that a later
//!    `abortTransaction` reverts, so a group's `DocumentEvent`s are buffered and released
//!    at commit.
//!
//! The buffer is keyed by document name and lives process-wide, because `DocApi` is
//! constructed per call. A script that never commits leaves the group open until the
//! document closes; `abortTransaction` is the explicit way out. A verb that fails inside
//! a group does not commit and does not abort it: the verbs validate before mutating, and
//! the caller's error path decides (every command in the shell and the editions aborts).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use ferrocad_core::Document;
use ferrocad_protocol::DocumentEvent;

/// The open groups' buffered events, by document name.
fn groups() -> &'static Mutex<BTreeMap<String, Vec<DocumentEvent>>> {
    static GROUPS: OnceLock<Mutex<BTreeMap<String, Vec<DocumentEvent>>>> = OnceLock::new();
    GROUPS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn lock() -> std::sync::MutexGuard<'static, BTreeMap<String, Vec<DocumentEvent>>> {
    groups().lock().unwrap_or_else(|error| error.into_inner())
}

/// Whether a script-opened group is recording events for `document`.
pub fn is_open(document: &str) -> bool {
    lock().contains_key(document)
}

/// Open a group on `document` under the undo name `transaction`.
///
/// Refused when the document already has a pending or active transaction: the core's
/// model is one transaction per document, and silently replacing an open group would
/// drop its name (and confuse the undo list).
pub fn open(
    document: &mut Document,
    name: &str,
    transaction: &str,
) -> Result<(), String> {
    if document.is_in_transaction() {
        return Err(format!(
            "a transaction is already open on {name:?}; commit or abort it first"
        ));
    }
    document.open_transaction_named(transaction);
    lock().insert(name.to_string(), Vec::new());
    Ok(())
}

/// Buffer `events` for the open group, or answer `false` when there is none.
pub fn absorb(name: &str, events: &[DocumentEvent]) -> bool {
    match lock().get_mut(name) {
        Some(buffered) => {
            buffered.extend_from_slice(events);
            true
        }
        None => false,
    }
}

/// Commit the document's transaction, releasing the group's events.
///
/// A final recompute settles anything a group deferred (a `touch` with no `set`), and
/// its executed objects are announced beside the buffered events. The bool says whether
/// an active transaction was committed; a group with no changes commits nothing.
///
pub fn commit(document: &mut Document, name: &str) -> (bool, Vec<DocumentEvent>) {
    let mut events = lock().remove(name).unwrap_or_default();
    let committed = document.commit_transaction();
    if committed || !events.is_empty() {
        let executed = document.recompute().unwrap_or_default();
        events.push(DocumentEvent::recomputed(&crate::ops::names(
            document, &executed,
        )));
    }
    (committed, events)
}

/// Abort the document's transaction and discard the group's buffered events.
///
/// A revert changes what the viewport and the loops show, so a successful abort answers
/// one `recomputed` event naming every object (a refresh), not the discarded edits.
pub fn abort(document: &mut Document, name: &str) -> Option<Vec<DocumentEvent>> {
    let had_group = lock().remove(name).is_some();
    let aborted = document.abort_transaction();
    if !had_group && !aborted {
        return None;
    }
    Some(vec![DocumentEvent::recomputed(&crate::payload::names(
        document,
    ))])
}
