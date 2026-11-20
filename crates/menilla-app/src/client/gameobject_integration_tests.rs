//! Installed MPQ / stock FrameXML, canonical received GO records and actual host commands.
//! Explicit source pick harness; no GPU ray, OS injection, real account or server.
use super::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::binding,
    *,
};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use benilla_ui::script::{ClickCall, ClickMode, ScriptCall};
use menilla_session::ClientCommand;
const ENTRY: u32 = 9_500_001;
const GO: u64 =
    ((benilla_protocol::guid::HIGH_GAMEOBJECT as u64) << 48) | ((ENTRY as u64) << 24) | 1;
fn create() -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: GO,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [0.5, 0., 0.],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x21),
            (3, ENTRY),
            (9, 0),
            (14, 1),
            (20, 0),
            (21, 3),
            (22, 1),
        ])
        .into_created(ObjectType::GameObject),
    }
}
fn template() -> SessionEvent {
    SessionEvent::GameObjectInfo {
        entry: ENTRY,
        type_id: 3,
        display_id: 0,
        name: "P8 fixture chest".into(),
        data: [0; 24],
    }
}
fn click(s: &mut NativeSession, now: f32) {
    let ui = s.world_ui.as_mut().unwrap();
    let catalogs = ui.host.catalogs.clone();
    ui.host.seat_click_context(selection_click::ClickContext {
        now,
        frame_travel: Some([0.; 2]),
        ..Default::default()
    });
    let mut picker = |shared: &SharedState, _| {
        let object = shared.objects.object(GO)?;
        Some(selection_click::ClickPick {
            object: Some(GO),
            object_ref: Some(selection::ObjectRef::of(GO, object)),
            object_cursor: gameobjects::cursor(shared, &catalogs, GO),
            object_distance: 0.5,
            ..Default::default()
        })
    };
    ui.script.host_out(|script| {
        assert!(ui.host.click_call(
            script,
            &ScriptCall::WorldClick(ClickCall::Arm(ClickMode::Action)),
            Some(&mut picker)
        ));
        assert!(ui.host.click_call(
            script,
            &ScriptCall::WorldClick(ClickCall::Release),
            Some(&mut picker)
        ));
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}
fn loot(guid: u64, loot_type: u8) -> SessionEvent {
    SessionEvent::LootResponse {
        guid,
        loot_type,
        gold: 15,
        items: vec![],
    }
}

struct ClickMoveFloor {
    controller: std::rc::Rc<std::cell::RefCell<control::SelfController>>,
    world: world::motion::BodyMotionWorld,
    now: Duration,
}
impl WorldHost for ClickMoveFloor {
    fn control_frame(
        &mut self,
        objects: &mut menilla_session::world::ObjectWorld,
        commands: &crossbeam_channel::Sender<ClientCommand>,
        far_sight: bool,
    ) -> control::ControlOutput {
        let (x, y) = benilla_formats::world_to_tile(0., 0.);
        self.controller.borrow_mut().frame(
            objects,
            Some(&self.world),
            commands,
            control::ControlClock {
                now_secs: self.now.as_secs_f32(),
                delta: Duration::from_millis(16),
            },
            Default::default(),
            far_sight,
            Some(control::WorldLoadFacts {
                focus_tile: Some((x as i32, y as i32)),
                focus_resident: true,
                presentable: true,
                counters: [1, 1, 0, 0, 0, 0],
            }),
        )
    }
}
impl ClickMoveFloor {
    fn advance(&mut self, session: &mut NativeSession, frames: usize) {
        for _ in 0..frames {
            self.now += Duration::from_millis(16);
            let frame = session.pump_with_world_host(self.now, 0.016, self).unwrap();
            assert!(frame.errors.is_empty(), "{:?}", frame.errors);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); source pick harness and swept floor"]
fn installed_go_click_to_move_arrives_and_manual_press_cancels_the_pending_use() {
    let (mut s, h, t) = setup();
    let mut floor = ClickMoveFloor {
        controller: s.controller(),
        world: world::motion::BodyMotionWorld::test_geometry(
            menilla_movement::BodyGeometry::flat_floor(64.),
        ),
        now: t,
    };
    lua::<()>(&mut s, "SetCVar('AutoInteract', '1')");
    let mut chest = create();
    if let SessionEvent::ObjectCreate { position, .. } = &mut chest {
        *position = [20., 0., 0.];
    }
    send(&h, chest);
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(&h, template());
    floor.advance(&mut s, 3);
    assert_eq!(s.cvar("AutoInteract").as_deref(), Some("1"));
    h.commands.try_iter().for_each(drop);
    let at = |s: &NativeSession| {
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .pose()
            .unwrap()
            .position[0]
    };
    click(&mut s, floor.now.as_secs_f32());
    floor.advance(&mut s, 5);
    assert!(at(&s) > 0.);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::GameObjUse { guid: GO })));
    binding(&mut s, "TurnLeftStart()");
    binding(&mut s, "TurnLeftStop()");
    let cancelled_at = at(&s);
    floor.advance(&mut s, 145);
    assert!((at(&s) - cancelled_at).abs() < 0.05);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::GameObjUse { guid: GO })));

    click(&mut s, floor.now.as_secs_f32());
    floor.advance(&mut s, 185);
    assert!(at(&s) > 13.);
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(c, ClientCommand::GameObjUse { guid: GO }))
            .count(),
        1,
        "{commands:?}",
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::Loot { guid: GO })));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and swept floor"]
fn installed_follow_signals_before_lua_continues_and_stops_at_manual_input() {
    let (mut s, h, t) = setup();
    let mut floor = ClickMoveFloor {
        controller: s.controller(),
        world: world::motion::BodyMotionWorld::test_geometry(
            menilla_movement::BodyGeometry::flat_floor(64.),
        ),
        now: t,
    };
    let peer = 0x43;
    let faction = s
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: peer,
            kind: EntityKind::Player,
            display_id: None,
            position: [12., 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 0x19),
                (22, 100),
                (28, 100),
                (35, faction),
                (36, 0x0801),
                (46, 0x0800_0008),
            ])
            .into_created(ObjectType::Player),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::PlayerName {
            guid: peer,
            name: "Nativelead".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    floor.advance(&mut s, 3);
    lua::<()>(
        &mut s,
        r#"
        FollowTrace = ''
        local f = CreateFrame('Frame')
        f:RegisterEvent('AUTOFOLLOW_BEGIN')
        f:RegisterEvent('AUTOFOLLOW_END')
        f:SetScript('OnEvent', function()
            FollowTrace = FollowTrace .. event .. ':' .. (arg1 or '') .. ' '
        end)
        FollowByName('Nativelead', 1)
        assert(FollowTrace == 'AUTOFOLLOW_BEGIN:Nativelead ', 'exact follow trace: ' .. FollowTrace)
        FollowByName('Nativele')
        assert(FollowTrace == 'AUTOFOLLOW_BEGIN:Nativelead AUTOFOLLOW_END: AUTOFOLLOW_BEGIN:Nativelead ', 'replacement trace: ' .. FollowTrace)
    "#,
    );
    floor.advance(&mut s, 6);
    let at = s
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .pose()
        .unwrap()
        .position[0];
    assert!(at > 0.);
    binding(&mut s, "TurnLeftStart(); assert(FollowTrace == 'AUTOFOLLOW_BEGIN:Nativelead AUTOFOLLOW_END: AUTOFOLLOW_BEGIN:Nativelead AUTOFOLLOW_END: '); TurnLeftStop()");
    floor.advance(&mut s, 20);
    let after = s
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .pose()
        .unwrap()
        .position[0];
    assert!((at - after).abs() < 0.05);
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); source pick harness, no GPU/OS/account/server"]
fn installed_go_create_query_then_right_use_waits_for_real_loot_response() {
    let (mut s, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    send(&h, create());
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(
                c,
                ClientCommand::GameObjectQuery {
                    entry: ENTRY,
                    guid: GO
                }
            ))
            .count(),
        1,
        "{commands:?}"
    );
    send(&h, template());
    pump(&mut s, &mut t);
    assert_eq!(
        s.shared.borrow().gameobjects.name(ENTRY),
        Some("P8 fixture chest")
    );
    let allocation = s.shared.borrow().objects.object(GO).unwrap().allocation;
    h.commands.try_iter().for_each(drop);
    click(&mut s, t.as_secs_f32());
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::GameObjUse { guid: GO })),
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, ClientCommand::Loot { guid: GO })),
        "GO uses its original type handler, never corpse Loot"
    );
    assert_eq!(
        s.shared.borrow().objects.object(GO).unwrap().allocation,
        allocation
    );
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(GO)
            .unwrap()
            .fields
            .gameobject_state(),
        Some(1)
    );
    assert_eq!(s.shared.borrow().loot_latch.0, None);
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 0);
    // VMaNGOS GO use supplies type2 at a cold latch; the accepted packet owns the window.
    send(&h, loot(GO, 2));
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 1);
    assert_eq!(s.shared.borrow().loot_latch.0, Some(GO));
    binding(&mut s, "CloseLoot()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::LootRelease { guid: GO })));
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 0);
}
#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); source cast, no GPU/OS/account/server"]
fn installed_opening_binds_object_and_server_go_arms_chest_before_response() {
    let (mut s, h, mut t) = setup();
    let opening = s
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(3365)
        .expect("real Opening Spell.dbc row");
    assert!(opening.open_lock.is_some());
    send(&h, SessionEvent::SpellLearned { spell_id: 3365 });
    send(&h, create());
    send(&h, template());
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let allocation = s.shared.borrow().objects.object(GO).unwrap().allocation;
    h.commands.try_iter().for_each(drop);
    {
        let ui = s.world_ui.as_mut().unwrap();
        ui.script
            .host_out(|script| ui.host.gameobject_cast_here(script, 3365, GO, true));
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(
                c,
                ClientCommand::CastSpellGameObject {
                    spell_id: 3365,
                    go_guid: GO
                }
            ))
            .count(),
        1,
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 3365, .. })),
        "caller-bound object must not be encoded as Unit"
    );
    assert!(!s.shared.borrow().spell_state.targeting.active());
    assert_eq!(s.shared.borrow().loot_latch.0, None);
    send(
        &h,
        SessionEvent::SpellGo {
            caster: ME,
            spell_id: 3365,
            cast_flags: 0,
            hits: vec![],
            misses: vec![],
            target: None,
            go_target: Some(GO),
            target_mask: 0x800,
            source: None,
            dest: None,
            ammo_display_id: None,
            item_caster: None,
            unit_caster: ME,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().loot_latch.0, Some(GO));
    assert!(s.actor_combat_frame(ME).is_some_and(|f| f.looting));
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(GO)
            .unwrap()
            .fields
            .gameobject_state(),
        Some(1),
        "no optimistic descriptor mutation"
    );
    assert_eq!(
        s.shared.borrow().objects.object(GO).unwrap().allocation,
        allocation
    );
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 0);
    send(&h, loot(GO, 1));
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return GetNumLootItems()"), 1);
    binding(&mut s, "CloseLoot()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::LootRelease { guid: GO })));
    assert_eq!(s.shared.borrow().loot_latch.0, None);
    assert!(!s.actor_combat_frame(ME).is_some_and(|f| f.looting));
}
