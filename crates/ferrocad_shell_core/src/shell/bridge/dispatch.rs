//! `Shell` methods: command dispatch.
//!
//! Split out of `shell.rs`; the paths and behaviour are unchanged.

use crate::shell::*;

/// The id prefix for an interactive tool whose session lives in the engine backend.
///
/// A command returns e.g. `python:draft`; the native backend serves the `draft`
/// bridge, which forwards viewport input to `FreeCADGui.draft`. Keeping the prefix
/// here (rather than a magic string in every path) also means the edition's Rust tool
/// registry and the scripted bridge share one lookup.
pub(in crate::shell) const PYTHON_TOOL_PREFIX: &str = "python:";

/// The prefix a page-owned tool's id carries (`js:polyline`).
///
/// The shell routes a `js:` id to the same `ScriptHost::tool` bridge the Python one
/// uses; the script half decides whether its page has that tool.
pub(in crate::shell) const JS_TOOL_PREFIX: &str = "js:";

/// The prefix a wasm bundle's tool id carries (`wasm:grip`).
///
/// Same bridge, same contract: the chain asks each bundle, and a bundle that answers an
/// empty declaration for the name has not claimed it.
pub(in crate::shell) const WASM_TOOL_PREFIX: &str = "wasm:";

/// The scripted tool's name, when `id` names one (`python:<name>`, `js:<name>` or
/// `wasm:<name>`).
pub(in crate::shell) fn script_tool_name(id: &str) -> Option<&str> {
    id.strip_prefix(PYTHON_TOOL_PREFIX)
        .or_else(|| id.strip_prefix(JS_TOOL_PREFIX))
        .or_else(|| id.strip_prefix(WASM_TOOL_PREFIX))
}

/// The edition's `App_SaveDatumPlane` command id.
///
/// The document object belongs to the engine backend (`add_datum_plane`); the frame
/// belongs to the shell, which owns the viewport. The shell intercepts the id and
/// reads the live workplane before calling across, so the two never disagree.
const SAVE_DATUM_PLANE: &str = "App_SaveDatumPlane";

impl Shell {
    /// The command a key event should run, if any.
    ///
    /// A modal owns the keyboard while it is open, and a disabled command does not
    /// fire (the same rule the bar shows).
    pub(in crate::shell) fn shortcut_for(&self, event: &KeyDownEvent) -> Option<String> {
        // A modal owns the keyboard while any is open: a registry accelerator must
        // not fire over a dialog, a form, or while the user is typing a palette query.
        if self.modal_open() {
            return None;
        }
        let (_, id) = self
            .shortcuts
            .iter()
            .find(|(accelerator, _)| accelerator.matches(&event.keystroke))?;
        let enabled = self
            .model
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| command.id == *id && command.enabled);
        enabled.then(|| id.clone())
    }

    /// Persist a GPU adapter row from the Dev Tools panel and rebuild the viewport.
    ///
    /// The row id is synthetic (`ferrocad-gpu:auto`, `ferrocad-gpu:adapter:<name>`),
    /// so it is intercepted before the registry dispatch. The value is validated by
    /// the Python helper and then applied by recreating the viewport through
    /// [`enable_viewport`](Self::enable_viewport): that path replaces `self.viewport`
    /// and its event subscription, so running it a second time is safe.
    ///
    /// The window compositor keeps its own adapter; the choice only reaches the
    /// image path while zero-copy presentation is active.
    pub(in crate::shell) fn select_gpu_setting(&mut self, value: &str, cx: &mut Context<Self>) {
        let outcome = match crate::app::set_gpu_adapter(cx, value) {
            Ok(outcome) => outcome,
            Err(error) => {
                let status = format!("viewport GPU: {error}");
                self.model.lock().unwrap().note_status(status.clone());
                self.console_line(status, cx);
                cx.notify();
                return;
            }
        };

        if !outcome.ok {
            let status = if outcome.error.is_empty() {
                format!("viewport GPU: {value} rejected")
            } else {
                format!("viewport GPU: {}", outcome.error)
            };
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }

        self.gpu_preference = Some(outcome.value.clone());
        // Recreate the viewport so the new renderer is the one drawn. This is the
        // same path boot uses and replaces the entity and its subscription.
        self.enable_viewport(cx);

        let status = format!(
            "viewport GPU: {} (zero-copy keeps the window adapter)",
            outcome.value
        );
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// Switch a feature's active provider from a header popover row or the Dev Tools
    /// providers panel.
    ///
    /// The row id is synthetic (`ferrocad-provider:<feature>:<backend>`), so it is
    /// intercepted before the registry dispatch. The bridge switches the backend,
    /// returns the merged presentation request, and the shell applies it through the
    /// same `apply_view` path a command uses.
    pub(crate) fn activate_provider(
        &mut self,
        feature: &str,
        backend: &str,
        cx: &mut Context<Self>,
    ) {
        // The row is in a popover (or the Dev Tools panel); choosing it dismisses
        // the menu.
        self.open_popover = None;
        // B17a: a backend the user hid in Settings/About is not offered anywhere, so a
        // row that still names it (a stale panel, a shortcut) is refused here rather than
        // quietly turning the refusal into an activation.
        let prefs = self.model.lock().unwrap().prefs.prefs.clone();
        if !prefs.provider_enabled(feature, backend) {
            let status = format!("{feature}: {backend} is hidden in Settings/About");
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }
        let previous_backend = self.model.lock().unwrap().view.gizmo.backend.clone();
        let outcome = match crate::app::set_provider(cx, feature, backend) {
            Ok(outcome) => outcome,
            Err(error) => {
                let status = format!("{feature}: {error}");
                self.model.lock().unwrap().note_status(status.clone());
                self.console_line(status, cx);
                cx.notify();
                return;
            }
        };

        if !outcome.ok {
            let status = if outcome.error.is_empty() {
                format!("{feature}: {backend} failed")
            } else {
                format!("{feature}: {}", outcome.error)
            };
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }

        let view_summary = outcome.view.as_ref().map(|request| {
            match self.apply_view(request, cx) {
                Ok(summary) => summary,
                Err(error) => format!("view: {error}"),
            }
        });

        // The cached summaries feed the open popover; a switch changes both the
        // active backend and its rows, so re-read them instead of waiting for the
        // next open. `refresh` also re-lists the commands, whose `IsChecked` now
        // follows the new provider.
        self.grid_summary = crate::app::grid_summary(cx).ok();
        self.axis_summary = crate::app::axis_summary(cx).ok();
        // The About card's provider rows follow the registry, so read it before the
        // card refreshes; a switch can also change the settings schema the card shows.
        self.provider_features = crate::app::provider_features(cx).ok();
        self.refresh_settings_card(cx);
        self.refresh(cx);

        // A switch can change *which* provider supplies the skin even when the backend
        // id is unchanged, so re-read it after the registry has switched. The
        // `apply_view` above already covered a backend change; this is the idempotent
        // second half, and it is what makes the report below honest for a same-id
        // provider change. A grid or axis switch cannot change the gizmo skin, so the
        // note is not evaluated for one at all.
        let skin_supplied = (feature == GIZMO_FEATURE).then(|| self.sync_gizmo_skin(cx));

        let mut status = if !outcome.status.is_empty() {
            outcome.status
        } else if let Some(summary) = view_summary.filter(|summary| !summary.is_empty()) {
            summary
        } else {
            format!("{feature}: {backend} is the active provider")
        };
        // Only a switched-to non-native backend with no supplied skin needs the note;
        // avoid repeating one `apply_view` already appended.
        if let Some(supplied) = skin_supplied {
            let current_backend = self.model.lock().unwrap().view.gizmo.backend.clone();
            if let Some(note) =
                gizmo_backend_note(&previous_backend, &current_backend, supplied)
            {
                if !status.contains(&note) {
                    status = format!("{status}; {note}");
                }
            }
        }
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// Run a workbench command by id, then refresh the model and the stage.
    ///
    /// A command may instead return a **dialog** (A3): the spec is rendered as a
    /// modal and the shell accepts or cancels it later through its token. One
    /// dialog at a time — a second request while one is open is rejected and its
    /// token dropped, so the facade never keeps an unreachable callback.
    pub(crate) fn run_command(&mut self, id: &str, cx: &mut Context<Self>) {
        // The palette's sample entries are shell-owned: `Sample_Load_<id>` selects the
        // catalog row and opens it through the same dirty guard the card uses.
        if let Some(sample_id) = id.strip_prefix("Sample_Load_") {
            // `SESSION_HOLD`: an uncommitted edit refuses the palette load too.
            if self.session_hold(cx) {
                return;
            }
            let sample_id = sample_id.to_string();
            self.close_popover(cx);
            self.documents.selected = Some(CardSelection::Sample(sample_id));
            self.open_selected(cx);
            return;
        }
        // Running any command dismisses the open popover: its menu has served its
        // purpose, and a new dialog should not sit under a still-open menu.
        if self.open_popover.as_deref() == Some("samples") {
            self.documents.open = false;
            self.documents.launch_hold = false;
            self.restore_sample_preview(cx);
        }
        self.open_popover = None;
        // The Add hand's slots repeat the **last armed creation tool**. Any command on
        // the `creation` surface fills its family's slot; everything else (a selection
        // verb, a view toggle) leaves the memory alone, so picking `Chamfer` off the
        // wheel does not change what the pills offer next.
        let creation_category = {
            let model = self.model.lock().unwrap();
            model
                .commands
                .iter()
                .find(|command| {
                    command.id == id && command.surface() == commands::Surface::Creation
                })
                .map(|command| command.category().map(str::to_string))
        };
        if let Some(category) = creation_category {
            self.creation.remember(id, category.as_deref());
        }
        // Saving the active workplane as a datum plane is a frame the shell owns plus a
        // document object the edition owns; the interpreter function does not exist in
        // every build, so this path reports its error rather than going through the
        // registry's `run_command`. It writes an object, so the context gate applies.
        if id == SAVE_DATUM_PLANE {
            if self.gate(Action::RunCommand { id, edit: true }, cx) {
                return;
            }
            let status = self.save_datum_plane(cx);
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }
        // A topology-filter row is the same kind of generated chrome: the id names the
        // `Select ▾` value to apply. It is shell view state, not a registry command.
        if let Some(name) = id.strip_prefix("select:") {
            match SelectFilter::parse(name) {
                Some(filter) => self.set_select_filter(filter, cx),
                None => self.console_line(format!("select: unknown filter {name:?}"), cx),
            }
            return;
        }
        // A provider row is generated chrome, not a registry command: its id names
        // the feature and backend to switch to.
        if let Some(rest) = id.strip_prefix("ferrocad-provider:") {
            if let Some((feature, backend)) = rest.split_once(':') {
                self.activate_provider(feature, backend, cx);
                return;
            }
        }
        // A GPU adapter row is the same kind of generated chrome: the id names the
        // persisted value (`auto` or `adapter:<name>`) the row represents.
        if let Some(value) = id.strip_prefix("ferrocad-gpu:") {
            self.select_gpu_setting(value, cx);
            return;
        }
        // The About card is shell chrome like Dev Tools: it reports what the host
        // composed, and the app menu's row runs this id. There is no registry command
        // behind it, so nothing mod- or Python-side has to learn about it.
        if id == crate::shell::panels::about::OPEN_ID {
            self.open_settings_card(crate::shell::panels::about::ABOUT, cx);
            return;
        }
        // A preferences row is generated chrome too (B17a): the id names the mod or the
        // provider backend the card turns on or off.
        if let Some(rest) = id.strip_prefix("ferrocad-prefs:") {
            self.toggle_pref(rest, cx);
            return;
        }
        // The Dev Tools toggle is shell chrome, not a workbench action: the window can
        // only exist when there is a GPUI app. The Python command stays registered so
        // every registry path (shortcut list, Dev Tools list, upstream script) sees it.
        if id == crate::dev_tools::TOGGLE_COMMAND {
            let status = self.toggle_dev_tools(cx);
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }
        // The programmatic UI snapshot (chrome rectangles + projected handles) for a
        // capture tool, an MCP server or a DevTools-style inspector. The JSON goes to
        // the log (the browser's console) and, when `FERROCAD_INSPECT_OUT` is set, to
        // that file. It is a read-only verb: no document or view state changes.
        if id == crate::inspect::DUMP_COMMAND {
            let json = self.inspect_report(cx).to_string();
            #[cfg(not(target_family = "wasm"))]
            if let Some(path) = std::env::var_os("FERROCAD_INSPECT_OUT") {
                let _ = std::fs::write(path, &json);
            }
            log::info!("ferrocad inspect: {json}");
            self.console_line("inspect: dumped".to_string(), cx);
            cx.notify();
            return;
        }
        // Open and Save are **file** verbs: the host owns the picker and the
        // filesystem, the backend only moves bytes. The shell owns both ids on every
        // platform and asks the installed `FilePicker`; a browser's picker delegates,
        // and the page calls `Shell::open_document` when the user has chosen a file.
        // They are intercepted before the context gate because replacing a document
        // rolls a pending move back (`Shell::replace_document`), exactly as `Esc`
        // would, rather than refusing the open.
        if id == crate::shell::files::OPEN || id == crate::shell::files::SAVE {
            if id == crate::shell::files::OPEN {
                self.prompt_open(cx);
            } else {
                self.prompt_save(cx);
            }
            return;
        }
        // The registry path passes the context gate: a pending move refuses edit commands,
        // while `CmdType: ForView` commands (grid, projection, …) stay live. The commit
        // itself never comes through here — `commit_session` runs `App_Move` directly.
        if self.gate(
            Action::RunCommand {
                id,
                edit: !self.command_is_view(id),
            },
            cx,
        ) {
            return;
        }
        let outcome = match commands::run(cx, id) {
            Ok(outcome) => outcome,
            Err(error) => {
                let status = format!("{id}: {error}");
                self.model.lock().unwrap().note_status(status.clone());
                self.console_line(status, cx);
                cx.notify();
                return;
            }
        };

        // A command may select through the facade (`Gui.Selection.addSelection`) instead
        // of returning a `select` directive; apply those writes before the outcome is
        // read, so a command sees the selection it just made and a `{"view": …}` /
        // `select` outcome composes with it.
        self.drain_selection_requests(cx);

        if !outcome.ok {
            let status = if outcome.error.is_empty() {
                format!("{id} failed")
            } else {
                format!("{id}: {}", outcome.error)
            };
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }

        // `Offset Workplane…` asks for the active plane's `+N` stem as well as its
        // HUD: the gesture and the typed value are one transient session (W2). The
        // stem is armed before the dialog opens so a drag works from the first frame.
        // The directive is `workplane_stem`; the older `gizmo: "workplane_offset"`
        // spelling still rides along, so both are accepted (see `commands.rs`).
        let workplane_stem = outcome.workplane_stem
            || outcome.gizmo.as_deref() == Some(ferrocad_stage::WORKPLANE_OFFSET_ID);
        if workplane_stem {
            self.arm_workplane_stem(cx);
        }

        // A gizmo-mode directive is session tool state. Apply it before a dialog:
        // `Move` returns `translate` (its Δ fields and the visible arrows must
        // agree) and opens the HUD in the same run.
        if let Some(mode) = outcome.gizmo.clone() {
            if mode != ferrocad_stage::WORKPLANE_OFFSET_ID {
                // A verb is an explicit request for the **body** control: it equips
                // Slot 1, whose hand is the triad, so a claimed sub-element cannot
                // keep the handles. Re-arm even when the mode did not change.
                self.set_loadout_slot(Slot::Move, cx);
                self.set_gizmo_mode(&mode, cx);
                self.rearm_selection(cx);
            }
        }

        // A hand directive equips the loadout slot a workbench mode edits with:
        // Sculpt's `Edit Cage` asks for Push/Pull, so running the command arms the
        // same grip a `2` press would. It is session state, applied before the dialog
        // so the grip is live while the fields are up.
        if let Some(name) = outcome.slot.as_deref() {
            let slot = match name {
                "move" => Some(Slot::Move),
                "pushpull" | "push-pull" | "push_pull" => Some(Slot::PushPull),
                "fillet" => Some(Slot::Fillet),
                "inspect" => Some(Slot::Inspect),
                _ => None,
            };
            match slot {
                Some(slot) => self.set_loadout_slot(slot, cx),
                None => self.console_line(format!("slot: unknown hand {name:?}"), cx),
            }
        }

        // A **workbench manipulator hand**: arm the selection's contributed manipulator
        // without equipping a loadout slot (Sculpt's Edit Cage). Session state, applied
        // before the dialog so the grip is live while the form is up.
        if let Some(hand) = outcome.hand.as_deref() {
            self.workbench_hand = Some(hand.to_string());
            self.workbench_object = None;
            self.rearm_selection(cx);
        }

        if let (Some(spec), Some(token)) = (outcome.dialog.clone(), outcome.token.clone()) {
            // A translation spec is the always-on Move form, not a modal: it belongs to
            // the hand, so it never holds a token. The token is spent here and a fresh
            // one is acquired when the form commits.
            if spec.previews_translation() {
                let _ = commands::cancel(cx, &token);
                if self.dialog.is_none() && self.form_dialog.is_none() {
                    self.open_move_hud(cx);
                }
                let status = if outcome.status.is_empty() {
                    "move: drag a handle or type a value".to_string()
                } else {
                    outcome.status.clone()
                };
                self.model.lock().unwrap().note_status(status.clone());
                self.console_line(status, cx);
                cx.notify();
                return;
            }
            let status = if self.dialog.is_some() || self.form_dialog.is_some() {
                let _ = commands::cancel(cx, &token);
                "a dialog is already open".to_string()
            } else {
                self.open_dialog_state(token, spec, cx);
                if outcome.status.is_empty() {
                    format!("{id}: fill the dialog")
                } else {
                    outcome.status.clone()
                }
            };
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            // A command can return a dialog *and* have changed the document.
            self.refresh(cx);
            self.sync_stage(cx);
            cx.notify();
            return;
        }

        // A view request is presentation-only: apply it, mirror the state, and
        // re-list so a checkable command's `IsChecked` reflects the change.
        if let Some(request) = &outcome.view {
            let status = match self.apply_view(request, cx) {
                Ok(summary) => summary,
                Err(error) => format!("view: {error}"),
            };
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }

        // A tool request starts a session from the edition's Rust registry; it never
        // opens a transaction.
        if let Some(tool) = &outcome.tool {
            let status = self.start_tool(tool, cx);
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }

        // A **select** directive (T5, S2) is not a failure: the command asks the
        // shell to show a model-tree node. A `Settings/<Feature>` node opens the
        // floating settings card **without** changing the selection — a settings
        // panel is a tool, not a selection, so the object being edited keeps its
        // selection and its gizmo. Every other node is a selection as before.
        let selected = outcome
            .select
            .clone()
            .filter(|name| !name.trim().is_empty());
        let changed_selection = match &selected {
            Some(name) if name.starts_with("Settings/") => {
                self.open_settings_card(name, cx);
                false
            }
            Some(name) => {
                self.select(name, cx);
                true
            }
            None => false,
        };

        self.refresh(cx);
        self.sync_stage(cx);
        // A settings action (the reset row, a provider switch) changes the rows the
        // card shows; this is a no-op while the card is closed.
        self.refresh_settings_card(cx);
        if self.active_tool.is_none() && !changed_selection {
            // A command can move or resize a selected object (or undo such an edit);
            // keep its handles attached to the new geometry.
            self.rearm_selection(cx);
        }
        // A select directive brings its own status (`replace_selection` sets
        // it); a command's human status still wins when it supplies one.
        let status = if !outcome.status.is_empty() {
            outcome.status
        } else if selected.is_some() {
            self.model.lock().unwrap().status.clone()
        } else {
            format!("ran {id}")
        };
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// Run a command from an open popover **without dismissing the menu**.
    ///
    /// A **state** row — a command toggle or a generated provider choice — changes
    /// what the menu is showing. Closing after every click hides that change and turns
    /// a multi-select into a reopen-and-click cycle; keeping the menu open lets the
    /// dots follow `IsChecked` (or the new active provider), and the user closes it
    /// explicitly (an outside click, `Esc`, or the caret). One-shot action rows still
    /// use [`Self::run_command`] and dismiss the menu.
    ///
    /// A command that opens a modal wins: the menu is not restored under it.
    pub(crate) fn run_command_in_place(&mut self, id: &str, cx: &mut Context<Self>) {
        let popover = self.open_popover.clone();
        let card_before = self.settings_card.is_some();
        self.run_command(id, cx);
        // A run that opened a dialog, a form or the settings card owns the screen
        // now, so the menu must not stay on top of it even when the command reports
        // `IsChecked` (a settings command's check state means "this backend is
        // active", not "keep the menu open").
        let opened_surface = self.dialog.is_some()
            || self.form_dialog.is_some()
            || (self.settings_card.is_some() && !card_before);
        if !opened_surface {
            self.open_popover = popover;
        }
    }

    /// Save the active workplane as a selectable datum plane (`App_SaveDatumPlane`).
    ///
    /// The viewport owns the live frame and the edition owns the document object, so
    /// the shell reads the frame and hands it across. A build whose edition has no
    /// `add_datum_plane` reports the bridge's error instead of failing the command.
    fn save_datum_plane(&mut self, cx: &mut Context<Self>) -> String {
        let Some(viewport) = self.viewport.clone() else {
            return "datum plane: no viewport".to_string();
        };
        let (origin, u, v) = {
            let plane = viewport.read(cx).active_workplane().plane.clone();
            (plane.origin, plane.u, plane.v)
        };
        match crate::app::add_datum_plane(cx, origin, u, v) {
            Ok(name) => {
                self.refresh(cx);
                self.sync_stage(cx);
                format!("datum plane: {name}")
            }
            Err(error) => format!("datum plane: {error}"),
        }
    }

    /// Apply a command's presentation request (A5, G5): perform a workplane action, or
    /// update the shell's view state, mirror it to `FerroCADGui.ViewState`, and apply it
    /// to the viewport when one exists. Returns a one-line summary for the status bar.
    pub(in crate::shell) fn apply_view(
        &mut self,
        request: &ViewRequest,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        if let Some(action) = request.workplane_action()? {
            return self.apply_workplane(action, cx);
        }
        let mut state = self.model.lock().unwrap().view.clone();
        let previous_backend = state.gizmo.backend.clone();
        let mut summary = state.apply(request)?;
        let backend_changed = previous_backend != state.gizmo.backend;
        self.model.lock().unwrap().view = state.clone();
        if let Err(error) = crate::app::set_view_state(cx, &state) {
            self.console_line(format!("view state: {error}"), cx);
        }
        // A provider claim is stored, but only a skin its provider supplies can host
        // it (the native id is hosted by the build); say so rather than implying the
        // handles changed hands. The skin is re-read only when the backend changed,
        // because that is the only case this request can affect.
        let skin_supplied = if backend_changed {
            self.sync_gizmo_skin(cx)
        } else {
            false
        };
        if let Some(note) = gizmo_backend_note(&previous_backend, &state.gizmo.backend, skin_supplied)
        {
            summary = format!("{summary}; {note}");
        }
        if let Some(viewport) = self.viewport.clone() {
            let orthographic = state.projection == ProjectionName::Orthographic;
            let grid = state.grid;
            // A `view.axis` request carries the style; the deprecated `axis_cross` alias
            // still goes through `set_axis_cross`. Either way the style's `enabled` is the
            // single source of truth in the state.
            let axis = state.axis.clone();
            let axis_style_requested = request.axis.is_some();
            let axis_cross = state.axis_cross;
            let (minor, major, radius) = (state.grid_minor, state.grid_major, state.grid_radius);
            let (color, alpha) = (state.grid_color, state.grid_alpha);
            let grid_overlay = state.grid_overlay;
            let grid_adaptive = state.grid_adaptive;
            let (minor_style, major_width, minor_width) = (
                state.grid_minor_style,
                state.grid_major_width,
                state.grid_minor_width,
            );
            let gizmo = state.gizmo.clone();
            // `fit` is an action: performed once here and never stored in the state.
            let fit = request.fit == Some(true);
            let framed = viewport.update(cx, |viewport, cx| {
                let mut changed = viewport.set_orthographic(orthographic);
                changed |= viewport.set_grid(grid);
                changed |= if axis_style_requested {
                    viewport.set_axis_style(axis)
                } else {
                    viewport.set_axis_cross(axis_cross)
                };
                changed |= viewport.set_grid_steps(minor, major);
                changed |= viewport.set_grid_adaptive(grid_adaptive);
                changed |= viewport.set_grid_stroke(minor_style, major_width, minor_width);
                changed |= viewport.set_grid_radius(radius);
                changed |= viewport.set_grid_color(color);
                changed |= viewport.set_grid_alpha(alpha);
                changed |= viewport.set_grid_overlay(grid_overlay);
                changed |= viewport.set_gizmo_style(gizmo);
                // The camera moved, so the frame is stale even when nothing else did.
                let framed = !fit || viewport.frame_stage();
                changed |= fit && framed;
                if changed {
                    cx.notify();
                }
                framed
            });
            if !framed {
                summary = "fit: nothing to frame".to_string();
            }
        }
        // The mirror above makes `IsChecked` see the new state.
        self.refresh_commands(cx);
        // A projection or zoom change is a camera change: republish it for the Python
        // view facade before any command can ask where the camera is.
        self.publish_camera(cx);
        // A `{"view": …}` outcome is also how the fork says "the overlay tree changed"
        // (`grid_overlay`); pull it in without waiting for the next document refresh.
        self.sync_overlays(cx);
        Ok(summary)
    }

    /// Perform a workplane action on the viewport (G5). These are not presentation
    /// state: they act on the pointer hover, the sticky plane and the camera.
    pub(in crate::shell) fn apply_workplane(
        &mut self,
        action: WorkplaneAction,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some(viewport) = self.viewport.clone() else {
            return Err("no viewport".to_string());
        };
        // `Selection` needs the document-side selection, which the viewport does not own;
        // resolve it to a display entity first, so the closure borrows nothing from `self`.
        let target = if action == WorkplaneAction::Selection {
            let model = self.model.lock().unwrap();
            model.selection.iter().find_map(|item| {
                let element = item.elements.first()?;
                Some((self.display.entity_of(&item.object)?, element.clone()))
            })
        } else {
            None
        };
        Ok(viewport.update(cx, |viewport, cx| {
            let summary = match action {
                WorkplaneAction::Activate => {
                    if viewport.activate_hovered_workplane() {
                        // There is always a plane: name it rather than saying "active".
                        format!("workplane: {}", viewport.active_workplane().display_label())
                    } else {
                        "no face under the pointer".to_string()
                    }
                }
                WorkplaneAction::Clear => {
                    if viewport.clear_workplane() {
                        "workplane reset to World XY".to_string()
                    } else {
                        "workplane is already World XY".to_string()
                    }
                }
                WorkplaneAction::View => {
                    // Always possible: the default plane's normal is world -Z (top view).
                    viewport.view_workplane();
                    format!(
                        "looking down {}",
                        viewport.active_workplane().display_label()
                    )
                }
                WorkplaneAction::Standard(plane) => {
                    if viewport.set_standard_plane(plane) {
                        format!("workplane: {}", plane.label())
                    } else {
                        format!("workplane is already {}", plane.label())
                    }
                }
                WorkplaneAction::Camera => {
                    if viewport.set_view_plane() {
                        format!("workplane: {}", viewport.active_workplane().display_label())
                    } else {
                        "the camera has no view plane".to_string()
                    }
                }
                WorkplaneAction::Selection => match target {
                    Some((entity, element)) => {
                        if viewport.set_workplane_from_element(entity, Some(&element)) {
                            format!(
                                "workplane: {}",
                                viewport.active_workplane().display_label()
                            )
                        } else {
                            format!("{element} is not a planar face")
                        }
                    }
                    None => "select a planar face first".to_string(),
                },
                WorkplaneAction::Offset(delta) => {
                    // While the `Offset Workplane…` HUD is open its field holds the
                    // session's **total** offset, and a stem drag already applied part
                    // of it: apply only the remainder so accepting a drag's value keeps
                    // the plane where the drag left it.
                    let session = self.workplane_session_base();
                    let delta = match session {
                        Some(base) => delta - (viewport.active_workplane().offset - base),
                        None => delta,
                    };
                    if viewport.offset_workplane(delta) || session.is_some() {
                        format!(
                            "workplane: {}",
                            viewport.active_workplane().display_label()
                        )
                    } else {
                        "the workplane offset is unchanged".to_string()
                    }
                }
                WorkplaneAction::Set { origin, u, v } => {
                    // The parser only checked the shape; the viewport owns whether the
                    // axes actually span a plane.
                    if viewport.set_workplane_frame(
                        Vector3::new(origin[0], origin[1], origin[2]),
                        Vector3::new(u[0], u[1], u[2]),
                        Vector3::new(v[0], v[1], v[2]),
                    ) {
                        format!("workplane: {}", viewport.active_workplane().display_label())
                    } else {
                        "that frame is degenerate".to_string()
                    }
                }
            };
            cx.notify();
            summary
        }))
    }

    /// Start an interactive tool through the edition's registry (A5), or through
    /// the Python bridge for a `python:<name>` id. The tool owns pointer events
    /// until it ends; no document transaction is opened. Its status is mirrored
    /// into the model immediately, so the tool strip appears even when no viewport
    /// is available (a headless window or a machine without a GPU).
    pub(in crate::shell) fn start_tool(&mut self, id: &str, cx: &mut Context<Self>) -> String {
        // A tool owns the canvas and would commit the pending move; the user must
        // finish it first, exactly like a hand switch.
        if self.gate(Action::StartTool, cx) {
            let status = self.model.lock().unwrap().status.clone();
            return status;
        }
        // A tool takes the canvas; any workbench manipulator hand gives way.
        self.workbench_hand = None;
        self.workbench_object = None;
        let tool = match self.tool_for(cx, id) {
            Ok(tool) => tool,
            Err(error) => return error,
        };
        // A tool owns the canvas: a pending move is committed (the same context-exit
        // rule a hand switch follows) and the Move form leaves the screen.
        if self.session.as_ref().is_some_and(TransformSession::is_dirty) {
            self.commit_session(cx);
        }
        self.close_move_hud(cx);
        // A new session ends the pill's post-commit linger and drops any half-typed
        // field: the strip belongs to the tool that is about to run.
        self.pill_hold = None;
        self.tool_field = None;
        let status = tool.status();
        self.active_tool = Some(id.to_string());
        // A tool session owns the pointer, but it is not a loadout change: the hand the
        // user equipped is still there when the tool ends, so the handles come back as
        // the slot defines them.
        self.model.lock().unwrap().tool = status.is_active().then_some(status);
        let mut pending = None;
        if let Some(viewport) = self.viewport.clone() {
            pending = viewport.update(cx, |viewport, cx| {
                // A tool session owns the pointer: the selection handles step aside.
                viewport.set_manipulators(Vec::new());
                viewport.set_gizmo(None);
                viewport.set_tool(Some(tool));
                cx.notify();
                viewport.take_tool_state()
            });
            // The gizmo is gone for the session, so the keyboard escalation (Tab or a
            // typed number) goes with it.
            self.model.lock().unwrap().gizmo_armed = false;
        }
        if let Some(status) = pending {
            self.on_viewport_event(&ViewportEvent::ToolState(status), cx);
        }
        cx.notify();
        format!("tool: {id}")
    }

    /// Resolve a tool id: the edition's Rust registry, or the engine backend's
    /// scripted bridge.
    pub(in crate::shell) fn tool_for(
        &self,
        cx: &App,
        id: &str,
    ) -> Result<Box<dyn ferrocad_stage::Tool>, String> {
        if let Some(name) = script_tool_name(id) {
            return crate::app::tool(cx, name).map_err(|error| format!("tool {id}: {error}"));
        }
        self.contributions
            .tool_for(id)
            .ok_or_else(|| format!("no such tool {id}"))
    }

    /// Cancel the active tool session (the tool strip's **Cancel** button). The tool
    /// clears its transient geometry and ends; the strip disappears. This is the same
    /// path as `Esc` and never writes the document. Returns whether a session existed.
    pub fn cancel_tool(&mut self, cx: &mut Context<Self>) -> bool {
        let had_tool = self.active_tool.is_some() || self.model.lock().unwrap().tool.is_some();
        // A Python session is not necessarily owned by a viewport (a headless
        // window has none), so end it here as well. The bridge action is
        // idempotent, so the viewport's `Tool::cancel` forwarding it again is safe.
        if let Some(name) = self
            .active_tool
            .as_deref()
            .and_then(script_tool_name)
        {
            crate::app::tool_command(cx, name, "cancel");
        }
        let mut pending = None;
        if let Some(viewport) = self.viewport.clone() {
            pending = viewport.update(cx, |viewport, cx| {
                let cancelled = viewport.cancel_tool();
                if cancelled {
                    cx.notify();
                }
                viewport.take_tool_state()
            });
        }
        if let Some(status) = pending {
            self.on_viewport_event(&ViewportEvent::ToolState(status), cx);
        }
        self.active_tool = None;
        self.model.lock().unwrap().tool = None;
        // The hand is still equipped: its handles and form come back with its target.
        self.rearm_selection(cx);
        cx.notify();
        had_tool
    }

    /// Finish the active Python-backed tool session (`Enter`).
    ///
    /// The Python half commits through its own `doCommand` (a `Draft.make_line`
    /// for the Line tool), then the native session is dropped so the tool strip
    /// and the pointer both return to the shell. Returns whether a Python
    /// session was active.
    pub fn finish_tool(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(name) = self
            .active_tool
            .as_deref()
            .and_then(script_tool_name)
            .map(str::to_string)
        else {
            return false;
        };
        crate::app::tool_command(cx, &name, "finish");
        let mut pending = None;
        if let Some(viewport) = self.viewport.clone() {
            pending = viewport.update(cx, |viewport, cx| {
                let finished = viewport.finish_tool();
                if finished {
                    cx.notify();
                }
                viewport.take_tool_state()
            });
        }
        if let Some(status) = pending {
            self.on_viewport_event(&ViewportEvent::ToolState(status), cx);
        }
        self.active_tool = None;
        self.model.lock().unwrap().tool = None;
        // The commit ran through the Python `doCommand`, which the shell does not
        // see as a command result: refresh the model and rebuild the stage so the
        // new object appears without a manual reload.
        self.refresh(cx);
        self.sync_stage(cx);
        // The hand is still equipped: its handles and form come back with its target.
        self.rearm_selection(cx);
        cx.notify();
        true
    }

}

#[cfg(test)]
mod scripted_tool_ids {
    use super::*;

    #[test]
    fn a_scripted_tool_id_names_the_half_that_owns_it() {
        assert_eq!(script_tool_name("python:draft"), Some("draft"));
        assert_eq!(script_tool_name("js:polyline"), Some("polyline"));
        assert_eq!(script_tool_name("wasm:grip"), Some("grip"));
        // An id the edition's own registry owns is not a scripted tool.
        assert_eq!(script_tool_name("box"), None);
        assert_eq!(script_tool_name(""), None);
    }
}
