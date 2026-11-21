use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    selection::ObjectRef,
    selection_click::{ClickContext, ClickPick},
};
use benilla_protocol::{
    messages::{GroupMemberEntry, ObjectType},
    EntityKind, ObjectFields,
};
use benilla_ui::script::{ClickCall, ClickMode, ScriptCall};

#[test]
#[ignore = "requires installed MPQs; stock Map frames and MemoryNet"]
fn installed_native_minimap_pings_follow_packet_order_and_reload() {
    let (mut session, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    let member = 0x63;
    lua::<()>(
        &mut session,
        r#"
        NativePings = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('MINIMAP_PING')
        f:SetScript('OnEvent', function() table.insert(NativePings, arg1) end)
        Minimap:PingLocation(0, 0)
    "#,
    );
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return NativePings"),
        ["player"]
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MinimapPing { .. })));

    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            members: vec![GroupMemberEntry {
                name: "Minimappeer".into(),
                guid: member,
                status: 1,
                flags: 0,
            }],
            leader: ME,
            loot: None,
        },
    );
    send(
        &h,
        SessionEvent::MinimapPing {
            guid: member,
            x: 18.,
            y: 24.,
        },
    );
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return NativePings"),
        ["player", "party1"]
    );
    let first = lua::<(f64, f64)>(&mut session, "return Minimap:GetPingPosition()");
    assert_ne!(first, (0., 0.));
    lua::<()>(&mut session, "ReloadUI()");
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<(f64, f64)>(&mut session, "return Minimap:GetPingPosition()"),
        first
    );
    lua::<()>(&mut session, "Minimap:PingLocation(0, 0)");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MinimapPing { x: 0., y: 0. })));
}

#[test]
#[ignore = "requires installed MPQs; uses the original POI icon path and packet seam"]
fn installed_native_guard_directions_replace_and_expire_on_arrival() {
    let (mut session, h, mut t) = setup();
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, 12)),
            states: vec![],
        },
    );
    let send_poi = |x| {
        send(
            &h,
            SessionEvent::GossipPoi(GossipPoi {
                pos: [x, 0.],
                icon: 6,
                flags: 99,
                data: 0,
                name: "Guard direction".into(),
            }),
        )
    };
    send_poi(20.);
    pump(&mut session, &mut t);
    session.minimap_guide_frame([0.; 3], [0.; 3]);
    let ui = session.world_ui.as_ref().unwrap();
    assert!(matches!(ui.map_markers.as_slice(), [(_, 6, _)]));
    send_poi(200.);
    pump(&mut session, &mut t);
    session.minimap_guide_frame([0.; 3], [0.; 3]);
    assert!(session.world_ui.as_ref().unwrap().map_markers.is_empty());
    assert!(session.shared.borrow().minimap.rim_active);

    assert!(session.shared.borrow_mut().objects.relocate(
        ME,
        menilla_session::world::motion::ObjectPose {
            position: [195., 0., 0.],
            orientation: 0.,
            pitch: 0.,
            bank: 0.,
        },
    ));
    pump(&mut session, &mut t);
    session.minimap_guide_frame([195., 0., 0.], [0.; 3]);
    assert!(session.shared.borrow().minimap.marker.is_none());
}

fn click(session: &mut NativeSession, pick: ClickPick) {
    let ui = session.world_ui.as_mut().unwrap();
    ui.host.seat_click_context(ClickContext {
        now: 1.,
        frame_travel: Some([0.; 2]),
        ..Default::default()
    });
    ui.script.host_out(|script| {
        ui.host.click_call(
            script,
            &ScriptCall::WorldClick(ClickCall::Arm(ClickMode::Select)),
            Some(&mut |_, _| Some(pick)),
        );
        ui.host
            .click_call(script, &ScriptCall::WorldClick(ClickCall::Release), None);
    });
}

const BLIZZARD: u32 = 10;

fn arm(session: &mut NativeSession, spell: u32, word: u16) {
    // The fixture isolates the click after the source's own-caster record is filled.
    let mut shared = session.shared.borrow_mut();
    let spells = &mut shared.spell_state;
    spells.pending.fill_record();
    spells.pending.fill_record_spell(spell);
    spells
        .targeting
        .enter_as(spell, super::super::spells::CastCommit::Spell, word, true);
}

#[test]
#[ignore = "requires installed MPQs; stock Minimap methods and native ground trace"]
fn installed_native_minimap_casts_only_over_resident_terrain() {
    use menilla_assets::environment_data::{RegionEnvironment, TerrainGeometry};
    let (mut session, h, _) = setup();
    arm(&mut session, BLIZZARD, 0x40);
    lua::<()>(&mut session, "Minimap:PingLocation(0,0)");
    assert!(session.shared.borrow().spell_state.targeting.active());
    assert!(!h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::CastSpellAtDest { .. } | ClientCommand::MinimapPing { .. }
    )));
    let tile = benilla_formats::world_to_tile(0., 0.);
    session.seat_minimap_ground(Some(Arc::new(SourceGroundQuery::new(Arc::new(
        RegionEnvironment {
            terrain: vec![TerrainGeometry {
                source_path: String::new(),
                tile: [tile.0 as i32, tile.1 as i32],
                positions: vec![[3., 3., 12.], [-2., 3., 12.], [-2., -5., 12.]],
                indices: vec![0, 1, 2],
                holes: 0,
                shadow: None,
            }],
            ..Default::default()
        },
    )))));
    lua::<()>(&mut session, "Minimap:PingLocation(0,0)");
    assert!(h.commands.try_iter().any(|c| matches!(c,
        ClientCommand::CastSpellAtDest { spell_id: BLIZZARD, dest }
            if dest == [0., 0., 20.]
    )));
    assert!(!session.shared.borrow().spell_state.targeting.active());
}

#[test]
#[ignore = "requires installed MPQs; stock spell rows and native target send seam"]
fn installed_native_ground_and_corpse_targeting_send_the_original_target_blocks() {
    let (mut session, h, mut t) = setup();
    const RESURRECTION: u32 = 2006;
    const CORPSE: u64 = 0xF101_0000_0000_054A;
    let point = [5., 7., 3.];
    arm(&mut session, BLIZZARD, 0x40);
    click(&mut session, ClickPick::default());
    assert!(session.shared.borrow().spell_state.targeting.active());
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::CastSpellAtDest { .. })));
    click(
        &mut session,
        ClickPick {
            world_point: Some(point),
            world_distance: 8.,
            ..Default::default()
        },
    );
    assert!(h.commands.try_iter().any(|c| matches!(c, ClientCommand::CastSpellAtDest { spell_id: BLIZZARD, dest } if dest == point)));
    assert!(!session.shared.borrow().spell_state.targeting.active());

    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: CORPSE,
            kind: EntityKind::Corpse,
            display_id: None,
            position: [8., 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x81), (32, 1 << 8), (35, 0)])
                .into_created(ObjectType::Corpse),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    let reference = {
        let s = session.shared.borrow();
        ObjectRef::of(CORPSE, s.objects.object(CORPSE).unwrap())
    };
    arm(&mut session, RESURRECTION, 0x8000);
    click(
        &mut session,
        ClickPick {
            corpse: Some(reference),
            ..Default::default()
        },
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::CastSpellCorpse {
            spell_id: RESURRECTION,
            corpse_guid: CORPSE,
            target: benilla_protocol::messages::CorpseTarget::Ally,
        }
    )));
    assert!(!session.shared.borrow().spell_state.targeting.active());
}
