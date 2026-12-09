//! `Shell` methods: the Documents / Samples card's selection, preview and loading.
//!
//! Selecting a row is presentation only: a **sample** publishes a kernel-free wire box
//! (`PREVIEW_INK` at `GHOST_DEPTH`) as a transient preview item, so the canvas shows
//! where it will land without building it. Opening the row (after the dirty guard, if
//! the draft has unsaved edits) clears the preview and hands the id to
//! [`Shell::load_sample`], which replaces the document exactly as an opened file does
//! (including the fit-to-view).

use crate::shell::*;
use ferrocad_stage::shape::GHOST_DEPTH;
use ferrocad_stage::{DrawMode, ShapeItem};
use ferrocad_theme::draw::PREVIEW_INK;

impl Shell {
    /// The active document has unsaved edits (the dirty guard's subject).
    pub(crate) fn is_dirty(&self) -> bool {
        let model = self.model.lock().unwrap();
        model
            .tree
            .iter()
            .find(|node| node.active)
            .is_some_and(|node| node.modified)
    }

    /// Whether an uncommitted geometry edit or transform holds the session (`Δ ≠ 0`).
    ///
    /// While it does, the `Samples ▾` trigger dims and refuses to open: replacing the
    /// draft mid-edit would strand the pending value.
    pub(crate) fn session_hold(&self, cx: &App) -> bool {
        self.pending_interaction.is_some()
            || self.session.as_ref().is_some_and(TransformSession::is_dirty)
            || self.move_is_pending(cx)
    }

    /// The selected sample's id, when the card's selection is a sample.
    pub(crate) fn selected_sample_id(&self) -> Option<&str> {
        match self.documents.selected.as_ref() {
            Some(CardSelection::Sample(id)) => Some(id),
            _ => None,
        }
    }

    /// Make sample `id` the selected card row and project its preview wireframe.
    pub(crate) fn select_sample(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.documents.open {
            return;
        }
        self.documents.selected = Some(CardSelection::Sample(id.to_string()));
        self.preview_sample(id, cx);
        cx.notify();
    }

    /// Make recent document `index` the selected card row.
    ///
    /// There is no cached wire for a file in this phase, so the stage is left untouched
    /// rather than showing a fake placeholder box.
    pub(crate) fn select_recent(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.documents.open {
            return;
        }
        if index < self.recent.len() {
            self.documents.selected = Some(CardSelection::Recent(index));
            self.restore_sample_preview(cx);
            cx.notify();
        }
    }

    /// Publish the preview wireframe for `id`, or clear it when it declares no size.
    pub(crate) fn preview_sample(&mut self, id: &str, cx: &mut Context<Self>) {
        let size = self
            .model
            .lock()
            .unwrap()
            .samples
            .iter()
            .find(|sample| sample.id == id)
            .map(|sample| sample.size);
        if size.is_some_and(|size| size.iter().any(|value| *value > 0.0)) {
            crate::stage_view::set_preview_items(vec![preview_wire(size.unwrap())]);
        } else {
            crate::stage_view::clear_previews();
        }
        self.sync_previews(cx);
    }

    /// Save the preview items the card is about to replace, once per open.
    ///
    /// The stage's preview set is shared (a tool's ghost lives there too), so the card
    /// must put back whatever it found rather than clearing it.
    pub(in crate::shell) fn save_sample_preview(&mut self) {
        if self.samples_preview_saved.is_none() {
            self.samples_preview_saved = Some(crate::stage_view::preview_items());
        }
    }

    /// Restore the preview items the card replaced (or clear when it replaced none).
    pub(crate) fn restore_sample_preview(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self.samples_preview_saved.take() else {
            return;
        };
        if saved.is_empty() {
            crate::stage_view::clear_previews();
        } else {
            crate::stage_view::set_preview_items(saved);
        }
        self.sync_previews(cx);
    }

    /// Open the selected row. A dirty draft holds the load behind the guard instead.
    pub(crate) fn open_selected(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(selection) = self.documents.selected.clone() else {
            return false;
        };
        if self.is_dirty() {
            self.documents.pending_dirty_confirm = Some(PendingDocumentLoad { selection });
            cx.notify();
            return true;
        }
        self.perform_selection_load(selection, cx);
        true
    }

    /// The load itself, after the guard (if any) has cleared.
    pub(in crate::shell) fn perform_selection_load(
        &mut self,
        selection: CardSelection,
        cx: &mut Context<Self>,
    ) {
        // The document replacement yields any tool and rebuilds the stage, so the
        // card's saved previews are not restored; only the sampled wire is dropped.
        self.samples_preview_saved = None;
        crate::stage_view::clear_previews();
        match selection {
            CardSelection::Sample(id) => {
                self.close_popover(cx);
                self.load_sample(&id, cx);
            }
            CardSelection::Recent(index) => {
                let path = self.recent.get(index).map(|entry| entry.path.clone());
                self.close_popover(cx);
                if let Some(path) = path {
                    self.open_path(&path, cx);
                }
            }
            CardSelection::OpenFile => {
                self.close_popover(cx);
                self.run_command("App_Open", cx);
            }
        }
    }

    /// The dirty guard's `Discard & Open`: drop the load and replace the draft.
    pub(crate) fn discard_and_open(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.documents.pending_dirty_confirm.take() else {
            return;
        };
        self.perform_selection_load(pending.selection, cx);
        cx.notify();
    }

    /// The dirty guard's cancel: leave the draft and the card selection intact.
    pub(crate) fn cancel_dirty_guard(&mut self, cx: &mut Context<Self>) {
        if self.documents.pending_dirty_confirm.take().is_some() {
            cx.notify();
        }
    }

    /// Open the card on a cold start (`LAUNCH_HOLD`): the empty draft stays live and the
    /// catalog is up, so any canvas gesture or `Esc` leaves the user working.
    pub fn begin_launch_hold(&mut self, cx: &mut Context<Self>) {
        self.documents.launch_hold = true;
        self.open_popover("samples", cx);
    }

    /// Move the card's selection one row up/down (`↑`/`↓`).
    ///
    /// The order is `SAMPLES` → `RECENT` → `Open File…`, matching the rendered rows.
    pub(crate) fn move_card_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        if !self.documents.open {
            return false;
        }
        let sample_ids: Vec<String> = self
            .model
            .lock()
            .unwrap()
            .samples
            .iter()
            .map(|sample| sample.id.clone())
            .collect();
        let mut entries: Vec<CardSelection> = sample_ids
            .into_iter()
            .map(CardSelection::Sample)
            .collect();
        entries.extend((0..self.recent.len()).map(CardSelection::Recent));
        entries.push(CardSelection::OpenFile);
        let current = self
            .documents
            .selected
            .as_ref()
            .and_then(|selected| entries.iter().position(|entry| entry == selected))
            .unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, entries.len() as isize - 1) as usize;
        match entries.into_iter().nth(next).unwrap() {
            CardSelection::Sample(id) => self.select_sample(&id, cx),
            CardSelection::Recent(index) => self.select_recent(index, cx),
            CardSelection::OpenFile => {
                self.documents.selected = Some(CardSelection::OpenFile);
                self.restore_sample_preview(cx);
                cx.notify();
            }
        }
        true
    }

    /// Record a successfully opened document for the card's RECENT section.
    ///
    /// Session-scoped and de-duplicated by path, newest first, capped at five.
    pub(in crate::shell) fn record_recent(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("document")
            .to_string();
        let objects = {
            let model = self.model.lock().unwrap();
            model
                .tree
                .iter()
                .find(|node| node.active)
                .map(|node| node.objects.len())
                .unwrap_or(0)
        };
        self.recent
            .retain(|recent| recent.path.as_path() != path);
        self.recent.insert(
            0,
            RecentDocEntry {
                display_name,
                path: path.to_path_buf(),
                op_count: Some(objects.min(u16::MAX as usize) as u16),
                opened: web_time::Instant::now(),
            },
        );
        self.recent.truncate(5);
        cx.notify();
    }
}

/// `Sample_Load_<id>` palette commands, one per registered sample.
///
/// The catalog is the script's; these synthetic commands surface it in `Ctrl+K`
/// without the backend knowing about the palette.
pub(in crate::shell) fn sample_commands(
    samples: &[crate::types::SampleInfo],
) -> Vec<crate::commands::CommandInfo> {
    samples
        .iter()
        .map(|sample| crate::commands::CommandInfo {
            id: format!("Sample_Load_{}", sample.id),
            menu: format!("Load sample: {}", sample.label),
            group: "Samples".to_string(),
            cmd_type: "ForEdit".to_string(),
            enabled: true,
            ..Default::default()
        })
        .collect()
}

/// A see-through `PREVIEW_INK` wire box of `size` millimetres, sitting on the workplane.
///
/// The box is the sample's **declared** bounding volume, not its tessellation: the
/// preview is a placement cue and costs no kernel work, so switching rows is instant.
fn preview_wire(size: [f64; 3]) -> ShapeItem {
    let [width, depth, height] = size;
    let hx = (width / 2.0) as f32;
    let hy = (depth / 2.0) as f32;
    let hz = height as f32;
    let positions = vec![
        [-hx, -hy, 0.0],
        [hx, -hy, 0.0],
        [hx, hy, 0.0],
        [-hx, hy, 0.0],
        [-hx, -hy, hz],
        [hx, -hy, hz],
        [hx, hy, hz],
        [-hx, hy, hz],
    ];
    let edges: Vec<u32> = [
        0, 1, 1, 2, 2, 3, 3, 0, // base
        4, 5, 5, 6, 6, 7, 7, 4, // top
        0, 4, 1, 5, 2, 6, 3, 7, // verticals
    ]
    .into_iter()
    .map(|index| index as u32)
    .collect();
    ShapeItem::new(0)
        .with_draw_mode(DrawMode::Wireframe)
        .with_edge_color(PREVIEW_INK)
        .with_wire_depth(GHOST_DEPTH)
        .with_selectable(false)
        .with_mesh(positions, Vec::new(), Vec::new(), edges, Vec::new())
}
