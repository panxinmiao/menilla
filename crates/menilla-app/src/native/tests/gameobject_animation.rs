//! Confirmed GAMEOBJECT_STATE transitions through the real native actor mixer.
use super::*;
use benilla_protocol::{
    field::FIELD_GAMEOBJECT_STATE, messages::ObjectType, EntityKind, ObjectFields,
};

pub(super) fn world_object(
    guid: u64,
    pos: [f32; 3],
    facing: f32,
    display: u32,
    kind: u32,
) -> SessionEvent {
    let (sin, cos) = (facing * 0.5).sin_cos();
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::GameObject,
        display_id: Some(display),
        position: pos,
        orientation: facing,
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
            (3, ((guid >> 24) & 0xFFFFFF) as u32),
            (4, 1f32.to_bits()),
            (8, display),
            (12, sin.to_bits()),
            (13, cos.to_bits()),
            (14, 1),
            (15, pos[0].to_bits()),
            (16, pos[1].to_bits()),
            (17, pos[2].to_bits()),
            (18, facing.to_bits()),
            (21, kind),
            (24, 100),
        ])
        .into_created(ObjectType::GameObject),
    }
}

pub(super) const CHEST: u64 = 0xF110_0000_0000_0071;

#[test]
#[ignore = "requires installed Deadmines and TreasureChest01 M2; Metal, MemoryNet"]
fn installed_smites_chest_keeps_its_model_idle_without_a_state_handler() {
    // ClassicDB z2815, map 36. This chest-shaped prop is GENERIC (type 5).
    let guid = 0xF110_0000_0000_0000 | (144111 << 24) | 3600020;
    let pos = [2.69086, -781.633, 9.76985];
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(Destination {
        map: 36,
        position: [pos[0] + 4., pos[1], pos[2]],
        orientation: 2.33874,
        label: "Mr. Smite's Chest",
    });
    wire.events
        .send(world_object(guid, pos, 2.33874, 259, 5))
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "Mr. Smite's Chest",
        |c| c.world.as_ref().unwrap().client_actor_root(guid).is_some(),
    );
    // The M2 maps id 0 to Closed (147, slot 3), a looping 133 ms clip.
    // File slot 0 is Open, and the ACTIVE state's rest is Opened (149).
    let idle_clock = |c: &Client, engine: &Engine| {
        let root = c.world.as_ref().unwrap().client_actor_root(guid).unwrap();
        let mixer = engine
            .scene_manager
            .active_scene()
            .unwrap()
            .animation_mixers
            .get(root)
            .unwrap();
        let idle = mixer.get_action("anim_147_seq_3").unwrap();
        assert!(idle.enabled && idle.weight > 0.);
        (idle.playback_instance(), idle.completed_cycles())
    };
    let active_state = || SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_STATE, 0)]),
    };
    let instance = idle_clock(&client, &engine).0;
    wire.events.send(active_state()).unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..12 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    let (current, cycles) = idle_clock(&client, &engine);
    assert_eq!(current, instance);
    assert!(
        cycles >= 2,
        "the decorative chest's idle ended after {cycles} cycles"
    );

    // Stream the same model back with ACTIVE already set when it becomes visible.
    wire.events
        .send(SessionEvent::ObjectDestroyed(guid))
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "prop removed",
        |c| c.world.as_ref().unwrap().client_actor_root(guid).is_none(),
    );
    wire.events
        .send(world_object(guid, pos, 2.33874, 259, 5))
        .unwrap();
    wire.events.send(active_state()).unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "active prop streamed in",
        |c| c.world.as_ref().unwrap().client_actor_root(guid).is_some(),
    );
    assert_eq!(
        client
            .session
            .objects()
            .object(guid)
            .unwrap()
            .fields
            .gameobject_state(),
        Some(0)
    );
    idle_clock(&client, &engine);
}

pub(super) fn chest_fixture(display: u32, size: (u32, u32)) -> (Client, Engine, Duration, Harness) {
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Elwynn chest",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture_at_size(start, None, [], size);
    spawn_northshire_chest(&mut client, &mut engine, &mut elapsed, &harness, display);
    (client, engine, elapsed, harness)
}

pub(super) fn spawn_northshire_chest(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    display: u32,
) {
    harness
        .events
        .send(SessionEvent::ObjectCreate {
            guid: CHEST,
            kind: benilla_protocol::EntityKind::GameObject,
            display_id: Some(display),
            position: [-8947., -131., 83.5312],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 0x21),
                (3, 153451),
                (4, 1f32.to_bits()),
                (8, display),
                (13, 1f32.to_bits()),
                (FIELD_GAMEOBJECT_STATE, 1),
                (21, 3),
            ])
            .into_created(benilla_protocol::messages::ObjectType::GameObject),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        client,
        engine,
        elapsed,
        "chest actor",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(CHEST)
                .is_some()
        },
    );
}

fn chest_enabled(client: &Client, engine: &Engine, clip: &str) -> bool {
    let model_root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(CHEST)
        .unwrap();
    engine
        .scene_manager
        .active_scene()
        .unwrap()
        .animation_mixers
        .get(model_root)
        .unwrap()
        .get_action(clip)
        .is_some_and(|action| action.enabled && action.weight > 0.)
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_gameobject_chest_plays_wire_open_and_close_before_their_rest_poses() {
    let (mut client, mut engine, mut elapsed, harness) = chest_fixture(1, (512, 384));
    let model_root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(CHEST)
        .unwrap();
    assert!(chest_enabled(&client, &engine, "anim_147_seq_0"));
    assert!(
        !chest_enabled(&client, &engine, "anim_148_seq_2"),
        "first sight seats the closed rest pose"
    );

    for (state, travel, rest) in [
        (0, "anim_148_seq_2", "anim_149_seq_1"),
        (1, "anim_146_seq_3", "anim_147_seq_0"),
    ] {
        harness
            .events
            .send(SessionEvent::ObjectValues {
                guid: CHEST,
                fields: ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_STATE, state)]),
            })
            .unwrap();
        harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
        // Give the mixer time to cross the first portion of any authored blend.
        for _ in 0..4 {
            step(&mut client, &mut engine, &mut elapsed);
        }
        assert!(
            chest_enabled(&client, &engine, travel),
            "the wire edge starts {travel}"
        );
        assert!(
            !chest_enabled(&client, &engine, rest),
            "arrival at {rest} waits for the motion's window"
        );

        for _ in 0..24 {
            step(&mut client, &mut engine, &mut elapsed);
        }
        assert!(chest_enabled(&client, &engine, rest));
        assert!(!chest_enabled(&client, &engine, travel));
        assert_eq!(
            client.world.as_ref().unwrap().client_actor_root(CHEST),
            Some(model_root)
        );
    }
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_gameobject_prediction_and_custom_animation_use_the_live_chest() {
    // TreasureChest01.m2 authors Open/Close, both rests and Custom0/1.
    let (mut client, mut engine, mut elapsed, harness) = chest_fixture(259, (512, 384));
    let send = |event| harness.events.send(event).unwrap();
    let player = client.session.objects().active_player().unwrap();
    let spell_go = |caster, spell_id| SessionEvent::SpellGo {
        caster,
        spell_id,
        cast_flags: 0,
        hits: vec![],
        misses: vec![],
        target: None,
        go_target: Some(CHEST),
        target_mask: 0x800,
        source: None,
        dest: None,
        ammo_display_id: None,
        item_caster: None,
        unit_caster: caster,
    };
    let facts = |client: &Client| {
        let object = client.session.objects().object(CHEST).unwrap().allocation;
        client
            .world
            .as_ref()
            .unwrap()
            .client_gameobject_animation(menilla_world::effects::client::Owner {
                guid: CHEST,
                allocation: object,
            })
            .unwrap()
            .facts()
            .unwrap()
    };
    assert_eq!(facts(&client), (1, Some(147)));
    send(spell_go(0x99, 133)); // A real row with no open-lock effect.
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(facts(&client), (1, Some(147)));

    send(SessionEvent::GameObjectCustomAnim {
        guid: CHEST,
        anim_id: 0,
    });
    send(SessionEvent::GameObjectCustomAnim {
        guid: CHEST,
        anim_id: 4,
    });
    send(spell_go(player, 3365)); // Original Opening with an explicit GO target.
    for _ in 0..4 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(facts(&client), (0, Some(153)));
    assert!(chest_enabled(&client, &engine, "anim_153_seq_5"));
    assert_eq!(
        client
            .session
            .objects()
            .object(CHEST)
            .unwrap()
            .fields
            .gameobject_state(),
        Some(1)
    );

    send(SessionEvent::GameObjectCustomAnim {
        guid: CHEST,
        anim_id: 2,
    }); // Model has no Custom2.
    send(SessionEvent::LootResponse {
        guid: CHEST,
        loot_type: 1,
        gold: 15,
        items: vec![],
    });
    for _ in 0..27 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(facts(&client), (0, Some(149)));
    assert!(chest_enabled(&client, &engine, "anim_149_seq_1"));
    harness.commands.try_iter().for_each(drop);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |script| {
        assert_eq!(script.eval::<u32>("return GetNumLootItems()").unwrap(), 1);
        script.run_binding("CloseLoot()").unwrap();
    });
    assert!(harness.commands.try_iter().any(|command| {
        matches!(
            command,
            menilla_session::ClientCommand::LootRelease { guid: CHEST }
        )
    }));
    for _ in 0..4 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(facts(&client), (1, Some(146)));
    assert!(chest_enabled(&client, &engine, "anim_146_seq_2"));

    send(spell_go(0x99, 3365)); // The opener also works for an unstreamed remote caster.
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(facts(&client), (0, Some(148)));
    send(SessionEvent::GameObjectResetState { guid: CHEST });
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(facts(&client), (1, Some(146)));

    let allocation = client.session.objects().object(CHEST).unwrap().allocation;
    send(SessionEvent::ObjectDestroyed(CHEST));
    send(SessionEvent::GameObjectCustomAnim {
        guid: CHEST,
        anim_id: 0,
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    // Closing still pins the chest at the destroy packet. The following
    // Custom0 therefore reaches the same model and replaces the closing play.
    assert_eq!(facts(&client), (1, Some(153)));
    assert_eq!(client.session.objects().object(CHEST).unwrap().allocation, allocation);
    for _ in 0..27 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(client.session.objects().object(CHEST).is_none());
    assert_eq!(client.session.objects().released(CHEST).unwrap().allocation, allocation);
}
