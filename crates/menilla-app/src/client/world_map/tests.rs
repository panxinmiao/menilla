//! The original WorldMapFrame over installed DBCs, overlays and canonical MemoryNet fields.
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::values,
};
use benilla_protocol::{field::FIELD_PLAYER_FLAGS, SessionEvent};
use menilla_session::world::motion::ObjectPose;

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock FrameXML and MemoryNet"]
fn installed_world_map_browses_real_zones_and_projects_exploration_and_corpse() {
    let (mut s, h, mut t) = setup();
    let views = s.catalogs.world_map.continents();
    let (c, z, zone) = views
        .iter()
        .enumerate()
        .find_map(|(c, view)| {
            view.zones
                .iter()
                .enumerate()
                .find(|(_, zone)| zone.map_file == "Elwynn")
                .map(|(z, zone)| (c + 1, z + 1, zone))
        })
        .expect("installed Elwynn map");
    let bit = zone
        .overlays
        .iter()
        .flat_map(|overlay| overlay.explore_bits.iter())
        .copied()
        .find(|&bit| bit < 64 * 32)
        .expect("installed Elwynn exploration bit");
    let (left, right, top, bottom) = zone.loc_rect;
    let (x, y) = ((top + bottom) * 0.5, (left + right) * 0.5);
    let n = views.len();
    let zone_count = views[c - 1].zones.len();

    s.set_service_area(Some(zone.area_id));
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((0, zone.area_id)),
            states: vec![],
        },
    );
    // The active mover ignores remote ObjectMove relays. Seat the canonical
    // controller output at the center of the installed map for this fixture.
    assert!(s.shared.borrow_mut().objects.relocate(
        ME,
        ObjectPose {
            position: [x, y, 30.],
            orientation: 0.25,
            pitch: 0.,
            bank: 0.,
        }
    ));
    pump(&mut s, &mut t);
    let before_commit: (usize, usize) = lua(
        &mut s,
        "SetMapToCurrentZone(); return GetCurrentMapContinent(), GetCurrentMapZone()",
    );
    assert_eq!(
        before_commit,
        (c, 0),
        "the area poll has not committed Elwynn yet"
    );
    s.commit_zone_text(Some(zone.area_id), None, None, false);
    pump(&mut s, &mut t);
    // An addon can update the arrow in the frame it opens the map. Its VM feed
    // must already have the body's facing and projection while the map is hidden.
    let (hidden_x, hidden_y, facing): (f32, f32, f32) = s
        .world_ui
        .as_mut()
        .unwrap()
        .script
        .eval(
            r#"
        assert(not WorldMapFrame:IsVisible())
        local x,y=GetPlayerMapPosition('player')
        UpdateWorldMapArrowFrames()
        for _,child in ipairs({WorldMapFrame:GetChildren()}) do
            if child:GetObjectType()=='Model' then return x,y,child:GetFacing() end
        end
        error('world map arrow missing')
    "#,
        )
        .unwrap();
    assert!((hidden_x - 0.5).abs() < 0.0001 && (hidden_y - 0.5).abs() < 0.0001);
    assert!((facing - 0.25).abs() < 0.0001, "hidden map facing {facing}");
    let (actual_n, actual_zones, file, player_x, player_y): (usize, usize, String, f32, f32) =
        lua(&mut s, &format!(
            "SetMapToCurrentZone(); local x,y=GetPlayerMapPosition('player'); return table.getn({{GetMapContinents()}}), table.getn({{GetMapZones({c})}}), GetMapInfo(), x,y"
        ));
    assert_eq!(
        (actual_n, actual_zones, file.as_str()),
        (n, zone_count, "Elwynn")
    );
    assert!((player_x - 0.5).abs() < 0.0001 && (player_y - 0.5).abs() < 0.0001);
    lua::<()>(&mut s, "ToggleWorldMap()");
    let (shown, tile): (bool, String) = lua(
        &mut s,
        "return WorldMapFrame:IsVisible() == 1, WorldMapDetailTile1:GetTexture()",
    );
    assert!(shown);
    assert_eq!(tile, r"Interface\WorldMap\Elwynn\Elwynn1");
    let (world_x, world_y): (f32, f32) = lua(
        &mut s,
        "SetMapZoom(0); return GetPlayerMapPosition('player')",
    );
    assert!((0.0..=1.0).contains(&world_x) && (0.0..=1.0).contains(&world_y));
    assert_ne!((world_x, world_y), (player_x, player_y));
    let area_file: String = lua(&mut s, &format!("SetMapZoom({c},{z}); return GetMapInfo()"));
    assert_eq!(area_file, "Elwynn");

    let before: u32 = lua(
        &mut s,
        r#"
        map_updates=0
        local f=CreateFrame('Frame')
        f:RegisterEvent('WORLD_MAP_UPDATE')
        f:SetScript('OnEvent',function() map_updates=map_updates+1 end)
        return GetNumMapOverlays()
    "#,
    );
    send(
        &h,
        values(ME, &[(1111 + (bit / 32) as u16, 1 << (bit % 32))]),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (after, updates): (u32, u32) = lua(&mut s, "return GetNumMapOverlays(), map_updates");
    assert!(
        after > before && updates == 1,
        "overlays {before} → {after}, updates {updates}"
    );

    send(&h, values(ME, &[(FIELD_PLAYER_FLAGS, 0x10), (22, 1)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::CorpseQuery {
            found: true,
            display_map: 0,
            position: [x, y, 30.],
            corpse_map: 0,
        },
    );
    pump(&mut s, &mut t);
    let (corpse_x, corpse_y): (f32, f32) = lua(&mut s, "return GetCorpseMapPosition()");
    assert!((corpse_x - 0.5).abs() < 0.0001 && (corpse_y - 0.5).abs() < 0.0001);
}
