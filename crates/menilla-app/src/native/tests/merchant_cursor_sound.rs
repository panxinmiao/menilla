//! Previewing stock through the original merchant calls never buys the row.
use super::*;
use benilla_protocol::{
    guid,
    messages::{ObjectType, VendorItem},
    EntityKind, ObjectFields,
};
use benilla_ui::script::CursorPayload;
use menilla_session::ClientCommand;

#[test]
#[ignore = "requires installed stock UI via MYTH_WOW_DATA, WOW_NOSOUND=1 and a headless GPU"]
fn installed_merchant_cursor_plays_preview_gestures_without_buying() {
    const ENTRY: u32 = 9_600_106;
    const VENDOR: u64 = ((guid::HIGH_UNIT as u64) << 48) | (38 << 24) | 1;
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, h, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Northshire merchant preview sounds",
    });
    let mut frame = |c: &mut Client| step(c, &mut engine, &mut elapsed);
    let send = |event| h.events.send(event).unwrap();
    let bind = |c: &mut Client, chunk: &str| {
        let ui = c.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run_binding(chunk))
            .unwrap();
    };
    let kits = |c: &Client| {
        let mut ids: Vec<_> = c
            .audio
            .source_observed_channels()
            .into_iter()
            .map(|channel| channel.0)
            .filter(|id| matches!(id, 895 | 902 | 903 | 1185 | 1202))
            .collect();
        ids.sort_unstable();
        ids
    };
    let preview = |c: &Client| matches!(c.session.world_ui.as_ref().unwrap().script.cursor_payload(), Some(CursorPayload::Merchant(row)) if row.item_id == ENTRY);
    let wire = || {
        let mut queries = 0;
        for command in h.commands.try_iter() {
            match command {
                ClientCommand::ItemQuery { entry: ENTRY, guid } => {
                    assert_eq!(guid, VENDOR);
                    queries += 1;
                }
                ClientCommand::BuyItem { .. }
                | ClientCommand::BuyItemInSlot { .. }
                | ClientCommand::SellItem { .. } => {
                    panic!("preview sent a transaction: {command:?}")
                }
                _ => {}
            }
        }
        queries
    };
    let mut info = crate::client::tests::item_info("Merchant cloth");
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
    let display_id = info.display_info_id;
    let open = || {
        send(SessionEvent::VendorInventory {
            vendor: VENDOR,
            items: vec![VendorItem {
                slot: 1,
                entry: ENTRY,
                display_id,
                current_count: 8,
                price: 37,
                max_durability: 0,
                buy_count: 1,
            }],
        })
    };
    send(SessionEvent::ObjectCreate {
        guid: VENDOR,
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
            (35, 11),
            (131, 49),
            (147, 4),
        ])
        .into_created(ObjectType::Unit),
    });
    send(SessionEvent::ObjectUpdateEnd);
    open();
    frame(&mut client);
    assert_eq!(
        wire(),
        1,
        "the stock merchant row asks for its missing template"
    );
    bind(
        &mut client,
        "assert(MerchantFrame:IsVisible()); PickupMerchantItem(1)",
    );
    frame(&mut client);
    assert!(preview(&client));
    assert!(kits(&client).is_empty());
    assert_eq!(wire(), 0);
    send(SessionEvent::ItemTemplate {
        entry: ENTRY,
        info: Some(Box::new(info)),
    });
    frame(&mut client);
    assert!(preview(&client));
    assert!(
        kits(&client).is_empty(),
        "a late template cannot replay an old pickup"
    );
    bind(&mut client, "CloseMerchant()");
    frame(&mut client);
    assert!(!preview(&client));
    assert_eq!(kits(&client), [903, 1202]);
    let frames = client.audio.status().sample_rate as usize * 2;
    client.audio.capture_model_pcm(frames).unwrap();
    frame(&mut client);
    open();
    frame(&mut client);
    bind(&mut client, "PickupMerchantItem(1)");
    frame(&mut client);
    assert!(preview(&client));
    assert_eq!(kits(&client), [1185]);
    assert_eq!(wire(), 0);
}
