//! One additional burst in the existing real map/native presentation fixture.
use super::super::Client;
use crate::client::tests::Harness;
use benilla_protocol::{
    EntityKind, ObjectFields, SessionEvent,
    messages::{AttackerState, ObjectType},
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
    assert!(
        crossing
            .pos
            .is_some_and(|p| p.iter().all(|c| c.is_finite()))
    );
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
    assert!(
        client
            .combat_fx
            .applied_reactions
            .iter()
            .any(|(owner, request)| *owner == old_v
                && matches!(request,
        Request::Wound(wound) if matches!(wound.edge,WoundEdge::Melee(2))))
    );
    assert!(
        !client
            .combat_fx
            .applied_reactions
            .iter()
            .any(|(owner, _)| *owner == new_v || *owner == new_a)
    );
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
    assert!(
        !client
            .spell_fx
            .authored_effect_drawn(new_v, 0, SpellVisualStage::Impact)
    );
    verify_hard_landing(client, engine, harness, elapsed, step, new_a);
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
    use benilla_protocol::{RelayVerb, messages::EnvironmentalDamageLog};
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
