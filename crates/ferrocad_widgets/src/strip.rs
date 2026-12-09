//! A flat segmented strip: N labels in one glass body, one of them active.
//!
//! The `PERSP ┆ ORTHO` bar, the `Scene ▾` popover's `THEME` and `LIGHT DIRECTION`
//! strips all ask the same question — "which one of these is on?" — so they draw the
//! same control. The look follows `visual-language.md` §1.5: one `WHEEL_GLASS` body with
//! a `DOCK_BORDER` hairline, `CHROME_LINE` dividers, and the active segment carrying
//! `CHROME_ACTIVE_BG` / `CHROME_ACTIVE` ink with an `ACTIVE_ACCENT` rim.
//!
//! Presentation only: the host owns the value, the segment click commits it.

use gpui::{App, ClickEvent, SharedString, Window, div, prelude::*, px, rgb, rgba};

use ferrocad_theme::ui::{
    ACTIVE_ACCENT, CHROME_ACTIVE, CHROME_ACTIVE_BG, CHROME_LINE, DOCK_BORDER, HIGHLIGHT_TINT,
    HOVER_RIM, MUTED, WHEEL_GLASS,
};

/// One segment of a [`segmented_strip`].
pub struct StripSegment {
    /// The element id and debug selector (`scene-theme-void-gradient`, …).
    pub id: SharedString,
    /// The label the segment shows.
    pub label: SharedString,
    /// Whether this is the chosen segment.
    pub active: bool,
    /// The click handler. The host sets the value and rebuilds the strip.
    pub on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

impl StripSegment {
    /// A segment with a click handler.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        active: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active,
            on_click: Box::new(on_click),
        }
    }
}

/// Render the strip: equal-width segments, one hairline between each pair.
///
/// An empty strip draws nothing, so a host that has no options can pass an empty list.
pub fn segmented_strip(
    id: impl Into<SharedString>,
    segments: Vec<StripSegment>,
) -> impl IntoElement {
    let id = id.into();
    let selector = id.clone();
    let mut strip = div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(24.0))
        .w_full()
        .rounded(px(5.0))
        .overflow_hidden()
        .bg(rgba(WHEEL_GLASS))
        .border_1()
        .border_color(rgba(DOCK_BORDER))
        .occlude()
        .id(id)
        .debug_selector(move || selector.to_string());
    for (index, segment) in segments.into_iter().enumerate() {
        if index > 0 {
            strip = strip.child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .flex_shrink_0()
                    .bg(rgba(CHROME_LINE)),
            );
        }
        strip = strip.child(segment_element(segment));
    }
    strip
}

/// One segment: equal share of the strip, accent ink and rim when active.
fn segment_element(segment: StripSegment) -> impl IntoElement {
    let StripSegment {
        id,
        label,
        active,
        on_click,
    } = segment;
    let selector = id.clone();
    let element = div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .h_full()
        .min_w_0()
        .px(px(4.0))
        .border_1()
        .border_color(if active {
            rgba(ACTIVE_ACCENT)
        } else {
            rgba(0x00000000)
        })
        .text_size(px(11.0))
        .cursor_pointer()
        .child(div().overflow_hidden().whitespace_nowrap().child(label));
    if active {
        element
            .bg(rgba(CHROME_ACTIVE_BG))
            .text_color(rgb(CHROME_ACTIVE))
            .hover(|style| style.text_color(rgb(HOVER_RIM)))
    } else {
        element
            .text_color(rgb(MUTED))
            .hover(|style| style.bg(rgba(HIGHLIGHT_TINT)).text_color(rgb(HOVER_RIM)))
    }
    .on_click(on_click)
}
