//! Reusable `bite-gpui` widgets shared by the FerroCAD shell and the bite-gpui
//! book.
//!
//! * [`accordion`] stacks titled sections and gives the bodies up to their headers
//!   when the column runs out of height.
//! * [`scroll`] adds the scrollbar gpui never paints: a tracked scroll area and a
//!   draggable thumb.
//! * [`color`] is the property editor's colour row: a swatch and a fixed palette.
//! * [`form`] is the form controls: a boolean toggle switch and an enum select box
//!   with its dropdown list.
//! * [`slider`] maps a bounded number onto a log (or linear) track for the
//!   property editor's range overlay.
//! * [`scrub`] is the unbounded numeric control: drag the handle in the row and a
//!   linear/log scale appears with the current value.
//! * [`brand`] holds the embedded FerroCAD app mark (title bar and window icon).
//! * [`icon`] holds painted pictograms (the status bar's Dev Tools bug).
//! * [`window_chrome::window_frame`] draws client-side decorations (title bar and
//!   resize grips) where the compositor does not.
//! * [`text_field::TextInput`] is a single-line editable field that emits
//!   [`ChangeEvent`], [`SubmitEvent`] and (when filtered) [`RejectedChar`].
//! * [`text_area::TextAreaState`] is a scrollable text area with a read-only
//!   prefix and an editable, possibly multi-line, tail (the console).
//! * [`text_buffer::TextBuffer`] is the shared editing model underneath both.
//! * [`menu`] is the domain-free popover row list.
//! * [`decision`] is the accept/cancel strip (`✗ │ ✓`) shared by the Move form and a
//!   modal dialog's footer.
//! * [`panel`] is the shared glass popover: the panel body, its hairline and the
//!   section/setting rows a settings panel and a menu both use.
//! * [`strip`] is the segmented bar inside a panel (the `Scene ▾` popover's `THEME`
//!   and `LIGHT DIRECTION`), the same control as a menu's tab bar.
//! * [`wheel`] is the radial marking menu: a dielectric torus, wedge hit-testing and
//!   the semantic tone arcs, plus the [`WheelMenu`] sidecar that owns the gesture
//!   (armed/latched, tap-vs-flick, hover, overlay and dismissal).

pub mod accordion;
pub mod brand;
pub mod color;
pub mod decision;
pub mod events;
pub mod form;
pub mod icon;
pub mod menu;
pub mod panel;
pub mod scroll;
pub mod scrub;
pub mod slider;
pub mod strip;
pub mod text_area;
pub mod text_buffer;
pub mod text_field;
pub mod wheel;
pub mod window_chrome;

pub use accordion::{AccordionLayout, AccordionSection, AccordionState, accordion, resolve_layout};
pub use color::{normalize_hex, palette, parse_hex, swatch};
pub use decision::{DecisionButton, DecisionOptions, DecisionRole, decision_pill};
pub use events::{ChangeEvent, RejectedChar, SubmitEvent};
pub use form::{choice_list, select_box, toggle};
pub use icon::{axes, bug, gizmo, grid, snap, workplane};
pub use menu::{MenuInfoRow, MenuRow, MenuTab, menu, menu_with_tabs};
pub use panel::{hairline, panel, section_header, setting_row};
pub use scroll::{scroll_area, scroll_thumb, thumb_bounds};
pub use scrub::{Scale, Scrub, Tick};
pub use slider::{fraction as slider_fraction, trigger as slider_trigger};
pub use strip::{StripSegment, segmented_strip};
pub use text_area::TextAreaState;
pub use text_buffer::TextBuffer;
pub use text_field::TextInput;
pub use wheel::{
    MAX_WEDGES, WheelEvent, WheelHit, WheelMenu, WheelSlot, WheelTone, slot_at, slot_offset, wheel,
    wheel_ring,
};
pub use window_chrome::window_frame;
