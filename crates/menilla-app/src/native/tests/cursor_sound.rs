//! The stock bag buttons and macro cursor through the normal client frame and mixer.
use super::*;
use crate::sound::source_channels::SourceLatch;
use benilla_protocol::{guid, messages::ObjectType, ObjectFields};
use benilla_ui::script::CursorPayload;
use menilla_session::ClientCommand;

fn click_bag_slot(client: &mut Client, slot: u32) {
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| {
        s.resolve();
        let (name, x, y): (String, f32, f32) = s
            .eval(&format!(
                r#"
            for i = 1, NUM_CONTAINER_FRAMES do
                local bag = getglobal("ContainerFrame"..i)
                if bag:IsVisible() and bag:GetID() == 0 then
                    for j = 1, MAX_CONTAINER_ITEMS do
                        local b = getglobal(bag:GetName().."Item"..j)
                        if b and b:IsVisible() and b:GetID() == {slot} then
                            local x, y = b:GetCenter()
                            local k = b:GetEffectiveScale()
                            return b:GetName(), x*k, y*k
                        end
                    end
                end
            end
            error("no visible backpack slot {slot}")
        "#
            ))
            .unwrap();
        assert_eq!(s.hit_test_name(x, y).as_deref(), Some(name.as_str()));
        s.mouse_move(x, y);
        assert!(s.mouse_button(x, y, "LeftButton", true));
        assert!(s.mouse_button(x, y, "LeftButton", false));
    });
}

fn cursor_kits(client: &Client) -> Vec<u32> {
    let mut kits = Vec::new();
    for (kit, bus, position, latch, owner) in client.audio.source_observed_channels() {
        if [895, 902, 903, 1185, 1202].contains(&kit) {
            assert_eq!(
                (bus, position, latch, owner),
                (0, None, SourceLatch::None, None)
            );
            kits.push(kit);
        }
    }
    kits.sort_unstable();
    kits
}

#[test]
#[ignore = "requires installed stock UI via MYTH_WOW_DATA, WOW_NOSOUND=1 and a headless GPU"]
fn installed_stock_bag_and_macro_cursor_use_their_own_gesture_sounds() {
    const PLAYER: u64 = 0x42;
    const STACK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x1001;
    const ENTRY: u32 = 9_400_103;
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, h, _) = transfer_fixture_at_size(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "stock bag cursor sound",
        },
        None,
        [],
        (1024, 768),
    );
    assert!(!client.audio.status().device_active);
    let mut info = crate::client::tests::item_info("Cloth");
    info.display_info_id = client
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
    for event in [
        SessionEvent::ItemTemplate {
            entry: ENTRY,
            info: Some(Box::new(info)),
        },
        SessionEvent::ItemCreate {
            guid: STACK,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (0, STACK as u32),
                (1, (STACK >> 32) as u32),
                (2, 3),
                (3, ENTRY),
                (6, PLAYER as u32),
                (8, PLAYER as u32),
                (14, 1),
            ])
            .into_created(ObjectType::Item),
        },
        SessionEvent::ObjectValues {
            guid: PLAYER,
            fields: ObjectFields::from_pairs(&[(532, STACK as u32), (533, (STACK >> 32) as u32)]),
        },
        SessionEvent::ObjectUpdateEnd,
    ] {
        h.events.send(event).unwrap();
    }
    let mut frame = |c: &mut Client| step(c, &mut engine, &mut elapsed);
    let binding = |c: &mut Client, chunk: &str| {
        let ui = c.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run_binding(chunk))
            .unwrap();
    };
    let payload = |c: &Client| c.session.world_ui.as_ref().unwrap().script.cursor_payload();
    frame(&mut client);
    binding(&mut client, "OpenBackpack()");
    frame(&mut client);
    h.commands.try_iter().for_each(drop);
    assert!(cursor_kits(&client).is_empty());
    click_bag_slot(&mut client, 1);
    frame(&mut client);
    assert!(matches!(payload(&client), Some(CursorPayload::Item(i)) if i.item_id == ENTRY));
    let pickup = cursor_kits(&client);

    // Advance the offline mixer past the sample, then hold across further client frames.
    let frames = client.audio.status().sample_rate as usize * 2;
    let pcm = client.audio.capture_model_pcm(frames).unwrap();
    frame(&mut client);
    frame(&mut client);
    let held = cursor_kits(&client);
    click_bag_slot(&mut client, 2);
    frame(&mut client);
    assert!(payload(&client).is_none());
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(
                c,
                ClientCommand::SwapInvItem {
                    src_slot: 23,
                    dst_slot: 24
                }
            ))
            .count(),
        1
    );
    let put_down = cursor_kits(&client);
    client.audio.capture_model_pcm(frames).unwrap();
    frame(&mut client);

    binding(
        &mut client,
        "PickupMacro(CreateMacro('CursorSound',1,'/sit'))",
    );
    frame(&mut client);
    assert!(matches!(payload(&client), Some(CursorPayload::Macro(_))));
    let macro_grab = cursor_kits(&client);
    client.audio.capture_model_pcm(frames).unwrap();
    frame(&mut client);
    binding(&mut client, "ClearCursor()");
    frame(&mut client);
    assert!(payload(&client).is_none());
    let macro_drop = cursor_kits(&client);

    assert_eq!(
        [pickup, held, put_down, macro_grab, macro_drop],
        [vec![1185], vec![], vec![1202], vec![902], vec![903]],
        "bag pickup / held / bag drop / macro grab / macro drop"
    );
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.0001));
}
