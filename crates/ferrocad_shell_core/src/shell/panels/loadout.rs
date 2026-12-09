//! The tool loadout (U4): the active slot and the topology filter.
//!
//! One store, two views: the bottom-left bar and the header's `Select ▾` pill both
//! write [`Loadout`]. The slot decides which control may arm — Slot 1 hosts the shared
//! triad, Slots 2 and 3 host the selection's manipulator, and Slot 4 is Inspect:
//! no handles, with the stage highlight previewing the filtered target — and the filter
//! decides the [`SelectionRef`] the tree, the typed tool and the arm seam see, so a face
//! click in Slot 1 selects the body.
//!
//! See `docs/project/tasks/tool-loadout.md`.

use crate::shell::*;

/// The alpha multiplier of the triad a hover preview materialises (U5): present at
/// the body's origin, but clearly not selected yet.
pub(crate) const HOVER_ARM_OPACITY: f32 = 0.30;

/// Which topology a click selects (the `Select ▾` filter).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SelectFilter {
    /// Whatever the pick reports: the pre-loadout behaviour.
    #[default]
    Auto,
    /// Whole bodies: a sub-element pick is rewritten to its body.
    Body,
    /// The first sub-element the pick reports (`FaceN`).
    Face,
    /// The first sub-element the pick reports (`EdgeN` or an edge chain).
    Edge,
}

impl SelectFilter {
    /// The filter in header and status text.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Body => "Body",
            Self::Face => "Face",
            Self::Edge => "Edge",
        }
    }

    /// The Inspect slot's name for this scope: `Inspect Body`.
    ///
    /// `Auto` is not one of the slot's tools (it stays a header-only choice), so it keeps
    /// the slot's plain name.
    pub(crate) fn inspect_label(self) -> &'static str {
        match self {
            Self::Body => "Inspect Body",
            Self::Face => "Inspect Face",
            Self::Edge => "Inspect Edge",
            Self::Auto => "Inspect",
        }
    }

    /// Parse a filter name (`body`, `face`, `edge`, `auto`).
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "body" | "object" => Some(Self::Body),
            "face" => Some(Self::Face),
            "edge" => Some(Self::Edge),
            _ => None,
        }
    }

    /// The reference the tool and the arm seam see under this filter.
    pub(crate) fn apply(self, reference: &SelectionRef) -> SelectionRef {
        match self {
            Self::Body => SelectionRef::whole(reference.object),
            Self::Auto | Self::Face | Self::Edge => reference.clone(),
        }
    }

    /// The selected item the shell reports to the tree and the facade under this filter.
    pub(crate) fn apply_item(self, item: SelectionItem) -> SelectionItem {
        match self {
            Self::Body => SelectionItem::new(item.object),
            Self::Auto | Self::Face | Self::Edge => item,
        }
    }

    /// Every filter the `Select ▾` popover offers, in menu order.
    pub(crate) const ALL: [Self; 4] = [Self::Auto, Self::Body, Self::Face, Self::Edge];

    /// The viewport pick preference this scope asks for.
    ///
    /// `Edge` makes a click and hover snap to the nearest drawn edge of the hit body;
    /// the other scopes keep the raw primitive (and `Body` is stripped by the shell).
    pub(crate) fn pick_scope(self) -> PickScope {
        match self {
            Self::Edge => PickScope::Edge,
            Self::Auto | Self::Body | Self::Face => PickScope::Raw,
        }
    }
}

/// The Inspect slot's tools, in list order: the three scopes a pick can report.
pub(crate) const INSPECT_SCOPES: [SelectFilter; 3] =
    [SelectFilter::Body, SelectFilter::Face, SelectFilter::Edge];

/// The loadout slot: the instrument in the user's hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Slot {
    /// The shared transform triad: translate arrows and rotate rings.
    #[default]
    Move,
    /// The selected face's push/pull stem.
    PushPull,
    /// The selected edge's fillet / chamfer scrubber.
    Fillet,
    /// Inspect: select and examine, with no handles or numeric surface.
    Inspect,
}

impl Slot {
    /// The slot a `1`/`2`/`3`/`4` press equips.
    ///
    /// The four digits run in bar order — `1 Move`, `2 Push/Pull`, `3 Fillet`,
    /// `4 Inspect` — and the create dock continues them with `5`–`9`, so the whole row is
    /// one contiguous number line rather than a run interrupted by an out-of-place `0`.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "1" => Some(Self::Move),
            "2" => Some(Self::PushPull),
            "3" => Some(Self::Fillet),
            "4" => Some(Self::Inspect),
            _ => None,
        }
    }

    /// The discoverable hotkey and bar prefix.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Move => "1",
            Self::PushPull => "2",
            Self::Fillet => "3",
            Self::Inspect => "4",
        }
    }

    /// The bar label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::PushPull => "Push/Pull",
            Self::Fillet => "Fillet",
            Self::Inspect => "Inspect",
        }
    }

    /// The bar label for Slot 1's current hand: `Move` or `Rotate`.
    ///
    /// Slot 1 hosts both the translate arrows and the rotate rings, so it names the
    /// handle set the user will actually get (`1 Rotate` after the wheel's Rotate verb).
    /// Slot 3 hosts both dress-ups for the same reason: `3 Fillet` or `3 Chamfer`,
    /// whichever the last press selected. The other slots are one verb each and ignore
    /// `mode` and `dress_up`.
    pub(crate) fn label_for(self, mode: GizmoMode, dress_up: DressUpKind) -> &'static str {
        match (self, mode) {
            (Self::Move, GizmoMode::Rotate) => "Rotate",
            (Self::Fillet, _) => dress_up.label(),
            _ => self.label(),
        }
    }

    /// The status-line spelling: Inspect is `inspect` in lower case.
    pub(crate) fn status_label(self, mode: GizmoMode, dress_up: DressUpKind) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            _ => self.label_for(mode, dress_up),
        }
    }

    /// The topology filter a slot equips. `Select ▾` may override it afterwards.
    pub(crate) fn default_filter(self) -> SelectFilter {
        match self {
            Self::Move | Self::Inspect => SelectFilter::Body,
            Self::PushPull => SelectFilter::Face,
            Self::Fillet => SelectFilter::Edge,
        }
    }

    /// Whether this slot is the Inspect hand.
    pub(crate) fn is_inspect(self) -> bool {
        matches!(self, Self::Inspect)
    }

    /// Whether this slot hosts the shared transform triad.
    pub(crate) fn wants_gizmo(self) -> bool {
        matches!(self, Self::Move)
    }

    /// Whether this slot hosts the selection's compiled or declared manipulator.
    pub(crate) fn wants_manipulator(self) -> bool {
        matches!(self, Self::PushPull | Self::Fillet)
    }

    /// How many tools the slot hosts.
    ///
    /// Slot 1 and Slot 3 hold a pair, Inspect holds its three scopes, and Push/Pull is
    /// one verb. The bar shows a caret (and `Shift` a list) only where there is more than
    /// one to choose.
    pub(crate) fn tool_count(self) -> usize {
        match self {
            Self::Move | Self::Fillet => 2,
            Self::Inspect => 3,
            Self::PushPull => 1,
        }
    }

    /// The slots in bar order. Inspect comes last, after the three hands.
    pub(crate) const ALL: [Self; 4] = [Self::Move, Self::PushPull, Self::Fillet, Self::Inspect];
}

/// The one loadout store: the active slot, the topology filter, and Slot 3's dress-up.
///
/// The slot is a preset for the filter, not a second copy of it: equipping a slot
/// (re)sets the filter to that slot's default, and the header's `Select ▾` overrides
/// the filter alone. The bar and the header therefore cannot disagree.
///
/// `dress_up` is the same idea for Slot 3: the slot is *where the dress-up lives*, and
/// the mode is which dress-up it currently is. Pressing `3` again toggles it, so the
/// fillet and the chamfer never become two competing buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Loadout {
    slot: Slot,
    filter: SelectFilter,
    dress_up: DressUpKind,
}

impl Default for Loadout {
    fn default() -> Self {
        let slot = Slot::default();
        Self {
            slot,
            filter: slot.default_filter(),
            dress_up: DressUpKind::default(),
        }
    }
}

impl Loadout {
    pub(crate) fn slot(self) -> Slot {
        self.slot
    }

    pub(crate) fn filter(self) -> SelectFilter {
        self.filter
    }

    /// Which dress-up Slot 3 arms (`Fillet` unless the user toggled it).
    pub(crate) fn dress_up(self) -> DressUpKind {
        self.dress_up
    }

    /// Equip `slot`, resetting the filter to its default.
    pub(crate) fn set_slot(&mut self, slot: Slot) {
        self.slot = slot;
        self.filter = slot.default_filter();
    }

    /// Change Slot 3's dress-up without touching the slot or the filter.
    pub(crate) fn set_dress_up(&mut self, dress_up: DressUpKind) {
        self.dress_up = dress_up;
    }

    /// Override the topology filter without changing the slot.
    pub(crate) fn set_filter(&mut self, filter: SelectFilter) {
        self.filter = filter;
    }

    /// The reference the arm seam sees under the active filter.
    pub(crate) fn narrow(self, reference: &SelectionRef) -> SelectionRef {
        self.filter.apply(reference)
    }

    /// Whether the filter differs from the slot's default (an explicit override).
    pub(crate) fn overridden(self) -> bool {
        self.filter != self.slot.default_filter()
    }
}

impl Shell {
    /// Which hand owns the canvas right now.
    ///
    /// The one question both bars, the Move row and every hand-switching entry point ask,
    /// instead of each testing `active_tool` for itself.
    pub(crate) fn active_hand(&self) -> Hand {
        if self.active_tool.is_some() {
            Hand::Add
        } else {
            Hand::Modify
        }
    }

    /// Whether the Add hand is running a tool that has **begun** — it has placed its
    /// anchor (or its first point), so it owns uncommitted geometry.
    ///
    /// A tool that has merely been armed has nothing to lose: its session is a placement
    /// preview, so giving the canvas back to the Modify hand is free.
    pub(crate) fn add_hand_holds_work(&self) -> bool {
        self.active_hand().is_add()
            && self
                .model
                .lock()
                .unwrap()
                .tool
                .as_ref()
                .is_some_and(|status| status.active && crate::chrome::tool_has_begun(status))
    }

    /// Hand the canvas back to the Modify hand: the **one** transition out of the Add hand.
    ///
    /// Every path that equips a Modify slot calls this — the bar's click, the `0`–`3` keys,
    /// the wheel's `Move`/`Rotate`, the palette, a workbench command. A tool that has
    /// placed nothing is ended (`Esc`'s own path: no transaction exists to lose); one that
    /// has begun is refused with the finish pair named, because that session owns
    /// uncommitted geometry. Returns whether the hand may switch.
    pub(crate) fn yield_to_modify_hand(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.active_hand().is_add() {
            return true;
        }
        if self.add_hand_holds_work() {
            let label = self
                .model
                .lock()
                .unwrap()
                .tool
                .as_ref()
                .map(|status| status.label.clone())
                .unwrap_or_else(|| "the tool".to_string());
            let status = format!("{label}: finish (Enter / ✓) or cancel (Esc) before you switch tools");
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return false;
        }
        self.cancel_tool(cx);
        true
    }

    /// Equip a loadout slot (`0`–`3` or the bottom-left bar).
    ///
    /// A slot change is a **context exit**: a dirty transform session commits first,
    /// as one transaction, before the new hand narrows the handles. That does not apply
    /// while a move is **pending**: the `✗`/`✓` pair is on screen, so the hand cannot
    /// change until the user decides.
    pub(crate) fn set_loadout_slot(&mut self, slot: Slot, cx: &mut Context<Self>) {
        // Changing the hand would spend or drop the pending move; a same-slot call is
        // just a re-arm and is always allowed.
        if self.loadout.slot() != slot && self.gate(Action::SwitchHand, cx) {
            return;
        }
        // The Modify hand cannot be equipped beside a running creation tool: the canvas
        // has one owner, and taking it back is the transition that decides what happens
        // to that tool (ended if it has placed nothing, refused if it has).
        if !self.yield_to_modify_hand(cx) {
            return;
        }
        // Equipping a numbered hand leaves any workbench manipulator hand: the slot's
        // own handles take over (Sculpt's Edit Cage is not a loadout slot).
        self.workbench_hand = None;
        self.workbench_object = None;
        if self.loadout.slot() == slot {
            self.rearm_selection(cx);
            return;
        }
        self.commit_pending_session(cx);
        self.loadout.set_slot(slot);
        self.sync_pick_scope(cx);
        self.rearm_selection(cx);
        let status = format!(
            "tool: {}",
            slot.status_label(self.gizmo_mode, self.loadout.dress_up())
        );
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// The tools a Modify-hand slot hosts, in cycle order, as the bar names them.
    ///
    /// Slot 1 hosts the translate arrows **and** the rotate rings, Slot 3 the fillet and
    /// the chamfer, and Slot 4 the three inspect scopes; Slot 2 has one tool. This list
    /// is the one table three gestures read: a repeated digit steps through it,
    /// `Shift`+digit picks from it, and the bar's label (and the slot's dropdown) names
    /// the tool the slot is holding.
    pub(crate) fn slot_tool_labels(&self, slot: Slot) -> Vec<&'static str> {
        match slot {
            Slot::Move => vec![
                Slot::Move.label_for(GizmoMode::Translate, self.loadout.dress_up()),
                Slot::Move.label_for(GizmoMode::Rotate, self.loadout.dress_up()),
            ],
            Slot::Fillet => vec![
                Slot::Fillet.label_for(self.gizmo_mode, DressUpKind::Fillet),
                Slot::Fillet.label_for(self.gizmo_mode, DressUpKind::Chamfer),
            ],
            Slot::PushPull => vec![Slot::PushPull.label_for(self.gizmo_mode, self.loadout.dress_up())],
            Slot::Inspect => INSPECT_SCOPES
                .iter()
                .map(|scope| scope.inspect_label())
                .collect(),
        }
    }

    /// Which of [`slot_tool_labels`](Self::slot_tool_labels) the slot currently holds.
    pub(crate) fn slot_tool_index(&self, slot: Slot) -> Option<usize> {
        match slot {
            Slot::Move => Some(usize::from(self.gizmo_mode == GizmoMode::Rotate)),
            Slot::Fillet => Some(usize::from(self.loadout.dress_up() == DressUpKind::Chamfer)),
            Slot::PushPull => Some(0),
            Slot::Inspect => Some(
                INSPECT_SCOPES
                    .iter()
                    .position(|scope| *scope == self.loadout.filter())
                    .unwrap_or(0),
            ),
        }
    }

    /// Arm tool `index` of `slot`, equipping the slot when another one owns the canvas.
    ///
    /// This is the **one** way to pick a tool inside a slot: the bar's segments,
    /// `Shift`+digit and the held-key list all come through here, so the three can never
    /// disagree about what `Move` or `Chamfer` means. The tool is chosen *before* the
    /// slot is equipped, so the slot's own status line names the tool it will hold.
    ///
    /// A pending move or rotation and a creation tool that has placed something refuse
    /// the change (the gate and the hand transition report why); the stored value is
    /// untouched.
    pub(crate) fn activate_slot_tool(
        &mut self,
        slot: Slot,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if index >= self.slot_tool_labels(slot).len() {
            return false;
        }
        if self.gate(Action::SwitchHand, cx) {
            return true;
        }
        if !self.yield_to_modify_hand(cx) {
            return true;
        }
        let switching = self.loadout.slot() != slot;
        // Move and Fillet keep their tool in the shell's own state, so it is chosen
        // *before* the slot is equipped — the slot's status then names the tool it will
        // hold. Inspect's tool **is** the pick scope, and equipping the slot presets that
        // scope to Body, so it is applied after the equipping instead.
        match slot {
            Slot::Move => self.set_gizmo_mode(if index == 0 { "translate" } else { "rotate" }, cx),
            Slot::Fillet => {
                let dress_up = if index == 0 {
                    DressUpKind::Fillet
                } else {
                    DressUpKind::Chamfer
                };
                self.loadout.set_dress_up(dress_up);
            }
            Slot::PushPull | Slot::Inspect => {}
        }
        if switching {
            // The one transition that also moves the filter, the handles and the status.
            self.set_loadout_slot(slot, cx);
        }
        if slot == Slot::Inspect {
            // The scope writer names itself (`select: face`) and re-arms the highlight,
            // which is exactly this tool's effect; an unchanged scope is a no-op.
            self.set_select_filter(INSPECT_SCOPES[index], cx);
        } else if !switching {
            // Same slot: the tool changed under the hand, so re-arm the handle and name it.
            self.rearm_selection(cx);
            let label = self.slot_tool_labels(slot)[index];
            let status = format!("tool: {label}");
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
        }
        true
    }

    /// The user's activation of a loadout slot (`1`–`4` or the bottom-left bar).
    ///
    /// A press on a slot that is **not** the live one equips it with its first tool; a
    /// press on the slot that already holds the canvas **steps to its next tool**,
    /// wrapping — `1` walks Move ⇄ Rotate and `3` walks Fillet ⇄ Chamfer, exactly the
    /// shape the create dock's `5`–`9` already had. A one-tool slot re-affirms its
    /// status. The transition itself is [`activate_slot_tool`](Self::activate_slot_tool),
    /// so the bar, the keys and the held-key list share one meaning.
    pub(crate) fn activate_loadout_slot(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let index = if self.loadout.slot() == slot {
            let count = self.slot_tool_labels(slot).len();
            let current = self.slot_tool_index(slot).unwrap_or(0);
            (current + 1) % count
        } else {
            0
        };
        self.activate_slot_tool(slot, index, cx);
    }

    /// `Shift` held: show the tools of whichever hand owns the canvas.
    ///
    /// The Add hand's list is its pill's flyout (the existing peek); the Modify hand's
    /// is a short numbered list of the live slot's tools, anchored like every other
    /// popover. Both are the same promise: holding the key shows what `Shift`+digit
    /// would pick.
    pub(crate) fn peek_slot_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_hand().is_add() {
            self.peek_creation_flyout(window, cx);
        } else {
            self.peek_hand_tools(window, cx);
        }
    }

    /// Show the live slot's tools while `Shift` is held.
    ///
    /// Only a slot with more than one tool opens a list — a one-tool slot has nothing to
    /// show, and the bar already names it. The armed triad is deliberately **not** a
    /// reason to stand down here: `Shift`+drag is the plane drag, but the list is a
    /// read-only overlay that does not take the press, and seeing `1 Move / 2 Rotate` is
    /// the point of holding the key. A pending value or a focused field still stands
    /// down, because there `Shift` has work to do (`Shift`+`Tab`, a capital).
    pub(crate) fn peek_hand_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modify_peek || self.popover_open("slot-tools") || self.popover_open("create") {
            return;
        }
        if self.modal_open()
            || self.settings_card.is_some()
            || self.wheel.read(cx).is_open()
            || self.typing_focused(window, cx)
        {
            return;
        }
        if self.move_is_pending(cx)
            || self.pending_interaction.is_some()
            || self.has_tool_fields()
        {
            return;
        }
        let slot = self.loadout.slot();
        if self.slot_tool_labels(slot).len() < 2 {
            return;
        }
        let anchor = self.last_pointer.unwrap_or_else(|| {
            let bounds = window.bounds();
            point(bounds.center().x, bounds.bottom() - px(72.))
        });
        self.set_popover_anchor(anchor);
        self.modify_peek = true;
        self.open_popover("slot-tools", cx);
    }

    /// Give the peek back (`Shift` released): close only what the peek opened.
    pub(crate) fn end_slot_peek(&mut self, cx: &mut Context<Self>) {
        let modify = std::mem::take(&mut self.modify_peek);
        let creation = std::mem::take(&mut self.creation_peek);
        if modify && self.popover_open("slot-tools") {
            self.close_popover(cx);
        }
        if creation && self.popover_open("create") {
            self.close_popover(cx);
        }
    }

    /// The bar's caret: open the live slot's tool list (`slot-tools`).
    ///
    /// The list is the one `Shift` shows and `Shift`+digit picks from; the caret is the
    /// pointer's way to the same choice. A caret-opened list belongs to the user, so
    /// releasing `Shift` never closes it (only the peek does that).
    pub(crate) fn open_slot_tools(&mut self, cx: &mut Context<Self>) {
        let slot = self.loadout.slot();
        if slot.tool_count() < 2 {
            return;
        }
        self.modify_peek = false;
        self.open_popover("slot-tools", cx);
    }

    /// `1`–`n` while the held-key list is open: arm that tool of the live slot.
    pub(crate) fn select_slot_tool_row(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if !self.popover_open("slot-tools") {
            return false;
        }
        let slot = self.loadout.slot();
        if index >= self.slot_tool_labels(slot).len() {
            return false;
        }
        // The pick spends the peek: a row is the same gesture as `Shift`+digit, and the
        // list must not reopen until the key is released and held again.
        self.modify_peek = false;
        self.close_popover(cx);
        self.activate_slot_tool(slot, index, cx);
        true
    }

    /// Pick tool `index` of the slot that owns the canvas (`Shift`+digit).
    ///
    /// The Add hand's tools are its pill's flyout, and the `Shift` peek owns their digits
    /// while it is open, so only the Modify hand reaches here. A digit past the slot's
    /// list is not ours, which lets it fall through to the plain slot keys.
    pub(crate) fn select_current_slot_tool(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if self.active_hand().is_add() {
            return false;
        }
        let slot = self.loadout.slot();
        if index >= self.slot_tool_labels(slot).len() {
            return false;
        }
        self.activate_slot_tool(slot, index, cx);
        true
    }

    /// Push the active topology filter to the viewport's picker.
    ///
    /// `Edge` makes clicks and hovers snap to the nearest drawn edge; the other scopes
    /// keep the raw primitive. Called wherever the filter changes (a slot's preset, the
    /// header, the Inspect switcher) and once when the viewport attaches.
    pub(in crate::shell) fn sync_pick_scope(&self, cx: &mut Context<Self>) {
        let Some(viewport) = self.viewport.clone() else {
            return;
        };
        let scope = self.loadout.filter().pick_scope();
        viewport.update(cx, |viewport, cx| {
            if viewport.set_pick_scope(scope) {
                cx.notify();
            }
        });
    }

    /// Override the topology filter from the header's `Select ▾`.
    ///
    /// Like a slot change, this is a context exit: a pending edit commits before the
    /// new scope changes what the handles target — and, like a slot change, it is
    /// **refused** while a move is pending, which the user must finish first.
    pub(crate) fn set_select_filter(&mut self, filter: SelectFilter, cx: &mut Context<Self>) {
        if self.loadout.filter() == filter {
            return;
        }
        // An armed creation tool owns what a click means until it ends. Its gate is the
        // selection-shaped half of that: changing the pick scope would change what the
        // tool is allowed to anchor on mid-session, so it is refused with the tool named.
        if let Some(gate) = self.armed_creation_gate() {
            let status = format!(
                "{} needs {} — finish it before changing the scope",
                self.armed_tool_label(),
                gate.requirement()
            );
            self.model.lock().unwrap().note_status(status.clone());
            self.console_line(status, cx);
            cx.notify();
            return;
        }
        if self.gate(Action::SwitchScope, cx) {
            return;
        }
        self.commit_pending_session(cx);
        self.loadout.set_filter(filter);
        self.sync_pick_scope(cx);
        self.rearm_selection(cx);
        let status = format!("select: {}", filter.label().to_lowercase());
        self.model.lock().unwrap().note_status(status.clone());
        self.console_line(status, cx);
        cx.notify();
    }

    /// Commit a dirty session before a context change (a slot or filter switch).
    fn commit_pending_session(&mut self, cx: &mut Context<Self>) {
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.is_dirty())
        {
            self.commit_session(cx);
        }
    }

    /// Show (or hide) the idle triad for the body under the pointer (U5).
    ///
    /// Hover-to-arm is a **preview**: it writes no selection and no session; it only
    /// materialises the Move hand's triad at the body's origin so a press on a handle
    /// can promote the body and start the drag in one gesture. A latched selection
    /// owns the handles instead, so this is a no-op whenever one exists.
    pub(in crate::shell) fn sync_hover_arm(&mut self, cx: &mut Context<Self>) {
        let Some(viewport) = self.viewport.clone() else {
            self.hover_arm = None;
            return;
        };
        let (target, over_gizmo) = {
            let viewport = viewport.read(cx);
            (
                viewport.hover_report().target.clone(),
                viewport.gizmo_hovered(),
            )
        };
        self.apply_hover_arm(target.as_ref(), over_gizmo, cx);
    }

    /// Apply a hover target to the preview state (U5).
    ///
    /// `sync_hover_arm` passes the viewport's report; a test can pass a target
    /// directly, which keeps the state machine testable without a scene pick.
    pub(in crate::shell) fn apply_hover_arm(
        &mut self,
        target: Option<&SelectionRef>,
        over_gizmo: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(viewport) = self.viewport.clone() else {
            self.hover_arm = None;
            return;
        };
        // A selection (or a session/tool/modal) owns the handles: the hover preview is
        // a zero-click convenience for an empty canvas. A preview captured before the
        // selection must dissolve without wiping the selection's own gizmo — the
        // readback worker polls the device, which can resolve the hover pick sooner
        // than the UI's own pass used to. With no selection the old clear is still
        // right: a tool/session owns the canvas and the preview must not linger.
        if !self.hover_arm_allowed() {
            if self.hover_arm.take().is_some() {
                let selection_empty = self.model.lock().unwrap().selection.is_empty();
                viewport.update(cx, |viewport, cx| {
                    viewport.set_gizmo_idle_scale(None);
                    if selection_empty {
                        viewport.set_gizmos(ferrocad_stage::GizmoSet::default());
                    }
                    cx.notify();
                });
            }
            return;
        }
        let next = match target {
            Some(reference) => Some(self.loadout.narrow(reference)),
            // The gizmo consumes the hover and the report is empty there: keep the
            // preview while the pointer travels from the body onto its handles, so
            // it does not dissolve just before the press.
            None if over_gizmo => self.hover_arm.clone(),
            None => None,
        }
        .filter(|reference| self.display.object_of(reference.object).is_some());
        let previous = self.hover_arm.clone();
        if next == previous {
            return;
        }

        let hosted = next
            .as_ref()
            .map(|reference| self.arm(reference, cx).1)
            .filter(|gizmos| !gizmos.is_empty());
        let idle = hosted.is_some();
        // Nothing to show and nothing was showing: do not notify, or a hover over a
        // body no control claims would loop the observer.
        if !idle && previous.is_none() {
            return;
        }
        self.hover_arm = next.filter(|_| idle);
        let gizmos = hosted.unwrap_or_default();
        viewport.update(cx, |viewport, cx| {
            viewport.set_gizmo_idle_scale(idle.then_some(HOVER_ARM_OPACITY));
            viewport.set_manipulators(Vec::new());
            viewport.set_gizmos(gizmos);
            cx.notify();
        });
    }

    /// Paint the Inspect hand's target on the stage.
    ///
    /// Slot 1's hands name their target with a manipulator; Inspect has none, so
    /// the stage's selection highlight is what shows a body, a face or an edge. The
    /// hovered pick is narrowed by `Select ▾` (a `Body` filter outlines the whole body,
    /// `Face`/`Edge` keep the sub-element) and the latched selection takes over when the
    /// pointer is away. This is the "what would a click select?" answer that the triad
    /// used to give implicitly on hover.
    pub(in crate::shell) fn sync_inspect_highlight(&mut self, cx: &mut Context<Self>) {
        let Some(viewport) = self.viewport.clone() else {
            return;
        };
        let targets = if self.loadout.slot().is_inspect()
            && self.session.is_none()
            && self.active_tool.is_none()
        {
            let hovered = viewport.read(cx).hover_report().target.clone();
            match hovered {
                Some(reference) => vec![self.loadout.narrow(&reference)],
                None => self.latched_selection_refs(),
            }
        } else {
            Vec::new()
        };
        viewport.update(cx, |viewport, cx| {
            if viewport.set_inspect_highlight(&targets) {
                cx.notify();
            }
        });
    }

    /// The selection as viewport references. The loadout filter was applied when the
    /// selection was reported, so a `Body` slot also highlights the whole body here.
    fn latched_selection_refs(&self) -> Vec<SelectionRef> {
        let model = self.model.lock().unwrap();
        model
            .selection
            .iter()
            .filter_map(|item| {
                let object = self.display.entity_of(&item.object)?;
                Some(SelectionRef {
                    object,
                    elements: item.elements.clone(),
                })
            })
            .collect()
    }

    /// Whether hover-to-arm may materialise a triad right now.
    ///
    /// Only the Move hand offers it, and only with nothing latched: a selection, a
    /// session, a tool, a modal, or an open wheel all own the pointer's meaning.
    pub(in crate::shell) fn hover_arm_allowed(&self) -> bool {
        self.loadout.slot().wants_gizmo()
            && self.session.is_none()
            && self.active_tool.is_none()
            && !self.modal_open()
            && self.wheel_target.is_none()
            && self.model.lock().unwrap().selection.is_empty()
    }

    /// Promote the hover preview's body to the selection when its handle is pressed
    /// (U5).
    ///
    /// The viewport queues `PreviewPhase::Begin` from a handle press. The hover
    /// preview is not a selection yet, so the press must make it one before the
    /// session opens: the commit reads the facade selection. The drag already owns the
    /// hosted gizmo, so this deliberately does **not** re-arm it; it only clears the
    /// idle dimming so the handles read as selected.
    pub(in crate::shell) fn promote_hover_target(&mut self, target: u32, cx: &mut Context<Self>) {
        let Some(reference) = self.hover_arm.clone() else {
            return;
        };
        if reference.object != target {
            return;
        }
        let Some(name) = self.display.object_of(target).map(str::to_string) else {
            return;
        };
        let item = SelectionItem::with_elements(name, reference.elements);
        self.replace_selection(vec![item], cx);
        self.model.lock().unwrap().gizmo_armed = true;
        if let Some(viewport) = self.viewport.clone() {
            viewport.update(cx, |viewport, cx| {
                if viewport.set_gizmo_idle_scale(None) {
                    cx.notify();
                }
            });
        }
    }
}
