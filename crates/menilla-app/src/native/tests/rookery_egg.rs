use super::*;
use super::gameobject_animation::world_object;
use benilla_protocol::{
    events::decode,
    messages::{self, opcode},
};

// ClassicDB z2815: two real objects in map 229, their spawn positions and display rows.
const EGG: u64 = 0xF110_0000_0000_0000 | (175124 << 24) | 2290098;
const EGG_POS: [f32; 3] = [83.9541, -315.109, 91.4341];
const CHEST: u64 = 0xF110_0000_0000_0000 | (175382 << 24) | 2290287;

fn send_guid(wire: &Harness, op: u16, guid: u64) {
    let packet = messages::parse_server(op, &guid.to_le_bytes()).unwrap();
    for event in decode(packet) {
        wire.events.send(event).unwrap();
    }
}

fn despawn_and_destroy(wire: &Harness, guid: u64) {
    send_guid(wire, opcode::SMSG_GAMEOBJECT_DESPAWN_ANIM, guid);
    send_guid(wire, opcode::SMSG_DESTROY_OBJECT, guid);
}

#[test]
#[ignore = "requires the installed Blackrock Spire, Rookery Egg and Doomrigger's Coffer; Metal, MemoryNet"]
fn installed_rookery_egg_plays_its_hatch_through_the_destroy_packet() {
    let [x, y, z] = EGG_POS;
    let feet = [x - 4., y, z];
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(Destination {
        map: 229,
        position: feet,
        orientation: 0.,
        label: "Upper Blackrock Spire rookery",
    });
    let egg = world_object(EGG, EGG_POS, -0.541051, 3891, 6);
    let chest = world_object(CHEST, [67.1283, -297.421, 91.4255], -0.0349063, 1387, 3);
    wire.events.send(egg.clone()).unwrap();
    wire.events.send(chest).unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let animation = |c: &Client, guid| {
        let allocation = c.session.objects().object(guid)?.allocation;
        c.world
            .as_ref()?
            .client_gameobject_animation(menilla_world::effects::client::Owner { guid, allocation })
    };
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "two published world models",
        |c| {
            [EGG, CHEST]
                .into_iter()
                .all(|guid| animation(c, guid).and_then(|a| a.facts()) == Some((1, Some(147))))
        },
    );
    let arm = animation(&client, EGG).unwrap();
    let root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(EGG)
        .unwrap();
    let allocation = client.session.objects().object(EGG).unwrap().allocation;
    let measure = |client: &mut Client, engine: &mut Engine, elapsed, label| {
        super::deadmines_door::door_mask(
            client,
            engine,
            elapsed,
            EGG,
            [x - 4., y, z + 1.4],
            [x, y, z + 0.8],
            label,
        )
    };
    let closed = measure(&mut client, &mut engine, elapsed, "rookery-egg-closed");
    assert!(
        closed.iter().any(|v| *v),
        "the original closed egg must draw"
    );

    // Both GUIDs get identical raw packets in one client update. Coffer 1387
    // has Open/Opened/Closed only; the egg's authored 157 lasts 2667 ms.
    despawn_and_destroy(&wire, CHEST);
    despawn_and_destroy(&wire, EGG);
    let start = elapsed;
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.session.objects().object(CHEST).is_none());
    assert!(client.session.objects().released(CHEST).is_none());
    assert!(client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(CHEST)
        .is_none());
    assert_eq!(
        client.session.objects().object(EGG).map(|o| o.allocation),
        Some(allocation),
        "the immediate destroy must leave the egg live while its authored hatch plays"
    );
    assert_eq!(arm.facts(), Some((1, Some(157))));
    for _ in 1..39 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(EGG),
        Some(root)
    );
    let opened = measure(&mut client, &mut engine, elapsed, "rookery-egg-hatching");
    let changed = closed.iter().zip(&opened).filter(|(a, b)| a != b).count();
    assert!(
        changed > 20,
        "the hatch must change the actual egg silhouette: {changed} pixels"
    );

    // One-shot end can land between two 30-Hz samples. The deferred removal
    // is allowed one following native update to observe the mixer completion.
    let mut last_live = elapsed - start;
    for _ in 39..85 {
        step(&mut client, &mut engine, &mut elapsed);
        if client.session.objects().object(EGG).is_none() {
            break;
        }
        last_live = elapsed - start;
    }
    let release = elapsed - start;
    assert!(
        last_live >= Duration::from_millis(2600) && release <= Duration::from_millis(2768),
        "the real 2667ms hatch owns one play: last live {last_live:?}, released {release:?}"
    );
    assert!(client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(EGG)
        .is_none());
    assert_eq!(
        client.session.objects().released(EGG).map(|r| r.allocation),
        Some(allocation)
    );
    eprintln!(
        "ROOKERY_HATCH changed_pixels={changed} last_live={last_live:?} released={release:?}"
    );

    wire.events.send(egg).unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "respawned egg closed",
        |c| animation(c, EGG).and_then(|a| a.facts()) == Some((1, Some(147))),
    );
    assert_ne!(
        client.world.as_ref().unwrap().client_actor_root(EGG),
        Some(root)
    );

    // A later nearby block cancels a pending release. Finishing the hatch
    // then leaves the same live model on its final pose until a genuine destroy.
    let new_root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(EGG)
        .unwrap();
    despawn_and_destroy(&wire, EGG);
    wire.events
        .send(SessionEvent::ObjectsNear(vec![EGG]))
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..86 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(
        animation(&client, EGG).unwrap().facts(),
        Some((1, Some(157)))
    );
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(EGG),
        Some(new_root)
    );
    let endpoint = measure(&mut client, &mut engine, elapsed, "rookery-egg-hatched");
    assert!(
        endpoint != closed,
        "the completed hatch must retain its final pose"
    );
    send_guid(&wire, opcode::SMSG_DESTROY_OBJECT, EGG);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.session.objects().object(EGG).is_none());
    assert!(client.session.objects().released(EGG).is_none());
}
