use super::*;
use benilla_protocol::{events::decode, messages, ObjectFields};
use menilla_assets::spell_visual::SpellVisualStage;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_raw_spell_visual_draws_only_on_the_addressed_incarnation() {
    const TARGET: u64 = 0x713;
    const FIRE_KIT: u32 = 1064;
    let (mut client, mut engine, mut elapsed, harness, mut target) =
        transfer_fixture(Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "Northshire direct spell visual",
        });
    let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        ..
    } = &mut target
    else {
        unreachable!()
    };
    *guid = TARGET;
    position[0] += 2.;
    fields.merge(ObjectFields::from_pairs(&[(0, TARGET as u32), (1, 0)]));
    let send = |ev| harness.events.send(ev).unwrap();
    let play = |kit: u32| {
        let body = [TARGET.to_le_bytes().as_slice(), &kit.to_le_bytes()].concat();
        let packet =
            messages::parse_server(messages::opcode::SMSG_PLAY_SPELL_VISUAL, &body).unwrap();
        for event in decode(packet) {
            send(event);
        }
    };
    let owner = |client: &Client, guid| {
        let actor = client
            .world
            .as_ref()
            .unwrap()
            .client_actor_live_entity(guid)
            .unwrap();
        actor.owner.unwrap().at_entity(actor.entity)
    };
    let drawn = |client: &Client, owner| {
        client
            .spell_fx
            .authored_effect_drawn(owner, 0, SpellVisualStage::Cast)
    };
    // The packet which precedes creation must not become work for the future target.
    play(FIRE_KIT);
    send(target.clone());
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    let original = owner(&client, TARGET);
    let player = owner(&client, 0x42);
    let unbound = (client.unbound_events, client.unbound_actions);
    play(u32::MAX);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!((client.unbound_events, client.unbound_actions), unbound);
    for _ in 0..15 {
        step(&mut client, &mut engine, &mut elapsed);
        assert!(!drawn(&client, original) && !drawn(&client, player));
    }

    // Both packets arrive in the same drain as the release and GUID reactivation.
    play(FIRE_KIT);
    send(SessionEvent::ObjectsRemoved(vec![TARGET]));
    play(FIRE_KIT);
    send(target);
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    let replacement = owner(&client, TARGET);
    assert_ne!(original.entity, replacement.entity);
    for _ in 0..15 {
        assert!(!drawn(&client, replacement));
        step(&mut client, &mut engine, &mut elapsed);
    }
    // With no START/GO or damage message, kit 1064 alone mounts the installed fire effects.
    // Hold back the VM for this one packet to exercise the presentation-only receiver.
    let ui = client.session.world_ui.take().unwrap();
    let unbound = (client.unbound_events, client.unbound_actions);
    play(FIRE_KIT);
    step(&mut client, &mut engine, &mut elapsed);
    client.session.world_ui = Some(ui);
    assert_eq!((client.unbound_events, client.unbound_actions), unbound);
    let mut appeared = false;
    for _ in 0..90 {
        step(&mut client, &mut engine, &mut elapsed);
        assert!(!drawn(&client, player));
        if drawn(&client, replacement) {
            appeared = true;
            break;
        }
    }
    assert!(
        appeared,
        "the direct kit must submit its authored M2 on the replacement"
    );
    for _ in 0..180 {
        step(&mut client, &mut engine, &mut elapsed);
        if !drawn(&client, replacement) {
            return;
        }
    }
    panic!("direct fire kit should expire after one play");
}
