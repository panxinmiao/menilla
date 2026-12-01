//! Ray-pick a merchant, a chest and a dead player's model through the installed UI's WorldFrame.
use super::{
    gameobject_animation::{chest_fixture, CHEST},
    *,
};
use crate::native::pointer::installed_world;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use menilla_session::ClientCommand;
use menilla_world::runtime::source_picking::PickKey;
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, WindowEvent},
};

fn hover(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration, key: PickKey) {
    let guid = match key {
        PickKey::Unit(g) | PickKey::Object(g) => g,
    };
    let position = client
        .session
        .objects()
        .object(guid)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    let pixel = installed_world::target_pixel(client, engine, key, position);
    client.cursor = Some(pixel);
    installed_world::record(
        client,
        engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(pixel[0] as f64, pixel[1] as f64),
        },
    );
    step(client, engine, elapsed);
    assert_eq!(client.pointer.facts.hovered.map(|o| o.guid), Some(guid));
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .world_mouseover(),
        Some(guid)
    );
}

fn tip(client: &Client) -> (bool, String) {
    client.session.world_ui.as_ref().unwrap().script.eval(
        "return GameTooltip:IsVisible() and true or false, GameTooltipTextLeft1:GetText() or ''",
    ).unwrap()
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; stock FrameXML and MemoryNet"]
fn installed_stationary_unit_hover_refreshes_without_reanchoring() {
    use super::npc_greeting::{merchant_fixture, NPC};
    let (mut client, mut engine, mut elapsed, wire, _) = merchant_fixture();
    hover(&mut client, &mut engine, &mut elapsed, PickKey::Unit(NPC));
    let pixel = client.cursor;
    let ui = client.session.world_ui.as_mut().unwrap();
    let unknown = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.eval::<String>(
                r#"
        assert(GameTooltip:IsVisible() and UnitName("mouseover") == UNKNOWNOBJECT)
        assert(GameTooltipTextLeft1:GetText() == UNKNOWNOBJECT)
        HoverTrace = {}
        local anchor = GameTooltip:GetScript("OnTooltipSetDefaultAnchor")
        GameTooltip:SetScript("OnTooltipSetDefaultAnchor", function()
            table.insert(HoverTrace, "anchor")
            if anchor then anchor() end
        end)
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_XP_UPDATE")
        f:RegisterEvent("UNIT_NAME_UPDATE")
        f:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
        f:SetScript("OnEvent", function()
            if event ~= "UNIT_NAME_UPDATE" or arg1 == "mouseover" then
                table.insert(HoverTrace, event .. ":" .. UnitName("mouseover") .. ":"
                    .. (GameTooltipTextLeft1:GetText() or ""))
            end
        end)
        return UNKNOWNOBJECT
    "#,
            )
        })
        .unwrap();
    let xp = |amount| {
        wire.events
            .send(SessionEvent::ObjectValues {
                guid: 0x42,
                fields: ObjectFields::from_pairs(&[(716, amount)]),
            })
            .unwrap();
        wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    };
    capture(&client, &mut engine, "unit-before-name");
    xp(10);
    wire.events
        .send(SessionEvent::CreatureName {
            entry: 38,
            name: Some("北郡商人".into()),
            subname: Some("杂货商".into()),
            creature_type: Some(7),
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            pet_spell_list: 0,
            display_id: 793,
            civilian: false,
            racial_leader: false,
        })
        .unwrap();
    xp(20);
    step(&mut client, &mut engine, &mut elapsed);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.cursor, pixel);
    assert_eq!(client.pointer.facts.hovered.map(|o| o.guid), Some(NPC));
    capture(&client, &mut engine, "unit-after-name");
    assert_eq!(tip(&client), (true, "北郡商人".into()));
    let (trace, subtitle): (Vec<String>, String) = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval("return HoverTrace, GameTooltipTextLeft2:GetText()")
        .unwrap();
    assert_eq!(
        trace,
        [
            format!("PLAYER_XP_UPDATE:{unknown}:{unknown}"),
            "UNIT_NAME_UPDATE:北郡商人:北郡商人".into(),
            "PLAYER_XP_UPDATE:北郡商人:北郡商人".into(),
        ]
    );
    assert_eq!(subtitle, "杂货商");
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; stock FrameXML and MemoryNet"]
fn installed_world_hover_shows_the_chest_and_names_the_corpse_under_a_stationary_cursor() {
    const CORPSE: u64 = 0xf101_0000_0000_1234;
    const OWNER: u64 = 0x73;
    let (mut client, mut engine, mut elapsed, wire) = chest_fixture(259, (1024, 768));
    let display = client.session.catalogs.create.body_display(1, 0).unwrap();
    let send = |e| wire.events.send(e).unwrap();
    send(SessionEvent::GameObjectInfo {
        entry: 153451,
        type_id: 3,
        display_id: 259,
        name: "宝箱".into(),
        data: [0; 24],
    });
    send(SessionEvent::ObjectCreate {
        guid: CORPSE,
        kind: EntityKind::Corpse,
        display_id: Some(display),
        position: [-8947., -134.4, 83.5312],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x81),
            (4, 1f32.to_bits()),
            (6, OWNER as u32),
            (12, display),
            (32, 1 << 8),
        ])
        .into_created(ObjectType::Corpse),
    });
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "corpse model",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(CORPSE)
                .is_some()
        },
    );
    let name_queries = || {
        wire.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::NameQuery { guid: OWNER }))
            .count()
    };
    assert_eq!(
        name_queries(),
        0,
        "seeing the model does not require the owner's name"
    );
    hover(
        &mut client,
        &mut engine,
        &mut elapsed,
        PickKey::Object(CHEST),
    );
    let chest = tip(&client);
    capture(&client, &mut engine, "world-chest");
    hover(
        &mut client,
        &mut engine,
        &mut elapsed,
        PickKey::Unit(CORPSE),
    );
    let initial = tip(&client);
    let first = name_queries();
    step(&mut client, &mut engine, &mut elapsed);
    let repeat = name_queries();
    let pixel = client.cursor;
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.run(r#"
        CorpseLines = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_XP_UPDATE")
        f:SetScript("OnEvent", function()
            table.insert(CorpseLines, GameTooltip:IsVisible() and GameTooltipTextLeft1:GetText() or "")
        end)
    "#).unwrap();
    let xp = |amount| {
        send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(716, amount)]),
        });
        send(SessionEvent::ObjectUpdateEnd);
    };
    xp(10);
    send(SessionEvent::PlayerName {
        guid: OWNER,
        name: "艾琳".into(),
        race: 1,
        class: 1,
        gender: 0,
    });
    xp(20);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.cursor, pixel);
    let corpse = tip(&client);
    capture(&client, &mut engine, "world-corpse");
    let expected = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval::<String>("return format(CORPSE_TOOLTIP, '艾琳')")
        .unwrap();
    eprintln!("hover chest={chest:?} corpse before name={initial:?} after name={corpse:?} queries={first}/{repeat}");
    assert_eq!(chest, (true, "宝箱".into()));
    assert!(!initial.0, "unnamed corpse does not show a plate");
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<Vec<String>>("return CorpseLines")
            .unwrap(),
        ["", &expected]
    );
    assert_eq!(corpse, (true, expected));
    assert_eq!((first, repeat, name_queries()), (1, 0, 0));
}
