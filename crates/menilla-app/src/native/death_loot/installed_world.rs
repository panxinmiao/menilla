//! Real native map/driver/loot-art evidence on a retained, released actor.
use super::super::Client;
use crate::client::tests::Harness;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields, SessionEvent};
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
        // A relayed player's LIVING update carries its real movement speeds.
        // None is not a stock default: the session correctly reckons zero
        // speed without those six source values and therefore stays in Stand.
        speeds: Some(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            run: 7.,
            run_back: 4.5,
            swim: 4.722222,
            swim_back: 2.5,
            turn_rate: std::f32::consts::PI,
        }),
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
    // Keep the oracle on the installed sequence records: foot-side keys are
    // not audio FSD keys, and neither the adapter nor this fixture maps them.
    let source = benilla_formats::Chain::open(&benilla_formats::wow_data().unwrap())
        .unwrap()
        .read("Character\\Human\\Male\\HumanMale.m2")
        .unwrap();
    let run_keys: Vec<_> = benilla_formats::parse_m2_animations(&source)
        .into_iter()
        .filter(|a| a.anim_id == 5)
        .map(|a| (a.seq_index, a.duration, a.events))
        .collect();
    // Real relayed movement selects the installed human Run through the
    // production driver. Its authored FSD reaches this independent reader;
    // no fabricated cadence or marker is inserted into the audio adapter.
    harness
        .events
        .send(SessionEvent::UnitMove {
            guid: GUID,
            position,
            orientation: 0.,
            flags: 1,
            pitch: 0.,
            time: 1000,
            verb: benilla_protocol::RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: None,
        })
        .unwrap();
    for _ in 0..35 {
        step(client, engine, elapsed);
        if client
            .model_events
            .authored_marker_count(actor.entity, *b"$FSD")
            > 0
        {
            break;
        }
    }
    assert!(
        client
            .model_events
            .authored_marker_count(actor.entity, *b"$FSD")
            > 0,
        "actual stock human run crossed FSD through the source driver and preflush reader; authored_run={run_keys:?}; motion={:?}; driver={}; model={:?}; reader={}",
        client
            .session
            .objects()
            .object(GUID)
            .map(|o| (o.pose(), o.animation_motion())),
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_animation_diagnostics(GUID)
            .unwrap_or_default(),
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_model_frame(engine, actor.entity),
        client.model_events.diagnostics()
    );
    let stop = client
        .session
        .objects()
        .object(GUID)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    harness
        .events
        .send(SessionEvent::UnitMove {
            guid: GUID,
            position: stop,
            orientation: 0.,
            flags: 0,
            pitch: 0.,
            time: 2200,
            verb: benilla_protocol::RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: None,
        })
        .unwrap();
    step(client, engine, elapsed);
    // Remote relays retain the sender's cadence on Instant's movement clock.
    // The fixture's 1/30 UI/animation steps do not advance that clock, so a
    // fixed frame count can expire before this +1200 ms stop is due in Release.
    let stop_wait = std::time::Instant::now();
    while stop_wait.elapsed() < Duration::from_secs(3) {
        if client
            .session
            .objects()
            .object(GUID)
            .unwrap()
            .animation_motion()
            .flags
            & menilla_assets::source_creature_animation::move_flags::ANY_MOVE
            == 0
        {
            break;
        }
        step(client, engine, elapsed);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(client.session.objects().object(GUID).unwrap().animation_motion().flags
        & menilla_assets::source_creature_animation::move_flags::ANY_MOVE, 0,
        "the received remote stop must reach the actual animation owner before the in-place laugh control; wall_wait={:?}; pending={}; pose={:?}",
        stop_wait.elapsed(),
        client.session.objects().object(GUID).unwrap().motion.pending_moves(),
        client.session.objects().object(GUID).unwrap().pose());
    // The original HumanMale laugh's authored CSD reaches the independent
    // vocal lane through the same actual driver and preflush scan. This is a
    // source request fixture, not a claim that SMSG_EMOTE has an animation owner.
    let catalog = client.session.catalogs.emote_sounds.as_ref().unwrap();
    let laugh = catalog
        .text_id("laugh")
        .and_then(|id| catalog.text_emote(id))
        .and_then(|id| catalog.anim(id))
        .unwrap();
    assert!(
        benilla_formats::parse_m2_animations(&source)
            .iter()
            .any(|clip| u32::from(clip.anim_id) == laugh
                && clip.events.iter().any(|e| e.ident == *b"$CSD")),
        "installed laugh must carry its own CSD; no synthetic marker"
    );
    // This is still a live actor: its canonical presentation request FIFO is
    // consumed by the formal live driver. EntityIntents belongs to the retired
    // driver and would accept this request without playing it on a live body.
    assert!(client.session.actor_melee_request(
        actor.owner.unwrap(),
        menilla_assets::source_creature_animation::Request::Emote {
            anim_id: laugh as u16,
            via_player: false,
        },
    ));
    let vocal_markers = client.model_events.diagnostics()["creature"]["model_markers"]
        .as_u64()
        .unwrap();
    for _ in 0..120 {
        step(client, engine, elapsed);
        if client
            .model_events
            .authored_marker_count(actor.entity, *b"$CSD")
            > 0
        {
            break;
        }
    }
    assert!(
        client
            .model_events
            .authored_marker_count(actor.entity, *b"$CSD")
            > 0,
        "actual installed laugh CSD reaches its independent captured audio reader: reader={} actual_driver={:?} source_laugh={laugh}",
        client.model_events.diagnostics(),
        client.world.as_ref().unwrap().client_actor_animation_diagnostics(GUID)
    );
    assert!(
        client.model_events.diagnostics()["creature"]["model_markers"]
            .as_u64()
            .unwrap()
            > vocal_markers,
        "the vocal consumer reads that same authored event"
    );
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
    assert!(client
        .world
        .as_ref()
        .unwrap()
        .client_actor_entities()
        .iter()
        .any(|a| a.entity == actor.entity && a.retiring));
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
    assert!(
        client
            .model_events
            .authored_marker_count(actor.entity, *b"$DTH")
            > 0,
        "the independent model sound/shake reader consumed the actual retired body's authored key"
    );
    assert_eq!(
        client
            .model_events
            .authored_marker_count(returned.entity, *b"$DTH"),
        0,
        "the retained event never migrates to the reactivated same-allocation body"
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
    assert!(!client
        .spell_fx
        .authored_effect_drawn(new, u32::MAX, SpellVisualStage::Precast));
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
