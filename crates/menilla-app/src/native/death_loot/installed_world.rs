//! Real native map/driver/loot-art evidence on a retained, released actor.
use super::super::Client;
use crate::client::tests::Harness;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent, messages::ObjectType};
use menilla_assets::spell_visual::SpellVisualStage;
use myth::prelude::Engine;
use std::time::Duration;

pub(crate) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    step: fn(&mut Client, &mut Engine, &mut Duration),
) {
    const GUID: u64 = 0x7d1;
    let display = client.session.catalogs.create.body_display(1, 0).unwrap();
    let mut position = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    position[0] += 1.5;
    let create = |health, flags| SessionEvent::ObjectCreate {
        guid: GUID,
        kind: EntityKind::Player,
        display_id: Some(display),
        position,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, GUID as u32),
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, health),
            (28, 100),
            (34, 1),
            (35, 1),
            (36, 0x0101),
            (131, display),
            (132, display),
            (143, flags),
            (193, 0),
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    };
    harness.events.send(create(100, 0)).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..8 {
        step(client, engine, elapsed);
        if client
            .world
            .as_ref()
            .unwrap()
            .client_actor_root(GUID)
            .is_some()
        {
            break;
        }
    }
    // One actual driver pass after visual attachment makes this a witnessed
    // death, rather than the source's streamed-in-dead head/end arm.
    step(client, engine, elapsed);
    let actor = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_live_entity(GUID)
        .unwrap();
    let old = actor.owner.unwrap().at_entity(actor.entity);
    assert!(!client.death_loot.kernel.stamped.contains(&old));
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: GUID,
            fields: ObjectFields::from_pairs(&[(22, 0), (143, 1)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    // Release the canonical allocation then bring it back alive. The actual
    // old fading Entity retains its dead descriptor and real Death driver.
    // One packet burst makes even a time-zero key an actual retired-body
    // crossing, rather than mistaking a pre-release queued key for evidence.
    harness
        .events
        .send(SessionEvent::ObjectsRemoved(vec![GUID]))
        .unwrap();
    harness.events.send(create(100, 0)).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(client, engine, elapsed);
    assert!(
        !client.death_loot.kernel.armed.contains(&old),
        "the killing fields release effects before the next marker reader hangs loot"
    );
    let returned = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_live_entity(GUID)
        .unwrap();
    let new = returned.owner.unwrap().at_entity(returned.entity);
    assert_eq!(
        old.logical(),
        new.logical(),
        "canonical allocation reactivated"
    );
    assert_ne!(
        old.entity, new.entity,
        "render incarnations remain distinct"
    );
    assert!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entities()
            .iter()
            .any(|a| a.entity == actor.entity && a.retiring)
    );
    let mut thud_seen = false;
    for _ in 0..90 {
        if client.death_loot.kernel.thuds.contains(&old) {
            thud_seen = true;
            break;
        }
        if !client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entities()
            .iter()
            .any(|a| a.entity == actor.entity)
        {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(
        thud_seen,
        "actual retired human Death emitted $DTH on the independent complete marker reader"
    );
    let emitted_before = client.death_loot.commands;
    step(client, engine, elapsed);
    assert!(client.death_loot.commands > emitted_before);
    assert!(
        client.death_loot.kernel.armed.contains(&old),
        "only the next source prepare hangs old Entity loot"
    );
    assert!(
        !client.death_loot.kernel.armed.contains(&new),
        "the alive canonical rebound cannot inherit old body's sparkle"
    );
    let mut drawn = false;
    for _ in 0..30 {
        if client
            .spell_fx
            .authored_effect_drawn(old, u32::MAX, SpellVisualStage::Precast)
        {
            drawn = true;
            break;
        }
        if !client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entities()
            .iter()
            .any(|a| a.entity == actor.entity)
        {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(
        drawn,
        "actual authored Loot Art attached/drew through the native HDR effect host on the retained Entity"
    );
    assert!(
        !client
            .spell_fx
            .authored_effect_drawn(new, u32::MAX, SpellVisualStage::Precast)
    );
    harness
        .events
        .send(SessionEvent::ObjectDestroyed(GUID))
        .unwrap();
    step(client, engine, elapsed);
    client.cursor = None;
    assert!(client.pointer.facts.hovered.is_none());
    println!(
        "NATIVE_DEATH_LOOT old={old:?} new={new:?} actual_retired_dth=true authored_old_entity_draw=true diagnostics={}",
        client.death_loot.diagnostics()
    );
}
