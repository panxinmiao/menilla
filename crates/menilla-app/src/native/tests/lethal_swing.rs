//! Lethal attacks reach the real stock player's animation driver.
use super::*;
use benilla_protocol::{
    messages::{AttackerState, ObjectType},
    EntityKind, ObjectFields,
};

const PLAYER: u64 = 0x42;
const VICTIM: u64 = 0xf130_0018_5900_0001;
const HEROIC_STRIKE: u32 = 25286;
const MAINHAND: u32 = 2496; // Raider Shortsword
const MAINHAND_DISPLAY: u32 = 2398;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; channel transport only"]
fn installed_lethal_hit_and_attack_stop_preserve_the_players_animation() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "lethal swing animation fixture",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    let send = |event| harness.events.send(event).unwrap();
    send(SessionEvent::ObjectValues {
        guid: PLAYER,
        fields: ObjectFields::from_pairs(&[(34, 70), (260 + 12 * 15, MAINHAND)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    let mut answered = false;
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "warrior's queried main-hand has been dressed",
        |client| {
            for command in harness.commands.try_iter() {
                if matches!(
                    command,
                    menilla_session::ClientCommand::ItemQuery {
                        entry: MAINHAND,
                        ..
                    }
                ) && !answered
                {
                    let mut item = crate::client::tests::item_info("Raider Shortsword");
                    item.class = 2;
                    item.subclass = 7;
                    item.display_info_id = MAINHAND_DISPLAY;
                    item.inventory_type = 21;
                    item.sheath = 3;
                    send(SessionEvent::ItemTemplate {
                        entry: MAINHAND,
                        info: Some(Box::new(item)),
                    });
                    answered = true;
                }
            }
            answered
                && client
                    .world
                    .as_ref()
                    .unwrap()
                    .client_actor_portrait(PLAYER)
                    .and_then(|portrait| {
                        portrait.decoded.metadata["appearance"]["equipment"][15]["display"].as_u64()
                    })
                    == Some(u64::from(MAINHAND_DISPLAY))
        },
    );
    step(&mut client, &mut engine, &mut elapsed);
    let create = SessionEvent::ObjectCreate {
        guid: VICTIM,
        kind: EntityKind::Unit,
        display_id: Some(6978),
        position: [start.position[0] - 2., start.position[1], start.position[2]],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, VICTIM as u32),
            (1, (VICTIM >> 32) as u32),
            (2, 0x9),
            (3, 6233),
            (4, 1f32.to_bits()),
            (22, 30),
            (28, 30),
            (34, 25),
            (131, 6978),
            (132, 6978),
        ])
        .into_created(ObjectType::Unit),
    };
    let animation = |client: &Client| {
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_animation_diagnostics(PLAYER)
            .unwrap()
    };
    for spell in [0, HEROIC_STRIKE] {
        send(create.clone());
        send(SessionEvent::ObjectUpdateEnd);
        wait(
            &mut client,
            &mut engine,
            &mut elapsed,
            "victim has a drawable rig",
            |client| {
                client
                    .world
                    .as_ref()
                    .unwrap()
                    .client_actor_root(VICTIM)
                    .is_some()
            },
        );
        step(&mut client, &mut engine, &mut elapsed);
        let before = animation(&client);
        send(SessionEvent::AttackStart {
            attacker: PLAYER,
            victim: VICTIM,
        });
        if spell != 0 {
            send(SessionEvent::SpellGo {
                caster: PLAYER,
                spell_id: spell,
                cast_flags: 0,
                hits: vec![VICTIM],
                misses: vec![],
                target: Some(VICTIM),
                go_target: None,
                target_mask: 2,
                source: None,
                dest: None,
                ammo_display_id: None,
                item_caster: None,
                unit_caster: PLAYER,
            });
        }
        let hit_info = if spell == 0 { 2 } else { 2 | 0x10000 };
        send(SessionEvent::AttackerState(AttackerState {
            attacker: PLAYER,
            victim: VICTIM,
            hit_info,
            damage: 1800,
            victim_state: 1,
            absorb: 0,
            resist: 0,
            blocked: 0,
            melee_spell_id: spell,
            school: 0,
        }));
        // The server still owns health and combat stop. All of these messages
        // can be received before one rendered native frame.
        send(SessionEvent::ObjectValues {
            guid: VICTIM,
            fields: ObjectFields::from_pairs(&[(22, 0), (143, 1)]),
        });
        send(SessionEvent::ObjectUpdateEnd);
        send(SessionEvent::AttackStop {
            attacker: PLAYER,
            victim: VICTIM,
        });
        step(&mut client, &mut engine, &mut elapsed);
        assert!(client
            .session
            .objects()
            .object(VICTIM)
            .unwrap()
            .fields
            .unit_is_dead());
        let after = animation(&client);
        assert_eq!(
            after["accepted_casts"].as_u64().unwrap(),
            before["accepted_casts"].as_u64().unwrap() + 1,
            "one lethal {spell} must start one authored one-shot: {after}"
        );
        assert!(after["live"].as_bool().unwrap(), "{after}");
        assert!(after["one_shot_action"].as_str().is_some(), "{after}");
        eprintln!(
            "installed lethal shot spell={spell} action={}",
            after["one_shot_action"]
        );

        send(SessionEvent::ObjectsRemoved(vec![VICTIM]));
        step(&mut client, &mut engine, &mut elapsed);
        for _ in 0..90 {
            if !animation(&client)["live"].as_bool().unwrap() {
                break;
            }
            step(&mut client, &mut engine, &mut elapsed);
        }
        assert!(!animation(&client)["live"].as_bool().unwrap());
    }
}
