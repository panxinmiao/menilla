//! One additional burst in the existing real map/native presentation fixture.
use super::super::Client;
use crate::client::tests::Harness;
use benilla_protocol::{
    messages::{AttackerState, ObjectType},
    EntityKind, ObjectFields, SessionEvent,
};
use menilla_assets::{
    source_creature_animation::{Request, WoundEdge},
    spell_visual::SpellVisualStage,
};
use myth::prelude::Engine;
use std::time::Duration;

pub(crate) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    step: fn(&mut Client, &mut Engine, &mut Duration),
) {
    const ATTACKER: u64 = 0x7e1;
    const VICTIM: u64 = 0x7e2;
    let display = client.session.catalogs.create.body_display(1, 0).unwrap();
    let me = client.session.objects().self_guid().unwrap();
    let position = client
        .session
        .objects()
        .object(me)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    let create = |guid: u64, returned: bool| {
        let mut at = position;
        at[0] += if guid == ATTACKER { 1.5 } else { 2.5 };
        SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Player,
            display_id: Some(display),
            position: at,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, guid as u32),
                (2, 0x19),
                (4, 1f32.to_bits()),
                // Only the old attacker belongs to us. A late canonical lookup
                // of its reactivated record would incorrectly suppress FCT.
                (
                    12,
                    if guid == ATTACKER && !returned {
                        me as u32
                    } else {
                        0
                    },
                ),
                (
                    13,
                    if guid == ATTACKER && !returned {
                        (me >> 32) as u32
                    } else {
                        0
                    },
                ),
                (22, 100),
                (28, 100),
                (34, 1),
                (35, 1),
                (36, 0x0101),
                (131, display),
                (132, display),
                // The new victim's lootable gate must not swallow the old hit.
                (143, u32::from(guid == VICTIM && returned)),
                (193, 0),
                (194, 2 << 24),
            ])
            .into_created(ObjectType::Player),
        }
    };
    for guid in [ATTACKER, VICTIM] {
        harness.events.send(create(guid, false)).unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..12 {
        step(client, engine, elapsed);
        if [ATTACKER, VICTIM].iter().all(|&guid| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(guid)
                .is_some()
        }) {
            break;
        }
    }
    step(client, engine, elapsed); // one formal live driver pass after actual attach
    let world = client.world.as_ref().unwrap();
    let a = world.client_actor_live_entity(ATTACKER).unwrap();
    let v = world.client_actor_live_entity(VICTIM).unwrap();
    let old_a = a.owner.unwrap().at_entity(a.entity);
    let old_v = v.owner.unwrap().at_entity(v.entity);
    let before_text = client.combat_text.diagnostics()["world_text"]["admitted"]
        .as_u64()
        .unwrap();
    let before_blood = client.combat_fx.queued_blood;
    client.combat_fx.applied_reactions.clear();
    harness
        .events
        .send(SessionEvent::AttackerState(AttackerState {
            attacker: ATTACKER,
            victim: VICTIM,
            damage: 37,
            hit_info: 2,
            victim_state: 1,
            school: 0,
            blocked: 0,
            absorb: 0,
            resist: 0,
            melee_spell_id: 0,
        }))
        .unwrap();
    harness
        .events
        .send(SessionEvent::ObjectsRemoved(vec![ATTACKER, VICTIM]))
        .unwrap();
    for guid in [ATTACKER, VICTIM] {
        harness.events.send(create(guid, true)).unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(client, engine, elapsed);
    let world = client.world.as_ref().unwrap();
    let new_a = world.client_actor_live_entity(ATTACKER).unwrap();
    let new_v = world.client_actor_live_entity(VICTIM).unwrap();
    let new_a = new_a.owner.unwrap().at_entity(new_a.entity);
    let new_v = new_v.owner.unwrap().at_entity(new_v.entity);
    assert_eq!(old_a.logical(), new_a.logical());
    assert_eq!(old_v.logical(), new_v.logical());
    assert_ne!(old_a.entity, new_a.entity);
    assert_ne!(old_v.entity, new_v.entity);
    let mut crossing = None;
    for _ in 0..55 {
        if let Some(receipt) = client
            .combat_fx
            .next_frame
            .iter()
            .find(|r| r.attacker == Some(old_a) && r.victim == Some(old_v))
        {
            crossing = Some(receipt.clone());
            break;
        }
        assert!(
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_entities()
                .iter()
                .any(|a| a.entity == old_a.entity.unwrap()),
            "the real old attacker must cross its authored hit key within the unchanged 2s source lifetime"
        );
        step(client, engine, elapsed);
    }
    let crossing = crossing
        .expect("only an actual old-body AH/CAH crossing may consume the old pending record");
    assert_eq!(crossing.swing.damage, 37);
    assert!(!crossing.text_only);
    assert!(crossing
        .pos
        .is_some_and(|p| p.iter().all(|c| c.is_finite())));
    assert_eq!(
        client.combat_text.diagnostics()["world_text"]["admitted"]
            .as_u64()
            .unwrap(),
        before_text + 1,
        "same-frame FCT reads the actual old summoner store and anchors the actual old victim"
    );
    assert!(
        !client
            .combat_fx
            .applied_reactions
            .iter()
            .any(|(owner, _)| *owner == old_v),
        "the scanner cannot invoke an extra same-frame victim driver"
    );
    step(client, engine, elapsed);
    assert!(client
        .combat_fx
        .applied_reactions
        .iter()
        .any(|(owner, request)| *owner == old_v
            && matches!(request,
        Request::Wound(wound) if matches!(wound.edge,WoundEdge::Melee(2)))));
    assert!(!client
        .combat_fx
        .applied_reactions
        .iter()
        .any(|(owner, _)| *owner == new_v || *owner == new_a));
    assert!(
        client.combat_fx.queued_blood > before_blood,
        "the following source blood reader uses the old actual NetEntity display and store"
    );
    let mut blood_drawn = false;
    for _ in 0..18 {
        blood_drawn |= client
            .spell_fx
            .authored_effect_drawn(old_v, 0, SpellVisualStage::Impact);
        if blood_drawn {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(
        blood_drawn,
        "authored blood must draw on the real retained victim in the existing native GPU composition"
    );
    assert!(!client
        .spell_fx
        .authored_effect_drawn(new_v, 0, SpellVisualStage::Impact));
    verify_hard_landing(client, engine, harness, elapsed, step, new_a);
    verify_source_audio(client, engine, harness, elapsed, step);
    for guid in [ATTACKER, VICTIM] {
        harness
            .events
            .send(SessionEvent::ObjectDestroyed(guid))
            .unwrap();
    }
    step(client, engine, elapsed);
    println!(
        "NATIVE_RETAINED_MELEE old_attacker={old_a:?} old_victim={old_v:?} new_attacker={new_a:?} new_victim={new_v:?} marker_point={:?} old_fct=true prior_driver=true old_blood_draw=true",
        crossing.pos
    );
}

fn verify_hard_landing(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    step: fn(&mut Client, &mut Engine, &mut Duration),
    owner: menilla_world::effects::client::RenderOwner,
) {
    use benilla_protocol::{messages::EnvironmentalDamageLog, RelayVerb};
    use menilla_session::world::motion::move_flags;
    let ground = client
        .session
        .objects()
        .object(owner.guid)
        .unwrap()
        .pose()
        .unwrap();
    let initial = client.hard_landings.diagnostics();
    let predicted = initial["predicted_kits"].as_u64().unwrap();
    let server = initial["server_kits"].as_u64().unwrap();
    let stamp = elapsed.as_millis() as u32;
    let movement = |airborne: bool, time: u32| {
        let mut position = ground.position;
        if airborne {
            position[2] += 20.;
        }
        SessionEvent::UnitMove {
            guid: owner.guid,
            position,
            orientation: ground.orientation,
            flags: if airborne { move_flags::FALLING } else { 0 },
            pitch: 0.,
            time,
            verb: RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: None,
        }
    };
    harness.events.send(movement(true, stamp)).unwrap();
    let mut airborne_seen = false;
    for _ in 0..30 {
        step(client, engine, elapsed);
        airborne_seen = client
            .session
            .objects()
            .object(owner.guid)
            .unwrap()
            .animation_motion()
            .flags
            & move_flags::FALLING
            != 0;
        if airborne_seen {
            break;
        }
    }
    assert!(
        airborne_seen,
        "the real relayed status must arm the existing remote FallHeight"
    );
    assert_eq!(
        client.hard_landings.diagnostics()["predicted_kits"]
            .as_u64()
            .unwrap(),
        predicted,
        "an airborne status alone is not a landing"
    );
    harness
        .events
        .send(movement(false, stamp.wrapping_add(33)))
        .unwrap();
    let mut predicted_drawn = false;
    for _ in 0..120 {
        step(client, engine, elapsed);
        predicted_drawn |= client
            .spell_fx
            .authored_effect_drawn(owner, 0, SpellVisualStage::Cast);
        if predicted_drawn
            && client.hard_landings.diagnostics()["predicted_kits"].as_u64() == Some(predicted + 1)
        {
            break;
        }
    }
    assert_eq!(
        client.hard_landings.diagnostics()["predicted_kits"]
            .as_u64()
            .unwrap(),
        predicted + 1,
        "one real 20yd remote falling-to-ground edge feeds one predictor kit"
    );
    assert!(
        predicted_drawn,
        "the real predictor's EnvironmentalDamage type-2 authored model must draw"
    );
    assert_eq!(
        client.hard_landings.diagnostics()["server_kits"]
            .as_u64()
            .unwrap(),
        server,
        "prediction is independent of an environmental damage packet"
    );
    assert_eq!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entity_for_owner(owner.logical()),
        owner.entity
    );

    // Keep the original clock/lifetime. A later server kit must produce its
    // own real draw, rather than passing because the predictor still draws.
    for _ in 0..240 {
        if !client
            .spell_fx
            .authored_effect_drawn(owner, 0, SpellVisualStage::Cast)
        {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(
        !client
            .spell_fx
            .authored_effect_drawn(owner, 0, SpellVisualStage::Cast),
        "the authored predictor effect must finish naturally before the independent server control"
    );
    harness
        .events
        .send(SessionEvent::EnvironmentalDamageLog(
            EnvironmentalDamageLog {
                victim: owner.guid,
                damage_type: 2,
                damage: 0,
                absorb: 0,
                resist: 0,
            },
        ))
        .unwrap();
    let mut server_drawn = false;
    for _ in 0..120 {
        step(client, engine, elapsed);
        server_drawn |= client
            .spell_fx
            .authored_effect_drawn(owner, 0, SpellVisualStage::Cast);
        if server_drawn {
            break;
        }
    }
    assert_eq!(
        client.hard_landings.diagnostics()["server_kits"]
            .as_u64()
            .unwrap(),
        server + 1,
        "damage zero still dispatches the independent source environmental kit"
    );
    assert_eq!(
        client.hard_landings.diagnostics()["predicted_kits"]
            .as_u64()
            .unwrap(),
        predicted + 1
    );
    assert!(
        server_drawn,
        "the zero-damage server packet must independently draw its authored type-2 model"
    );
    assert_eq!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entity_for_owner(owner.logical()),
        owner.entity
    );
    println!(
        "NATIVE_HARD_LANDING owner={owner:?} real_remote_fall_20yd=true predicted_draw=true predictor_finished=true server_zero_damage_draw=true diagnostics={}",
        client.hard_landings.diagnostics()
    );
}

/// Additional ordinary source packets in this same already resident native map.
/// The original Human P13 case above keeps its legitimate silent AH0 column.
fn verify_source_audio(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    step: fn(&mut Client, &mut Engine, &mut Duration),
) {
    use crate::sound::source_channels::{SourceLatch, SourceSoundOwner};
    const A: u64 = 0x7e3;
    const V: u64 = 0x7e4;
    const DISPLAY: u32 = 903;
    const OBJECT_KIT: u32 = 20;
    // Original 5875 template525 (Mangy Wolf) names display903, class1,
    // faction38 and no weapon. The fixture rechecks the actual installed DBC
    // model/voice joins, never substitutes a guessed player impact kit.
    let (custom, injury, aggro, death) = {
        let voice = client
            .model_events
            .voices()
            .unwrap()
            .for_display(DISPLAY)
            .unwrap();
        assert_eq!(voice.custom_attack, [3176; 4]);
        assert_eq!((voice.injury[1], voice.aggro, voice.death), (393, 390, 394));
        (
            voice.custom_attack,
            voice.injury[1],
            voice.aggro,
            voice.death,
        )
    };
    let model = client.session.catalogs.creatures.model(DISPLAY).unwrap();
    assert!(model
        .model_path
        .eq_ignore_ascii_case("Creature\\Wolf\\Wolf.mdx"));
    let mut chain = benilla_formats::Chain::open(&benilla_formats::wow_data().unwrap()).unwrap();
    let kits = benilla_formats::load_sound_kit_catalog(&mut chain).unwrap();
    assert_eq!(kits.get(custom[0]).unwrap().name, "WolfCustomAttack0");
    let object_kit = kits.get(OBJECT_KIT).unwrap();
    assert_eq!(object_kit.name, "Frost Precast");
    assert_ne!(
        object_kit.flags & 0x200,
        0,
        "real packet sound loops by its original SoundEntries flag"
    );
    let bytes = chain.read("Creature\\Wolf\\Wolf.m2").unwrap();
    assert!(
        benilla_formats::parse_m2_animations(&bytes)
            .iter()
            .flat_map(|a| &a.events)
            .any(|event| matches!(&event.ident, b"$AH0" | b"$AH1" | b"$AH2" | b"$AH3")),
        "the installed wolf must author its actual natural contact slots"
    );
    let me = client.session.objects().self_guid().unwrap();
    let position = client
        .session
        .objects()
        .object(me)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    let create = |guid| {
        let mut at = position;
        at[0] += if guid == A { 3.5 } else { 4.5 };
        SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: Some(DISPLAY),
            position: at,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, guid as u32),
                (2, 9),
                (3, 525),
                (4, 1f32.to_bits()),
                (22, 100),
                (28, 100),
                (34, 5),
                (35, 38),
                (36, 0x0100),
                (131, DISPLAY),
                (132, DISPLAY),
                (143, 0),
            ])
            .into_created(ObjectType::Unit),
        }
    };
    for guid in [A, V] {
        harness.events.send(create(guid)).unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..12 {
        step(client, engine, elapsed);
        if [A, V].iter().all(|&guid| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(guid)
                .is_some()
        }) {
            break;
        }
    }
    step(client, engine, elapsed);
    let world = client.world.as_ref().unwrap();
    let a = world.client_actor_live_entity(A).unwrap();
    let v = world.client_actor_live_entity(V).unwrap();
    assert!(a.body.is_some() && v.body.is_some());
    let old_a = a.owner.unwrap().at_entity(a.entity);
    let old_v = v.owner.unwrap().at_entity(v.entity);
    let old_source = SourceSoundOwner {
        scene: world.client_actor_scene_handle(),
        entity: v.entity,
    };
    client.melee_audio.observed.clear();
    // Real scripted object sound arrives before the same target's aggro and
    // the real swing. Its original loop flag makes mute evidence independent
    // of an assumed sample duration. Release does not destroy that old Entity.
    harness
        .events
        .send(SessionEvent::PlayObjectSound {
            sound_id: OBJECT_KIT,
            guid: V,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::AiReaction {
            unit: V,
            reaction: 2,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::AttackerState(AttackerState {
            attacker: A,
            victim: V,
            damage: 37,
            hit_info: 0x82,
            victim_state: 1,
            school: 0,
            blocked: 0,
            absorb: 0,
            resist: 0,
            melee_spell_id: 0,
        }))
        .unwrap();
    harness
        .events
        .send(SessionEvent::ObjectsRemoved(vec![A, V]))
        .unwrap();
    for guid in [A, V] {
        harness.events.send(create(guid)).unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(client, engine, elapsed);
    let world = client.world.as_ref().unwrap();
    let new_a = world.client_actor_live_entity(A).unwrap();
    let new_v = world.client_actor_live_entity(V).unwrap();
    assert_ne!(a.entity, new_a.entity);
    assert_ne!(v.entity, new_v.entity);
    let new_source = SourceSoundOwner {
        scene: world.client_actor_scene_handle(),
        entity: new_v.entity,
    };
    assert!(client.audio.source_object_sound_playing(old_source));
    assert!(
        !client.audio.source_object_sound_playing(new_source),
        "the reactivated same allocation cannot inherit an old Entity sound slot"
    );
    assert_eq!(
        client.audio.source_unit_voice_state(old_source),
        None,
        "ObjectSound mutes the queued old Entity aggro"
    );
    let mut crossing = None;
    for _ in 0..55 {
        if let Some(receipt) = client
            .combat_fx
            .next_frame
            .iter()
            .find(|r| r.attacker == Some(old_a) && r.victim == Some(old_v))
        {
            crossing = Some(receipt.clone());
            break;
        }
        assert!(
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_entities()
                .iter()
                .any(|a| a.entity == old_a.entity.unwrap()),
            "source contact must happen during the unchanged original retired lifetime"
        );
        step(client, engine, elapsed);
    }
    let crossing = crossing.expect("real installed wolf AH crossing on its original old body");
    let natural = crossing
        .natural
        .expect("wolf authored AH selects its actual CSD custom slot");
    let kit = custom[usize::from(natural)];
    assert_ne!(kit, 0, "only the original nonzero selected slot may sound");
    let point = crossing.pos.unwrap();
    assert!(client.melee_audio.observed.iter().any(|&(id, at, bus)| id == kit && bus == 10 && at == point),
        "the true old-body AH selects the real CSD slot on source bus10 at its immutable event point");
    assert!(client.audio.source_observed_channels().iter().any(|&(id, bus, at, _, _)|
        id == kit && bus == 10 && at == Some(point)),
        "AudioEngine.play actually opened that source contact channel; a selector attempt is insufficient");
    assert!(
        client.audio.source_object_sound_playing(old_source),
        "the old Entity scripted loop is still actually held at contact"
    );
    assert!(!client.melee_audio.observed.iter().any(|&(id, _, bus)| id == injury && bus == 7),
        "noncrushing critical injury is muted before its guaranteed class3 play, not hidden by a failed random roll");
    assert!(
        !client
            .combat_fx
            .next_frame
            .iter()
            .any(|r| r.attacker.and_then(|o| o.entity) == Some(new_a.entity)
                || r.victim.and_then(|o| o.entity) == Some(new_v.entity)),
        "no old contact is rebound to the new incarnation"
    );
    assert_eq!(client.audio.source_unit_voice_state(new_source), None);
    let fresh_a = new_a.owner.unwrap().at_entity(new_a.entity);
    let fresh_v = new_v.owner.unwrap().at_entity(new_v.entity);
    client.melee_audio.observed.clear();
    harness
        .events
        .send(SessionEvent::AttackerState(AttackerState {
            attacker: A,
            victim: V,
            damage: 37,
            hit_info: 0x82,
            victim_state: 1,
            school: 0,
            blocked: 0,
            absorb: 0,
            resist: 0,
            melee_spell_id: 0,
        }))
        .unwrap();
    let mut fresh_crossing = false;
    for _ in 0..55 {
        step(client, engine, elapsed);
        if client
            .combat_fx
            .next_frame
            .iter()
            .any(|r| r.attacker == Some(fresh_a) && r.victim == Some(fresh_v))
        {
            fresh_crossing = true;
            break;
        }
    }
    assert!(
        fresh_crossing,
        "the adjacent fresh Entity control must cross its own actual attack key"
    );
    let fresh_v_position = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_model_frame(engine, new_v.entity)
        .unwrap()
        .origin
        .to_array();
    assert!(client.melee_audio.observed.iter().any(|&(id, at, bus)| id == injury && bus == 7 && at == fresh_v_position),
        "the same class3 injury sounds at the actual fresh victim without an ObjectSound; old mute was not a missing producer");
    assert!(
        client
            .audio
            .source_observed_channels()
            .iter()
            .any(|&(id, bus, at, _, _)| id == injury && bus == 7 && at == Some(fresh_v_position)),
        "the unmuted adjacent injury opens an actual non-local source bus7 channel"
    );
    // On the adjacent fresh incarnation there is no ObjectSound to inherit.
    // Actual AI/descriptor messages demonstrate bark0 -> death4 -> reject0.
    harness
        .events
        .send(SessionEvent::AiReaction {
            unit: V,
            reaction: 2,
        })
        .unwrap();
    step(client, engine, elapsed);
    assert_eq!(client.audio.source_unit_voice_state(new_source), Some(0));
    assert!(client
        .audio
        .source_observed_channels()
        .iter()
        .any(|&(id, _, _, latch, owner)| id == aggro
            && latch == SourceLatch::Voice(0)
            && owner == Some(new_source)));
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: V,
            fields: ObjectFields::from_pairs(&[(22, 0)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    harness
        .events
        .send(SessionEvent::AiReaction {
            unit: V,
            reaction: 2,
        })
        .unwrap();
    step(client, engine, elapsed);
    assert_eq!(
        client.audio.source_unit_voice_state(new_source),
        Some(4),
        "actual death edge preempts aggro, and the following lower-priority bark cannot replace it"
    );
    let channels = client.audio.source_observed_channels();
    assert!(channels.iter().any(|&(id, _, _, latch, owner)| id == death
        && latch == SourceLatch::Voice(4)
        && owner == Some(new_source)));
    assert!(!channels.iter().any(
        |&(_, _, _, latch, owner)| latch == SourceLatch::Voice(0) && owner == Some(new_source)
    ));
    for guid in [A, V] {
        harness
            .events
            .send(SessionEvent::ObjectDestroyed(guid))
            .unwrap();
    }
    for _ in 0..65 {
        step(client, engine, elapsed);
        if !client
            .world
            .as_ref()
            .unwrap()
            .client_actor_entities()
            .iter()
            .any(|a| a.entity == old_a.entity.unwrap() || a.entity == old_v.entity.unwrap())
        {
            break;
        }
    }
    assert!(
        !client.audio.source_object_sound_playing(old_source),
        "only actual old Entity destruction reaps its still-looping ObjectSound"
    );
    println!("NATIVE_RETAINED_AUDIO template525_display903=true old_attacker={old_a:?} old_victim={old_v:?} original_slot={natural} kit={kit} bus=10 point={point:?} opened=true object_mutes_noncrush_critical_and_aggro=true fresh_incarnation_priority0_to4=true");
}
