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

pub(super) fn hover(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    key: PickKey,
) {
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

pub(super) fn verify_pick_during_collision_publication(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
) {
    super::gameobject_animation::spawn_northshire_chest(client, engine, elapsed, harness, 259);
    hover(client, engine, elapsed, PickKey::Object(CHEST));
    let before = client.pointer.diagnostics();
    let old_pick = client.picking.publication().unwrap();

    // Stop between a GO's actual retirement and the next collision publication.
    // The cursor is still over exactly the pixels that showed the chest.
    let world = client.world.as_mut().unwrap();
    assert!(world.retire_client_actor(engine, CHEST));
    assert!(!world.client_pick_ready());
    client
        .pointer
        .frame(
            engine,
            Some(world),
            client.session.active_ui_mut(),
            &mut client.picking,
            client.cursor,
            false,
            false,
            true,
        )
        .unwrap();
    assert_eq!(client.picking.publication(), Some(old_pick));
    assert_eq!(client.pointer.diagnostics(), before);
    let mouseover = |client: &Client| {
        client.session.world_ui.as_ref().unwrap().script.world_mouseover()
    };
    assert_eq!(mouseover(client), Some(CHEST));

    let world = client.world.as_mut().unwrap();
    crate::native::objects::refresh_motion_world(
        engine,
        world,
        &mut client.motion,
        &client.session.catalogs,
    )
    .unwrap();
    assert!(world.client_pick_ready());
    client.render(engine).unwrap();
    // Retiring this chest changes dynamic collision and the target under the
    // cursor. The resident terrain which occludes the ray keeps its own revision.
    assert_eq!(client.picking.publication(), Some(old_pick));
    assert_ne!(client.pointer.facts.hovered.map(|o| o.guid), Some(CHEST));
    assert_ne!(mouseover(client), Some(CHEST));
    harness
        .events
        .send(SessionEvent::ObjectDestroyed(CHEST))
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(client, engine, elapsed);
}

#[test]
#[ignore = "requires installed Northshire, stock cursor BLPs and a headless GPU; MemoryNet"]
fn installed_lootable_wolf_shows_the_pouch_at_the_body_and_sends_loot_on_right_click() {
    use winit::event::{ElementState, MouseButton};
    const WOLF: u64 = 0xf130_0000_4500_0001;
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Northshire lootable wolf",
    };
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(start);
    let [x, y, z] = start.position;
    let send = |event| wire.events.send(event).unwrap();
    send(SessionEvent::ObjectCreate {
        guid: WOLF,
        kind: EntityKind::Unit,
        display_id: Some(604),
        position: [x + 2., y + 1.5, z],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, WOLF as u32),
            (1, (WOLF >> 32) as u32),
            (2, 9),
            (3, 69),
            (4, 1f32.to_bits()),
            (22, 60),
            (28, 60),
            (34, 2),
            (35, 14),
            (131, 604),
            (132, 604),
        ])
        .into_created(ObjectType::Unit),
    });
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "wolf model",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(WOLF)
                .is_some()
        },
    );
    let update = |fields: &[(u16, u32)]| {
        send(SessionEvent::ObjectValues {
            guid: WOLF,
            fields: ObjectFields::from_pairs(fields),
        });
        send(SessionEvent::ObjectUpdateEnd);
    };
    update(&[(22, 0)]);
    // Let the model fall to the ground before picking the body.
    for _ in 0..60 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    hover(&mut client, &mut engine, &mut elapsed, PickKey::Unit(WOLF));
    let pixel = client.cursor.unwrap();
    assert_eq!(client.pointer.facts.stem, "Point");
    // The loot rights arrive after death while the pointer stays on the body.
    update(&[(143, 1)]);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        client.pointer.facts.hovered.map(|owner| owner.guid),
        Some(WOLF)
    );
    assert_eq!(client.pointer.facts.stem, "Pickup");
    assert_eq!(client.pointer.diagnostics()["picture"], "Pickup");
    capture(&client, &mut engine, "wolf-loot-pouch");
    for (modifiers, picture) in [
        (winit::keyboard::ModifiersState::SHIFT, "LootAll"),
        (winit::keyboard::ModifiersState::empty(), "Pickup"),
    ] {
        installed_world::record(
            &mut client,
            &engine,
            pixel,
            WindowEvent::ModifiersChanged(modifiers.into()),
        );
        step(&mut client, &mut engine, &mut elapsed);
        assert_eq!(client.pointer.diagnostics()["picture"], picture);
    }
    for state in [ElementState::Pressed, ElementState::Released] {
        installed_world::record(
            &mut client,
            &engine,
            pixel,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Right,
            },
        );
    }
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        wire.commands
            .try_iter()
            .filter(|cmd| matches!(cmd, ClientCommand::Loot { guid: WOLF }))
            .count(),
        1
    );
    update(&[(143, 0)]);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.pointer.diagnostics()["picture"], "Point");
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
                table.insert(HoverTrace, event .. ":" .. (UnitName("mouseover") or "") .. ":"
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
    // Put a real mouse-enabled window over the NPC under the stationary cursor.
    // Its OnEnter owns the item-style tooltip throughout the subsequent world picks.
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run(
                r#"
        HoverBag = CreateFrame("Frame", "HoverBag", UIParent)
        HoverBag:SetAllPoints(UIParent)
        HoverBag:SetFrameStrata("FULLSCREEN_DIALOG")
        HoverBag:EnableMouse(true)
        HoverBag:SetScript("OnEnter", function()
            GameTooltip:SetOwner(this, "ANCHOR_NONE")
            GameTooltip:SetText("Window item")
            GameTooltip:Show()
        end)
    "#,
            )
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    let [x, y] = pixel.unwrap();
    installed_world::record(
        &mut client,
        &mut engine,
        [x, y],
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(x as f64, y as f64),
        },
    );
    for _ in 0..2 {
        step(&mut client, &mut engine, &mut elapsed);
        assert!(client.pointer.facts.hovered.is_none());
        assert_eq!(tip(&client), (true, "Window item".into()));
        let ui = client.session.world_ui.as_ref().unwrap();
        assert!(ui.script.world_mouseover().is_none());
        assert!(ui
            .script
            .eval::<bool>("return not not GameTooltip:IsOwned(HoverBag)")
            .unwrap());
    }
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
