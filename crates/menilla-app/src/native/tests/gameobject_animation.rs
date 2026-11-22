//! Confirmed GAMEOBJECT_STATE transitions through the real native actor mixer.
use super::*;
use benilla_protocol::{ObjectFields, field::FIELD_GAMEOBJECT_STATE};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_gameobject_chest_plays_wire_open_and_close_before_their_rest_poses() {
    const CHEST: u64 = 0xF110_0000_0000_0071;
    const DISPLAY: u32 = 1; // Original Chest02.m2, owns IDs 146..149.
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Elwynn chest",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    harness
        .events
        .send(SessionEvent::ObjectCreate {
            guid: CHEST,
            kind: benilla_protocol::EntityKind::GameObject,
            display_id: Some(DISPLAY),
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
                (8, DISPLAY),
                (13, 1f32.to_bits()),
                (FIELD_GAMEOBJECT_STATE, 1),
                (21, 3),
            ])
            .into_created(benilla_protocol::messages::ObjectType::GameObject),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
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

    let model_root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(CHEST)
        .unwrap();
    let enabled = |engine: &Engine, clip: &str| {
        engine
            .scene_manager
            .active_scene()
            .unwrap()
            .animation_mixers
            .get(model_root)
            .unwrap()
            .get_action(clip)
            .is_some_and(|action| action.enabled && action.weight > 0.)
    };
    assert!(enabled(&engine, "anim_147_seq_0"));
    assert!(
        !enabled(&engine, "anim_148_seq_2"),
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
        assert!(enabled(&engine, travel), "the wire edge starts {travel}");
        assert!(
            !enabled(&engine, rest),
            "arrival at {rest} waits for the motion's window"
        );

        for _ in 0..24 {
            step(&mut client, &mut engine, &mut elapsed);
        }
        assert!(enabled(&engine, rest));
        assert!(!enabled(&engine, travel));
        assert_eq!(
            client.world.as_ref().unwrap().client_actor_root(CHEST),
            Some(model_root)
        );
    }
}
