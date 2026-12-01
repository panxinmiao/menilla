//! Original loot buttons, server-updated purse, and the installed MPQ's two-dimensional sounds.
use super::*;
use crate::sound::source_channels::SourceLatch;
use benilla_protocol::{
    field::FIELD_PLAYER_FIELD_COINAGE,
    guid,
    messages::{loot_type, LootItem, ObjectType},
    EntityKind, ObjectFields,
};
use menilla_session::ClientCommand;

const PLAYER: u64 = 0x42;
const SOURCE: u64 = ((guid::HIGH_UNIT as u64) << 48) | (38 << 24) | 1;
const COIN: u32 = 895;
const PICK_UP: u32 = 1185;
const PUT_DOWN: u32 = 1202;

fn loot_kits(client: &Client) -> Vec<u32> {
    let mut kits = Vec::new();
    for (kit, bus, position, latch, source) in client.audio.source_observed_channels() {
        if [COIN, PICK_UP, PUT_DOWN].contains(&kit) {
            assert_eq!(
                (bus, position, latch, source),
                (0, None, SourceLatch::None, None)
            );
            kits.push(kit);
        }
    }
    kits.sort_unstable();
    kits
}

fn click_loot_button(client: &mut Client, row: u8) {
    let ui = client.session.world_ui.as_mut().unwrap();
    let name = format!("LootButton{row}");
    ui.script.hosted(&mut ui.host, |s| {
        s.resolve();
        let (x, y): (f32, f32) = s.eval(&format!(
            "assert({name}:IsVisible()); local x,y={name}:GetCenter(); local k={name}:GetEffectiveScale(); return x*k,y*k"
        )).unwrap();
        assert_eq!(s.hit_test_name(x,y).as_deref(), Some(name.as_str()));
        s.mouse_move(x,y);
        assert!(s.mouse_button(x,y,"LeftButton",true));
        assert!(s.mouse_button(x,y,"LeftButton",false));
    });
}

/// Finish the one-shot in the offline mixer, so a spurious retrigger cannot hide behind
/// SoundEntries' NO_DUPLICATES flag.
fn finish_sound(client: &mut Client) {
    let frames = client.audio.status().sample_rate as usize * 2;
    let has_loot_voice = !loot_kits(client).is_empty();
    let pcm = client.audio.capture_model_pcm(frames).unwrap();
    if has_loot_voice {
        assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.0001));
    }
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA, WOW_NOSOUND=1 and headless GPU; MemoryNet"]
fn installed_loot_coins_and_items_reach_the_mixer_at_their_source_actions() {
    const ITEM: u32 = 9_400_120;
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, h, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Northshire loot sound",
    });
    assert!(!client.audio.status().device_active);
    let send = |event| h.events.send(event).unwrap();
    let purse = |amount| {
        send(SessionEvent::ObjectValues {
            guid: PLAYER,
            fields: ObjectFields::from_pairs(&[(FIELD_PLAYER_FIELD_COINAGE, amount)]),
        });
        send(SessionEvent::ObjectUpdateEnd);
    };
    let open = |gold, items| {
        send(SessionEvent::LootResponse {
            guid: SOURCE,
            loot_type: loot_type::PICKPOCKETING,
            gold,
            items,
        })
    };
    // Pickpocket loot is server-started. The source must exist for its window to open.
    send(SessionEvent::ObjectCreate {
        guid: SOURCE,
        kind: EntityKind::Unit,
        display_id: Some(49),
        position: [-8949., -132.493, 83.5312],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 9),
            (3, 38),
            (22, 20),
            (28, 20),
            (35, 14),
            (131, 49),
        ])
        .into_created(ObjectType::Unit),
    });
    purse(0);
    let mut cloth = crate::client::tests::item_info("Cloth loot");
    cloth.display_info_id = client
        .session
        .catalogs
        .item_displays
        .as_ref()
        .unwrap()
        .iter()
        .filter(|(_, row)| row.group_sounds == 7 && row.icon.is_some())
        .map(|(id, _)| id)
        .min()
        .unwrap();
    let display = cloth.display_info_id;
    send(SessionEvent::ItemTemplate {
        entry: ITEM,
        info: Some(Box::new(cloth)),
    });
    open(
        120,
        vec![LootItem {
            slot: 0,
            item_id: ITEM,
            count: 1,
            display_info_id: display,
            random_property_id: 0,
            slot_type: 0,
        }],
    );
    let mut frame = |c: &mut Client| step(c, &mut engine, &mut elapsed);
    frame(&mut client);
    let opened = loot_kits(&client);
    h.commands.try_iter().for_each(drop);
    click_loot_button(&mut client, 1);
    frame(&mut client);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::LootMoney))
            .count(),
        1
    );
    let clicked = loot_kits(&client);
    finish_sound(&mut client);

    send(SessionEvent::LootMoneyNotify { amount: 120 });
    send(SessionEvent::LootClearMoney);
    frame(&mut client);
    let notified = loot_kits(&client);
    purse(120);
    frame(&mut client);
    let credited = loot_kits(&client);
    finish_sound(&mut client);

    click_loot_button(&mut client, 2);
    frame(&mut client);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::AutostoreLootItem { slot: 0 }))
            .count(),
        1
    );
    let item = loot_kits(&client);
    finish_sound(&mut client);
    send(SessionEvent::LootRemoved { slot: 0 });
    send(SessionEvent::LootReleaseResponse {
        guid: SOURCE,
        result: 1,
    });
    frame(&mut client);

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| s.run("SetCVar('autoLootDefault','1')"))
        .unwrap();
    open(7, vec![]);
    frame(&mut client);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::LootMoney))
            .count(),
        1
    );
    let swept = loot_kits(&client);
    // The same 895 sample is still active when the immediate confirmation arrives.
    purse(127);
    frame(&mut client);
    let immediate = loot_kits(&client);
    finish_sound(&mut client);
    frame(&mut client); // Reap the expired sample before a later, unrelated transaction.
    send(SessionEvent::LootClearMoney);
    send(SessionEvent::LootReleaseResponse {
        guid: SOURCE,
        result: 1,
    });
    purse(100);
    frame(&mut client);
    let spent = loot_kits(&client);
    finish_sound(&mut client);
    purse(100);
    frame(&mut client);
    let repeated = loot_kits(&client);
    assert_eq!(
        [opened, clicked, notified, credited, item, swept, immediate, spent, repeated],
        [vec![], vec![COIN], vec![], vec![COIN], vec![PICK_UP], vec![COIN], vec![COIN], vec![COIN], vec![]],
        "open / coin click / clear & share / delayed credit / item / sweep / immediate credit / spend / unchanged"
    );
}
