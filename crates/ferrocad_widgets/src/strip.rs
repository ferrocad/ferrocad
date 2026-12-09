//! A segmented bar inside a glass panel: equal-width labels, one of them active.
//!
//! This is the same control as a menu's tab bar (`menu_with_tabs`): one flat row of
//! text cells, the active cell in `ACTIVE_ACCENT` over a `ROW_HOVER` wash, the rest in
//! `MUTED` and brightening to `FG` under the pointer. There is **no** outer border and
//! no per-cell box — the panel supplies the only frame, and the state is ink plus an
//! additive background (`visual-language.md` §1.5: no nested boxes).
//!
//! The `Scene ▾` popover uses it for `THEME` and `LIGHT DIRECTION`. The navicube's
//! `PERSP ┆ ORTHO` bar is the same idea at the edge of the canvas and keeps its own
//! 18 px outer pill, because it floats over the scene rather than inside a panel.
//!
//! Presentation only: the host owns the value, the segment click commits it.

use gpui::{App, ClickEvent, SharedString, Window, div, prelude::*, px, rgb, rgba};

use ferrocad_theme::ui::{ACTIVE_ACCENT, FG, MUTED, ROW_HOVER};

/// One cell of a [`segmented_strip`].
pub struct StripSegment {
    /// The element id and debug selector (`scene-theme-void-gradient`, …).
    pub id: SharedString,
    /// The label the cell shows.
    pub label: SharedString,
    /// Whether this is the chosen cell.
    pub active: bool,
    /// The click handler. The host sets the value and rebuilds the strip.
    pub on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
}

impl StripSegment {
    /// A cell with a click handler.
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

/// Render the segmented bar.
///
/// An empty strip draws nothing, so a host with no options can pass an empty list.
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
        .gap_1()
        .px_1()
        .py_1()
        .id(id)
        .debug_selector(move || selector.to_string());
    for segment in segments {
        strip = strip.child(segment_element(segment));
    }
    strip
}

/// One cell: equal share of the row, accent ink and a wash when active.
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
        .flex_1()
        .px_1()
        .py_1()
        .min_w_0()
        .rounded_sm()
        .text_size(px(11.0))
        .text_center()
        .text_color(rgb(if active { ACTIVE_ACCENT } else { MUTED }))
        .when(active, |el| el.bg(rgba(ROW_HOVER)))
        .child(div().overflow_hidden().whitespace_nowrap().child(label));
    if active {
        element.on_click(on_click)
    } else {
        element
            .cursor_pointer()
            .hover(|style| style.bg(rgba(ROW_HOVER)).text_color(rgb(FG)))
            .on_click(on_click)
    }
}
