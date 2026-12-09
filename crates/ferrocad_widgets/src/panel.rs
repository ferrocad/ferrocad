//! The shared glass popover panel and its row vocabulary.
//!
//! Every anchored menu and settings panel is the same surface: one `POPOVER_BG` body
//! with a `POPOVER_BORDER` hairline, `rounded_md`, no backdrop and no drop shadow, a
//! press inside stopping at the panel and a press outside dismissing it. The dark,
//! near-opaque popover glass is deliberately **not** the lighter toolbar pill glass:
//! a panel floats over the canvas and must stay legible, while a pill is one control
//! among many (`visual-language.md` §1.5).
//!
//! The row helpers are the panel's own scale — a `text_xs` label, `px_2 py_1` and a
//! rounded hover wash — so a settings row and a command row read as the same list.
//! State is ink plus an additive background; there are no nested boxes.

use gpui::{
    App, Div, IntoElement, MouseButton, MouseDownEvent, SharedString, Stateful, Window, div,
    prelude::*, px, rgb, rgba,
};

use ferrocad_theme::ui::{CHROME_LINE, FG, MUTED, POPOVER_BG, POPOVER_BORDER};

/// The panel body, before its children are appended.
///
/// `key` namespaces the debug selector (`{key}-popover`). `on_dismiss` runs on a press
/// outside the panel without swallowing the event, so the click still reaches the
/// canvas beneath. A press **on** the panel stops there, so it cannot start an orbit.
pub fn panel(
    key: &'static str,
    on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("{key}-popover")))
        .debug_selector(move || format!("{key}-popover"))
        .flex()
        .flex_col()
        .p_1()
        .rounded_md()
        .bg(rgba(POPOVER_BG))
        .border_1()
        .border_color(rgba(POPOVER_BORDER))
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation()
        })
        .on_mouse_down_out(on_dismiss)
}

/// A 1 px `CHROME_LINE` divider between groups of rows.
pub fn hairline(key: &'static str, index: usize) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("{key}-hairline-{index}")))
        .debug_selector(move || format!("{key}-hairline-{index}"))
        .h(px(1.))
        .w_full()
        .my_1()
        .bg(rgba(CHROME_LINE))
}

/// A muted group label (`THEME`, `LIGHT DIRECTION`, …), at the menu-info-row scale.
pub fn section_header(label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(rgb(MUTED))
        .child(label.into())
}

/// A setting row: a label on the left, its control pushed to the right.
///
/// The row carries the same `px_2 py_1` inset as a command row, so a toggle in a
/// settings panel lines up with the command labels of a menu above it.
pub fn setting_row(
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .py_1()
        .rounded_sm()
        .text_xs()
        .text_color(rgb(FG))
        .child(label.into())
        .child(control)
}
