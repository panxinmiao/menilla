//! Stock raid roster and out-of-sight member hover in the installed Northshire scene.
use super::*;
use benilla_protocol::messages::{GroupMemberEntry, PartyMemberStatsInfo};
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, WindowEvent},
};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; stock RaidUI and MemoryNet"]
fn installed_raid_ui_shows_the_local_terrain_zone_and_the_remote_members_hover_zone() {
    const ME: u64 = 0x42;
    const REMOTE: u64 = 0x44;
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture_at_size(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "Northshire raid roster",
        },
        None,
        [],
        (1024, 768),
    );
    let elwynn = client.session.catalogs.areas.name(12).unwrap().to_owned();
    let stormwind = client.session.catalogs.areas.name(1519).unwrap().to_owned();
    let peer = "远行者";
    for event in [
        SessionEvent::GroupList {
            group_type: 1,
            own_flags: 0,
            members: vec![GroupMemberEntry {
                name: peer.into(),
                guid: REMOTE,
                status: 1,
                flags: 0,
            }],
            leader: ME,
            loot: None,
        },
        SessionEvent::PlayerName {
            guid: REMOTE,
            name: peer.into(),
            race: 1,
            class: 8,
            gender: 0,
        },
        SessionEvent::PartyMemberStats {
            guid: REMOTE,
            full: false,
            info: Box::new(PartyMemberStatsInfo {
                zone: Some(1519),
                level: Some(12),
                ..Default::default()
            }),
        },
    ] {
        wire.events.send(event).unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| s.run("ToggleFriendsFrame(4)"))
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.resolve();
    let (name, away, here, x, y): (String, String, String, f32, f32) = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.eval(
                r#"
            assert(RaidFrame:IsVisible() and GetNumRaidMembers() == 2)
            local name, _, _, _, _, _, away = GetRaidRosterInfo(1)
            local _, _, _, _, _, _, here = GetRaidRosterInfo(2)
            local button = RaidGroupButton1
            assert(button:IsVisible() and RaidGroupButton1Name:GetText() == name)
            local x, y = button:GetCenter()
            local scale = button:GetEffectiveScale()
            return name, away, here, x*scale, y*scale
        "#,
            )
        })
        .unwrap();
    assert_eq!(name, peer);
    assert_eq!(here, elwynn, "the player's terrain supplies their zone");
    assert_eq!(
        away, stormwind,
        "the remote member's stats supply their zone"
    );

    let pixel = [x * ui.source_screen().stretch, 768. - y];
    client.cursor = Some(pixel);
    crate::native::pointer::installed_world::record(
        &mut client,
        &engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(f64::from(pixel[0]), f64::from(pixel[1])),
        },
    );
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    let tooltip: String = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.eval(
                r#"
        assert(GetMouseFocus() == RaidGroupButton1 and GameTooltip:IsVisible())
        return getglobal("GameTooltipTextLeft"..GameTooltip:NumLines()):GetText()
    "#,
            )
        })
        .unwrap();
    assert_eq!(tooltip, away);
    eprintln!("Northshire raid: player={here}, remote={away}, member hover={tooltip}");
    capture(&client, &mut engine, "raid-member-zone");
}
