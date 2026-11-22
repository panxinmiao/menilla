//! Exploration sound at the live packet position and the original 2D mixer.
use super::*;
use crate::sound::source_channels::SourceLatch;
use benilla_protocol::{messages::ExplorationXp, ObjectFields};

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA, WOW_NOSOUND=1 and a headless GPU"]
fn installed_exploration_sound_uses_the_live_race_and_ignores_the_area_lookup() {
    const ME: u64 = 0x42;
    const STORMWIND: u32 = 1519;
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Elwynn exploration jingle",
    });
    assert!(!client.audio.status().device_active);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.eval::<()>(
                r#"
                Discovery = { toasts = 0, lines = 0 }
                local f = CreateFrame('Frame')
                f:RegisterEvent('UI_INFO_MESSAGE')
                f:RegisterEvent('CHAT_MSG_SYSTEM')
                f:SetScript('OnEvent',function()
                    if event == 'UI_INFO_MESSAGE' then
                        Discovery.toasts=Discovery.toasts+1
                    else
                        Discovery.lines=Discovery.lines+1
                    end
                end)
                "#,
            )
        })
        .unwrap();

    let before = client.packet_audio.diagnostics()["played"]
        .as_u64()
        .unwrap();
    for event in [
        SessionEvent::ExplorationXp(ExplorationXp {
            area_id: u32::MAX,
            xp: 10,
        }),
        // Change the same allocation's UNIT_FIELD_BYTES_0 in this packet batch.
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(36, 0x0102)]),
        },
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::ExplorationXp(ExplorationXp {
            area_id: STORMWIND,
            xp: 0,
        }),
    ] {
        harness.events.send(event).unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);

    let mut channels: Vec<_> = client
        .audio
        .source_observed_channels()
        .into_iter()
        .filter(|(kit, ..)| [4140, 4141].contains(kit))
        .collect();
    channels.sort_unstable_by_key(|channel| channel.0);
    assert_eq!(
        channels,
        [
            (4140, 0, None, SourceLatch::None, None), // Human, unknown area.
            (4141, 0, None, SourceLatch::None, None), // Orc, no XP.
        ]
    );
    assert_eq!(
        client.packet_audio.diagnostics()["played"].as_u64(),
        Some(before + 2)
    );
    let ui = client.session.world_ui.as_mut().unwrap();
    let discovery: (u32, u32) = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.eval("return Discovery.toasts, Discovery.lines")
        })
        .unwrap();
    assert_eq!(discovery, (1, 0));
}
