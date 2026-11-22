//! Auto-equipping from a bag plays the two item gestures through the native mixer.
use super::*;
use crate::sound::source_channels::SourceLatch;
use benilla_protocol::{guid, messages::ObjectType, ObjectFields};
use menilla_session::ClientCommand;

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA, WOW_NOSOUND=1 and a headless GPU"]
fn installed_auto_equip_plays_pickup_and_put_down_from_the_same_display() {
    const ME: u64 = 0x42;
    const GEAR: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1003;
    const ENTRY: u32 = 9_400_002;
    const KITS: [u32; 2] = [1185, 1202]; // ItemGroupSounds group 7.

    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Elwynn auto-equip sounds",
    });
    assert!(!client.audio.status().device_active);
    let mut gear = crate::client::tests::item_info("Fixture cloth chest");
    gear.class = 4;
    gear.subclass = 1;
    gear.inventory_type = 5;
    gear.display_info_id = client
        .session
        .catalogs
        .item_displays
        .as_ref()
        .unwrap()
        .iter()
        .filter(|(_, row)| row.group_sounds == 7 && row.icon.is_some())
        .map(|(id, _)| id)
        .min()
        .expect("real ItemDisplayInfo in the item sound group");
    for event in [
        SessionEvent::ItemTemplate {
            entry: ENTRY,
            info: Some(Box::new(gear)),
        },
        SessionEvent::SpellLearned { spell_id: 9078 },
        SessionEvent::ItemCreate {
            guid: GEAR,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (0, GEAR as u32),
                (1, (GEAR >> 32) as u32),
                (2, 3),
                (3, ENTRY),
                (6, ME as u32),
                (8, ME as u32),
                (14, 1),
            ])
            .into_created(ObjectType::Item),
        },
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(532, GEAR as u32), (533, (GEAR >> 32) as u32)]),
        },
        SessionEvent::ObjectUpdateEnd,
    ] {
        harness.events.send(event).unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    harness.commands.try_iter().for_each(drop);
    assert!(!client
        .audio
        .source_observed_channels()
        .iter()
        .any(|channel| KITS.contains(&channel.0)));

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run_binding("UseContainerItem(0,1)")
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        harness
            .commands
            .try_iter()
            .filter(|command| matches!(
                command,
                ClientCommand::AutoEquipItem {
                    bag_index: 255,
                    slot: 23
                }
            ))
            .count(),
        1
    );
    let mut voices: Vec<_> = client
        .audio
        .source_observed_channels()
        .into_iter()
        .filter(|channel| KITS.contains(&channel.0))
        .collect();
    voices.sort_unstable_by_key(|channel| channel.0);
    assert_eq!(
        voices,
        [
            (KITS[0], 0, None, SourceLatch::None, None),
            (KITS[1], 0, None, SourceLatch::None, None),
        ]
    );
    assert!(client
        .audio
        .capture_model_pcm(4000)
        .unwrap()
        .iter()
        .any(|frame| frame[0].abs() > 0.0001 || frame[1].abs() > 0.0001));
}
