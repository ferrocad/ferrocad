//! `Shell` methods: popovers.
//!
//! Split out of `shell.rs`; the paths and behaviour are unchanged.

use crate::shell::*;

impl Shell {
    /// Whether the popover keyed `key` is the open one.
    pub(crate) fn popover_open(&self, key: &str) -> bool {
        self.open_popover.as_deref() == Some(key)
    }

    /// Open a header popover. Opening never runs the control's primary command, and
    /// replaces any other open popover (one at a time).
    pub(crate) fn open_popover(&mut self, key: &str, cx: &mut Context<Self>) {
        // Switching straight from Samples to another control can bypass the panel's
        // outside-press dismissal (a chrome pill stops the press at its own control), so
        // dissolve the sample preview here too.
        if key != "samples" && self.popover_open("samples") {
            self.documents.open = false;
            self.documents.collapsed_for_orbit = false;
            self.documents.pending_dirty_confirm = None;
            self.restore_sample_preview(cx);
        }
        if !self.popover_open(key) {
            self.open_popover = Some(key.to_string());
        }
        // The Grid and Axis menus are the provider-aware popovers (T4): read their
        // summary once when they open, not on every frame. A failure leaves the rows
        // out (and reports why) rather than showing values from a previous open.
        if key == "grid" {
            match crate::app::grid_summary(cx) {
                Ok(summary) => self.grid_summary = Some(summary),
                Err(error) => {
                    self.grid_summary = None;
                    self.console_line(format!("grid: {error}"), cx);
                }
            }
        }
        if key == "axis" {
            match crate::app::axis_summary(cx) {
                Ok(summary) => self.axis_summary = Some(summary),
                Err(error) => {
                    self.axis_summary = None;
                    self.console_line(format!("axis: {error}"), cx);
                }
            }
        }
        // The header's gizmo menu is provider-aware like Grid and Axes: the rows are the
        // registered `gizmo` backends, so read the registry once when it opens. Without
        // this the menu showed only its config rows and the two providers (native and
        // shader) were invisible.
        if key == "gizmo" {
            match crate::app::provider_features(cx) {
                Ok(features) => self.provider_features = Some(features),
                Err(error) => {
                    self.provider_features = None;
                    self.console_line(format!("providers: {error}"), cx);
                }
            }
        }
        // The Samples popover opens on its first row selected, so the canvas shows a
        // wireframe and the status line has a subject. Selecting another row swaps it
        // (see `select_sample`).
        if key == "samples" {
            self.save_sample_preview();
            self.documents.open = true;
            self.documents.collapsed_for_orbit = false;
            if self.documents.selected.is_none() {
                self.documents.selected = self
                    .model
                    .lock()
                    .unwrap()
                    .samples
                    .first()
                    .map(|sample| CardSelection::Sample(sample.id.clone()));
            }
            if let Some(id) = self.selected_sample_id().map(str::to_string) {
                self.preview_sample(&id, cx);
            }
        }
        cx.notify();
    }

    /// Close whichever popover is open; returns whether one was open.
    pub(crate) fn close_popover(&mut self, cx: &mut Context<Self>) -> bool {
        self.popover_anchor = None;
        // The creation flyout's tab is part of the flyout, not of the pill: closing the
        // panel forgets which category was open (the slot keeps its tool either way).
        self.creation.close_tab();
        let closed = self.open_popover.take();
        // The Samples popover owns a transient preview item; closing it (dismiss, Esc or
        // Open) dissolves the wireframe and leaves the document stage as it was.
        if closed.as_deref() == Some("samples") {
            self.documents.open = false;
            self.documents.launch_hold = false;
            self.documents.collapsed_for_orbit = false;
            self.documents.pending_dirty_confirm = None;
            self.restore_sample_preview(cx);
        }
        if closed.is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Record where the pointer pressed the control that owns the popover.
    pub(crate) fn set_popover_anchor(&mut self, position: Point<Pixels>) {
        self.popover_anchor = Some(position);
    }

    /// Open (or retarget) the modeless settings card for a `Settings/<Feature>`
    /// node.
    ///
    /// This deliberately does **not** touch the document selection: a settings
    /// panel is a tool over the model, not a selection, so the object being edited
    /// keeps its selection and its gizmo. The card is dismissed only by its own
    /// `✕` or `Esc`.
    pub(in crate::shell) fn open_settings_card(&mut self, node: &str, cx: &mut Context<Self>) {
        // The About card is the one card the shell fills itself: it reports boot state, so
        // there is no `Settings/About` property namespace on any backend. Refreshing the
        // provider cache here is what makes its switch rows current — the Dev Tools pane
        // is usually closed when someone opens About.
        if node == super::about::ABOUT {
            self.provider_features = crate::app::provider_features(cx).ok();
            let rows = super::about::rows(self, cx);
            self.show_settings_card(node, rows, cx);
            return;
        }
        let rows = crate::app::properties(cx, node).unwrap_or_default();
        self.show_settings_card(node, rows, cx);
    }

    /// Give the card `node`'s `rows`, opening it or retargeting the open one.
    fn show_settings_card(&mut self, node: &str, rows: Vec<PropRow>, cx: &mut Context<Self>) {
        match self.settings_card.as_mut() {
            Some(card) => {
                card.node = node.to_string();
                card.rows = rows;
            }
            None => {
                self.settings_card = Some(SettingsCard {
                    node: node.to_string(),
                    rows,
                    position: point(px(220.), px(96.)),
                    drag: None,
                });
            }
        }
        cx.notify();
    }

    /// Re-read the card's rows (after an edit, a reset or a provider switch).
    pub(in crate::shell) fn refresh_settings_card(&mut self, cx: &App) {
        let Some(node) = self.settings_card.as_ref().map(|card| card.node.clone()) else {
            return;
        };
        let rows = if node == super::about::ABOUT {
            super::about::rows(self, cx)
        } else {
            match crate::app::properties(cx, &node) {
                Ok(rows) => rows,
                Err(_) => return,
            }
        };
        if let Some(card) = self.settings_card.as_mut() {
            card.rows = rows;
        }
    }

    /// Close the settings card; returns whether it was open.
    pub(in crate::shell) fn close_settings_card(&mut self, cx: &mut Context<Self>) -> bool {
        self.row_popup = None;
        if self.settings_card.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Start dragging the card from its header.
    pub(in crate::shell) fn begin_settings_drag(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(card) = &mut self.settings_card {
            card.drag = Some((pointer, card.position));
            cx.notify();
        }
    }

    /// Follow a left-button drag; moves outside the header still count because the
    /// shell root forwards its pointer moves here.
    pub(in crate::shell) fn drag_settings_card(
        &mut self,
        pointer: Point<Pixels>,
        pressed: Option<MouseButton>,
        cx: &mut Context<Self>,
    ) {
        if pressed != Some(MouseButton::Left) {
            return;
        }
        let Some(card) = &mut self.settings_card else {
            return;
        };
        let Some((start_pointer, start_position)) = card.drag else {
            return;
        };
        card.position = point(
            start_position.x + pointer.x - start_pointer.x,
            start_position.y + pointer.y - start_pointer.y,
        );
        cx.notify();
    }

    pub(in crate::shell) fn end_settings_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(card) = &mut self.settings_card {
            if card.drag.take().is_some() {
                cx.notify();
            }
        }
    }

}
