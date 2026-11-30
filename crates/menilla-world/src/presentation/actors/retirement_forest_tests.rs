//! Actual MPQ body/prop/pose/equipment FX owners, with the old per-root path as oracle.
use super::*;
use crate::WorldView;
use myth::resources::AntiAliasingMode;
use std::collections::BTreeSet;

const START: f64 = 500.;
const GUIDS: [u64; 4] = [0x101, 0x102, 0x103, 0x104];

fn subtree(scene: &Scene, root: NodeHandle) -> BTreeSet<NodeHandle> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if found.insert(node) {
            if let Some(node) = scene.node(node) {
                pending.extend_from_slice(node.children());
            }
        }
    }
    found
}

fn private_materials(scene: &Scene, nodes: &BTreeSet<NodeHandle>) -> BTreeSet<MaterialHandle> {
    nodes
        .iter()
        .filter_map(|&node| scene.mesh(node).map(|mesh| mesh.material))
        .collect()
}

fn source_alpha(engine: &Engine, nodes: &BTreeSet<NodeHandle>) -> Vec<f32> {
    let scene = engine.scene_manager.active_scene().unwrap();
    nodes
        .iter()
        .filter_map(|&node| {
            let material = engine.assets.materials.get(scene.mesh(node)?.material)?;
            Some(
                material
                    .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()?
                    .instance()
                    .w,
            )
        })
        .collect()
}

fn pose_age(view: &WorldView, index: usize, entity: NodeHandle) -> f64 {
    let actor = view
        .client_actors
        .actors
        .get(&GUIDS[index])
        .or_else(|| view.client_actors.retired.get(&entity).map(|r| &r.actor))
        .unwrap();
    actor.pose.as_ref().unwrap().stats()["source_age_seconds"]
        .as_f64()
        .unwrap()
}

fn fx_ages(view: &WorldView, nodes: &BTreeSet<NodeHandle>) -> Vec<f32> {
    let mut ages: Vec<_> = view
        .effects
        .owners()
        .into_iter()
        .filter(|node| nodes.contains(node))
        .map(|node| view.effects.owner_clock(node).unwrap().1)
        .collect();
    ages.sort_by(f32::total_cmp);
    ages
}

fn render(view: &mut WorldView, engine: &mut Engine) -> Vec<u8> {
    view.prepare_render(engine).unwrap();
    let (composer, _) = view.compose(engine).expect("actual world composition");
    composer.render();
    engine.readback_pixels().unwrap()
}

struct Snapshot {
    pixels: Vec<u8>,
    mirrored_pixels: Option<Vec<u8>>,
    changed_bone_locals: usize,
    pose_ages: [f64; 2],
    fx_ages: [Vec<f32>; 2],
    material_alphas: [Vec<f32>; 2],
    constant_alphas: [Vec<f32>; 2],
    paired_fade_alphas: Vec<[Vec<f32>; 2]>,
    retired_elapsed: f64,
    retained_nodes: [usize; 2],
}

fn run(individual: bool, pose_oracle: Option<fn(&mut Scene, NodeHandle)>) -> Snapshot {
    let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let display = benilla_formats::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        START,
    )
    .unwrap();
    view.retired_individual_oracle = individual;
    let anchor = view.options.anchor_wow;
    // The retirement contract does not exercise terrain placement. Keep the
    // real source actors and their camera together above the loaded village,
    // where terrain/building depth cannot hide the GPU negative control.
    let base = menilla_assets::wow_to_myth(anchor) - view.origin + Vec3::Y * 40.;
    {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);
        scene.ssss.set_enabled(false);
        scene
            .edit_node(view.camera.node)
            .set_position_vec(base + Vec3::new(8., 5., 11.))
            .look_at(base + Vec3::Y);
        let pose = scene.node(view.camera.node).unwrap().transform.clone();
        view.camera.position = pose.position;
        let (yaw, pitch, _) = pose.rotation.to_euler(EulerRot::YXZ);
        view.camera.yaw = yaw;
        view.camera.pitch = pitch;
        scene
            .camera_mut(view.camera.node)
            .unwrap()
            .set_aa_mode(AntiAliasingMode::None);
    }
    let offsets = [
        Vec3::new(-2., 0., 0.),
        Vec3::new(2., 0., 0.),
        Vec3::new(0., 0., -2.),
        Vec3::new(0., 0., 2.),
    ];
    let positions = offsets.map(|at| menilla_assets::myth_to_wow(view.origin + base + at));
    // Match the installed reactivation fixture's actual Player appearance path.
    // CharCreate's body display has no NPC appearance: treating it as a Unit
    // would bypass player_look and leave HumanMale's character skin unresolved.
    // Existing equipment GPU fixture's VMaNGOS item_template entry 19019 maps
    // to these real Thunderfury source facts; art and FX still come from MPQs.
    view.client_actors.items.insert(
        19019,
        VirtualItem {
            display: 30606,
            class: Some(2),
            subclass: Some(7),
            inventory_type: Some(21),
            material: Some(1),
            sheath: Some(1),
        },
    );
    let main_hand = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2 + 12 * 15;
    let fields: Vec<_> = GUIDS
        .iter()
        .map(|&guid| {
            ObjectFields::from_pairs(&[
                (0, guid as u32),
                (2, 0x19),
                (4, 1f32.to_bits()),
                (22, 100),
                (28, 100),
                (36, 0x0101),
                (131, display),
                (132, display),
                (164, 1),
                (193, 0),
                (194, 0),
                (main_hand, 19019),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Player)
        })
        .collect();
    let input = |index| ActorInput {
        guid: GUIDS[index],
        kind: EntityKind::Player,
        fields: &fields[index],
        position_wow: positions[index],
        orientation: 0.,
    };
    let mut entities = Vec::new();
    let mut bodies = Vec::new();
    for index in 0..4 {
        view.begin_client_actor_entity(
            &mut engine,
            input(index),
            crate::effects::client::Owner {
                guid: GUIDS[index],
                allocation: index as u64 + 1,
            },
        )
        .unwrap();
        let ActorStatus::Ready(body) = view
            .observe_client_actor(&mut engine, input(index), ActorChange::Create)
            .unwrap()
        else {
            panic!("actual source actor did not attach")
        };
        entities.push(view.client_actor_entity(GUIDS[index]).unwrap());
        bodies.push(body);
        if let Some(configure) = pose_oracle {
            configure(engine.scene_manager.active_scene_mut().unwrap(), body);
        }
        assert!(
            view.client_actors.actors[&GUIDS[index]]
                .decoded
                .as_ref()
                .unwrap()
                .metadata["appearance"]["attachments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| {
                    item["source_particle_emitters"]
                        .as_array()
                        .is_some_and(|v| !v.is_empty())
                        || item["source_ribbon_emitters"]
                            .as_array()
                            .is_some_and(|v| !v.is_empty())
                }),
            "the real equipped body owns source FX records"
        );
    }
    // Add one real, already resident constant M2 lease beneath each body. This
    // exercises the disabled constant-material writer as well as rigged actors.
    let prop = view
        .models
        .values()
        .map(|entry| &entry.model)
        .find(|model| {
            !model.has_rig
                && model.drawable_batches > 0
                && !model.path.to_ascii_lowercase().ends_with(".wmo")
                && model.equipment_attachments.is_empty()
                && model
                    .material_clocks()
                    .iter()
                    .all(|clock| !clock.animated())
                && model
                    .material_clocks()
                    .iter()
                    .any(|clock| clock.current().alpha > 0.5)
        })
        .expect("resident constant M2 source model")
        .clone();
    let mut prop_roots = Vec::new();
    for &body in &bodies {
        let prefab = engine.assets.prefabs.get(prop.handle).unwrap();
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        let root = scene.instantiate(prefab.as_ref());
        scene.attach(root, body);
        scene
            .edit_node(root)
            .set_position(0., 0.4, 0.5)
            .set_scale(0.4 / (prop.bounds_max - prop.bounds_min).length().max(0.1));
        prop.attach_runtime_with_deferred_pipeline(
            scene,
            &engine.assets,
            root,
            view.camera.node,
            view.scene_clock.clone(),
            menilla_assets::material_animation::ModelAnimationKind::PlacedDoodad,
            menilla_assets::InstanceAdmission::default(),
        )
        .unwrap();
        assert_eq!(
            menilla_assets::placed_model_constant_publication(scene, root),
            Some(true)
        );
        view.rooms
            .bind_model(scene, &engine.assets, root, &prop, None, None)
            .unwrap();
        prop_roots.push(root);
    }
    let all_nodes: Vec<_> = {
        let scene = engine.scene_manager.active_scene().unwrap();
        entities
            .iter()
            .map(|&entity| subtree(scene, entity))
            .collect()
    };
    let materials: Vec<_> = {
        let scene = engine.scene_manager.active_scene().unwrap();
        all_nodes
            .iter()
            .map(|nodes| private_materials(scene, nodes))
            .collect()
    };
    for nodes in &all_nodes {
        assert!(
            !fx_ages(&view, nodes).is_empty(),
            "actual source FX behaviors are attached"
        );
    }
    let mut previous = 0.;
    let mut paired_fade_alphas = Vec::new();
    let mut previous_bones = Vec::new();
    let mut changed_bone_locals = 0;
    for at in [0.25, 0.5, 1., 1.25, 2.25, 2.5] {
        let dt = (at - previous) as f32;
        view.set_client_clock(START + at).unwrap();
        for index in 0..4 {
            if view.client_actor_root(GUIDS[index]).is_some() {
                view.animate_client_actor(
                    &mut engine,
                    input(index),
                    ActorMotionFrame {
                        facing: None,
                        movement: Default::default(),
                        walk_speed: 2.5,
                        dt,
                    },
                )
                .unwrap();
            }
        }
        view.animate_retired_client_actors(&mut engine, dt, &[])
            .unwrap();
        let before = [
            pose_age(&view, 2, entities[2]),
            pose_age(&view, 3, entities[3]),
        ];
        let fx_before = [fx_ages(&view, &all_nodes[2]), fx_ages(&view, &all_nodes[3])];
        view.update_at(&mut engine, dt, at).unwrap();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        if at == 0.5 {
            let (_, elapsed) = view
                .diagnostic_update_timings()
                .into_iter()
                .find(|(name, _)| *name == "world_retired_arm")
                .unwrap();
            assert_eq!(view.client_actors.retired.len(), 2);
            for actor in view.client_actors.retired.values() {
                assert_eq!(actor.retirement_snapshot(view.seconds), (0., 1.));
            }
            eprintln!(
                "RETIREMENT_ARM roots=2 individual={individual} ns={}",
                elapsed.as_nanos(),
            );
        }
        if at == 2.25 {
            assert!(entities.iter().all(|&node| engine
                .scene_manager
                .active_scene()
                .unwrap()
                .node(node)
                .is_some()));
        }
        if at == 2.5 {
            let scene = engine.scene_manager.active_scene().unwrap();
            for index in 0..2 {
                assert!(all_nodes[index]
                    .iter()
                    .all(|&node| scene.node(node).is_none()));
                assert!(scene
                    .behavior_instances()
                    .all(|b| match b.metadata().owner {
                        myth::scene::BehaviorOwner::Node(node) => !all_nodes[index].contains(&node),
                        _ => true,
                    }));
                assert!(view
                    .effects
                    .owners()
                    .iter()
                    .all(|node| !all_nodes[index].contains(node)));
                assert!(materials[index].iter().all(|&handle| engine
                    .assets
                    .materials
                    .get(handle)
                    .is_none()));
            }
            for index in 2..4 {
                assert!(all_nodes[index]
                    .iter()
                    .all(|&node| scene.node(node).is_some()));
                assert!(materials[index].iter().all(|&handle| engine
                    .assets
                    .materials
                    .get(handle)
                    .is_some()));
                assert_eq!(
                    pose_age(&view, index, entities[index]),
                    before[index - 2],
                    "removal itself cannot tick a survivor pose"
                );
                assert_eq!(
                    fx_ages(&view, &all_nodes[index]),
                    fx_before[index - 2],
                    "removal cannot tick or free the surviving FX owner"
                );
            }
        }
        engine.update(dt);
        if pose_oracle.is_some() {
            let scene = engine.scene_manager.active_scene().unwrap();
            // These two source instances survive the entire sample. Count exact
            // adjacent local values on the same imported joints in both runs.
            let bones: Vec<_> = all_nodes[2..]
                .iter()
                .flatten()
                .filter(|&&n| scene.name(n).is_some_and(|s| s.starts_with("m2_bone_")))
                .map(|&n| scene.node(n).unwrap().transform.local_affine_override())
                .collect();
            assert!(!bones.is_empty());
            changed_bone_locals += previous_bones
                .iter()
                .zip(&bones)
                .filter(|(old, new)| old != new)
                .count();
            previous_bones = bones;
        }
        if (0.5..2.5).contains(&at) {
            paired_fade_alphas.push([
                source_alpha(&engine, &all_nodes[0]),
                source_alpha(&engine, &all_nodes[1]),
            ]);
        }
        if at == 0.25 {
            for index in 0..2 {
                view.bind_retiring_actor_store(
                    &mut engine,
                    entities[index],
                    std::sync::Arc::new(fields[index].clone()),
                    positions[index],
                    0.,
                    Default::default(),
                    2.5,
                )
                .unwrap();
            }
            assert!(view.retire_client_actor(&mut engine, GUIDS[0]));
            assert!(view.retire_client_actor(&mut engine, GUIDS[1]));
        } else if at == 1. {
            view.bind_retiring_actor_store(
                &mut engine,
                entities[2],
                std::sync::Arc::new(fields[2].clone()),
                positions[2],
                0.,
                Default::default(),
                2.5,
            )
            .unwrap();
            assert!(view.retire_client_actor(&mut engine, GUIDS[2]));
        }
        previous = at;
    }
    assert_eq!(view.client_actors.retired.len(), 1);
    let retired = &view.client_actors.retired[&entities[2]];
    let (retired_elapsed, retired_alpha) = retired.retirement_snapshot(view.seconds);
    assert_eq!(retired_elapsed, 1.25);
    assert!(retired_alpha > 0.);
    let prop_nodes: Vec<_> = {
        let scene = engine.scene_manager.active_scene().unwrap();
        prop_roots
            .iter()
            .map(|&root| subtree(scene, root))
            .collect()
    };
    let pixels = render(&mut view, &mut engine);
    {
        let scene = engine.scene_manager.active_scene().unwrap();
        let (transform, camera) = scene.main_camera_bundle().unwrap();
        let vp = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                transform.rotation,
                transform.position,
            ))
            .unwrap();
        for index in 2..4 {
            let actor = scene.world_transform(entities[index]).unwrap().translation;
            let clip = vp * (Vec3::from(actor) + Vec3::Y).extend(1.);
            eprintln!(
                "retirement projection individual={individual} actor={index} eye={:?} actor={actor:?} ndc={:?}",
                transform.position,
                clip.truncate() / clip.w,
            );
        }
    }
    assert!(pixels
        .chunks_exact(4)
        .any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0));
    // A background-only comparison would not validate this GPU contract.
    // Hide only the two surviving subtrees without advancing source clocks.
    // Myth node visibility is local, so hiding the meshless Entity alone
    // would not hide its actual body/prop mesh descendants. Restore every
    // prior value rather than making originally hidden equipment visible.
    let visibility: Vec<_> = {
        let scene = engine.scene_manager.active_scene().unwrap();
        all_nodes[2..4]
            .iter()
            .flatten()
            .map(|&node| (node, scene.node(node).unwrap().visible))
            .collect()
    };
    {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        for &(node, _) in &visibility {
            scene.edit_node(node).set_visible(false);
        }
    }
    let hidden = render(&mut view, &mut engine);
    let visible_pixels = pixels
        .chunks_exact(4)
        .zip(hidden.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    eprintln!(
        "retirement GPU negative control individual={individual} changed_pixels={visible_pixels}"
    );
    assert!(
        visible_pixels > 4,
        "actual surviving actor/prop meshes must reach GPU pixels"
    );
    {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        for (node, visible) in visibility {
            scene.edit_node(node).set_visible(visible);
        }
    }
    let mirrored_pixels = pose_oracle.map(|_| {
        // The source clock and camera stay fixed. The signed nonuniform carrier
        // is above the rig, equipment and FX roots in the actual GPU draw.
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        scene.edit_node_transform(entities[3], |t| t.scale *= Vec3::new(-1., 1.15, 0.8));
        let mirrored = render(&mut view, &mut engine);
        let changed = mirrored
            .chunks_exact(4)
            .zip(pixels.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("signed nonuniform carrier changed {changed} pixels");
        assert!(
            changed > 4,
            "signed actor carrier must affect the GPU image"
        );
        mirrored
    });
    Snapshot {
        pixels,
        mirrored_pixels,
        changed_bone_locals,
        pose_ages: [
            pose_age(&view, 2, entities[2]),
            pose_age(&view, 3, entities[3]),
        ],
        fx_ages: [fx_ages(&view, &all_nodes[2]), fx_ages(&view, &all_nodes[3])],
        material_alphas: [
            source_alpha(&engine, &all_nodes[2]),
            source_alpha(&engine, &all_nodes[3]),
        ],
        constant_alphas: [
            source_alpha(&engine, &prop_nodes[2]),
            source_alpha(&engine, &prop_nodes[3]),
        ],
        paired_fade_alphas,
        retained_nodes: [all_nodes[2].len(), all_nodes[3].len()],
        retired_elapsed,
    }
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU; sequential-vs-batch retirement oracle"]
fn installed_retirement_forest_matches_individual_pose_fx_material_and_gpu_results() {
    let individual = run(true, None);
    let batch = run(false, None);
    assert_eq!(batch.retained_nodes, individual.retained_nodes);
    assert_eq!(batch.pose_ages, individual.pose_ages);
    assert_eq!(batch.pose_ages, [2.5, 2.5]);
    assert_eq!(batch.fx_ages, individual.fx_ages);
    assert_eq!(batch.material_alphas, individual.material_alphas);
    assert_eq!(batch.constant_alphas, individual.constant_alphas);
    assert_eq!(batch.paired_fade_alphas, individual.paired_fade_alphas);
    assert!(batch
        .paired_fade_alphas
        .iter()
        .all(|roots| roots.iter().all(|alphas| !alphas.is_empty())));
    assert_eq!(batch.retired_elapsed, individual.retired_elapsed);
    assert!(!batch.constant_alphas[0].is_empty());
    assert_ne!(
        batch.constant_alphas[0], batch.constant_alphas[1],
        "the still-retiring constant writer retains its real fade, unlike the live owner"
    );
    assert_eq!(batch.pixels.len(), individual.pixels.len());
    let max_error = batch
        .pixels
        .iter()
        .zip(&individual.pixels)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    let changed = batch
        .pixels
        .chunks_exact(4)
        .zip(individual.pixels.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        max_error <= 2,
        "GPU parity max channel error {max_error}, changed pixels {changed}"
    );
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU; original human body and equipment FX"]
fn installed_authored_bone_locals_match_reconstructed_gpu_pose() {
    let previous = run(
        false,
        Some(crate::runtime::actor_pose::reconstruct_all_locals_for_test),
    );
    let authored = run(false, Some(|_, _| {}));
    assert_eq!(previous.pose_ages, authored.pose_ages);
    assert_eq!(authored.pose_ages, [2.5, 2.5]);
    assert_eq!(previous.fx_ages, authored.fx_ages);
    assert_eq!(previous.material_alphas, authored.material_alphas);
    eprintln!(
        "changed adjacent bone locals: reconstructed={}, authored={}",
        previous.changed_bone_locals, authored.changed_bone_locals
    );
    assert!(authored.changed_bone_locals < previous.changed_bone_locals);
    for (label, old, new) in [
        ("source", &previous.pixels, &authored.pixels),
        (
            "mirrored",
            previous.mirrored_pixels.as_ref().unwrap(),
            authored.mirrored_pixels.as_ref().unwrap(),
        ),
    ] {
        assert_eq!(old.len(), new.len());
        let max = old
            .iter()
            .zip(new)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        let changed = old
            .chunks_exact(4)
            .zip(new.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("authored vs reconstructed {label} pose: {changed}/{} pixels changed, max channel delta {max}", old.len() / 4);
        assert!(
            max <= 2,
            "{label} pose exceeded the installed fixture's GPU channel budget"
        );
    }
}
