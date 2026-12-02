use super::*;
use benilla_protocol::{
    EntityKind, ObjectFields, field::FIELD_GAMEOBJECT_STATE, messages::ObjectType,
};

// ClassicDB 1.12.1 z2815, map 33, spawn 3300016. The door hinges at the spawn
// origin; the closed leaf extends along local +Y. Display 413 is ShadowfangDoor01.
const DOOR: u64 = 0xf110_0000_0000_0000 | (18895 << 24) | 3300016;
const HINGE: [f32; 3] = [-242.581, 2159.05, 90.6226];
const FACING: f32 = -1.94604;

#[test]
#[ignore = "requires the installed Shadowfang Keep and its original courtyard door; Metal, MemoryNet"]
fn installed_shadowfang_courtyard_door_draws_and_swings_on_the_wire_edge() {
    let (sin, cos) = FACING.sin_cos();
    let center = Vec3::from_array(HINGE) + Vec3::new(-sin * 1.5, cos * 1.5, 2.4);
    let eye = center + Vec3::new(cos * 6., sin * 6., 0.);
    let mut feet = eye.to_array();
    feet[2] = HINGE[2];
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(Destination {
        map: 33,
        position: feet,
        orientation: FACING + std::f32::consts::PI,
        label: "Shadowfang courtyard door",
    });
    wire.events
        .send(SessionEvent::ObjectCreate {
            guid: DOOR,
            kind: EntityKind::GameObject,
            display_id: Some(413),
            position: HINGE,
            orientation: FACING,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 0x21),
                (3, 18895),
                (4, 1f32.to_bits()),
                (8, 413),
                (9, 34),
                (12, (-0.82659f32).to_bits()),
                (13, 0.562805f32.to_bits()),
                (FIELD_GAMEOBJECT_STATE, 1),
                (20, 114),
            ])
            .into_created(ObjectType::GameObject),
        })
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "courtyard door model",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(DOOR)
                .is_some()
        },
    );
    let owner = menilla_world::effects::client::Owner {
        guid: DOOR,
        allocation: client.session.objects().object(DOOR).unwrap().allocation,
    };
    let arm = client
        .world
        .as_ref()
        .unwrap()
        .client_gameobject_animation(owner)
        .unwrap();
    let measure = |client: &mut Client, engine: &mut Engine, elapsed: Duration, label| {
        super::deadmines_door::door_mask(
            client,
            engine,
            elapsed,
            DOOR,
            eye.to_array(),
            center.to_array(),
            label,
        )
    };
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "courtyard door closed rest",
        |_| arm.facts() == Some((1, Some(147))),
    );
    let closed = measure(&mut client, &mut engine, elapsed, "shadowfang-door-closed");
    wire.events
        .send(SessionEvent::ObjectValues {
            guid: DOOR,
            fields: ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_STATE, 0)]),
        })
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "courtyard door open rest",
        |_| arm.facts() == Some((0, Some(149))),
    );
    let open = measure(&mut client, &mut engine, elapsed, "shadowfang-door-open");
    let released = closed
        .iter()
        .zip(&open)
        .filter(|(a, b)| **a && !**b)
        .count();
    let swung = closed
        .iter()
        .zip(&open)
        .filter(|(a, b)| !**a && **b)
        .count();
    eprintln!(
        "SHADOWFANG_DOOR visible_closed={} visible_open={} cleared={released} newly_covered={swung}",
        closed.iter().filter(|v| **v).count(),
        open.iter().filter(|v| **v).count()
    );
    assert!(
        released > 500 && swung > 50,
        "the same door leaf must clear the opening and swing to its side"
    );
}
