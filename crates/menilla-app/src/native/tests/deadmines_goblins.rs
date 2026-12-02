use super::*;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};

struct Goblin {
    entry: u32,
    spawn: u32,
    name: &'static str,
    display: u32,
    baked_body: &'static str,
    position: [f32; 3],
    orientation: f32,
    main_hand: u32,
    ranged: Option<u32>,
    label: &'static str,
}

#[test]
#[ignore = "requires the installed Deadmines, stock bindings and a headless GPU"]
fn installed_deadmines_goblin_engineer_and_craftsman_draw_and_can_be_tab_targeted() {
    // VMaNGOS map 36 foundry spawns, creature equipment and the corresponding original
    // CreatureDisplayInfoExtra textures. The engineer carries items 1911 and
    // 2552. The craftsman carries item 1906.
    for goblin in [
        Goblin {
            entry: 622,
            spawn: 79198,
            name: "地精工程师",
            display: 7109,
            baked_body: "f6e5ee197f692a9b42e3d1ccd3b700e.blp",
            position: [-207.133, -551.25, 19.3065],
            orientation: 0.779517,
            main_hand: 7494,
            ranged: Some(6593),
            label: "deadmines-goblin-engineer",
        },
        Goblin {
            entry: 1731,
            spawn: 79197,
            name: "地精工匠",
            display: 7110,
            baked_body: "b0c3928bb90ab9717a4951cb6468018.blp",
            position: [-210.095, -552.754, 19.3065],
            orientation: 3.36937,
            main_hand: 12236,
            ranged: None,
            label: "deadmines-goblin-craftsman",
        },
    ] {
        verify_goblin(goblin);
    }
}

fn verify_goblin(goblin: Goblin) {
    let guid = 0xf130_0000_0000_0000 | (u64::from(goblin.entry) << 24) | u64::from(goblin.spawn);
    let [x, y, z] = goblin.position;
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(Destination {
        map: 36,
        position: [x, y + 7., z],
        orientation: 1.5 * std::f32::consts::PI,
        label: "Deadmines goblin foundry",
    });
    let send = |event| wire.events.send(event).unwrap();
    send(SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: Some(goblin.display),
        position: goblin.position,
        orientation: goblin.orientation,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, guid as u32),
            (1, (guid >> 32) as u32),
            (2, 9),
            (3, goblin.entry),
            (4, 1f32.to_bits()),
            (22, 1251),
            (28, 1251),
            (34, 18),
            (35, 17),
            (37, goblin.main_hand),
            (39, goblin.ranged.unwrap_or(0)),
            (40, u32::from_le_bytes([2, 4, 2, 13])),
            (41, 7),
            (
                44,
                goblin
                    .ranged
                    .map_or(0, |_| u32::from_le_bytes([2, 3, 1, 26])),
            ),
            (46, 64),
            (131, goblin.display),
            (132, goblin.display),
        ])
        .into_created(ObjectType::Unit),
    });
    send(SessionEvent::ObjectUpdateEnd);
    send(SessionEvent::CreatureName {
        entry: goblin.entry,
        name: Some(goblin.name.into()),
        subname: None,
        creature_type: Some(7),
        pet_family: 0,
        rank: 1,
        type_flags: 0,
        pet_spell_list: 0,
        display_id: goblin.display,
        civilian: false,
        racial_leader: false,
    });
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "goblin published",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_portrait(guid)
                .is_some()
        },
    );
    let portrait = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_portrait(guid)
        .unwrap();
    assert_eq!(portrait.display, goblin.display);
    let appearance = &portrait.decoded.metadata["appearance"];
    assert_eq!(appearance["race"], 9);
    let texture = format!("Textures\\BakedNpcTextures\\{}", goblin.baked_body);
    let textures = appearance["body_texture_sources"].as_array().unwrap();
    assert!(textures.contains(&serde_json::Value::String(texture)));
    let ui = client.session.world_ui.as_mut().unwrap();
    let bound = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.execute_binding("TARGETNEARESTENEMY", true)
        })
        .unwrap();
    assert!(bound);
    let name = ui
        .script
        .hosted(&mut ui.host, |s| {
            s.eval::<String>("return UnitName('target')")
        })
        .unwrap();
    assert_eq!(name, goblin.name);
    step(&mut client, &mut engine, &mut elapsed);
    let mask = super::deadmines_door::door_mask(
        &mut client,
        &mut engine,
        elapsed,
        guid,
        [x, y + 4., z + 1.6],
        [x, y, z + 0.85],
        goblin.label,
    );
    assert!(mask.iter().filter(|&&visible| visible).count() > 100);
}
