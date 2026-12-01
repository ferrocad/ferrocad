//! The document events a script half can observe.
//!
//! This is the first slice of the `mod-events` contract
//! ([`docs/project/tasks/mod-events.md`]): a **fixed, versioned** vocabulary,
//! emitted synchronously after the host state is consistent. Only the events this
//! slice can honestly emit are here — a mod cannot invent an id, and adding one is
//! a reviewable change to this module.
//!
//! [`docs/project/tasks/mod-events.md`]: https://github.com/ferrocad/ferrocad/blob/main/docs/project/tasks/mod-events.md

use serde_json::{Value, json};

/// One event, with the id a subscriber matches on and its JSON payload.
///
/// The payload is exactly the JSON a page receives through
/// `window.__ferrocadJs.onDocumentEvent(id, payloadJson)`, so a script half forwards
/// it without a second mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentEvent {
    /// One of the ids in this module ([`Self::EDITED`], [`Self::RECOMPUTED`]).
    pub id: &'static str,
    /// The event's fields.
    pub payload: Value,
}

impl DocumentEvent {
    /// A transaction committed: the transaction's name and the objects it wrote.
    pub const EDITED: &'static str = "document.edited";

    /// A `recompute()` returned: the objects that executed.
    pub const RECOMPUTED: &'static str = "document.recomputed";

    /// The shell's selection changed: the refs and the active object.
    pub const SELECTION_CHANGED: &'static str = "selection.changed";

    /// A transform session committed: what moved, by what values.
    pub const TRANSFORM_COMMITTED: &'static str = "transform.committed";

    /// The ids this module can emit, in the order [`Self::IDS`] lists them.
    pub const IDS: [&'static str; 4] = [
        Self::EDITED,
        Self::RECOMPUTED,
        Self::SELECTION_CHANGED,
        Self::TRANSFORM_COMMITTED,
    ];

    /// `document.edited` for `transaction`, naming the objects it wrote.
    pub fn edited(transaction: &str, objects: &[String]) -> Self {
        Self {
            id: Self::EDITED,
            payload: json!({ "transaction": transaction, "objects": objects }),
        }
    }

    /// `document.recomputed` for the objects that executed.
    pub fn recomputed(objects: &[String]) -> Self {
        Self {
            id: Self::RECOMPUTED,
            payload: json!({ "objects": objects }),
        }
    }

    /// `selection.changed` for `items` (object + its kernel element names) and the
    /// shell's active object, when it has one.
    pub fn selection(items: &[(&str, &[String])], active: Option<&str>) -> Self {
        let selection: Vec<Value> = items
            .iter()
            .map(|(object, elements)| json!({ "object": object, "elements": elements }))
            .collect();
        Self {
            id: Self::SELECTION_CHANGED,
            payload: json!({ "selection": selection, "active": active }),
        }
    }

    /// `transform.committed` for a session that moved `objects` by `values` (a delta,
    /// or the 16 elements of a rotation matrix) with result `ok`.
    pub fn transform(objects: &[String], values: &[f64], ok: bool) -> Self {
        Self {
            id: Self::TRANSFORM_COMMITTED,
            payload: json!({ "objects": objects, "values": values, "ok": ok }),
        }
    }
}

/// Where a component with no `ScriptHost` announces events.
///
/// The document API (`ferrocad_doc_api`) is not a `ScriptHost`, but an addon's own
/// `create`/`set` is still a document edit. A host that wants those observes them by
/// giving the document API a sink; it is `Send + Sync` because the document API is.
pub trait DocumentEventSink: Send + Sync {
    /// Announce one event. Must not block or re-enter the document.
    fn document_event(&self, event: &DocumentEvent);
}

#[cfg(test)]
mod tests {
    use super::DocumentEvent;

    #[test]
    fn the_vocabulary_is_the_four_ids_a_mod_may_subscribe_to() {
        assert_eq!(
            DocumentEvent::IDS,
            [
                DocumentEvent::EDITED,
                DocumentEvent::RECOMPUTED,
                DocumentEvent::SELECTION_CHANGED,
                DocumentEvent::TRANSFORM_COMMITTED,
            ]
        );
        let elements = ["Face6".to_string()];
        let selection = DocumentEvent::selection(&[("Box", &elements)], Some("Box"));
        assert_eq!(selection.id, DocumentEvent::SELECTION_CHANGED);
        assert_eq!(selection.payload["active"], "Box");
        assert_eq!(selection.payload["selection"][0]["object"], "Box");
        assert_eq!(selection.payload["selection"][0]["elements"][0], "Face6");

        let transform = DocumentEvent::transform(&["Box".to_string()], &[1.0, 0.0, 0.0], true);
        assert_eq!(transform.id, DocumentEvent::TRANSFORM_COMMITTED);
        assert_eq!(transform.payload["ok"], true);
        assert_eq!(transform.payload["values"][0], 1.0);
    }
}
