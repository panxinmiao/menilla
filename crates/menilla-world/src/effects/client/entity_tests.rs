//! Actual Scene incarnation keys through the unchanged flight/arrival kernels.
use super::*;
use menilla_assets::spell_visual::AnimationIntent;

fn entity(scene: &mut Scene, logical: Owner, position: Vec3) -> (RenderOwner, NodeHandle) {
    let entity = scene.create_node();
    scene.push_root_node(entity);
    let body = scene.create_node();
    scene.attach(body, entity);
    scene.edit_node(entity).set_position_vec(position);
    scene.flush_dirty_world_matrices();
    (logical.at_entity(entity), body)
}
fn unit(owner: RenderOwner, position: Vec3) -> Unit {
    Unit {
        owner,
        dead: false,
        position_wow: menilla_assets::myth_to_wow(position),
        auras: vec![],
        channel: 0,
        channel_object: None,
        channel_visual: None,
    }
}
fn frame(scene: &Scene, root: NodeHandle) -> ActorFrame {
    let world = Mat4::from(scene.world_transform(root).unwrap());
    let at = world.w_axis.truncate();
    ActorFrame {
        has_body: true,
        root,
        world,
        parent: None,
        attachments: Default::default(),
        launch: at,
        chain_caster: at,
        chain_targets: Default::default(),
        release: Default::default(),
        defense_spans: [None; 2],
    }
}
fn definition() -> Arc<SpellVisualDefinition> {
    Arc::new(SpellVisualDefinition {
        spell_id: 133,
        has_visual: true,
        speed: 10.,
        missile_gate: 1,
        kits: vec![KitDefinition {
            id: 7,
            stage: Stage::Impact,
            animation_id: Some(16),
            sound: Some(70),
            shake: None,
            effects: vec![],
            char_proc_slots: [None; 4],
        }],
        ..Default::default()
    })
}
#[test]
fn flight_after_release_and_same_allocation_reactivation_keeps_old_actual_entity() {
    let mut scene = Scene::new();
    let (caster, caster_body) = entity(
        &mut scene,
        Owner {
            guid: 1,
            allocation: 10,
        },
        Vec3::ZERO,
    );
    let logical = Owner {
        guid: 2,
        allocation: 20,
    };
    let (old, old_body) = entity(&mut scene, logical, Vec3::X * 10.);
    let (new, new_body) = entity(&mut scene, logical, Vec3::X * 90.);
    assert_ne!(old.entity, new.entity);
    let mut units = vec![
        unit(caster, Vec3::ZERO),
        unit(old, Vec3::X * 10.),
        unit(new, Vec3::X * 90.),
    ];
    let mut actors = BTreeMap::from([
        (caster, frame(&scene, caster_body)),
        (old, frame(&scene, old_body)),
        (new, frame(&scene, new_body)),
    ]);
    let mut runtime = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    runtime.go(
        Go {
            at: Some(1),
            caster: Some(caster),
            definition: definition(),
            harmful: true,
            target_mask: 2,
            source: None,
            dest: None,
            hits: vec![old],
            misses: vec![],
            ammo_path: None,
            ammo_present: false,
        },
        &actors,
        &units,
        0.,
        &effects,
        false,
    );
    assert_eq!(runtime.flight_inputs.len(), 1);
    runtime.release_entity(old, Some(2));
    // A retained entity with no body still has its real base position. A new
    // same-allocation model must never replace that missing old-body endpoint.
    actors.remove(&old);
    scene
        .edit_node(old.entity.unwrap())
        .set_position(12., 0., 0.);
    scene.flush_dirty_world_matrices();
    units[1].position_wow = menilla_assets::myth_to_wow(Vec3::from(
        scene
            .world_transform(old.entity.unwrap())
            .unwrap()
            .translation,
    ));
    runtime.advance_flights(&actors, &units, 0.5, 0.5, &effects);
    let flight = runtime
        .flights
        .get(runtime.flight_inputs.keys().next().unwrap())
        .unwrap();
    assert_eq!(flight.target_position, [12., 0.]);
    assert_eq!(flight.source.last_target, Vec3::X * 12.);
    runtime.advance_flights(&actors, &units, 1., 0.5, &effects);
    assert!(
        matches!(runtime.arrivals.as_slice(),[routing::Arrival::Unit{owner,..}] if *owner==old)
    );
    // Release already ran in Net; the actual retained entity receives the
    // prior writer on the following driver prefix, including its sound owner.
    runtime.queue(Command::EntityRelease {
        owner: old,
        at: Some(3),
    });
    runtime.prepare_at(&units, 2.);
    let consequences = runtime.take_consequences();
    assert!(consequences.iter().any(|c|matches!(c,Consequence::PriorAnimation{owner,intent:AnimationIntent::Play(16)} if *owner==old)));
    assert!(
        consequences
            .iter()
            .any(|c| matches!(c,Consequence::ArrivalSound{owner,kit:70,..} if *owner==old))
    );
    assert!(!consequences.iter().any(|c|matches!(c,Consequence::PriorAnimation{owner,..}|Consequence::ArrivalSound{owner,..} if *owner==new)));
}
#[test]
fn release_does_not_rearm_old_aura_and_new_entity_has_independent_occupancy() {
    let mut scene = Scene::new();
    let logical = Owner {
        guid: 2,
        allocation: 20,
    };
    let (old, _) = entity(&mut scene, logical, Vec3::ZERO);
    let (new, _) = entity(&mut scene, logical, Vec3::X);
    let aura = Arc::new(SpellVisualDefinition {
        spell_id: 1459,
        kits: vec![KitDefinition {
            id: 1,
            stage: Stage::State,
            animation_id: Some(0),
            sound: Some(77),
            shake: None,
            effects: vec![],
            char_proc_slots: [None; 4],
        }],
        ..Default::default()
    });
    let mut old_unit = unit(old, Vec3::ZERO);
    old_unit.auras.push(aura.clone());
    let mut new_unit = unit(new, Vec3::X);
    let mut runtime = ClientSpellEffects::default();
    runtime.prepare_at(&[old_unit.clone()], 0.);
    assert!(
        runtime
            .take_consequences()
            .iter()
            .any(|c| matches!(c,Consequence::AuraBodyBegin{owner,..} if *owner==old))
    );
    // Test's next prefix begins after the production suffix would clear it.
    runtime.prepared = false;
    runtime.aura_edges.clear();
    runtime.queue(Command::EntityRelease {
        owner: old,
        at: Some(1),
    });
    runtime.release_entity(old, Some(1));
    runtime.prepare_at(&[old_unit.clone(), new_unit.clone()], 1.);
    assert!(!runtime.take_consequences().iter().any(|c| matches!(
        c,
        Consequence::AuraBodyBegin { .. }
            | Consequence::AuraBodyReap { .. }
            | Consequence::BodyRelease(_)
    )));
    runtime.prepared = false;
    runtime.aura_edges.clear();
    new_unit.auras.push(aura);
    runtime.prepare_at(&[old_unit, new_unit], 2.);
    let edges = runtime.take_consequences();
    assert_eq!(
        edges
            .iter()
            .filter(|c| matches!(c, Consequence::AuraBodyBegin { .. }))
            .count(),
        1
    );
    assert!(
        edges
            .iter()
            .any(|c| matches!(c,Consequence::AuraBodyBegin{owner,..} if *owner==new))
    );
}

#[test]
fn actual_bodyless_entity_bases_launch_and_steer_without_fabricated_m2_attachments() {
    let mut scene = Scene::new();
    let caster = Owner {
        guid: 1,
        allocation: 10,
    }
    .at_entity(scene.create_node());
    let target = Owner {
        guid: 2,
        allocation: 20,
    }
    .at_entity(scene.create_node());
    scene.push_root_node(caster.entity.unwrap());
    scene.push_root_node(target.entity.unwrap());
    scene
        .edit_node(target.entity.unwrap())
        .set_position(10., 0., 0.);
    scene.flush_dirty_world_matrices();
    let mut caster_frame = frame(&scene, caster.entity.unwrap());
    caster_frame.has_body = false;
    let mut target_frame = frame(&scene, target.entity.unwrap());
    target_frame.has_body = false;
    assert!(caster_frame.attachments.is_empty() && target_frame.attachments.is_empty());
    let actors = BTreeMap::from([(caster, caster_frame), (target, target_frame)]);
    let units = [unit(caster, Vec3::ZERO), unit(target, Vec3::X * 10.)];
    let mut runtime = ClientSpellEffects::default();
    runtime.go(
        Go {
            at: Some(1),
            caster: Some(caster),
            definition: definition(),
            harmful: true,
            target_mask: 2,
            source: None,
            dest: None,
            hits: vec![target],
            misses: vec![],
            ammo_path: None,
            ammo_present: false,
        },
        &actors,
        &units,
        0.,
        &super::super::EffectsRuntime::default(),
        false,
    );
    assert_eq!(runtime.flight_inputs.len(), 1);
    let id = *runtime.flight_inputs.keys().next().unwrap();
    assert_eq!(
        runtime.flights.get(&id).unwrap().source.last_target,
        Vec3::X * 10.
    );
    assert!(
        runtime.instances.is_empty(),
        "no source missile model was named and no fake body/attachment is created"
    );
}
