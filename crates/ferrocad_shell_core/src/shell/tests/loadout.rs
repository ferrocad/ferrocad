//! Shell tests: the U4 tool loadout (slots, the `Select ▾` filter, and the bar).
//!
//! The slot decides which control may arm and the filter decides the scope the tree,
//! the facade and the arm seam see. These tests drive the shell, not the GPU: the
//! `arm` seam is exercised in `viewport.rs` where a viewport and a claiming
//! manipulator are available.

use super::*;

/// Slot 1 hosts both handle sets, so its bar label names the one the user will get.
/// Slot 3 hosts both dress-ups, so its label names the one it currently arms.
#[test]
fn slot_labels_name_the_hand_they_equip() {
    let fillet = DressUpKind::Fillet;
    assert_eq!(Slot::Move.label_for(GizmoMode::Translate, fillet), "Move");
    assert_eq!(Slot::Move.label_for(GizmoMode::Rotate, fillet), "Rotate");
    assert_eq!(Slot::Move.label_for(GizmoMode::Universal, fillet), "Move");
    assert_eq!(
        Slot::PushPull.label_for(GizmoMode::Rotate, fillet),
        "Push/Pull"
    );
    assert_eq!(Slot::Fillet.label_for(GizmoMode::Rotate, fillet), "Fillet");
    assert_eq!(
        Slot::Fillet.label_for(GizmoMode::Rotate, DressUpKind::Chamfer),
        "Chamfer",
        "Slot 3 names the dress-up it arms"
    );
    assert_eq!(Slot::Inspect.label_for(GizmoMode::Rotate, fillet), "Inspect");
    assert_eq!(
        Slot::Inspect.status_label(GizmoMode::Rotate, fillet),
        "inspect",
        "the status line uses the lower-case inspect"
    );
    assert_eq!(
        Slot::ALL,
        [Slot::Move, Slot::PushPull, Slot::Fillet, Slot::Inspect],
        "Inspect is the last pill"
    );
    assert_eq!(
        Slot::ALL.map(Slot::key),
        ["1", "2", "3", "4"],
        "the Modify hand's digits, in bar order"
    );
    assert_eq!(
        CREATION_KEYS,
        ["5", "6", "7", "8", "9"],
        "the Add hand's pills continue past the Modify hand's slots: one digit space, \
         so a press can never mean two things"
    );
}

/// One hand owns the canvas.
///
/// Taking the Modify hand back stands an **unbegun** creation tool down (the switch is
/// free — nothing has been placed), refuses one that has **begun** with its finish pair
/// named, and the Move row cannot be up beside a tool however the command was reached.
#[gpui::test]
fn the_two_hands_never_own_the_canvas_at_once(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let model = boot_shell(cx);
    let window = cx.update(|cx| {
        let model = model.clone();
        cx.open_window(Default::default(), move |_window, cx| {
            cx.new(|cx| Shell::from_model(model.clone(), cx))
        })
        .unwrap()
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let shell: Entity<Shell> = window.root(&mut cx).unwrap();
    cx.update(|_window, cx| {
        shell.update(cx, |shell, _| {
            shell.set_contributions(Contributions::new().with_tool("test_polyline", || {
                Box::new(ferrocad_stage::PolylineTool::new()) as Box<dyn ferrocad_stage::Tool>
            }));
        });
    });

    // At rest the Modify hand owns the canvas.
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.active_hand()),
        Hand::Modify
    );

    // Arming a creation tool gives the canvas to the Add hand, and the Modify hand's
    // surface cannot open beside it — not even by asking directly.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| {
            shell.start_tool("test_polyline", cx);
            shell.open_move_hud(cx);
        });
    });
    assert_eq!(shell.read_with(&cx, |shell, _| shell.active_hand()), Hand::Add);
    assert!(
        shell.read_with(&cx, |shell, _| shell.move_hud.is_none()),
        "the Move row is the Modify hand's: it cannot be up in the Add hand"
    );

    // Nothing placed: the switch is free, so the press ends the tool and hands the canvas
    // back — no transaction exists to lose.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.activate_loadout_slot(Slot::Move, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.active_hand()),
        Hand::Modify,
        "an unbegun tool yields the canvas"
    );
    assert!(shell.read_with(&cx, |shell, _| shell.active_tool.is_none()));

    // A tool that has begun owns uncommitted geometry: the switch is refused and says why.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.start_tool("test_polyline", cx));
    });
    model.lock().unwrap().tool = Some(ToolStatus::new(
        "test_polyline",
        "Polyline",
        1,
        "click the next point",
    ));
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.activate_loadout_slot(Slot::PushPull, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.active_hand()),
        Hand::Add,
        "a begun tool keeps the canvas"
    );
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move,
        "and the hand it refused to leave"
    );
    let status = model.lock().unwrap().status.clone();
    assert!(
        status.contains("Polyline") && status.contains("switch tools"),
        "the refusal names the tool and the rule: {status}"
    );
}

/// Select `reference` the way a click does, so the shell re-applies the loadout filter
/// and re-arms.
fn click(cx: &mut VisualTestContext, shell: &Entity<Shell>, reference: SelectionRef) {
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| {
            shell.on_selection(
                &SelectionEvent::Picked {
                    reference,
                    anchor: None,
                    click_count: 1,
                },
                cx,
            )
        })
    });
}

/// The primary selection item (the shell's reported scope).
fn selection(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<SelectionItem> {
    shell.read_with(cx, |shell, _| shell.model.lock().unwrap().selection.clone())
}

/// A face click in Slot 1 is a **body** click: the loadout's default filter strips the
/// sub-element from the reported selection, so the triad has a whole object to move.
#[gpui::test]
fn a_face_click_selects_the_body_in_the_move_slot(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);

    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout),
        Loadout::default(),
        "the app starts in Slot 1 with its Body filter"
    );

    click(&mut cx, &shell, SelectionRef::element(7, "Face1"));
    assert_eq!(
        selection(&shell, &cx),
        vec![SelectionItem::new("Params")],
        "Select: Body reports the whole body, never Face1"
    );
}

/// Slot 2 is the face hand: the same click keeps `Face1`. The header's `Select ▾` can
/// override the slot's filter independently, and the store shows the override.
#[gpui::test]
fn the_slot_sets_the_filter_and_select_overrides_it(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);

    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_loadout_slot(Slot::PushPull, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Face
    );
    click(&mut cx, &shell, SelectionRef::element(7, "Face1"));
    assert_eq!(
        selection(&shell, &cx),
        vec![SelectionItem::with_elements("Params", vec!["Face1".into()])],
        "Slot 2 keeps the face it will extrude"
    );

    // A slot change resets the filter to the slot's default...
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_loadout_slot(Slot::Move, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Body
    );
    assert!(!shell.read_with(&cx, |shell, _| shell.loadout.overridden()));

    // ...and `Select ▾` overrides it without leaving the Move hand.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.run_command("select:face", cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| (shell.loadout.slot(), shell.loadout.filter())),
        (Slot::Move, SelectFilter::Face),
        "the override changes the filter, not the hand"
    );
    assert!(shell.read_with(&cx, |shell, _| shell.loadout.overridden()));
    click(&mut cx, &shell, SelectionRef::element(7, "Face1"));
    assert_eq!(
        selection(&shell, &cx),
        vec![SelectionItem::with_elements("Params", vec!["Face1".into()])],
        "the override survives and keeps the face"
    );

    // Selecting `Auto` is the pre-loadout behaviour, and the exact spelling is case
    // insensitive so a script or a console line can use it.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.run_command("select:auto", cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Auto
    );
}

/// The wheel's verbs equip a hand like the slots do: `Rotate` and `Move` both land in
/// Slot 1 (the triad), and `Move` keeps forcing the arrows.
#[gpui::test]
fn the_wheel_verbs_equip_the_move_slot(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);

    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.set_loadout_slot(Slot::Fillet, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Fillet
    );

    cx.update(|_window, cx| shell.update(cx, |shell, cx| shell.run_command("App_Rotate", cx)));
    assert_eq!(
        shell.read_with(&cx, |shell, _| (shell.loadout.slot(), shell.gizmo_mode)),
        (Slot::Move, GizmoMode::Rotate),
        "Rotate equips the body hand in its ring mode"
    );

    cx.update(|_window, cx| shell.update(cx, |shell, cx| shell.run_command("App_Move", cx)));
    assert_eq!(
        shell.read_with(&cx, |shell, _| (shell.loadout.slot(), shell.gizmo_mode)),
        (Slot::Move, GizmoMode::Translate),
        "Move equips the body hand and its arrows"
    );
    cx.update(|_window, cx| shell.update(cx, |shell, cx| shell.cancel_dialog(cx)));
}

/// Slot 3 hosts **both** dress-ups: the first press equips the fillet, a second press on
/// an equipped Slot 3 toggles it to the chamfer and back. The filter and the rest of the
/// bar are untouched, and the label, the status line and the glyph follow.
#[gpui::test]
fn slot_three_toggles_between_fillet_and_chamfer(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);

    // Entering Slot 3 from another hand equips the fillet: a switch away and back is not
    // a toggle, it is the dress-up the slot was left on.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.activate_loadout_slot(Slot::Fillet, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| (shell.loadout.slot(), shell.loadout.dress_up())),
        (Slot::Fillet, DressUpKind::Fillet)
    );
    draw(&mut cx);
    assert!(cx.debug_bounds("loadout-3").is_some());

    // `3` again is the toggle.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.activate_loadout_slot(Slot::Fillet, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.dress_up()),
        DressUpKind::Chamfer,
        "the second press is the chamfer"
    );
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Fillet,
        "the slot never moves"
    );
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Edge,
        "and neither does the filter"
    );
    assert!(
        shell.read_with(&cx, |shell, _| shell.model.lock().unwrap().status.clone())
            .contains("Chamfer"),
        "the status line names the dress-up"
    );
    draw(&mut cx);
    assert!(
        cx.debug_bounds("loadout-3-icon").is_some(),
        "the pill swaps its glyph"
    );

    // And back, so a repeated press is a cycle rather than a one-way switch.
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| shell.activate_loadout_slot(Slot::Fillet, cx));
    });
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.dress_up()),
        DressUpKind::Fillet
    );
}

/// The bar is the discoverable, clickable view of the same store: one pill per slot,
/// and a click equips it exactly as its key does.
#[gpui::test]
fn the_loadout_bar_renders_and_equips_a_slot(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);

    assert!(
        cx.debug_bounds("loadout-bar").is_some(),
        "the bar is drawn over the canvas"
    );
    for (key, selector) in [
        ("1", "loadout-1"),
        ("2", "loadout-2"),
        ("3", "loadout-3"),
        ("4", "loadout-4"),
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "slot {key} has a pill");
    }
    // Each pill carries the glyph of the hand it equips.
    for selector in [
        "loadout-1-icon",
        "loadout-2-icon",
        "loadout-3-icon",
        "loadout-4-icon",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} is painted");
    }

    click_at(&mut cx, "loadout-2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::PushPull,
        "a click equips the same slot as `2`"
    );
    // The pointer pill shares the same handler; its own key path is covered by
    // `the_move_and_inspect_slots_are_separate_hands`. Do not click the last pill here:
    // a test-run command registry can widen the centred action dock over it, while the
    // base app's dock stays clear of the bar.
    draw(&mut cx);
    cx.run_until_parked();
    click_at(&mut cx, "loadout-1");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move
    );
}

/// A repeated digit walks the slot's tools and `Shift`+digit picks one by position; the
/// bar names only the tool the slot holds, like every other slot.
#[gpui::test]
fn a_repeated_digit_walks_the_slot_and_shift_picks_one(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);
    let mode = |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.gizmo_mode);

    // The bar names one tool (there is nothing to see through `debug_bounds`, so the
    // text is covered by `slot_labels_name_the_hand_they_equip`); the pill's caret
    // opens the pair.
    assert!(
        cx.debug_bounds("loadout-1-caret").is_some(),
        "the live slot carries its dropdown"
    );

    // `1` steps forward through the list and wraps.
    assert_eq!(mode(&cx), GizmoMode::Translate);
    press_root(&mut cx, &shell, "1");
    assert_eq!(mode(&cx), GizmoMode::Rotate);
    press_root(&mut cx, &shell, "1");
    assert_eq!(mode(&cx), GizmoMode::Translate, "the slot's list wraps");

    // `Shift`+digit picks the tool of the **live slot** instead of stepping it.
    press_root(&mut cx, &shell, "shift-2");
    assert_eq!(mode(&cx), GizmoMode::Rotate, "Shift+2 is the second tool");
    press_root(&mut cx, &shell, "shift-1");
    assert_eq!(mode(&cx), GizmoMode::Translate, "Shift+1 is the first");
    // The Linux backend sends `Shift`+`1` as `!` and clears the modifier, so the symbol
    // is the same press as the base digit. This is the shape the real window sees.
    press_root(&mut cx, &shell, "!");
    assert_eq!(mode(&cx), GizmoMode::Translate, "`!` is shifted 1");
    press_root(&mut cx, &shell, "@");
    assert_eq!(mode(&cx), GizmoMode::Rotate, "`@` is shifted 2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move,
        "picking inside the slot never changes the slot"
    );

    // A one-tool slot has no second entry, so the shifted digit falls through to the
    // plain key and re-affirms the slot rather than doing nothing.
    press_root(&mut cx, &shell, "2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::PushPull
    );
    press_root(&mut cx, &shell, "shift-2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::PushPull,
        "Shift+2 on a one-tool slot is still slot 2"
    );
}

/// Holding `Shift` shows the live slot's tools, and a digit picks one from the list;
/// `Shift`+digit is the same pick without opening it first.
#[gpui::test]
fn shift_shows_the_slots_tools_and_a_digit_picks_one(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);

    cx.simulate_modifiers_change(gpui::Modifiers {
        shift: true,
        ..Default::default()
    });
    draw(&mut cx);
    assert!(
        cx.debug_bounds("slot-tools-popover").is_some(),
        "the held key shows the slot's list"
    );
    assert!(
        cx.debug_bounds("slot-tools-row-slot-tool-0").is_some(),
        "the translated tool is listed"
    );
    assert!(
        cx.debug_bounds("slot-tools-row-slot-tool-1").is_some(),
        "and its rotate sibling"
    );

    // A digit picks the second tool and gives the list back.
    press_root(&mut cx, &shell, "2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.gizmo_mode),
        GizmoMode::Rotate,
        "the row's key arms the tool"
    );
    assert!(
        cx.debug_bounds("slot-tools-popover").is_none(),
        "the list closes on the pick"
    );

    // The pick spent the peek: letting go and holding it again shows the list once
    // more, and letting go closes it.
    cx.simulate_modifiers_change(gpui::Modifiers::default());
    draw(&mut cx);
    assert!(cx.debug_bounds("slot-tools-popover").is_none());
    cx.simulate_modifiers_change(gpui::Modifiers {
        shift: true,
        ..Default::default()
    });
    draw(&mut cx);
    assert!(cx.debug_bounds("slot-tools-popover").is_some());
    cx.simulate_modifiers_change(gpui::Modifiers::default());
    draw(&mut cx);
    assert!(
        cx.debug_bounds("slot-tools-popover").is_none(),
        "letting go closes what the peek opened"
    );
}

/// Inspect is a **three-tool slot**: `4` steps `Inspect Body → Face → Edge`, and
/// `Shift`+`1`/`2`/`3` picks one directly. The form names the current target.
#[gpui::test]
fn inspect_steps_its_three_scopes_and_shows_the_target(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);
    let filter = |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.loadout.filter());

    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Body, "entering Inspect starts on Body");
    assert!(
        cx.debug_bounds("inspect-target").is_some(),
        "the form names the selected object"
    );

    // A repeated digit walks the three tools and wraps.
    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Face);
    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Edge);
    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Body, "the scopes wrap");

    // `Shift`+digit picks one without stepping.
    press_root(&mut cx, &shell, "shift-3");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Edge, "Shift+3 is the third scope");
    press_root(&mut cx, &shell, "shift-1");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Body, "Shift+1 is the first");
    // The platform's shifted symbols address the same three.
    press_root(&mut cx, &shell, "@");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Face, "`@` is shifted 2");

    // The slot's dropdown lists the three and marks the live one.
    press_root(&mut cx, &shell, "1");
    draw(&mut cx);
    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert!(
        cx.debug_bounds("loadout-4-caret").is_some(),
        "the live Inspect pill carries its dropdown"
    );
    click_at(&mut cx, "loadout-4-caret");
    draw(&mut cx);
    assert!(
        cx.debug_bounds("slot-tools-row-slot-tool-2").is_some(),
        "the list offers all three scopes"
    );
    click_at(&mut cx, "slot-tools-row-slot-tool-2");
    draw(&mut cx);
    assert_eq!(filter(&cx), SelectFilter::Edge, "the row arms its scope");
    assert!(cx.debug_bounds("slot-tools-popover").is_none());
}

/// Inspect docks a Body/Face/Edge scope switcher above the loadout bar. It is a second
/// view of the same `Select ▾` store, and it leaves with the hand.
#[gpui::test]
fn inspect_offers_a_scope_switcher(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);
    assert!(
        cx.debug_bounds("inspect-bar").is_none(),
        "Move has no scope switcher"
    );

    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    assert!(
        cx.debug_bounds("inspect-bar").is_some(),
        "Inspect docks its switcher above the bar"
    );
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Body,
        "Inspect starts on Body"
    );

    click_at(&mut cx, "inspect-face");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Face,
        "the pill writes the same store as Select ▾"
    );

    draw(&mut cx);
    cx.run_until_parked();
    click_at(&mut cx, "inspect-edge");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.filter()),
        SelectFilter::Edge
    );

    press_root(&mut cx, &shell, "1");
    draw(&mut cx);
    assert!(
        cx.debug_bounds("inspect-bar").is_none(),
        "the switcher belongs to Inspect"
    );
}

/// A pending move is explicit state, so a slot change is **refused** while it is
/// unfinished: the drag is neither committed nor dropped and no undo entry appears.
/// Finishing it with `Enter` releases the lock and `2` then equips the face hand.
#[gpui::test]
fn switching_the_slot_waits_for_a_pending_move(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    give_params_a_placement();

    let preview = |phase, x: f64| TransformPreview {
        target_id: 7,
        phase,
        total_transform: ferrocad_types::Matrix4::translation(x, 0.0, 0.0),
        value: GizmoValue::Linear { axis: GizmoAxis::X, raw: 0.0, applied: 0.0 },
        ring: None,
    };
    cx.update(|_window, cx| {
        shell.update(cx, |shell, cx| {
            shell.on_transform_preview(&preview(PreviewPhase::Begin, 0.0), cx);
            shell.on_transform_preview(&preview(PreviewPhase::Update, 5.0), cx);
            shell.on_transform_preview(&preview(PreviewPhase::End, 5.0), cx);
        });
    });
    assert!(
        shell.read_with(&cx, |shell, _| shell
            .session
            .as_ref()
            .is_some_and(|session| session.is_dirty())),
        "the release left a pending move"
    );

    let before = undo_count();
    // `2` is the slot key, not a digit typed into the Move HUD, even though a gizmo is
    // armed: the loadout claims 0–3. With a move pending it is refused.
    press_root(&mut cx, &shell, "2");

    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move,
        "the hand does not change under a pending move"
    );
    assert!(
        shell.read_with(&cx, |shell, _| shell
            .session
            .as_ref()
            .is_some_and(|session| session.is_dirty())),
        "the pending move is neither committed nor dropped"
    );
    assert_eq!(undo_count(), before, "nothing was written");
    assert!(
        shell
            .read_with(&cx, |shell, _| shell.model.lock().unwrap().status.clone())
            .contains("move pending"),
        "the status says why the key did nothing"
    );

    // The dimmed bar is inert too: a click cannot change the hand either.
    click_at(&mut cx, "loadout-2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move,
        "the bar does not equip a hand under a pending move"
    );

    // `Enter` spends the move; the lock lifts and `2` goes through.
    press_root(&mut cx, &shell, "enter");
    assert_eq!(undo_count(), before + 1, "the move committed once");
    press_root(&mut cx, &shell, "2");
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::PushPull,
        "with the move finished the key equips the face hand"
    );
}

/// `1` toggles Slot 1's two hands; `0` is Inspect, a separate slot that keeps the
/// selection but hosts no handles or form.
#[gpui::test]
fn the_move_and_inspect_slots_are_separate_hands(cx: &mut TestAppContext) {
    let _guard = crate::PYTHON_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cx, shell, _model) = armed_window(cx);
    draw(&mut cx);
    let mode = |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.gizmo_mode);
    assert_eq!(mode(&cx), GizmoMode::Translate);
    assert!(
        shell.read_with(&cx, |shell, _| shell.move_hud.is_some()),
        "the armed hand shows its form"
    );

    // 1 → Rotate: the same slot, now hosting rings.
    press_root(&mut cx, &shell, "1");
    draw(&mut cx);
    let (slot, open, armed, status) = shell.read_with(&cx, |shell, _| {
        let model = shell.model.lock().unwrap();
        (
            shell.loadout.slot(),
            shell.move_hud.is_some(),
            model.gizmo_armed,
            model.status.clone(),
        )
    });
    assert_eq!(slot, Slot::Move, "Slot 1 stays equipped");
    assert_eq!(mode(&cx), GizmoMode::Rotate, "the press swaps to Rotate");
    assert!(open, "the rotate form is the same docked row");
    assert!(armed, "the rings are hosted");
    assert_eq!(status, "tool: Rotate", "the status names the hand");

    // 1 → Move: the same key toggles back instead of cycling into idle.
    press_root(&mut cx, &shell, "1");
    draw(&mut cx);
    assert_eq!(mode(&cx), GizmoMode::Translate);
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.model.lock().unwrap().status.clone()),
        "tool: Move"
    );

    // 4 → Inspect: its own slot. The selection stays, the handles and form leave.
    press_root(&mut cx, &shell, "4");
    draw(&mut cx);
    let (slot, open, armed, selection, status) = shell.read_with(&cx, |shell, _| {
        let model = shell.model.lock().unwrap();
        (
            shell.loadout.slot(),
            shell.move_hud.is_some(),
            model.gizmo_armed,
            model.selection.len(),
            model.status.clone(),
        )
    });
    assert_eq!(slot, Slot::Inspect, "4 equips Inspect, not a paused Move");
    assert!(!open, "Inspect hides the form");
    assert!(!armed, "Inspect hosts no handles");
    assert_eq!(selection, 1, "the selection is kept for inspection");
    assert_eq!(status, "tool: inspect", "Inspect names its own state");
    assert!(cx.debug_bounds("move-hud").is_none());

    // 1 → Move: entering Slot 1 from the pointer starts at the arrows.
    press_root(&mut cx, &shell, "1");
    draw(&mut cx);
    assert_eq!(mode(&cx), GizmoMode::Translate);
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.loadout.slot()),
        Slot::Move
    );
    assert!(
        shell.read_with(&cx, |shell, _| shell.move_hud.is_some()),
        "Move brings the row back"
    );
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.model.lock().unwrap().status.clone()),
        "tool: Move"
    );
}
