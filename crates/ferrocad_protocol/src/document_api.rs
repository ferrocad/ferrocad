//! How a script runtime reaches the document.
//!
//! The document half owns the document. A script half cannot link it: a second
//! `ferrocad_core` in the same process is a second registry, which is the split image
//! the whole seam exists to prevent. So a runtime that must read or write the document
//! — the JS surface, a wasm addon, a console — is handed one of these by the host and
//! calls it with a JSON request:
//!
//! ```text
//! JS addon / wasm addon ──call(request)──▶ the host's one document
//! ```
//!
//! The verbs, their arguments and the response envelope belong to the
//! implementation (`ferrocad_doc_api`); this trait is only the document API. That keeps
//! `ferrocad_shell_js` free of the engine while still letting it hold a document.
//!
//! **Implementations must be callable re-entrantly.** A script reaches the document
//! from inside a host callback (a command, an evaluate), so an implementation must
//! not hold a lock across the call and must not assume it is only ever entered from
//! the top of the stack.

/// The protocol version every envelope carries.
///
/// One number, in the seam, because the default [`DocumentApi::dispatch`] has to build
/// an envelope without knowing the implementation.
pub const PROTOCOL_VERSION: u32 = 1;

/// Runs the script callbacks one recompute pass requested, outside the document lock.
///
/// A host installs one (a page's `onRecompute`, a bundle's `ferrocad_on_recompute`); it
/// may write straight back through the same [`DocumentApi`], which is why it is called
/// with no lock held.
pub type PendingRunner = std::sync::Arc<dyn Fn(&[String]) + Send + Sync>;

/// A script runtime's document API into the document.
pub trait DocumentApi: Send + Sync {
    /// Run one request and return its JSON response.
    ///
    /// A failure is a response, not an absent one: `{"ok": false, "error": "…"}`, so
    /// a script can report it and keep running. Implementations must not panic and
    /// must not return an empty string.
    fn call(&self, request: &str) -> String;

    /// Run one request as a value and return the envelope as a value.
    ///
    /// The default goes through [`call`](Self::call), so a host that holds a trait
    /// object gets the value form for the cost of one re-encode. An implementation that
    /// already has the request as a value (`ferrocad_doc_api::DocApi`) overrides it to
    /// skip the text, which is what a Python or JS caller uses to avoid stringify/parse.
    fn dispatch(&self, request: serde_json::Value) -> serde_json::Value {
        match serde_json::from_str(&self.call(&request.to_string())) {
            Ok(response) => response,
            // An implementation that broke its own contract: answer in the envelope
            // rather than panic inside a script call.
            Err(error) => serde_json::json!({
                "ok": false,
                "version": PROTOCOL_VERSION,
                "error": format!("request is not JSON: {error}"),
            }),
        }
    }

    /// Install the runner a **scripted** recompute uses.
    ///
    /// A host whose script owns object rebuilds installs one before the script runs; the
    /// doorway then drains the pending queue between passes and hands the object names to
    /// the runner. An implementation that keeps no queue (a fixed payload, a test fake)
    /// leaves the default and nothing changes.
    fn set_pending_runner(&self, _runner: PendingRunner) {}

    /// Register the object types a script may construct for its own rebuilds.
    ///
    /// Called by a host before its script runs (a bundle that creates a
    /// `Part::FeaturePython`). An implementation without an object registry ignores it.
    fn register_script_features(&self) {}
}

/// The verbs that **change** the document.
///
/// The one list a sandbox consults: a bundle granted read-only access is refused exactly
/// these, and `ferrocad_doc_api` implements them and nothing else that mutates. Keeping
/// it here rather than in the implementation is what lets a host refuse a write *before*
/// the request reaches the document — on either host, without knowing the payloads.
pub fn is_write(call: &str) -> bool {
    matches!(
        call,
        "create"
            | "set"
            | "declare"
            | "delete"
            | "groupAdd"
            | "recompute"
            | "undo"
            | "redo"
            | "touch"
            | "purgeTouched"
    )
}

/// Whether a verb only reads the document.
///
/// `openTransaction`/`commitTransaction`/`abortTransaction` are neither: they control the
/// undo grouping, and a read-only host must accept them so a command's `try` block is what
/// reports the refusal (there can be no edits to commit or abort on such a host).
pub fn is_read(call: &str) -> bool {
    matches!(call, "document" | "properties" | "get")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_write_verbs_are_the_mutating_ones() {
        // Keep in step with `ferrocad_doc_api`'s dispatch: a new mutating arm belongs
        // here, and a read-only door that missed it would not be read-only.
        for call in [
            "create",
            "set",
            "declare",
            "delete",
            "groupAdd",
            "recompute",
            "undo",
            "redo",
            "touch",
            "purgeTouched",
        ] {
            assert!(is_write(call), "{call} writes");
            assert!(!is_read(call), "{call} is not a read");
        }
        // The grouping controls are accepted on a read-only host: the write inside the
        // group is what refuses, and its command reports that refusal.
        for call in ["openTransaction", "commitTransaction", "abortTransaction"] {
            assert!(!is_write(call), "{call} is not a document write");
        }
        for call in ["document", "properties", "get"] {
            assert!(is_read(call), "{call} reads");
            assert!(!is_write(call), "{call} does not write");
        }
    }

    #[test]
    fn the_default_value_path_goes_through_the_text_path() {
        struct Echo;

        impl DocumentApi for Echo {
            fn call(&self, request: &str) -> String {
                format!(r#"{{"ok":true,"version":1,"echo":{request}}}"#)
            }
        }

        let answer = Echo.dispatch(serde_json::json!({ "call": "document" }));
        assert_eq!(answer["ok"], true);
        assert_eq!(answer["echo"], serde_json::json!({ "call": "document" }));
    }

    #[test]
    fn an_unknown_verb_is_neither() {
        // It reaches the door and the door answers "unknown call"; it cannot mutate.
        assert!(!is_write("teleport"));
        assert!(!is_read("teleport"));
    }
}
