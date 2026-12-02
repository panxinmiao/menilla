use super::*;
use menilla_assets::appearance::client::{self, ClientAppearanceRequest};
use menilla_assets::appearance::virtual_items::VirtualItem;
use menilla_assets::material_animation::ModelAnimationKind;
use myth::renderer::graph::core::{GraphBlackboard, HookStage};
use myth::resources::AntiAliasingMode;

fn render(engine: &mut Engine, effects: Option<&mut EffectsRuntime>) -> Vec<u8> {
    let composer = engine.compose_frame().unwrap();
    if let Some(effects) = effects {
        composer
            .add_custom_pass(HookStage::BeforePostProcess, |graph, bb| {
                let (mut color, mut depth) = (bb.scene_color.unwrap(), bb.scene_depth);
                let (far, near) = effects.passes();
                for pass in [far, near] {
                    (color, depth) = pass.wire_gamma_hdr_with_depth(graph, color, depth).unwrap();
                }
                GraphBlackboard {
                    scene_color: Some(color),
                    scene_depth: depth,
                    ..bb
                }
            })
            .render();
    } else {
        composer.render();
    }
    engine.readback_pixels().unwrap()
}

fn prepare_draw(engine: &Engine, effects: &mut EffectsRuntime) {
    let scene = engine.scene_manager.active_scene().unwrap();
    let (transform, camera) = scene.main_camera_bundle().unwrap();
    let eye = transform.position;
    let target = eye + transform.rotation * Vec3::NEG_Z;
    let vp = camera
        .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
            transform.rotation,
            eye,
        ))
        .unwrap();
    effects.prepare_frame(vp, eye, target, None);
}

fn equipment_owners(
    effects: &EffectsRuntime,
    wearer: NodeHandle,
) -> Vec<(NodeHandle, u64, f32, bool)> {
    effects
        .state
        .lock()
        .hosts
        .iter()
        .filter_map(|(&root, host)| {
            let owner = host.equipment.as_ref().filter(|e| e.wearer == wearer)?;
            Some((root, host.serial, host.age, owner.item))
        })
        .collect()
}
fn batch_node(scene: &Scene, root: NodeHandle, index: usize) -> NodeHandle {
    let prefix = format!("batch_{index}_");
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if scene
            .name(node)
            .is_some_and(|name| name.starts_with(&prefix))
        {
            return node;
        }
        if let Some(node) = scene.node(node) {
            pending.extend_from_slice(node.children());
        }
    }
    panic!("missing actual held mesh {index}")
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_thunderfury_particles_glow_reseat_redress_and_unload() {
    let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
    let mut chain = Chain::open(&data).unwrap();
    // Existing VMaNGOS item_template dump entry 19019, patch 7; art is always read from this MPQ.
    let thunderfury = VirtualItem {
        display: 30606,
        class: Some(2),
        subclass: Some(7),
        inventory_type: Some(21),
        material: Some(1),
        sheath: Some(1),
    };
    let mut request = ClientAppearanceRequest {
        race: 1,
        sex: 0,
        sheath: 1,
        ..Default::default()
    };
    request.equipment[15] = thunderfury;
    let before = client::prepare(&mut chain, r"Character\Human\Male\HumanMale.mdx", &request)
        .unwrap()
        .decoded;
    let row = before.metadata["appearance"]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["held_slot"] == 0)
        .unwrap();
    let own_particles = row["source_particle_emitters"].as_array().unwrap().len();
    let own_ribbons = row["source_ribbon_emitters"].as_array().unwrap().len();
    assert!(
        own_particles + own_ribbons > 0,
        "actual display 30606 owns authored FX records"
    );
    eprintln!(
        "installed Thunderfury display30606: model={} particles={own_particles} ribbons={own_ribbons} ItemVisual={}",
        row["source_m2"], row["item_glow"]["visual"]
    );
    let item_bytes = chain.read(row["source_m2"].as_str().unwrap()).unwrap();
    let points = bf::parse_m2_attachments(&item_bytes).unwrap();
    let visuals = bf::load_item_visual_catalog(&mut chain).unwrap();
    let enchants = bf::load_enchant_catalog(&mut chain).unwrap();
    let mut candidates = enchants.iter_visuals().collect::<Vec<_>>();
    candidates.sort_unstable();
    let (enchant, visual) = candidates
        .into_iter()
        .find(|(_, visual)| {
            visuals.effects(*visual).is_some_and(|effects| {
                effects.iter().enumerate().any(|(slot, path)| {
                    path.is_some() && points.iter().any(|p| usize::from(p.id) == slot)
                })
            })
        })
        .expect("installed enchant visual matching the actual weapon's sockets");
    request.enchants[0][0] = enchant;
    let enchanted = client::prepare(&mut chain, r"Character\Human\Male\HumanMale.mdx", &request)
        .unwrap()
        .decoded;
    let glow_row = enchanted.metadata["appearance"]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["held_slot"] == 0)
        .unwrap();
    assert_eq!(glow_row["item_glow"]["visual"], visual);
    assert!(!glow_row["item_glow"]["effects"]
        .as_array()
        .unwrap()
        .is_empty());
    eprintln!(
        "installed enchant {enchant} visual {visual}: {}",
        glow_row["item_glow"]["effects"]
    );

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(192, 192, None)).unwrap();
    let first = menilla_assets::publish_decoded_appearance(
        &engine.assets,
        "Thunderfury FX before",
        &before,
    )
    .unwrap();
    let next = menilla_assets::publish_decoded_appearance(
        &engine.assets,
        "Thunderfury FX enchanted",
        &enchanted,
    )
    .unwrap();
    let clock = SharedSceneClock::default();
    let prop_clock = crate::runtime::wow_material_animation::SceneClock::local();
    let scene = engine.scene_manager.create_active();
    crate::presentation::SourceGammaPresentation::configure_tone_mapping(scene);
    scene.bloom.set_enabled(false);
    scene.ssao.set_enabled(false);
    scene.ssgi.set_enabled(false);
    scene.ssr.set_enabled(false);
    scene.ssss.set_enabled(false);
    scene.set_background_color(0., 0., 0.);
    let mut lens = Camera::new_perspective(35., 1., 0.1);
    lens.set_aa_mode(AntiAliasingMode::None);
    let camera = scene.add_camera(lens);
    scene
        .edit_node(camera)
        .set_position(3., 2.2, 4.)
        .look_at(Vec3::new(0., 1., 0.));
    scene.active_camera = Some(camera);
    let root = scene.instantiate(engine.assets.prefabs.get(first.handle).unwrap().as_ref());
    first
        .attach_runtime(
            scene,
            &engine.assets,
            root,
            camera,
            clock.clone(),
            ModelAnimationKind::Unit,
        )
        .unwrap();
    crate::runtime::source_equipment::install(scene, root, &before, &prop_clock).unwrap();
    let mut effects = EffectsRuntime::default();
    effects.register_model(&chain, &first).unwrap();
    effects
        .attach(scene, root, camera, &first, clock.clone(), OwnerKind::Model)
        .unwrap();
    for frame in 1..=30 {
        clock.set(f64::from(frame) / 60.);
        prop_clock.advance(1. / 60.);
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(root)
            .set_position(frame as f32 * 0.004, 0., 0.);
        engine.update(1. / 60.);
    }
    prepare_draw(&engine, &mut effects);
    assert!(
        effects
            .frame()
            .batches
            .iter()
            .any(|b| !b.vertices.is_empty()),
        "native equipped M2 reaches the shared draw stream"
    );
    let without = render(&mut engine, None);
    let with = render(&mut engine, Some(&mut effects));
    assert!(
        without
            .chunks_exact(4)
            .zip(with.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
            > 4,
        "the equipment particles/ribbons change actual GPU pixels"
    );
    let old = equipment_owners(&effects, root);
    let item = old.iter().find(|o| o.3).unwrap();
    let owner_root = item.0;
    let original_frame = engine
        .scene_manager
        .active_scene()
        .unwrap()
        .world_transform(owner_root)
        .unwrap();
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let equipment = crate::runtime::source_equipment::binding(scene, root).unwrap();
    let wielded = menilla_assets::source_creature_animation::Wielded {
        main: Some((2, 7)),
        ..Default::default()
    };
    equipment.set_sheath(scene, 0, None, &wielded);
    engine.update(0.);
    assert_eq!(
        equipment_owners(&effects, root),
        old,
        "same prop reseat preserves owner, pool and source age"
    );
    assert_ne!(
        engine
            .scene_manager
            .active_scene()
            .unwrap()
            .world_transform(owner_root)
            .unwrap(),
        original_frame
    );

    // The production driver, real masked actions and raw body pose must move
    // this same carrier back into the hand; a direct set_sheath alone cannot
    // establish the native melee chain.
    use crate::runtime::{
        actor_pose::{ActorPoseSource, CameraFrame},
        source_creature_animation::{CreatureFrame, SourceCreatureAnimation},
    };
    use menilla_assets::source_creature_animation as source;
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let mut driver = SourceCreatureAnimation::attach(scene, root, &before).unwrap();
    let raw = ActorPoseSource::from_prepared_rig(
        &first.path,
        &before.metadata,
        None,
        before.source_rig.as_ref().unwrap(),
    )
    .unwrap();
    let pose = raw
        .install_with_camera(scene, root, Some(CameraFrame::Node(camera)))
        .unwrap();
    pose.enable_source_driver(&before).unwrap();
    scene.remove_behavior(&format!("menilla-global-sequences-{root:?}"));
    menilla_assets::billboard::claim_source_pose_palette(scene, root).unwrap();
    pose.seed_source_driver_clock(clock.get(), true);
    let unit = std::rc::Rc::new(std::cell::RefCell::new(source::UnitSheath::default()));
    unit.borrow_mut().request = Some(source::SheathRequest {
        state: 1,
        ceremony: false,
    });
    driver.set_sheath(Some(source::SheathInput {
        unit: unit.clone(),
        descriptor: 0,
        is_self: true,
        mounted: false,
        ranged_allowed: true,
        auto_repeat: false,
        ranged_hold: false,
    }));
    let wielded = source::Wielded {
        main: thunderfury.class.zip(thunderfury.subclass),
        main_sheath: thunderfury.sheath.unwrap(),
        materials: [thunderfury.material.unwrap(), 0, 0],
        ..Default::default()
    };
    driver.seat_equipment(scene, 0, &wielded);
    let carrier = scene.node(owner_root).unwrap().parent().unwrap();
    let hand_bone = before.metadata["source_sheath"]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|point| point["id"] == 1)
        .unwrap()["bone"]
        .as_u64()
        .unwrap();
    let hand_name = format!("m2_bone_{hand_bone}");
    assert_ne!(
        scene.name(scene.node(carrier).unwrap().parent().unwrap()),
        Some(hand_name.as_str()),
        "the real committed descriptor starts with its sword stowed"
    );
    driver.queue_request(source::Request::Swing { hit_info: 0 });
    driver.set_source_time(clock.get() as f32);
    let update = driver
        .sync(
            scene,
            CreatureFrame {
                entity: 1,
                movement: Default::default(),
                model_scale: 1.,
                walk_speed: 2.5,
                dead: false,
                engaged: true,
                looting: false,
                wielded,
                cast_hold: None,
                melee_tick: None,
                melee_request: false,
                cast_request: None,
                dt: 1. / 60.,
            },
            &mut source::AnimRng::default(),
        )
        .unwrap();
    let accepted = update.accepted_one_shot.as_ref().unwrap();
    assert!(before.metadata["source_animation_selection"]["sequences"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["sequence_index"] == accepted.sequence && row["animation_id"] == 17));
    let action = accepted.action.clone();
    assert_eq!(unit.borrow().committed.cur, Some(1));
    assert_eq!(update.hand_grip, [true, false]);
    pose.source_frame(&update, 1. / 60., clock.get(), true, true, None);
    effects.order_after_pose(scene, root).unwrap();
    clock.set(clock.get() + 1. / 60.);
    prop_clock.advance(1. / 60.);
    engine.update(1. / 60.);
    let scene = engine.scene_manager.active_scene().unwrap();
    assert_eq!(
        scene.name(scene.node(carrier).unwrap().parent().unwrap()),
        Some(hand_name.as_str()),
        "the real melee driver reseats the existing carrier to the actual hand joint"
    );
    let held_index = before.metadata["appearance"]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["held_slot"] == 0)
        .unwrap();
    assert!(equipment.item_enabled(held_index));
    let held_batch = batch_node(scene, root, row["mesh_start"].as_u64().unwrap() as usize);
    assert!(
        scene.node(held_batch).unwrap().visible,
        "the production material gate admits its hand-held mesh"
    );
    assert!(scene
        .animation_mixers
        .get(root)
        .unwrap()
        .get_action(&action)
        .is_some_and(|action| action.enabled && action.time > 0.));
    assert!(effects.state.lock().hosts[&owner_root].visible);
    let old = equipment_owners(&effects, root);
    let item = old.iter().find(|o| o.3).unwrap();

    effects.register_model(&chain, &next).unwrap();
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    next.redress_character(scene, &engine.assets, root, &before, &enchanted)
        .unwrap();
    effects
        .redress_equipment(scene, &engine.assets, root, camera, &next, clock.clone())
        .unwrap();
    let owners = equipment_owners(&effects, root);
    assert!(
        owners.iter().any(|o| o == item),
        "adding enchant preserves the weapon's own owner"
    );
    assert!(
        owners.iter().any(|o| !o.3),
        "ItemVisuals publishes independent model owners"
    );
    for frame in 1..=60 {
        clock.set(0.5 + f64::from(frame) / 60.);
        prop_clock.advance(1. / 60.);
        engine.update(1. / 60.);
    }
    prepare_draw(&engine, &mut effects);
    let state = effects.state.lock();
    assert!(
        state
            .hosts
            .values()
            .filter(|h| h
                .equipment
                .as_ref()
                .is_some_and(|e| e.wearer == root && !e.item))
            .any(|h| !h.model.source.as_ref().unwrap().meshes.is_empty()
                || h.pools.iter().any(|p| !p.particles.is_empty())
                || h.trails.iter().any(|t| !t.edges.is_empty())),
        "actual glow geometry/emission is ready"
    );
    drop(state);
    let glow_serials: BTreeSet<_> = owners.iter().filter(|o| !o.3).map(|o| o.1).collect();
    assert!(
        effects
            .groups
            .iter()
            .filter(|g| glow_serials.contains(&g.serial))
            .any(|g| g.frame.batches.iter().any(|b| !b.vertices.is_empty())),
        "actual independent glow owners produce the submitted geometry"
    );
    let with_glow = render(&mut engine, Some(&mut effects));
    for host in effects.state.lock().hosts.values_mut() {
        if glow_serials.contains(&host.serial) {
            host.visible = false;
        }
    }
    prepare_draw(&engine, &mut effects);
    let without_glow = render(&mut engine, Some(&mut effects));
    assert!(
        with_glow
            .chunks_exact(4)
            .zip(without_glow.chunks_exact(4))
            .any(|(a, b)| a != b),
        "the independent ItemVisuals overlay changes GPU pixels at the same source time"
    );
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let equipment = crate::runtime::source_equipment::binding(scene, root).unwrap();
    equipment.set_sheath(
        scene,
        1,
        None,
        &menilla_assets::source_creature_animation::Wielded {
            disarmed: true,
            ..wielded
        },
    );
    assert!(
        scene.node(root).unwrap().visible,
        "disarm hides the prop, not the body"
    );
    let held_index = before.metadata["appearance"]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["held_slot"] == 0)
        .unwrap();
    assert!(
        !equipment.item_enabled(held_index),
        "the actual prop gate is detached before its FX consumer runs"
    );
    engine.update(0.);
    assert!(
        !engine
            .scene_manager
            .active_scene()
            .unwrap()
            .node(held_batch)
            .unwrap()
            .visible,
        "the production material writer hides the detached mesh in the same Engine update"
    );
    {
        let state = effects.state.lock();
        let detached = state
            .hosts
            .values()
            .filter(|h| h.equipment.as_ref().is_some_and(|e| e.wearer == root))
            .collect::<Vec<_>>();
        assert!(!detached.is_empty());
        assert!(
            detached.iter().all(|h| !h.visible
                && h.age == 0.
                && h.pools.iter().all(|p| p.particles.is_empty())
                && h.trails.iter().all(|t| t.edges.is_empty())),
            "a detached weapon clears its native and external FX in the same zero-time update"
        );
    }
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    equipment.set_sheath(scene, 0, None, &wielded);
    clock.set(1.5 + 1. / 60.);
    engine.update(1. / 60.);
    assert!(
        effects
            .state
            .lock()
            .hosts
            .values()
            .filter(|h| h.equipment.as_ref().is_some_and(|e| e.wearer == root))
            .all(|h| h.visible && h.age > 0.),
        "a stowed weapon still owns visible FX at its sheath socket"
    );
    // A PlayerModel copies the slot's current socket, including its local offset.
    // This prefab was published sword-in-hand, but the live wearer has since stowed it.
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let pane_root = scene.instantiate(engine.assets.prefabs.get(next.handle).unwrap().as_ref());
    crate::runtime::wow_material_animation::install(
        scene,
        &engine.assets,
        pane_root,
        &enchanted,
        &prop_clock,
        ModelAnimationKind::Unit,
    )
    .unwrap();
    let pane = crate::runtime::source_equipment::binding(scene, pane_root).unwrap();
    let mesh = glow_row["mesh_start"].as_u64().unwrap() as usize;
    let pane_batch = batch_node(scene, pane_root, mesh);
    let carrier_name = format!("wow_attachment_root_{held_index}");
    let find_carrier = |scene: &Scene, root| {
        scene.animation_mixers.get(root).unwrap().rig().bones
            .iter().copied()
            .find(|&node| scene.name(node) == Some(carrier_name.as_str()))
            .unwrap()
    };
    let socket = |scene: &Scene, carrier| {
        let node = scene.node(carrier).unwrap();
        (
            scene.name(node.parent().unwrap()).unwrap().to_owned(),
            node.transform.position,
        )
    };
    let live_carrier = find_carrier(scene, root);
    let pane_carrier = find_carrier(scene, pane_root);
    let stowed = socket(scene, live_carrier);
    let back_socket = enchanted.metadata["source_sheath"]["attachments"]
        .as_array().unwrap().iter().find(|point| point["id"] == 26).unwrap();
    assert_eq!(stowed.0, format!("m2_bone_{}", back_socket["bone"]));
    assert_eq!(socket(scene, pane_carrier).0, hand_name);
    assert_eq!(pane.hand_grip(), [true, false]);
    pane.apply_pane_copy(scene, &equipment.pane_copy());
    assert_eq!(socket(scene, pane_carrier), stowed);
    assert_eq!(pane.hand_grip(), [false, false]);
    assert!(pane.item_enabled(held_index));

    equipment.set_sheath(scene, 1, None, &wielded);
    assert_eq!(socket(scene, live_carrier).0, hand_name);
    assert_eq!(equipment.hand_grip(), [true, false]);
    assert_eq!(socket(scene, pane_carrier), stowed, "open pane retained its sword");
    equipment.set_sheath(
        scene, 1, None, &source::Wielded { disarmed: true, ..wielded },
    );
    engine.update(0.);
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    assert!(!equipment.item_enabled(held_index));
    assert!(scene.node(pane_batch).unwrap().visible, "open pane retained its visible sword");
    pane.apply_pane_copy(scene, &equipment.pane_copy());
    assert!(!pane.item_enabled(held_index));
    equipment.set_sheath(scene, 0, None, &wielded);
    engine.update(0.);
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    assert!(scene.node(batch_node(scene, root, mesh)).unwrap().visible);
    assert!(!scene.node(pane_batch).unwrap().visible, "the refreshed pane retained the disarm");
    eprintln!(
        "Thunderfury pane copied {hand_name} -> {} at {:?}; after disarm and source recovery, source mesh visible, copy mesh hidden",
        stowed.0, stowed.1
    );
    scene.remove_node(pane_root);

    request.equipment[15] = VirtualItem::default();
    let bare = client::prepare(&mut chain, r"Character\Human\Male\HumanMale.mdx", &request)
        .unwrap()
        .decoded;
    let bare_model =
        menilla_assets::publish_decoded_appearance(&engine.assets, "Thunderfury unequipped", &bare)
            .unwrap();
    effects.register_model(&chain, &bare_model).unwrap();
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    bare_model
        .redress_character(scene, &engine.assets, root, &enchanted, &bare)
        .unwrap();
    effects
        .redress_equipment(scene, &engine.assets, root, camera, &bare_model, clock)
        .unwrap();
    assert!(
        equipment_owners(&effects, root).is_empty(),
        "unequip frees item and enchant pools, not an orphan cloud"
    );
    scene.remove_node(root);
    assert!(!effects.has_owner(root));
}
