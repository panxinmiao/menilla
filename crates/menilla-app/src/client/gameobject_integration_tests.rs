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
