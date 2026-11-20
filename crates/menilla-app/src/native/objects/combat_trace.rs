//! Opt-in facts at the server-packet boundary, for combat with a missing body.
use crate::client::ClientHost;
use benilla_protocol::{field::FIELD_UNIT_FLAGS, guid, messages::PeriodicTick, SessionEvent};
use menilla_assets::trace;
use menilla_session::world::ObjectNotice;
use menilla_world::WorldView;
use myth::prelude::Engine;

const TAG: &str = "combat";
const IN_COMBAT: u32 = 0x0008_0000;
const HEARTHSTONE: u32 = 8690;

pub(super) fn notice(notice: &ObjectNotice, host: &ClientHost, world: Option<&WorldView>) {
    let ObjectNotice::Field {
        guid,
        index,
        old,
        new,
        ..
    } = *notice
    else {
        return;
    };
    if index != FIELD_UNIT_FLAGS || (old ^ new) & IN_COMBAT == 0 || !trace::enabled_for(TAG) {
        return;
    }
    if host.objects().active_player() == Some(guid) {
        trace::line(
            TAG,
            &format!(
                "player_combat map={:?} active={} flags={new:#x}",
                world.map(WorldView::client_map_id),
                new & IN_COMBAT != 0
            ),
        );
    }
}

pub(super) fn packet(
    event: &SessionEvent,
    host: &ClientHost,
    world: Option<&WorldView>,
    engine: &Engine,
) {
    if !trace::enabled_for(TAG) {
        return;
    }
    let objects = host.objects();
    let Some(me) = objects.active_player() else {
        return;
    };
    if let Some(line) = hearthstone_line(event, me) {
        trace::line(TAG, &line);
        return;
    }
    let (source, impact) = match event {
        SessionEvent::AttackStart { attacker, victim } if *victim == me => {
            (*attacker, "incoming_attack_start".into())
        }
        SessionEvent::AttackStop { attacker, victim } if *victim == me => {
            (*attacker, "incoming_attack_stop".into())
        }
        SessionEvent::AttackerState(hit) if hit.victim == me => (
            hit.attacker,
            format!("incoming_melee damage={}", hit.damage),
        ),
        SessionEvent::SpellDamageLog(hit) if hit.target == me => (
            hit.attacker,
            format!(
                "incoming_spell spell={} damage={}",
                hit.spell_id, hit.damage
            ),
        ),
        SessionEvent::PeriodicAuraLog(log)
            if log.target == me
                && log
                    .ticks
                    .iter()
                    .any(|tick| matches!(tick, PeriodicTick::Damage { .. })) =>
        {
            (
                log.caster,
                format!("incoming_periodic_damage spell={}", log.spell_id),
            )
        }
        SessionEvent::SpellDelayed { caster, delay_ms } if *caster == me => {
            trace::line(TAG, &format!("player_spell_delayed delay_ms={delay_ms}"));
            return;
        }
        _ => return,
    };
    if guid::high(source) != guid::HIGH_UNIT {
        trace::line(
            TAG,
            &format!("{impact} source_family={:#06x}", guid::high(source)),
        );
        return;
    }
    let record = objects.object(source);
    let entry = record
        .and_then(|record| record.fields.object_entry())
        .or_else(|| guid::entry(source));
    let name = entry.and_then(|entry| host.cached_combat_creature_name(entry));
    let display = record.and_then(|record| record.fields.unit_displayid());
    let position = record
        .and_then(|record| record.pose())
        .map(|pose| pose.position);
    let body = model_state(world, engine, source);
    trace::line(
        TAG,
        &format!("{impact} creature={source:#018x} entry={entry:?} name={name:?} display={display:?} pos={position:?} body={body}"),
    );
}

fn hearthstone_line(event: &SessionEvent, me: u64) -> Option<String> {
    match event {
        SessionEvent::SpellStart {
            caster,
            spell_id: HEARTHSTONE,
            cast_time_ms,
            ..
        } if *caster == me => Some(format!("server_hearthstone_start cast_ms={cast_time_ms}")),
        SessionEvent::SpellGo {
            caster,
            spell_id: HEARTHSTONE,
            ..
        } if *caster == me => Some("server_hearthstone_go".into()),
        SessionEvent::CastResult {
            spell_id: HEARTHSTONE,
            success,
            reason,
            ..
        } => Some(format!(
            "server_hearthstone_result success={success} reason={reason:?}"
        )),
        SessionEvent::SpellFailedOther {
            caster,
            spell_id: HEARTHSTONE,
        } if *caster == me => Some("server_hearthstone_stop".into()),
        _ => None,
    }
}

fn model_state(world: Option<&WorldView>, engine: &Engine, source: u64) -> &'static str {
    let Some((scene, root)) = world.and_then(|world| {
        let scene = engine
            .scene_manager
            .get_scene(world.client_actor_scene_handle())?;
        Some((scene, world.client_actor_root(source)?))
    }) else {
        return "no_attached_root";
    };
    let mut pending = vec![root];
    while let Some(handle) = pending.pop() {
        let Some(node) = scene.node(handle) else {
            continue;
        };
        // Extraction reads each mesh and its own node's visibility flags.
        if node.visible && scene.mesh(handle).is_some_and(|mesh| mesh.visible) {
            return "enabled_mesh_node";
        }
        pending.extend_from_slice(node.children());
    }
    "no_enabled_mesh_node"
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{
        events::decode,
        messages::{opcode, parse_server},
    };

    #[test]
    fn hearthstone_interrupted_result_and_stop_decode_as_distinct_events() {
        let me = 42_u64;
        let mut verdict = HEARTHSTONE.to_le_bytes().to_vec();
        // VMaNGOS Spell::cancel sends CAST_FAIL (2), SPELL_FAILED_INTERRUPTED (0x23).
        verdict.extend([2, 0x23]);
        let events = decode(parse_server(opcode::SMSG_CAST_RESULT, &verdict).unwrap());
        assert_eq!(
            hearthstone_line(&events[0], me).as_deref(),
            Some("server_hearthstone_result success=false reason=Some(35)")
        );

        let mut stop = me.to_le_bytes().to_vec();
        stop.extend(HEARTHSTONE.to_le_bytes());
        let events = decode(parse_server(opcode::SMSG_SPELL_FAILED_OTHER, &stop).unwrap());
        assert_eq!(
            hearthstone_line(&events[0], me).as_deref(),
            Some("server_hearthstone_stop")
        );
        assert_eq!(hearthstone_line(&events[0], me + 1), None);
    }
}
