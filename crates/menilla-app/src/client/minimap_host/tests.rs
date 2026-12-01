use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, world_click as click, ME},
    selection::ObjectRef,
    selection_click::ClickPick,
};
use benilla_protocol::{
    messages::{GroupMemberEntry, ObjectType},
    EntityKind, ObjectFields,
};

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
#[ignore = "requires installed MPQs; stock model bounds and hosted Lua"]
fn installed_native_minimap_centres_the_loaded_model_and_follows_the_subject() {
    let (mut session, _, mut t) = setup();
    session.world_ui.as_mut().unwrap().rebuild();
    lua::<()>(
        &mut session,
        "arrow = ({Minimap:GetChildren()})[9]; arrow:SetPosition(0,0,0)",
    );
    assert!(session.shared.borrow_mut().objects.relocate(
        ME,
        menilla_session::world::motion::ObjectPose {
            position: [0.; 3],
            orientation: -0.75,
            pitch: 0.,
            bank: 0.,
        },
    ));
    pump(&mut session, &mut t);
    let (x, y, z) = lua::<(f32, f32, f32)>(&mut session, "return arrow:GetPosition()");
    assert!(x > 0. && y > 0. && z == 0., "{x} {y} {z}");
    assert_eq!(
        lua::<f32>(&mut session, "return arrow:GetFacing()"),
        (-0.75f32).rem_euclid(std::f32::consts::TAU)
    );
    // An addon can change the arrow in OnUpdate before paint.
    lua::<()>(&mut session, "arrow:SetFacing(0.375)");
    session.world_ui.as_mut().unwrap().rebuild();
    assert_eq!(lua::<f32>(&mut session, "return arrow:GetFacing()"), 0.375);
}

#[test]
#[ignore = "requires installed MPQs; stock children, atlases and MemoryNet"]
fn installed_native_minimap_party_and_pet_move_between_dot_and_rim() {
    use crate::client::{casting_integration_tests::ENEMY, tests::send_active_pet};
    use benilla_protocol::messages::PartyMemberStatsInfo;
    let (mut session, h, mut t) = setup();
    let peer = 0x63;
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, 12)),
            states: vec![],
        },
    );
    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            leader: ME,
            loot: None,
            members: [peer, ENEMY]
                .map(|guid| GroupMemberEntry {
                    name: format!("Peer{guid}"),
                    guid,
                    status: 1,
                    flags: 0,
                })
                .to_vec(),
        },
    );
    let stats = |guid, position| {
        send(
            &h,
            SessionEvent::PartyMemberStats {
                guid,
                full: false,
                info: Box::new(PartyMemberStatsInfo {
                    position: Some(position),
                    ..Default::default()
                }),
            },
        )
    };
    stats(peer, (0, 500));
    stats(ENEMY, (0, 500)); // the streamed unit is actually ten yards north
    let pet_guid = send_active_pet(&session, &h, [-500., 0., 0.], &[]);
    pump(&mut session, &mut t);
    session.update_minimap_blips([0.; 3], [0.; 3]);
    let (party, streamed, pet, bearing) = lua::<(bool, bool, bool, f32)>(
        &mut session,
        r#"
        local arrows = {Minimap:GetChildren()}
        return arrows[1]:IsShown(), arrows[2]:IsShown(), arrows[5]:IsShown(), arrows[1]:GetFacing()
        "#,
    );
    assert!(party && !streamed && pet);
    assert_eq!(bearing, std::f32::consts::FRAC_PI_2);
    assert_eq!(
        session.world_ui.as_ref().unwrap().minimap_group_points[1],
        Some([10., 0.])
    );

    stats(peer, (0, 20));
    pump(&mut session, &mut t);
    session.update_minimap_blips([0.; 3], [0.; 3]);
    assert!(!lua::<bool>(
        &mut session,
        "return ({Minimap:GetChildren()})[1]:IsShown()"
    ));
    let count = |session: &mut NativeSession| {
        let ui = session.world_ui.as_mut().unwrap();
        ui.draws.clear();
        ui.map_origin = [0.; 2];
        ui.player = Default::default();
        ui.minimap([0., 0., 140.8, 140.8], [0., 0., 140.8, 140.8], 0.5);
        let id = ui.texture_ids[r"0:interface\minimap\objecticons"];
        ui.draws
            .iter()
            .filter(|d| {
                d.texture == id
                    && d.uv == [[0., 0.25], [0.25, 0.25], [0.25, 0.5], [0., 0.5]]
                    && (d.corners[1][0] - d.corners[0][0] - 10.4).abs() < 1e-4
                    && d.colors[0] == [1., 1., 1., 0.5]
            })
            .count()
    };
    assert_eq!(count(&mut session), 2);
    let edge = 0.8
        * session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .minimap_radius_yd();
    let mut pet_pose = session.objects().object(pet_guid).unwrap().pose().unwrap();
    pet_pose.position[0] = -edge;
    assert!(
        session
            .shared
            .borrow_mut()
            .objects
            .relocate(pet_guid, pet_pose)
    );
    session.update_minimap_blips([0.; 3], [0.; 3]);
    assert!(!lua::<bool>(
        &mut session,
        "return ({Minimap:GetChildren()})[5]:IsShown()"
    ));
    assert_eq!(count(&mut session), 3, "at the boundary the pet uses a dot");
    lua::<()>(&mut session, "Minimap:SetBlipTexture('')");
    assert_eq!(count(&mut session), 0);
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
    session.update_minimap_blips([0.; 3], [0.; 3]);
    let icon_drawn = |session: &mut NativeSession| {
        let ui = session.world_ui.as_mut().unwrap();
        ui.player = Default::default();
        ui.map_origin = [0.; 2];
        ui.draws.clear();
        let disc = [0., 0., 140.8, 140.8];
        ui.minimap(disc, disc, 1.);
        let texture = ui.texture_ids[r"0:interface\minimap\poiicons"];
        ui.draws
            .iter()
            .any(|d| d.texture == texture && d.uv[0] == [0.75, 0.])
    };
    assert!(icon_drawn(&mut session));
    send_poi(200.);
    pump(&mut session, &mut t);
    session.update_minimap_blips([0.; 3], [0.; 3]);
    assert!(!icon_drawn(&mut session));
    assert!(
        session
            .shared
            .borrow()
            .minimap
            .rim_keys
            .iter()
            .any(|(name, _)| name == "Guard direction")
    );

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
    session.update_minimap_blips([195., 0., 0.], [0.; 3]);
    assert!(session.shared.borrow().minimap.marker.is_none());
}

#[test]
#[ignore = "requires installed MPQs; original map API, ReloadUI and MemoryNet"]
fn installed_guard_direction_reload_clears_silently_and_keeps_the_deadline() {
    use crate::client::{ClientHost, StockUi, WorldHost};

    struct ReloadObserver;
    impl WorldHost for ReloadObserver {
        fn ui_reloaded(&mut self, ui: &mut StockUi<ClientHost>) {
            let observe = r#"
                mapUpdates = 0
                local f = CreateFrame('Frame')
                f:RegisterEvent('WORLD_MAP_UPDATE')
                f:SetScript('OnEvent', function() mapUpdates = mapUpdates + 1 end)
            "#;
            ui.script
                .hosted(&mut ui.host, |s| s.run(observe))
                .unwrap();
        }
    }

    let (mut session, h, mut t) = setup();
    session.set_service_area(Some(12));
    session.commit_zone_text(Some(12), None, None, false);
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, 12)),
            states: vec![],
        },
    );
    pump(&mut session, &mut t);
    let guide_on_map = r#"
        SetMapToCurrentZone()
        assert(GetMapInfo() == 'Elwynn')
        for i = 1, GetNumMapLandmarks() do
            if GetMapLandmarkInfo(i) == 'Northshire guide' then return true end
        end
        return false
    "#;
    let reload = |session: &mut NativeSession, t: &mut Duration| {
        lua::<()>(session, "ReloadUI()");
        *t += Duration::from_millis(10);
        let frame = session
            .pump_with_world_host(*t, 0.01, &mut ReloadObserver)
            .unwrap();
        assert!(frame.errors.is_empty(), "{:?}", frame.errors);
        lua::<u32>(session, "return mapUpdates")
    };
    assert!(!lua::<bool>(&mut session, guide_on_map));
    let ordinary_updates = reload(&mut session, &mut t);
    send(
        &h,
        SessionEvent::GossipPoi(GossipPoi {
            pos: [-8947.34, -132.493],
            icon: 6,
            flags: 99,
            data: 0,
            name: "Northshire guide".into(),
        }),
    );
    pump(&mut session, &mut t);
    let expires = t + Duration::from_secs(480);
    assert!(lua::<bool>(&mut session, guide_on_map));
    assert_eq!(
        reload(&mut session, &mut t),
        ordinary_updates,
        "marker clear signalled during reload"
    );
    assert!(!lua::<bool>(&mut session, guide_on_map));
    lua::<()>(&mut session, "mapUpdates = 0");

    t = expires - Duration::from_millis(20);
    for expected in [0, 1, 1] {
        pump(&mut session, &mut t);
        assert_eq!(
            lua::<u32>(&mut session, "return mapUpdates"),
            expected,
            "at {t:?}"
        );
    }
}

#[test]
#[ignore = "requires installed AreaPOI.dbc and stock Minimap models"]
fn installed_northshire_landmark_arrows_keep_their_bearings_until_the_mask_returns() {
    let (mut session, h, mut t) = setup();
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, 12)),
            states: vec![],
        },
    );
    pump(&mut session, &mut t);
    let northshire = [-8947.34, -132.493, 83.5];
    session.update_minimap_blips(northshire, northshire);
    let rim = |session: &mut NativeSession| {
        lua::<(bool, bool, bool, f32, f32)>(
            session,
            "local a={Minimap:GetChildren()}; return a[6]:IsShown(), a[7]:IsShown(), a[8]:IsShown(), a[6]:GetFacing(), a[7]:GetFacing()",
        )
    };
    let (stormwind, goldshire, third, west, south) = rim(&mut session);
    assert!(stormwind && goldshire && !third);
    assert!((west - 1.9648).abs() < 0.001 && (south - 2.7890).abs() < 0.001);

    lua::<()>(&mut session, "Minimap:SetMaskTexture('')");
    let ocean = [-16000., 9000., 0.];
    session.update_minimap_blips(ocean, ocean);
    assert_eq!(rim(&mut session), (true, true, false, west, south));
    lua::<()>(
        &mut session,
        r#"Minimap:SetMaskTexture("Textures\\MinimapMask")"#,
    );
    session.update_minimap_blips(ocean, ocean);
    let (a, b, c, _, _) = rim(&mut session);
    assert!(!a && !b && !c);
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
