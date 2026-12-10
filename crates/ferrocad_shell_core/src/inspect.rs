//! Programmatic UI inspection.
//!
//! A capture tool, an MCP server or a DevTools-style inspector wants the *pixels*, not a
//! guessed coordinate: "where is the Box pill", "where did the Move X arrow draw". The
//! viewport answers the second half in
//! [`InventorViewport::inspect_anchors`](ferrocad_viewport::inventor_view::InventorViewport::inspect_anchors);
//! this module answers the first for the chrome.
//!
//! GPUI records `debug_selector → Bounds` only for its test harness, and keeps the map
//! private. Instead of patching the (external) gpui family, a container that lays out a
//! known list of tagged children attaches [`record_children`] as its
//! `on_children_prepainted` listener: the listener receives each child's bounds in paint
//! order and records it under the matching selector. The containers are the loadout bar,
//! the create dock and the viewport header, so this costs one closure per container and
//! changes no layout.
//!
//! The registry is a thread-local because GPUI is single-threaded and the listener runs
//! during prepaint; the report is read on the same thread from a command or a host probe.

use std::cell::RefCell;
use std::collections::BTreeMap;

use gpui::{App, Bounds, Pixels, Window};

thread_local! {
    static CHROME: RefCell<BTreeMap<String, [f32; 4]>> =
        const { RefCell::new(BTreeMap::new()) };
    /// A monotonic render counter. A capture tool (or MCP client) waits for it to
    /// advance to know the frame its action caused has been drawn, instead of
    /// sleeping a fixed interval.
    static REVISION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Bump the render counter; [`Shell::render`](crate::shell::Shell) calls this once per frame.
pub fn bump_revision() {
    REVISION.with(|rev| rev.set(rev.get().wrapping_add(1)));
}

/// How many frames the shell has rendered. Poll it (via the inspect report) to
/// wait for a specific frame rather than guess a delay.
pub fn revision() -> u64 {
    REVISION.with(|rev| rev.get())
}

/// The command id a remote controller runs to dump the UI report.
pub const DUMP_COMMAND: &str = "Inspect_Dump";

/// Record one selector's window-relative `[x, y, width, height]` in logical pixels.
pub fn record(selector: &str, bounds: [f32; 4]) {
    CHROME.with(|chrome| {
        chrome.borrow_mut().insert(selector.to_string(), bounds);
    });
}

/// The current selector → bounds map, copied out for a report.
pub fn snapshot() -> BTreeMap<String, [f32; 4]> {
    CHROME.with(|chrome| chrome.borrow().clone())
}

/// Forget every recorded bounds. A host calls this when it tears the UI down.
pub fn clear() {
    CHROME.with(|chrome| chrome.borrow_mut().clear());
}

#[cfg(not(target_family = "wasm"))]
thread_local! {
    static LAST_PUBLISHED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Whether `json` differs from the last published report (and remember it).
///
/// A debug host writes the inspect file from `render`; comparing first keeps an idle
/// window from rewriting the same bytes every frame.
#[cfg(not(target_family = "wasm"))]
#[must_use]
pub fn publish_changed(json: &str) -> bool {
    LAST_PUBLISHED.with(|last| {
        let mut last = last.borrow_mut();
        if last.as_deref() == Some(json) {
            return false;
        }
        *last = Some(json.to_string());
        true
    })
}

/// A prepaint listener that records `selectors[i]` from child `i`'s bounds.
///
/// Attach it to a container whose direct children are the tagged widgets, in the same
/// order the selectors were built. The listener owns the list, so it is `'static`.
pub fn record_children(
    selectors: Vec<String>,
) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
    move |children, _window, _cx| {
        for (selector, bounds) in selectors.iter().zip(children.iter()) {
            record(selector, window_bounds(bounds));
        }
    }
}

/// The `[x, y, width, height]` a report carries for one bounds.
fn window_bounds(bounds: &Bounds<Pixels>) -> [f32; 4] {
    [
        bounds.origin.x.0,
        bounds.origin.y.0,
        bounds.size.width.0,
        bounds.size.height.0,
    ]
}

/// Record a decision strip's two segment bounds under two selectors.
///
/// A decision pill lays out `✗ │ ✓` as three children (the middle is the hairline), so
/// its two segments are the ends. A caller passes this to `DecisionOptions::on_segments`,
/// which makes the accept/discard buttons addressable by selector instead of by guessed
/// pixels.
pub fn record_strip(children: &[Bounds<Pixels>], first: &str, last: &str) {
    if let Some(bounds) = children.first() {
        record(first, window_bounds(bounds));
    }
    if let Some(bounds) = children.last() {
        record(last, window_bounds(bounds));
    }
}
