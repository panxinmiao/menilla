//! Right-click the installed powder and cannon models and take the powder with stock LootFrame.
use super::*;
use crate::native::pointer::installed_world;
use benilla_protocol::{
    messages::{ItemSpellEntry, ItemUseSpell, LootItem, ObjectType, UseItemTarget},
    EntityKind, ObjectFields,
};
use menilla_session::ClientCommand;
use menilla_world::runtime::source_picking::PickKey;
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
};

const ME: u64 = 0x42;
const POWDER_ITEM: u32 = 5397;
const BAG_ITEM: u64 = 0x4000_0000_0000_1003;

struct Spawn {
    entry: u32,
    low: u32,
    display: u32,
    kind: u32,
    flags: u32,
    position: [f32; 3],
    facing: f32,
    rotation: [f32; 4],
    name: &'static str,
    data: &'static [i32],
}

impl Spawn {
    fn guid(&self) -> u64 {
        0xf110_0000_0000_0000 | (u64::from(self.entry) << 24) | u64::from(self.low)
    }
    fn publish(&self, wire: &Harness) {
        let guid = self.guid();
        let mut data = [0; 24];
        data[..self.data.len()].copy_from_slice(self.data);
        wire.events
            .send(SessionEvent::GameObjectInfo {
                entry: self.entry,
                type_id: self.kind,
                display_id: self.display,
                name: self.name.into(),
                data,
            })
            .unwrap();
        let [x, y, z] = self.position;
        let [qx, qy, qz, qw] = self.rotation;
        wire.events
            .send(SessionEvent::ObjectCreate {
                guid,
                kind: EntityKind::GameObject,
                display_id: Some(self.display),
                position: self.position,
                orientation: self.facing,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[
                    (0, guid as u32),
                    (1, (guid >> 32) as u32),
                    (2, 0x21),
                    (3, self.entry),
                    (4, 1f32.to_bits()),
                    (8, self.display),
                    (9, self.flags),
                    (10, qx.to_bits()),
                    (11, qy.to_bits()),
                    (12, qz.to_bits()),
                    (13, qw.to_bits()),
                    (14, 1),
                    (15, x.to_bits()),
                    (16, y.to_bits()),
                    (17, z.to_bits()),
                    (18, self.facing.to_bits()),
                    (21, self.kind),
                    (23, 100),
                ])
                .into_created(ObjectType::GameObject),
            })
            .unwrap();
    }
}

// VMaNGOS map 36 spawns and templates, with the names returned by the zhCN realm.
const POWDER: Spawn = Spawn {
    entry: 17155,
    low: 26203,
    display: 33,
    kind: 3,
    flags: 0,
    position: [-106.409, -617.284, 13.8495],
    facing: -0.767945,
    rotation: [0., 0., 0.374607, -0.927184],
    name: "迪菲亚火药",
    data: &[57, 2882, 0, 1, 0, 0, 619],
};
const CANNON: Spawn = Spawn {
    entry: 16398,
    low: 26205,
    display: 245,
    kind: 10,
    flags: 0,
    position: [-107.562, -659.674, 7.21211],
    facing: -0.890294,
    rotation: [-0.002224, 0.0111, -0.430507, 0.902516],
    name: "迪菲亚火炮",
    data: &[83, 0, 0, 0, 1],
};
const DOOR: Spawn = Spawn {
    entry: 16397,
    low: 30534,
    display: 394,
    kind: 0,
    flags: 34,
    position: [-100.502, -668.771, 7.41049],
    facing: 1.81514,
    rotation: [0., 0., 0.788011, 0.615662],
    name: "铁皮门",
    data: &[0, 202],
};

fn click(client: &mut Client, engine: &Engine, pixel: [f32; 2], button: MouseButton) {
    let device_id = DeviceId::dummy();
    client.cursor = Some(pixel);
    installed_world::record(
        client,
        engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id,
            position: PhysicalPosition::new(pixel[0] as f64, pixel[1] as f64),
        },
    );
    for state in [ElementState::Pressed, ElementState::Released] {
        installed_world::record(
            client,
            engine,
            pixel,
            WindowEvent::MouseInput {
                device_id,
                state,
                button,
            },
        );
    }
}

fn right_click_object(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    spawn: &Spawn,
) {
    world_tooltip::hover(client, engine, elapsed, PickKey::Object(spawn.guid()));
    click(client, engine, client.cursor.unwrap(), MouseButton::Right);
    step(client, engine, elapsed);
}

fn powder_template() -> SessionEvent {
    let mut info = crate::client::tests::item_info(POWDER.name);
    info.class = 13;
    info.flags = 64;
    info.display_info_id = 7828;
    info.max_count = 1;
    info.stackable = 1;
    info.spell_charges_0 = -1;
    info.spells = vec![ItemSpellEntry {
        index: 0,
        spell_id: 6250,
        trigger: 0,
        charges: -1,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    }];
    info.use_spell = Some(ItemUseSpell {
        spell_id: 6250,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    });
    SessionEvent::ItemTemplate {
        entry: POWDER_ITEM,
        info: Some(Box::new(info)),
    }
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_deadmines_powder_stock_loot_and_cannon_key() {
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture_at_size(
        Destination {
            map: 36,
            position: [-109., -616., 13.85],
            orientation: -1.0,
            label: "Deadmines powder room",
        },
        None,
        [SessionEvent::SpellLearned { spell_id: 3365 }],
        (960, 640),
    );
    let send = |event| wire.events.send(event).unwrap();
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run(
                r#"
        local listener = CreateFrame("Frame")
        listener:RegisterEvent("UI_ERROR_MESSAGE")
        listener:SetScript("OnEvent", function() CannonLastError = arg1 end)
    "#,
            )
        })
        .unwrap();
    for spawn in [&POWDER, &CANNON, &DOOR] {
        spawn.publish(&wire);
    }
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "powder barrel and picking",
        |c| {
            c.world.as_ref().is_some_and(|w| {
                w.client_actor_root(POWDER.guid()).is_some() && w.client_pick_ready()
            })
        },
    );
    wire.commands.try_iter().for_each(drop);
    right_click_object(&mut client, &mut engine, &mut elapsed, &POWDER);
    let commands: Vec<_> = wire.commands.try_iter().collect();
    assert!(
        commands.iter().any(|c| matches!(c,
            ClientCommand::CastSpellGameObject { spell_id: 3365, go_guid } if *go_guid == POWDER.guid()
        )),
        "powder right-click: {commands:?}"
    );
    send(SessionEvent::SpellStart {
        caster: ME,
        spell_id: 3365,
        cast_flags: 0,
        cast_time_ms: 5000,
        target: None,
        ammo_display_id: None,
    });
    send(SessionEvent::CastResult {
        spell_id: 3365,
        success: true,
        reason: None,
        arg: None,
    });
    send(SessionEvent::SpellGo {
        caster: ME,
        spell_id: 3365,
        cast_flags: 0,
        hits: vec![],
        misses: vec![],
        target: None,
        go_target: Some(POWDER.guid()),
        target_mask: 0x800,
        source: None,
        dest: None,
        ammo_display_id: None,
        item_caster: None,
        unit_caster: ME,
    });
    send(SessionEvent::LootResponse {
        guid: POWDER.guid(),
        // EffectOpenLock uses LOOT_SKINNING, which Player::SendLoot maps to wire type 2.
        loot_type: benilla_protocol::messages::loot_type::PICKPOCKETING,
        gold: 0,
        items: vec![LootItem {
            slot: 0,
            item_id: POWDER_ITEM,
            count: 1,
            display_info_id: 7828,
            random_property_id: 0,
            slot_type: 0,
        }],
    });
    step(&mut client, &mut engine, &mut elapsed);
    let queries: Vec<_> = wire.commands.try_iter().collect();
    assert!(
        queries.iter().any(|c| matches!(
            c,
            ClientCommand::ItemQuery {
                entry: POWDER_ITEM,
                ..
            }
        )),
        "cold loot template: {queries:?}"
    );
    send(powder_template());
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.resolve();
    let (x,y): (f32,f32) = ui.script.eval(r#"
        assert(LootFrame:IsVisible() and LootButton1:IsVisible(), "stock loot button missing")
        assert(LootButton1Text:GetText() == "迪菲亚火药", "cold loot row has no powder name")
        local k=LootButton1:GetEffectiveScale()/2
        return (LootButton1:GetLeft()+LootButton1:GetRight())*k,(LootButton1:GetBottom()+LootButton1:GetTop())*k
    "#).unwrap();
    let scale = engine.size().1 as f32 / 768.;
    let pixel = [x * scale * ui.source_screen().stretch, (768. - y) * scale];
    capture(&client, &mut engine, "deadmines-powder-loot");
    click(&mut client, &engine, pixel, MouseButton::Left);
    step(&mut client, &mut engine, &mut elapsed);
    let commands: Vec<_> = wire.commands.try_iter().collect();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ClientCommand::AutostoreLootItem { slot: 0 })),
        "stock loot click: {commands:?}"
    );
    send(SessionEvent::LootRemoved { slot: 0 });
    send(SessionEvent::LootReleaseResponse {
        guid: POWDER.guid(),
        result: 1,
    });
    send(SessionEvent::Teleport {
        guid: ME,
        counter: 1,
        position: [-110., -658.5, 7.21],
        orientation: -0.46,
    });
    step(&mut client, &mut engine, &mut elapsed);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "cannon actor and picking",
        |c| {
            !c.session.controller().borrow().settling()
                && c.world.as_ref().is_some_and(|w| {
                    w.client_actor_root(CANNON.guid()).is_some() && w.client_pick_ready()
                })
        },
    );
    right_click_object(&mut client, &mut engine, &mut elapsed, &CANNON);
    assert!(
        !wire.commands.try_iter().any(|c| matches!(
            c,
            ClientCommand::UseItem { .. } | ClientCommand::GameObjUse { .. }
        )),
        "seeing loot is insufficient to fire the cannon"
    );
    let ui = client.session.world_ui.as_ref().unwrap();
    assert!(ui.script.eval::<bool>(
        r#"return CannonLastError == string.format(ERR_USE_LOCKED_WITH_ITEM_S, "迪菲亚火药")"#
    ).unwrap(), "empty backpack shows the localized powder requirement");
    send(SessionEvent::ItemCreate {
        guid: BAG_ITEM,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (0, BAG_ITEM as u32),
            (1, (BAG_ITEM >> 32) as u32),
            (2, 3),
            (3, POWDER_ITEM),
            (6, ME as u32),
            (8, ME as u32),
            (14, 1),
            (16, u32::MAX),
        ])
        .into_created(ObjectType::Item),
    });
    send(SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(532, BAG_ITEM as u32), (533, (BAG_ITEM >> 32) as u32)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run("assert(string.find(GetContainerItemLink(0,1), 'item:5397:'))")
        })
        .unwrap();
    right_click_object(&mut client, &mut engine, &mut elapsed, &CANNON);
    let commands: Vec<_> = wire.commands.try_iter().collect();
    assert!(
        commands.iter().any(|c| matches!(c,
            ClientCommand::UseItem {
                bag_index: 0xff, slot: 23, spell_index: 0, target: UseItemTarget::Object(guid),
            } if *guid == CANNON.guid()
        )),
        "cannon right-click: {commands:?}"
    );
    let state = |client: &Client| {
        client
            .session
            .objects()
            .object(DOOR.guid())
            .unwrap()
            .fields
            .gameobject_state()
    };
    assert_eq!(state(&client), Some(1));
    // The instance script runs on the server when Opening the Cannon succeeds.
    // The ironclad door uses UseDoorOrButton(0, true), selecting the alternative pose.
    send(SessionEvent::CastResult {
        spell_id: 6250,
        success: true,
        reason: None,
        arg: None,
    });
    send(SessionEvent::SpellGo {
        caster: ME,
        spell_id: 6250,
        cast_flags: 0,
        hits: vec![],
        misses: vec![],
        target: None,
        go_target: Some(CANNON.guid()),
        target_mask: 0x800,
        source: None,
        dest: None,
        ammo_display_id: None,
        item_caster: Some(BAG_ITEM),
        unit_caster: ME,
    });
    send(SessionEvent::ObjectValues {
        guid: DOOR.guid(),
        fields: ObjectFields::from_pairs(&[(9, DOOR.flags | 1), (14, 2)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(state(&client), Some(2));
    let allocation = client
        .session
        .objects()
        .object(DOOR.guid())
        .unwrap()
        .allocation;
    let animation = client
        .world
        .as_ref()
        .unwrap()
        .client_gameobject_animation(menilla_world::effects::client::Owner {
            guid: DOOR.guid(),
            allocation,
        })
        .expect("Ironclad Door attached to its installed model");
    assert_eq!(animation.facts(), Some((2, Some(150))));
    // Deadminedoor01.m2 has a roughly 8.4 s Destroy sequence, then Destroyed.
    for _ in 0..300 {
        if animation.facts() == Some((2, Some(151))) {
            break;
        }
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(animation.facts(), Some((2, Some(151))));
    capture(&client, &mut engine, "deadmines-cannon-fired");
}
