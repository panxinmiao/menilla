//! The existing installed Human scene continues through the actual native aura/body path.
use super::*;
use crate::client::{NativeSession, NativeSessionOptions};
use crate::native::spell_fx::SpellFxBindings;
use menilla_assets::spell_visual::SpellVisualStage;
use menilla_world::presentation::actors::{ActorCombatFrame, SpellBodyFrame};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn values(session: &NativeSession, guid: u64, fields: &[(u16, u32)]) {
    session.spell_body_fixture_event(&SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(fields),
    });
    session.spell_body_fixture_event(&SessionEvent::ObjectUpdateEnd);
}
fn clocks(engine: &Engine, root: NodeHandle) -> BTreeMap<String, u32> {
    engine
        .scene_manager
        .active_scene()
        .unwrap()
        .animation_mixers
        .get(root)
        .unwrap()
        .actions()
        .map(|(handle, a)| (format!("{handle:?}"), a.time.to_bits()))
        .collect()
}
fn step(
    view: &mut WorldView,
    engine: &mut Engine,
    session: &NativeSession,
    fx: &mut SpellFxBindings,
    now: &mut f64,
    dt: f32,
) -> Vec<SpellBodyFrame> {
    *now += f64::from(dt);
    view.set_client_clock(*now).unwrap();
    fx.prepare_bound(view, session, *now as f32); // one actual-entity aura election
    let bound_bodies = fx.body_frames_bound(view, session, *now as f32);
    for (entity, body) in &bound_bodies {
        view.apply_client_spell_entity_body_frame(*entity, body);
        if view.client_actor_entity_for_owner(body.owner) != Some(*entity) {
            view.set_client_actor_entity_aura(
                *entity,
                body.animation_pin,
                body.animation_rate,
                body.recompute,
            );
        }
    }
    let bodies: Vec<_> = bound_bodies
        .into_iter()
        .filter(|(entity, body)| view.client_actor_entity_for_owner(body.owner) == Some(*entity))
        .map(|(_, body)| body)
        .collect();
    let guids = session
        .objects()
        .objects()
        .filter(|(_, r)| r.is_unit())
        .map(|(guid, _)| guid)
        .collect::<Vec<_>>();
    let mut combats = guids
        .into_iter()
        .filter_map(|guid| session.actor_combat_frame(guid).map(|f| (guid, f)))
        .collect::<BTreeMap<_, _>>();
    let objects = session.objects();
    for (guid, record) in objects.objects().filter(|(_, r)| r.is_unit()) {
        let pose = record.pose().unwrap();
        let mut combat = combats
            .remove(&guid)
            .unwrap_or_else(ActorCombatFrame::default);
        if let Some(body) = bodies.iter().find(|b| b.owner.guid == guid) {
            body.apply_combat(&mut combat);
        }
        view.animate_client_actor_combat(
            engine,
            ActorInput {
                guid,
                kind: EntityKind::Player,
                fields: &record.fields,
                position_wow: pose.position,
                orientation: pose.orientation,
            },
            ActorMotionFrame {
                movement: MovementState {
                    flags: f::FORWARD,
                    speed: 7.,
                    ..Default::default()
                },
                walk_speed: 2.5,
                dt,
                facing: Some(ActorFacingFrame {
                    active_mover: true,
                    embodied: true,
                    turn_rate: std::f32::consts::PI,
                    ..Default::default()
                }),
            },
            combat,
        )
        .unwrap();
    }
    drop(objects);
    scan_source_events(view, engine);
    view.update_at(engine, dt, *now).unwrap();
    engine.update(dt); // exactly one engine/pose update; no post-render repair tick
    fx.frame(engine, view, session, dt, *now).unwrap();
    bodies
}
fn capture(view: &WorldView, engine: &mut Engine, session: &NativeSession, guid: u64) -> Vec<u8> {
    // Visibility-only fixture isolation after the real publication, as in the
    // parent Human comparison. Clocks/materials/source data are not rewritten.
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    for (other, _) in session.objects().objects() {
        if other == guid {
            continue;
        }
        let Some(root) = view.client_actor_root(other) else {
            continue;
        };
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(n) = scene.node(node) {
                pending.extend_from_slice(n.children());
            }
            if scene.mesh(node).is_some() {
                scene.edit_node(node).set_visible(false);
            }
        }
    }
    assert!(engine.render_active_scene());
    engine.renderer.readback_pixels().unwrap()
}
fn changed(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(a, b)| a.abs_diff(*b) > 4)
        })
        .count()
}
fn check_tint(material: &serde_json::Value, tint: Option<[u8; 3]>) {
    let rgb = tint.map_or([1.; 3], |v| v.map(|c| f64::from(c) / 255.));
    let parts = material["parts"].as_array().unwrap();
    assert!(!parts.is_empty());
    assert!(
        parts.iter().any(
            |part| rgb
                .iter()
                .enumerate()
                .all(|(i, want)| (part["instance"][i].as_f64().unwrap() - want).abs() < 1e-6)
        ),
        "actual standing material must publish the source tint: {material}"
    );
}

pub(super) fn verify(
    view: &mut WorldView,
    engine: &mut Engine,
    objects: ObjectWorld,
    data: PathBuf,
    guid: u64,
    root: NodeHandle,
    now: &mut f64,
    out: &Path,
) {
    let (io, _harness) = crate::client::tests::transport();
    let session = NativeSession::with_io(NativeSessionOptions::new(data, (512, 512)), io).unwrap();
    session.adopt_spell_body_fixture_objects(objects); // consume, do not clone the canonical world
    let mut fx = SpellFxBindings::default();
    // This fixture reuses the existing real Human WorldView bodies. Bind their
    // canonical allocations to those actual entities through the production
    // debt consumer, before any aura/flight preparation; never manufacture keys.
    {
        let objects = session.objects();
        for (guid, record) in objects.objects().filter(|(_, r)| r.is_unit()) {
            let pose = record.pose().unwrap();
            let owner = menilla_world::effects::client::Owner {
                guid,
                allocation: record.allocation,
            };
            let entity = view
                .begin_client_actor_entity(
                    engine,
                    ActorInput {
                        guid,
                        kind: EntityKind::Player,
                        fields: &record.fields,
                        position_wow: pose.position,
                        orientation: pose.orientation,
                    },
                    owner,
                )
                .unwrap();
            assert!(fx.action(
                &crate::client::spell_fx_input::PresentationDebt::RenderEntityBind {
                    unit: guid,
                    allocation: record.allocation,
                    entity
                },
                &session
            ));
        }
    }

    let ghost = 8326;
    let ghost_def = session.spell_fx_definition(ghost, None).unwrap();
    let ghost_procs = ghost_def
        .kit(SpellVisualStage::State)
        .unwrap()
        .char_procs()
        .collect::<Vec<_>>();
    assert!(ghost_procs.iter().any(|p| p.ty == 14 && p.params[0] < 1.));
    assert!(ghost_procs.iter().any(|p| p.ty == 1));
    let mut ids = session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .iter()
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    ids.sort_unstable();
    let freeze = [122, 12494, 7321, 33395, 20170]
        .into_iter()
        .chain(ids)
        .find(|&id| {
            session
                .spell_fx_definition(id, None)
                .ok()
                .and_then(|d| d.kit(SpellVisualStage::State).cloned())
                .is_some_and(|kit| kit.char_procs().any(|p| p.ty == 11 && p.params[0] == 0.))
        })
        .expect("actual installed state-kit proc11 zero-rate spell");
    for _ in 0..3 {
        step(view, engine, &session, &mut fx, now, 0.1);
    }
    values(&session, guid, &[(47, freeze), (95, 2)]);
    for _ in 0..3 {
        step(view, engine, &session, &mut fx, now, 0.1);
    }
    let freeze_clocks = clocks(engine, root);
    let age_before = view.client_actor_animation_diagnostics(guid).unwrap()["source_age_seconds"]
        .as_f64()
        .unwrap();
    for _ in 0..3 {
        let bodies = step(view, engine, &session, &mut fx, now, 0.1);
        assert_eq!(
            bodies
                .iter()
                .find(|b| b.owner.guid == guid)
                .unwrap()
                .animation_rate,
            Some(0.)
        );
        assert_eq!(
            clocks(engine, root),
            freeze_clocks,
            "real unit action clocks freeze, not effect/global time"
        );
    }
    let age_after = view.client_actor_animation_diagnostics(guid).unwrap()["source_age_seconds"]
        .as_f64()
        .unwrap();
    assert!(
        age_after > age_before + 0.29,
        "one source scene clock keeps advancing under a body freeze"
    );
    let opaque = capture(view, engine, &session, guid);
    values(&session, guid, &[(48, ghost), (95, 0x22)]);
    let mut ghost_frame = None;
    for _ in 0..12 {
        let bodies = step(view, engine, &session, &mut fx, now, 0.1);
        ghost_frame = bodies.into_iter().find(|b| b.owner.guid == guid);
    }
    let ghost_frame = ghost_frame.unwrap();
    assert!(ghost_frame.alpha < 0.99 && ghost_frame.author_alpha);
    let tinted = view.client_actor_material_diagnostics(engine, guid);
    check_tint(&tinted, ghost_frame.tint);
    assert!(
        tinted["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["instance"][3].as_f64().unwrap() < 0.99)
    );
    let ghost_pixels = capture(view, engine, &session, guid);
    assert!(
        changed(&opaque, &ghost_pixels) > 24,
        "real body aura must reach GPU pixels"
    );
    // Health/death is no substitute for occupied state slots: the source body
    // effect persists until its flags/slot or allocation actually leaves.
    values(&session, guid, &[(22, 0)]);
    let dead = step(view, engine, &session, &mut fx, now, 0.1)
        .into_iter()
        .find(|b| b.owner.guid == guid)
        .unwrap();
    assert_eq!(dead.tint, ghost_frame.tint);
    assert!((dead.alpha - ghost_frame.alpha).abs() < 1e-6);
    values(&session, guid, &[(22, 100), (95, 2)]); // stale ghost id remains in slot 1; flags alone reap it
    let restored = step(view, engine, &session, &mut fx, now, 0.1);
    assert_eq!(
        restored.iter().find(|b| b.owner.guid == guid).unwrap().tint,
        None
    );
    for _ in 0..12 {
        step(view, engine, &session, &mut fx, now, 0.1);
    }
    let material = view.client_actor_material_diagnostics(engine, guid);
    check_tint(&material, None);
    assert!(
        material["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["instance"][3].as_f64().unwrap() > 0.99)
    );
    let restored_pixels = capture(view, engine, &session, guid);
    assert!(
        changed(&ghost_pixels, &restored_pixels) > 24,
        "flags-only reap restores actual GPU body"
    );
    let held = clocks(engine, root);
    values(&session, guid, &[(95, 0)]); // both spell ids remain stale; the freeze must really thaw
    for _ in 0..3 {
        step(view, engine, &session, &mut fx, now, 0.1);
    }
    assert_ne!(
        clocks(engine, root),
        held,
        "real action clocks resume after source proc11 reap"
    );
    let width = engine.size().0;
    let height = engine.size().1;
    for (name, pixels) in [
        ("body-freeze-opaque", &opaque),
        ("body-ghost", &ghost_pixels),
        ("body-reaped", &restored_pixels),
    ] {
        image::save_buffer(
            out.join(format!("{name}.png")),
            pixels,
            width,
            height,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
    std::fs::write(out.join("body-gpu.json"),serde_json::to_vec_pretty(&json!({
        "scope":"same actual Human WorldView, one canonical descriptor owner, unique native aura election, ordinary PartGate and one engine pose update; no account/socket",
        "freeze_spell":freeze,"ghost_spell":ghost,"ghost_alpha":ghost_frame.alpha,"ghost_tint":ghost_frame.tint,
        "tinted_materials":tinted,"restored_materials":material,"pixels_changed":changed(&opaque,&ghost_pixels),
        "pixels_restored":changed(&ghost_pixels,&restored_pixels),"source_clock_before":age_before,"source_clock_after":age_after
    })).unwrap()).unwrap();
}
