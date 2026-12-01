//! The stock interface changes the live model before the server confirms its hide bits.
use super::*;
use benilla_protocol::{field::FIELD_PLAYER_FLAGS, ObjectFields};
use menilla_session::ClientCommand;

const ME: u64 = 0x42;
const PEER: u64 = 0x43;
const HEAD: u16 = 260;
const BACK: u16 = HEAD + 12 * 14;
const HELM: u32 = 900_081;
const CLOAK: u32 = 900_082;

fn equipment(client: &Client, guid: u64) -> Option<(bool, bool)> {
    let actor = client.world.as_ref()?.client_actor_portrait(guid)?;
    let uses = |path: &str| {
        actor.model.source_batches().any(|mesh| {
            !mesh.indices.is_empty()
                && mesh
                    .texture
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(path))
        })
    };
    Some((
        uses(r"Item\ObjectComponents\Head\Helm_Plate_D_02Silver.blp"),
        uses(r"Item\ObjectComponents\Cape\Cape_Mage_A_01Red.blp"),
    ))
}

fn stock(client: &mut Client, lua: &str) {
    let ui = client.session.world_ui.as_mut().expect("stock world frame");
    ui.script.hosted(&mut ui.host, |s| s.run(lua)).unwrap();
}

fn toggles(harness: &Harness) -> Vec<&'static str> {
    harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ToggleHelm => Some("helm"),
            ClientCommand::ToggleCloak => Some("cloak"),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_stock_helm_and_cloak_redress_the_player_before_the_server_reply() {
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "worn equipment",
    };
    let (mut client, mut engine, mut elapsed, harness, mut peer) =
        transfer_fixture_at_size(start, None, [], (1024, 768));
    let send = |event| harness.events.send(event).unwrap();
    let update = |pairs: &[(u16, u32)]| {
        send(SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(pairs),
        });
        send(SessionEvent::ObjectUpdateEnd);
    };
    let slots = [(HEAD, HELM), (BACK, CLOAK)];
    if let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        ..
    } = &mut peer
    {
        *guid = PEER;
        position[1] += 4.;
        fields.merge(ObjectFields::from_pairs(&slots));
    }
    send(peer);
    update(&slots);
    for (entry, display, inventory_type) in [(HELM, 1128, 1), (CLOAK, 13986, 16)] {
        let mut info = crate::client::tests::item_info("Fixture armor");
        info.class = 4;
        info.display_info_id = display;
        info.inventory_type = inventory_type;
        send(SessionEvent::ItemTemplate {
            entry,
            info: Some(Box::new(info)),
        });
    }
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "visible helmet and cloak",
        |c| {
            [ME, PEER]
                .into_iter()
                .all(|guid| equipment(c, guid) == Some((true, true)))
        },
    );

    capture(&client, &mut engine, "equipped-before-options");

    // The installed Interface Options rows stage a flag and the OK button calls its setter.
    stock(
        &mut client,
        r#"
        UIOptionsFrame:Show()
        assert(UIOptionsFrameCheckButton20:GetChecked() and UIOptionsFrameCheckButton31:GetChecked())
        UIOptionsFrameCheckButton20:Click()
        UIOptionsFrameCheckButton31:Click()
        UIOptionsFrameOkay:Click()
        HideUIPanel(GameMenuFrame)
        assert(ShowingHelm() == 1 and ShowingCloak() == 1)
    "#,
    );
    let mut issued = toggles(&harness);
    issued.sort_unstable();
    assert_eq!(
        issued,
        ["cloak", "helm"],
        "both options sent at the stock OK click"
    );
    stock(&mut client, "ShowCloak(0) ShowHelm(0)");
    assert_eq!(
        toggles(&harness),
        ["cloak", "helm"],
        "the unchanged wire flags still owe both toggles"
    );
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "local hide before reply",
        |c| equipment(c, ME) == Some((false, false)),
    );
    capture(&client, &mut engine, "equipped-hidden");
    assert_eq!(equipment(&client, PEER), Some((true, true)));

    update(&[(FIELD_PLAYER_FLAGS, 0xc00)]);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(equipment(&client, ME), Some((false, false)));
    stock(
        &mut client,
        r#"
        assert(ShowingHelm() == nil and ShowingCloak() == nil)
        ShowHelm(0) ShowCloak(0)
        ShowHelm(1) ShowCloak(1)
        assert(ShowingHelm() == nil and ShowingCloak() == nil)
    "#,
    );
    assert_eq!(toggles(&harness), ["helm", "cloak"]);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "reattached before reply",
        |c| equipment(c, ME) == Some((true, true)),
    );
    update(&[(FIELD_PLAYER_FLAGS, 0)]);
    step(&mut client, &mut engine, &mut elapsed);
    stock(
        &mut client,
        "assert(ShowingHelm() == 1 and ShowingCloak() == 1)",
    );
    assert_eq!(equipment(&client, PEER), Some((true, true)));
}
