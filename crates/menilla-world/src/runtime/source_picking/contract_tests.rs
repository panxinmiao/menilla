use super::*;
use menilla_assets::{DecodedBone, PreparedRig};
use myth::scene::{BindMode, Node, Skeleton};

fn model(normal: Vec3, billboard: bool) -> Arc<DecodedModel> {
    Arc::new(DecodedModel {
        meshes: vec![benilla_formats::RenderSubmesh {
            positions: vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
            normals: vec![normal.to_array(); 3],
            uvs: vec![[0.; 2]; 3],
            joints: vec![[0; 4]; 3],
            weights: vec![[1., 0., 0., 0.]; 3],
            indices: vec![0, 1, 2],
            billboard: billboard.then(|| benilla_formats::Billboard {
                pivot: [20., 30., 40.],
                bone: 0,
                kind: benilla_formats::BillboardKind::Spherical,
                scale_anim: None,
                seq_translations: vec![],
            }),
            ..Default::default()
        }],
        bones: vec![DecodedBone {
            name: "m2_bone_0".into(),
            parent: None,
            translation: Vec3::ZERO,
            inverse_bind: Mat4::IDENTITY,
            billboard: None,
            parent_arm: None,
        }],
        clips: vec![],
        textures: Default::default(),
        source_info: None,
        source_rig: Some(Arc::new(PreparedRig {
            skeleton: benilla_formats::Skeleton {
                bones: vec![benilla_formats::SkeletonBone {
                    parent: -1,
                    pivot: [0.; 3],
                    key_bone: -1,
                    billboard: None,
                    parent_arm: None,
                }],
            },
            globals: vec![],
            animations: Arc::new(vec![]),
            names: Default::default(),
        })),
        metadata: serde_json::json!({"source":"generated-pick-contract","menilla_pose_rig":true}),
    })
}

fn add(scene: &mut Scene, assets: &AssetServer, at: Vec3) -> (NodeHandle, NodeHandle) {
    let root = scene.add_node(Node::new());
    let bone = scene.add_node(Node::new());
    scene.attach(bone, root);
    scene.edit_node(bone).set_position_vec(at);
    let geometry = assets.geometries.add(Geometry::new());
    let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
    let mut mesh = Mesh::new(geometry, material);
    mesh.name = "native_batch_0".into();
    let leaf = scene.add_mesh_to_parent(mesh, root);
    let skin = scene.add_skeleton(Skeleton::new(
        "source rig",
        vec![bone],
        vec![Affine3A::IDENTITY],
        0,
    ));
    scene.bind_skeleton(leaf, skin, BindMode::Attached);
    (root, bone)
}
fn source<'a>(
    root: NodeHandle,
    model: &'a Arc<DecodedModel>,
    key: u64,
    kind: PickKind,
    selectable: bool,
) -> SourceCandidate<'a> {
    SourceCandidate {
        geometry: Candidate {
            root,
            model,
            kind,
            key: if kind.unit_lane() {
                PickKey::Unit(key)
            } else {
                PickKey::Object(key)
            },
        },
        mounted: false,
        selectable,
    }
}

#[test]
fn no_hit_texture_units_pass_clicks_and_occlusion_through() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let plain = model(Vec3::X, false);
    let mut glow = plain.clone();
    Arc::make_mut(&mut glow).meshes[0].no_hit_test = true;

    let geometry = assets.geometries.add(Geometry::new());
    let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
    let mut rigid_at = |distance| {
        let root = scene.add_node(Node::new());
        scene.edit_node(root).set_position(0., 0., distance);
        let mut mesh = Mesh::new(geometry, material);
        mesh.name = "native_batch_0".into();
        scene.add_mesh_to_parent(mesh, root);
        root
    };
    let rigid = rigid_at(2.);
    let behind = rigid_at(4.);
    let (posed, _) = add(&mut scene, &assets, Vec3::Z * 2.);

    let collision = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let object = PickKind::Object { interactive: true };
    let behind_object = || source(behind, &plain, 4, object, true);
    for (front, kind, key) in [
        (rigid, object, PickKey::Object(2)),
        (posed, PickKind::Unit { alive: true }, PickKey::Unit(2)),
    ] {
        for origin in [Vec3::ZERO, Vec3::X] {
            // The shifted ray only hits the three vertices' normal-inflated triangles.
            let ray = PickRay {
                origin,
                direction: Vec3::Z,
            };
            let cast = |front_model| {
                PickState::default()
                    .pick_source(
                        &scene,
                        ray,
                        &collision,
                        [source(front, front_model, 2, kind, true), behind_object()],
                        [],
                        [],
                    )
                    .nearest
                    .unwrap()
                    .key
            };
            assert_eq!(cast(&plain), key);
            assert_eq!(cast(&glow), PickKey::Object(4));
        }
    }

    let ray = PickRay {
        origin: Vec3::ZERO,
        direction: Vec3::Z,
    };
    for (front_model, expected) in [(&plain, Some(2.)), (&glow, None)] {
        let assert_opaque_gate = |hit: PickOutcome| {
            if let Some(distance) = expected {
                assert!(
                    hit.world_distance
                        .is_some_and(|actual| (actual - distance).abs() < 1e-5)
                );
            } else {
                assert_eq!(hit.world_distance, None);
            }
            assert_eq!(
                hit.nearest.map(|hit| hit.key),
                expected.is_none().then_some(PickKey::Object(4))
            );
        };
        let hit = PickState::default().pick_source(
            &scene,
            ray,
            &collision,
            [behind_object()],
            [StaticModel {
                root: rigid,
                model: front_model,
            }],
            [],
        );
        assert_opaque_gate(hit);

        let published = menilla_assets::publish_decoded_model(&assets, front_model, None).unwrap();
        let prefab = assets.prefabs.get(published.handle).unwrap();
        let root = scene.instantiate(prefab.as_ref());
        scene.edit_node(root).set_position(0., 0., 2.);
        let hit = PickState::default().pick_source(
            &scene,
            ray,
            &collision,
            [behind_object()],
            [],
            [PublishedStaticModel {
                root,
                model: &published,
            }],
        );
        assert_opaque_gate(hit);
    }
}

#[test]
fn all_models_of_one_owner_receive_sticky_priority_and_keep_their_own_batches() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let left = model(Vec3::NEG_X, false);
    let right = model(Vec3::X, false);
    let prepared = [
        PreparedPickModel::new(left.clone()),
        PreparedPickModel::new(right.clone()),
    ];
    let (body, _) = add(&mut scene, &assets, Vec3::Z * 2.);
    let (worn, _) = add(&mut scene, &assets, Vec3::new(0.5, 0., 2.));
    scene.attach(worn, body);
    let (other, _) = add(&mut scene, &assets, Vec3::new(0.5, 0., 1.));
    let candidates = || {
        vec![
            source(body, &left, 1, PickKind::Unit { alive: false }, true),
            source(worn, &right, 1, PickKind::Unit { alive: false }, true),
            source(other, &right, 2, PickKind::Unit { alive: true }, true),
        ]
    };
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let first = pick.pick_source_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::ZERO,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
        |c| prepared.iter().find_map(|m| m.envelopes_for(c.model)),
    );
    assert_eq!(first.nearest.unwrap().key, PickKey::Unit(1));
    let target_pick = PickState::default();
    let first_targets = target_pick.pick_targets_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::ZERO,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
        |c| prepared.iter().find_map(|m| m.envelopes_for(c.model)),
    );
    assert_eq!(first_targets, TargetPickOutcome::from(first));
    let halo = pick.pick_source_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::X * 1.5,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
        |c| prepared.iter().find_map(|m| m.envelopes_for(c.model)),
    );
    let hit = halo.nearest.unwrap();
    assert_eq!(
        hit.key,
        PickKey::Unit(1),
        "the sticky owner's second model outranks the closer living halo"
    );
    assert!((hit.distance - 2.).abs() < 1e-6);
    let halo_targets = target_pick.pick_targets_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::X * 1.5,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
        |c| prepared.iter().find_map(|m| m.envelopes_for(c.model)),
    );
    assert_eq!(halo_targets, TargetPickOutcome::from(halo));
}

#[test]
fn refused_nearer_unit_blocks_selection_while_corpse_and_refusal_do_not_shut_go_halo() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::X, false);
    let prepared = PreparedPickModel::new(model.clone());
    let (unit, _) = add(&mut scene, &assets, Vec3::Z * 2.);
    let (object, _) = add(&mut scene, &assets, Vec3::new(-1., 0., 4.));
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let query = |kind, selectable| {
        let candidates = || {
            [
                source(unit, &model, 1, kind, selectable),
                source(
                    object,
                    &model,
                    2,
                    PickKind::Object { interactive: true },
                    true,
                ),
            ]
        };
        let full = PickState::default().pick_source_with_prepared(
            &scene,
            PickRay {
                origin: Vec3::ZERO,
                direction: Vec3::Z,
            },
            &world,
            candidates(),
            [],
            [],
            |c| prepared.envelopes_for(c.model),
        );
        let hover = PickState::default().pick_targets_with_prepared(
            &scene,
            PickRay {
                origin: Vec3::ZERO,
                direction: Vec3::Z,
            },
            &world,
            candidates(),
            [],
            [],
            |c| prepared.envelopes_for(c.model),
        );
        assert_eq!(hover, TargetPickOutcome::from(full));
        full
    };
    let refused = query(PickKind::Unit { alive: true }, false);
    assert!(refused.nearest.unwrap().refused);
    assert_eq!(refused.nearest.unwrap().key, PickKey::Unit(1));
    assert_eq!(refused.object.unwrap().key, PickKey::Object(2));
    let corpse = query(PickKind::Corpse { lootable: false }, false);
    assert!(!corpse.unit.unwrap().refused);
    assert!(corpse.object.is_some());
    assert!(
        query(PickKind::Unit { alive: true }, true).object.is_none(),
        "a graded unit target alone shuts the GO halo"
    );
}

#[test]
fn target_only_and_full_keep_filtered_unit_go_halo_and_single_trace_contract() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::X, false);
    let prepared = PreparedPickModel::new(model.clone());
    let (unit, unit_bone) = add(&mut scene, &assets, Vec3::Z * 4.);
    let (halo_unit, _) = add(&mut scene, &assets, Vec3::new(-1., 0., 2.));
    let (object, object_bone) = add(&mut scene, &assets, Vec3::new(-1., 0., 2.));
    let ray = PickRay {
        origin: Vec3::ZERO,
        direction: Vec3::Z,
    };
    for wall_z in [None, Some(3.), Some(4.), Some(3.99)] {
        let body = wall_z
            .map(|z| {
                vec![[
                    Vec3::new(-50., -50., z),
                    Vec3::new(50., -50., z),
                    Vec3::new(0., 50., z),
                ]]
            })
            .unwrap_or_default();
        let world = CollisionWorld::new(vec![], body, vec![]).unwrap();
        for x in [0., 20.] {
            scene.edit_node(unit_bone).set_position(x, 0., 4.);
            for object_x in [-1., 0.] {
                scene.edit_node(object_bone).set_position(object_x, 0., 2.);
                for kind in [
                    PickKind::Unit { alive: true },
                    PickKind::Corpse { lootable: false },
                ] {
                    for selectable in [false, true] {
                        let candidates = || {
                            vec![
                                source(unit, &model, 1, kind, selectable),
                                source(halo_unit, &model, 2, PickKind::Unit { alive: true }, true),
                                source(
                                    object,
                                    &model,
                                    3,
                                    PickKind::Object { interactive: true },
                                    true,
                                ),
                            ]
                        };
                        let full_pick = PickState::default();
                        let hover_pick = PickState::default();
                        let full = full_pick.pick_source_with_prepared(
                            &scene,
                            ray,
                            &world,
                            candidates(),
                            [],
                            [],
                            |c| prepared.envelopes_for(c.model),
                        );
                        let hover = hover_pick.pick_targets_with_prepared(
                            &scene,
                            ray,
                            &world,
                            candidates(),
                            [],
                            [],
                            |c| prepared.envelopes_for(c.model),
                        );
                        assert_eq!(hover, TargetPickOutcome::from(full), "wall={wall_z:?} x={x} object_x={object_x} kind={kind:?} selectable={selectable}");
                        assert_eq!(hover_pick.envelope_diagnostics().occlusion_queries, 1);
                        assert_eq!(full_pick.envelope_diagnostics().occlusion_queries, 1);
                        if wall_z == Some(3.) && x == 0. && object_x == -1. {
                            assert!(
                                hover.unit.is_none(),
                                "an occluded exact unit cannot retry its nearer halo unit"
                            );
                            assert_eq!(
                                hover.object.unwrap().key,
                                PickKey::Object(3),
                                "only the filtered unit may close the GO halo"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn empty_hover_skips_occlusion_but_full_press_retains_the_real_world_hit() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::ZERO, false);
    let (root, _) = add(&mut scene, &assets, Vec3::Z * 2.);
    let world = CollisionWorld::new(
        vec![],
        vec![[
            Vec3::new(-5., -5., 3.),
            Vec3::new(5., -5., 3.),
            Vec3::new(0., 5., 3.),
        ]],
        vec![],
    )
    .unwrap();
    let ray = PickRay {
        origin: Vec3::ZERO,
        direction: Vec3::Z,
    };
    let full_pick = PickState::default();
    let full = full_pick.pick_source(
        &scene,
        ray,
        &world,
        [],
        [StaticModel {
            root,
            model: &model,
        }],
        [],
    );
    assert!(full.nearest.is_none());
    assert!((full.world_distance.unwrap() - 2.).abs() < 1e-5);
    assert_eq!(full_pick.envelope_diagnostics().occlusion_queries, 1);
    let hover_pick = PickState::default();
    let hover = hover_pick.pick_targets_with_prepared(
        &scene,
        ray,
        &world,
        [],
        [StaticModel {
            root,
            model: &model,
        }],
        [],
        |_| None,
    );
    assert_eq!(hover, TargetPickOutcome::default());
    assert_eq!(hover_pick.envelope_diagnostics().occlusion_queries, 0);
    assert_eq!(
        hover_pick.envelope_diagnostics().decoded_batches,
        0,
        "the static posed triangles were not visited"
    );
    // Even without a static render owner the full click still supplies terrain.
    let terrain = full_pick.pick_source(&scene, ray, &world, [], [], []);
    assert!((terrain.world_distance.unwrap() - 3.).abs() < 1e-5);
}

#[test]
fn lazy_occlusion_is_once_per_query_and_keeps_strict_distance_ties() {
    let calls = Cell::new(0);
    let mut distance = None;
    assert!(apply_occlusion(None, &mut distance, || {
        calls.set(calls.get() + 1);
        4.
    })
    .is_none());
    assert_eq!(calls.get(), 0);
    let hit = Hit {
        id: 1,
        priority: 0,
        distance: 4.,
    };
    assert!(apply_occlusion(Some(hit), &mut distance, || {
        calls.set(calls.get() + 1);
        4.
    })
    .is_some());
    assert_eq!(calls.get(), 1, "an equal world distance does not occlude");
    assert!(apply_occlusion(
        Some(Hit {
            distance: 4.01,
            ..hit
        }),
        &mut distance,
        || panic!("a second lane cannot retrace")
    )
    .is_none());
    let mut next_query = None;
    assert!(apply_occlusion(Some(hit), &mut next_query, || {
        calls.set(calls.get() + 1);
        3.
    })
    .is_none());
    assert_eq!(calls.get(), 2, "no value survives into a new query");
}

#[test]
fn prepared_decoded_candidates_keep_exact_halo_live_palette_and_external_fallback() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::X, true);
    let prepared = PreparedPickModel::new(model.clone());
    let (root, bone) = add(&mut scene, &assets, Vec3::Z * 3.);
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let cached = PickState::default();
    let fallback = PickState::default();
    let query = |pick: &PickState, scene: &Scene, ray, use_prepared| {
        pick.pick_source_with_prepared(
            scene,
            ray,
            &world,
            [source(
                root,
                &model,
                1,
                PickKind::Unit { alive: true },
                true,
            )],
            [],
            [],
            |c| {
                if use_prepared {
                    prepared.envelopes_for(c.model)
                } else {
                    None
                }
            },
        )
    };
    for x in [0., 1., 20.] {
        let ray = PickRay {
            origin: Vec3::X * x,
            direction: Vec3::Z,
        };
        let actual = query(&cached, &scene, ray, true);
        assert_eq!(actual, query(&fallback, &scene, ray, false));
        if x < 2. {
            assert!((actual.nearest.unwrap().distance - 3.).abs() < 1e-5);
        } else {
            assert!(actual.nearest.is_none());
            let diagnostics = cached.envelope_diagnostics();
            assert!(diagnostics.decoded_envelopes > 0 && diagnostics.decoded_rejects > 0);
        }
    }
    // No propagation or descriptor rebuild: the current billboard affine is
    // the same live palette used by the original posed cast.
    let target = Vec3::new(30., -4., 3.);
    scene.set_node_local_affine_override(
        bone,
        Some(Affine3A::from_mat4(Mat4::from_cols(
            Vec4::new(2., 0., 0., 0.),
            Vec4::new(0.5, 3., 0., 0.),
            Vec4::Z,
            target.extend(1.),
        ))),
    );
    let ray = PickRay {
        origin: target - Vec3::Z * 3.,
        direction: Vec3::Z,
    };
    let actual = query(&cached, &scene, ray, true);
    assert_eq!(actual, query(&fallback, &scene, ray, false));
    assert!((actual.nearest.unwrap().distance - 3.).abs() < 1e-5);

    let external = self::model(Vec3::ZERO, false);
    let (external_root, _) = add(&mut scene, &assets, Vec3::new(5., 0., 2.));
    let actual = cached.pick_source_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::X * 5.,
            direction: Vec3::Z,
        },
        &world,
        [source(
            external_root,
            &external,
            2,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(actual.nearest.unwrap().key, PickKey::Unit(2));
    assert_eq!(cached.envelope_diagnostics().decoded_envelopes, 0);
    let serial = cached.envelope_diagnostics().query_serial;
    cached.reset();
    assert_eq!(cached.envelope_diagnostics().query_serial, serial);
    cached.pick_source(&scene, ray, &world, [], [], []);
    assert_eq!(cached.envelope_diagnostics().query_serial, serial + 1);
}

#[test]
fn each_query_reads_current_parent_and_local_pose_for_rigid_attached_and_detached_halos() {
    for mode in [None, Some(BindMode::Attached), Some(BindMode::Detached)] {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let model = model(Vec3::X, false);
        let prepared = PreparedPickModel::new(model.clone());
        let parent = scene.add_node(Node::new());
        let root = scene.add_node(Node::new());
        scene.attach(root, parent);
        let bone = scene.add_node(Node::new());
        scene.attach(bone, root);
        scene.edit_node(bone).set_position(0., 0., 3.);
        let mut mesh = Mesh::new(
            assets.geometries.add(Geometry::new()),
            assets.materials.add(Material::new_unlit(Vec4::ONE)),
        );
        mesh.name = "native_batch_0".into();
        let leaf = scene.add_mesh_to_parent(mesh, root);
        if let Some(mode) = mode {
            let skeleton = scene.add_skeleton(Skeleton::new(
                "query-local rig",
                vec![bone],
                vec![Affine3A::IDENTITY],
                0,
            ));
            // No propagation: the detached bind snapshot is identity.
            scene.bind_skeleton(leaf, skeleton, mode);
        }
        scene.edit_node(parent).set_position(2., 0., 0.);
        let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
        let pick = PickState::default();
        let query = |scene: &Scene, x: f32| {
            pick.pick_source_with_prepared(
                scene,
                PickRay {
                    origin: Vec3::new(x, 0., -2.),
                    direction: Vec3::Z,
                },
                &world,
                [source(
                    root,
                    &model,
                    1,
                    PickKind::Unit { alive: true },
                    true,
                )],
                [],
                [],
                |c| prepared.envelopes_for(c.model),
            )
        };
        let (old_x, old_z) = match mode {
            None => (2., 0.),
            Some(BindMode::Attached) => (2., 3.),
            Some(BindMode::Detached) => (4., 3.),
        };
        for x in [old_x, old_x + 1.] {
            let hit = query(&scene, x).nearest.unwrap();
            assert!((hit.distance - (old_z + 2.)).abs() < 1e-5, "{mode:?}");
        }
        // Both a shared ancestor and a bone-local edit precede propagation.
        scene.edit_node(parent).set_position(5., 0., 1.);
        scene.edit_node(bone).set_position(1., 0., 4.);
        assert_eq!(
            scene.node(leaf).unwrap().transform.world_matrix,
            Affine3A::IDENTITY
        );
        assert!(query(&scene, old_x).nearest.is_none(), "{mode:?}");
        let (new_x, new_z) = match mode {
            None => (5., 1.),
            Some(BindMode::Attached) => (6., 5.),
            Some(BindMode::Detached) => (11., 6.),
        };
        for x in [new_x, new_x + 1.] {
            let hit = query(&scene, x).nearest.unwrap();
            assert!((hit.distance - (new_z + 2.)).abs() < 1e-5, "{mode:?}");
        }
    }
}

#[test]
fn detached_meshes_sharing_a_skeleton_keep_distinct_current_bind_prefixes() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::ZERO, false);
    let prepared = PreparedPickModel::new(model.clone());
    let bone = scene.add_node(Node::new());
    scene.edit_node(bone).set_position(0., 0., 3.);
    let skeleton = scene.add_skeleton(Skeleton::new(
        "shared detached rig",
        vec![bone],
        vec![Affine3A::IDENTITY],
        0,
    ));
    let roots: Vec<_> = [-2., 2.]
        .into_iter()
        .map(|x| {
            let root = scene.add_node(Node::new());
            let mut mesh = Mesh::new(
                assets.geometries.add(Geometry::new()),
                assets.materials.add(Material::new_unlit(Vec4::ONE)),
            );
            mesh.name = "native_batch_0".into();
            let leaf = scene.add_mesh_to_parent(mesh, root);
            scene.bind_skeleton(leaf, skeleton, BindMode::Detached);
            scene.edit_node(root).set_position(x, 0., 0.);
            root
        })
        .collect();
    let pick = PickState::default();
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let query = |scene: &Scene, x: f32| {
        pick.pick_source_with_prepared(
            scene,
            PickRay {
                origin: Vec3::X * x,
                direction: Vec3::Z,
            },
            &world,
            roots.iter().enumerate().map(|(i, &root)| {
                source(
                    root,
                    &model,
                    i as u64 + 1,
                    PickKind::Unit { alive: true },
                    true,
                )
            }),
            [],
            [],
            |c| prepared.envelopes_for(c.model),
        )
    };
    for (x, key) in [(-2., 1), (2., 2)] {
        let hit = query(&scene, x).nearest.unwrap();
        assert_eq!(hit.key, PickKey::Unit(key));
        assert!((hit.distance - 3.).abs() < 1e-5);
    }
    scene.edit_node(roots[0]).set_position(-4., 0., 0.);
    scene.edit_node(roots[1]).set_position(4., 0., 0.);
    scene.edit_node(bone).set_position(1., 0., 5.);
    for (x, key) in [(-3., 1), (5., 2)] {
        let hit = query(&scene, x).nearest.unwrap();
        assert_eq!(hit.key, PickKey::Unit(key));
        assert!((hit.distance - 5.).abs() < 1e-5);
    }
}

#[test]
fn decoded_cow_and_redress_cannot_borrow_the_previous_prepared_snapshot() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let mut current = model(Vec3::ZERO, false);
    let previous = current.clone();
    let old_prepared = PreparedPickModel::new(previous.clone());
    let (root, _) = add(&mut scene, &assets, Vec3::Z * 3.);
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let ray = |x| PickRay {
        origin: Vec3::X * x,
        direction: Vec3::Z,
    };
    let original = pick.pick_source_with_prepared(
        &scene,
        ray(0.),
        &world,
        [source(
            root,
            &current,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
        |c| old_prepared.envelopes_for(c.model),
    );
    assert!(original.nearest.is_some());
    for p in &mut Arc::make_mut(&mut current).meshes[0].positions {
        p[0] += 8.;
    }
    assert!(old_prepared.envelopes_for(&current).is_none());
    let changed = pick.pick_source_with_prepared(
        &scene,
        ray(8.),
        &world,
        [source(
            root,
            &current,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
        |c| old_prepared.envelopes_for(c.model),
    );
    assert!(
        changed.nearest.is_some(),
        "a stale optional owner must use the public fallback"
    );
    assert_eq!(pick.envelope_diagnostics().decoded_envelopes, 0);
    // A completed redress replaces geometry and its preparation together,
    // retaining the scene root without retaining the former batch bounds.
    let redressed = PreparedPickModel::new(current.clone());
    let actual = pick.pick_source_with_prepared(
        &scene,
        ray(8.),
        &world,
        [source(
            root,
            &current,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
        |c| redressed.envelopes_for(c.model),
    );
    assert_eq!(actual, changed);
    assert!(pick.envelope_diagnostics().decoded_envelopes > 0);
    let old = PickState::default().pick_source(
        &scene,
        ray(0.),
        &world,
        [source(
            root,
            &previous,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
    );
    assert_eq!(
        old, original,
        "the old immutable snapshot still owns its original surface"
    );
}

#[test]
fn prepared_skinless_unit_keeps_its_declared_box_before_any_mesh_admission() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let mut model = model(Vec3::ZERO, false);
    let decoded = Arc::make_mut(&mut model);
    decoded.bones.clear();
    decoded.source_rig = None;
    decoded.metadata["bounds"] = serde_json::json!({"min":[-2.,-2.,2.],"max":[2.,2.,4.]});
    for p in &mut decoded.meshes[0].positions {
        p[0] += 20.;
    }
    let prepared = PreparedPickModel::new(model.clone());
    let (root, _) = add(&mut scene, &assets, Vec3::Z * 100.);
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let hit = pick.pick_source_with_prepared(
        &scene,
        PickRay {
            origin: Vec3::ZERO,
            direction: Vec3::Z,
        },
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(hit.nearest.unwrap().distance, 2.);
    assert_eq!(
        pick.envelope_diagnostics().decoded_batches,
        0,
        "the source skinless box is a declared surface, not a triangle-bound approximation"
    );
}

#[test]
#[ignore = "requires a native GPU adapter; generated geometry only"]
fn actual_skinned_billboard_pixels_and_published_static_pick_share_the_affine_pose() {
    use menilla_assets::surface_material::WowSurfaceMaterial;
    use myth::resources::AntiAliasingMode;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(32, 32, None)).unwrap();
    let model = model(Vec3::Z, true);
    let prepared = PreparedPickModel::new(model.clone());
    let published = menilla_assets::publish_decoded_model(&engine.assets, &model, None).unwrap();
    let prefab = engine.assets.prefabs.get(published.handle).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    crate::atmosphere::Atmosphere::configure_scene(scene);
    let root = scene.instantiate(prefab.as_ref());
    let mut pending = vec![root];
    let mut leaf = None;
    while let Some(node) = pending.pop() {
        if let Some(n) = scene.node(node) {
            pending.extend_from_slice(n.children());
        }
        if scene.mesh(node).is_some() {
            leaf = Some(node);
            break;
        }
    }
    let leaf = leaf.unwrap();
    let bone = scene
        .skeleton_pool
        .get(scene.skin_binding(leaf).unwrap().skeleton)
        .unwrap()
        .bones[0];
    let material = scene.mesh(leaf).unwrap().material;
    engine
        .assets
        .materials
        .get(material)
        .unwrap()
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_color(Vec4::new(1., 0., 0., 1.));
    scene.set_node_local_affine_override(bone, Some(Affine3A::from_translation(Vec3::X)));
    let mut camera = Camera::new_perspective(45., 1., 0.1);
    camera.aa_mode = AntiAliasingMode::None;
    let camera = scene.add_camera(camera);
    scene
        .edit_node(camera)
        .set_position(1., 0., 4.)
        .look_at(Vec3::X);
    scene.active_camera = Some(camera);
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(
        pixel[0] > 50 && pixel[1] < 8 && pixel[2] < 8,
        "the actual skinned source surface is red: {pixel:?}"
    );
    let ray = PickRay {
        origin: Vec3::new(1., 0., 4.),
        direction: Vec3::NEG_Z,
    };
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let scene = engine.scene_manager.active_scene().unwrap();
    let hit = pick.pick_source_with_prepared(
        scene,
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(hit.nearest.unwrap().key, PickKey::Unit(1));
    assert!(
        (hit.world_distance.unwrap() - 4.).abs() < 1e-5,
        "WoW-space source batches use the rendered palette and coordinate basis"
    );
    let target_hit = pick.pick_targets_with_prepared(
        scene,
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(target_hit, TargetPickOutcome::from(hit));
    assert_eq!(pick.envelope_diagnostics().occlusion_queries, 1);
    assert!(pick.envelope_diagnostics().published_batches > 0);
    // Query before transform propagation: the old root's cached world matrix
    // cannot keep a body clickable after this exact local affine pose changes.
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .set_node_local_affine_override(bone, Some(Affine3A::from_translation(Vec3::NEG_X)));
    let gone = pick.pick_source_with_prepared(
        engine.scene_manager.active_scene().unwrap(),
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert!(gone.nearest.is_none() && gone.world_distance.is_none());
    let target_gone = pick.pick_targets_with_prepared(
        engine.scene_manager.active_scene().unwrap(),
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(target_gone, TargetPickOutcome::from(gone));
    assert_eq!(pick.envelope_diagnostics().occlusion_queries, 0);
    assert_eq!(pick.envelope_diagnostics().published_batches, 0);
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(
        pixel[..3].iter().all(|c| *c < 8),
        "the same pose change clears actual pixels: {pixel:?}"
    );

    // A translated/sheared live bone puts the rendered surface far outside
    // every bind-space box. The publication's immutable admission must follow
    // this same palette without introducing an instance/frame invalidation.
    let target = Vec3::new(10., -3., 0.);
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    scene.set_node_local_affine_override(
        bone,
        Some(Affine3A::from_mat4(Mat4::from_cols(
            Vec4::new(8., 0., 0., 0.),
            Vec4::new(0.5, 8., 0., 0.),
            Vec4::Z,
            target.extend(1.),
        ))),
    );
    scene
        .edit_node(camera)
        // Keep the old bind box inside the frustum as well: this fixture tests
        // exact skin/pick agreement rather than a separate culling contract.
        .set_position_vec(target + Vec3::Z * 32.)
        .look_at(target);
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(pixel[0] > 50 && pixel[1] < 8 && pixel[2] < 8);
    let hit = pick.pick_source_with_prepared(
        engine.scene_manager.active_scene().unwrap(),
        PickRay {
            origin: target + Vec3::Z * 32.,
            direction: Vec3::NEG_Z,
        },
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(hit.nearest.unwrap().key, PickKey::Unit(1));
    assert!((hit.world_distance.unwrap() - 32.).abs() < 1e-5);

    // A later query must discard every shared ancestor from the previous one.
    // Move an ancestor before propagation, then check pick and actual pixels.
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let parent = scene.add_node(Node::new());
    scene.attach(root, parent);
    scene.edit_node(parent).set_position(20., 0., 0.);
    let moved = target + Vec3::X * 20.;
    let hit = pick.pick_source_with_prepared(
        scene,
        PickRay {
            origin: moved + Vec3::Z * 32.,
            direction: Vec3::NEG_Z,
        },
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
        |c| prepared.envelopes_for(c.model),
    );
    assert_eq!(hit.nearest.unwrap().key, PickKey::Unit(1));
    assert!((hit.world_distance.unwrap() - 32.).abs() < 1e-5);
    scene
        .edit_node(camera)
        .set_position_vec(moved + Vec3::Z * 32.)
        .look_at(moved);
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(pixel[0] > 50 && pixel[1] < 8 && pixel[2] < 8);
}


#[test]
fn setup_counters_keep_nested_roots_current_pose_and_identity_rebinds() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let body_model = model(Vec3::ZERO, false);
    let worn_model = model(Vec3::ZERO, false);
    let (body, _) = add(&mut scene, &assets, Vec3::Z * 6.);
    let (worn, worn_bone) = add(&mut scene, &assets, Vec3::Z * 2.);
    scene.attach(worn, body);
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let ray = PickRay { origin:Vec3::ZERO, direction:Vec3::Z };
    let query = |scene: &Scene, body_model: &Arc<DecodedModel>| {
        pick.pick_source_with_prepared(scene, ray, &world, [
            source(body, body_model, 1, PickKind::Unit { alive:true }, true),
            source(worn, &worn_model, 2, PickKind::Unit { alive:true }, true),
        ], [], [], |_|None)
    };
    let hit=query(&scene,&body_model);
    assert_eq!(hit.nearest.unwrap().key,PickKey::Unit(2));
    assert_eq!(pick.instances.borrow()[&body].batches.as_ref().unwrap().len(),1,"separate child publication must not become a parent batch");
    let cold=pick.envelope_diagnostics();
    assert_eq!((cold.query_root_count,cold.roots_changed,cold.full_clear_instances,cold.decoded_attach_cold),
        (Some(2),1,0,2));
    assert_eq!(query(&scene,&body_model),hit);
    let warm=pick.envelope_diagnostics();
    assert_eq!((warm.roots_changed,warm.full_clear_instances,warm.decoded_attach_cold,warm.decoded_attach_rebind),(0,0,0,0));
    scene.node_mut(worn).unwrap().visible=false;
    assert_eq!(query(&scene,&body_model).nearest.unwrap().key,PickKey::Unit(1));
    let hidden=pick.envelope_diagnostics();
    assert_eq!((hidden.query_root_count,hidden.roots_changed,hidden.full_clear_instances,hidden.decoded_attach_cold),
        (Some(1),1,2,1));
    scene.node_mut(worn).unwrap().visible=true;
    assert_eq!(query(&scene,&body_model).nearest.unwrap().key,PickKey::Unit(2));
    let restored=pick.envelope_diagnostics();
    assert_eq!((restored.query_root_count,restored.roots_changed,restored.full_clear_instances,restored.decoded_attach_cold),
        (Some(2),1,1,2));
    scene.set_node_local_affine_override(worn_bone,Some(Affine3A::from_translation(Vec3::new(8.,0.,2.))));
    assert_eq!(query(&scene,&body_model).nearest.unwrap().key,PickKey::Unit(1));
    assert_eq!(pick.envelope_diagnostics().roots_changed,0,"current local pose does not replace root membership");
    let same_source_new_owner=Arc::new((*body_model).clone());
    assert_eq!(query(&scene,&same_source_new_owner).nearest.unwrap().key,PickKey::Unit(1));
    let rebound=pick.envelope_diagnostics();
    assert_eq!((rebound.roots_changed,rebound.decoded_attach_cold,rebound.decoded_attach_rebind),(0,0,1));
}

#[test]
fn setup_counters_follow_real_published_owner_rebind_and_unload() {
    let assets=AssetServer::new();
    let decoded=DecodedModel::static_mesh("published-counter",vec![[-1.,-1.,-3.],[1.,-1.,-3.],[0.,1.,-3.]],
        vec![[0.,0.,1.];3],vec![[0.,0.];3],vec![0,1,2],vec![255;4],[1,1]).unwrap();
    // The publisher owns the single Myth-to-WoW source copy used by this pick leg.
    let published=menilla_assets::publish_decoded_model(&assets,&decoded,None).unwrap();
    let mut scene=Scene::new();
    let prefab=assets.prefabs.get(published.handle).unwrap();
    let root=scene.instantiate(prefab.as_ref());
    let world=CollisionWorld::new(vec![],vec![],vec![]).unwrap();
    let ray=PickRay {origin:Vec3::ZERO,direction:Vec3::NEG_Z};
    let pick=PickState::default();
    let query=|scene:&Scene,published:&PublishedModel| pick.pick_source_with_prepared(scene,ray,&world,
        [],[],[PublishedStaticModel {root,model:published}],|_|None);
    let first=query(&scene,&published);
    assert!((first.world_distance.unwrap()-3.).abs()<1e-5);
    assert_eq!(pick.envelope_diagnostics().published_attach_cold,1);
    assert_eq!(query(&scene,&published),first);
    let warm=pick.envelope_diagnostics();
    assert_eq!((warm.roots_changed,warm.published_attach_cold,warm.published_attach_rebind),(0,0,0));
    let replacement=menilla_assets::publish_decoded_model(&assets,&decoded,None).unwrap();
    assert_eq!(query(&scene,&replacement),first);
    let rebound=pick.envelope_diagnostics();
    assert_eq!((rebound.roots_changed,rebound.published_attach_cold,rebound.published_attach_rebind),(0,0,1));
    scene.remove_node(root);
    assert!(scene.node(root).is_none());
    let unloaded=pick.pick_source_with_prepared(&scene,ray,&world,[],[],[],|_|None);
    assert!(unloaded.world_distance.is_none());
    let cleared=pick.envelope_diagnostics();
    assert_eq!((cleared.query_root_count,cleared.roots_changed,cleared.full_clear_published),(Some(0),1,1));
    assert!(pick.published.borrow().is_empty());
}


#[test]
fn native_factory_parts_exclude_nested_foreign_publication_and_keep_lazy_static_provider() {
    let assets = AssetServer::new();
    let mut decoded = DecodedModel::static_mesh(
        "native-factory-pick-contract",
        vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
        vec![[0., 0., 1.]; 3], vec![[0., 0.]; 3], vec![0, 1, 2], vec![255; 4], [1, 1],
    ).unwrap();
    decoded.meshes[0].two_sided = true;
    let decoded = Arc::new(decoded);
    let published = menilla_assets::publish_decoded_model(&assets, &decoded, None).unwrap();
    let mut scene = Scene::new();
    let (parent, parent_parts) = published.instantiate_with_parts(&mut scene, &assets).unwrap();
    let mut other_scene = Scene::new();
    let (other_root, other_parts) = published.instantiate_with_parts(&mut other_scene, &assets).unwrap();
    let mut wrong_scene_rooms = crate::interior::WorldRooms::default();
    assert!(wrong_scene_rooms.bind_model_with_parts(&mut scene, &assets, other_root, &published, None, None, other_parts).is_err(),
        "a valid factory token belongs to its actual Scene, even if local node keys can coincide");
    assert!(!wrong_scene_rooms.is_model_root(other_root), "a rejected foreign-Scene token must not create a binding");
    assert!(scene.node(parent).is_some() && other_scene.node(other_root).is_some(),
        "rejecting provenance must leave both existing Scene instances intact");
    let (foreign, foreign_parts) = published.instantiate_with_parts(&mut scene, &assets).unwrap();
    scene.edit_node(parent).set_position(8., 0., 6.);
    scene.edit_node(foreign).set_position(-8., 0., -4.);
    scene.attach(foreign, parent);
    // Bind AFTER the foreign child exists: a current-subtree/name walk would
    // see the other instance's same source index and same geometry handle.
    let mut rooms = crate::interior::WorldRooms::default();
    rooms.bind_model_with_parts(&mut scene, &assets, parent, &published, None, None, parent_parts).unwrap();
    rooms.bind_model_with_parts(&mut scene, &assets, foreign, &published, None, None, foreign_parts).unwrap();
    rooms.publish_pick_source(parent, &published, &decoded).unwrap();
    let same_content_wrong_owner = Arc::new((*decoded).clone());
    assert!(rooms.pick_parts_for_decoded(parent, &published, &same_content_wrong_owner).is_none(),
        "equal decoded content is not the actual source publication identity");
    let own: Vec<_> = rooms.pick_parts(parent, &published).unwrap().batches().collect();
    let other: Vec<_> = rooms.pick_parts(foreign, &published).unwrap().batches().collect();
    assert_eq!(own.len(), 1);
    assert_eq!(other.len(), 1);
    let parent_leaf = own[0].1;
    let foreign_leaf = other[0].1;
    let factory_parent = scene.node(parent_leaf).unwrap().parent().unwrap();
    assert_eq!(own[0].0, 0);
    assert_eq!(other[0].0, 0);
    assert_ne!(parent_leaf, foreign_leaf);
    assert_eq!(scene.mesh(parent_leaf).unwrap().geometry, scene.mesh(foreign_leaf).unwrap().geometry);
    assert_eq!(own, vec![(0, parent_leaf)], "factory ownership must exclude foreign attachments");
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let ray = PickRay { origin: Vec3::ZERO, direction: Vec3::Z };
    let candidate = || {
        let mut candidate = source(parent, &decoded, 1, PickKind::Object { interactive: true }, true);
        // Exercise the exact mesh cast even though the parent source bound is
        // away from the ray. The separately published child really is on it.
        candidate.mounted = true;
        candidate
    };
    let parts = |candidate: &Candidate<'_>| rooms.pick_parts_for_decoded(candidate.root, &published, candidate.model);
    let provider_calls = Cell::new(0usize);
    let statics = || {
        provider_calls.set(provider_calls.get() + 1);
        vec![PublishedStaticModel { root: foreign, model: &published }]
    };
    let native = PickState::default();
    let query = |scene: &Scene| native.pick_targets_with_native(
        scene, ray, &world, [candidate()], |_| None,
        NativePickSources { parts: &parts, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms },
    );
    // Fresh legacy traversal is the current-Scene oracle: its persistent
    // cache intentionally has no topology stamp for a same-roots reparent.
    let old_query = |scene: &Scene| PickState::default().pick_targets_with_prepared(
        scene, ray, &world, [candidate()], [],
        [PublishedStaticModel { root: foreign, model: &published }], |_| None,
    );
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest, None, "a foreign child hit must not leak into the parent");
    assert_eq!(native.ownership.borrow().validations, 1, "two rays share one ownership walk");
    scene.node_mut(parent_leaf).unwrap().visible = true;
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(native.ownership.borrow().validations, 1, "an escaping edit with intact links preserves ownership");
    scene.node_mut(parent_leaf).unwrap().set_parent(Some(foreign));
    let _ = query(&scene);
    assert_eq!(native.envelope_diagnostics().native_owned_fallback, 1,
        "raw parent edits invalidate ownership without a tracked topology edit");
    scene.node_mut(parent_leaf).unwrap().set_parent(Some(factory_parent));
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(provider_calls.get(), 1, "only the raw reparent fallback expands static publications");
    let owned_diagnostics = native.envelope_diagnostics();
    assert_eq!((owned_diagnostics.native_owned_queries, owned_diagnostics.native_owned_fallback, owned_diagnostics.query_root_count),
        (1, 0, None), "owned no-winner queries must not collect the generic root set");
    let mut wrong_candidate = source(parent, &same_content_wrong_owner, 1, PickKind::Object { interactive: true }, true);
    wrong_candidate.mounted = true;
    let rejected_owner = native.pick_targets_with_native(
        &scene, ray, &world, [wrong_candidate], |_| None,
        NativePickSources { parts: &parts, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms },
    );
    assert_eq!(rejected_owner, old_query(&scene));
    assert_eq!(provider_calls.get(), 2, "a different decoded allocation must use the legacy ownership path");
    let wrong_owner_diagnostics = native.envelope_diagnostics();
    assert_eq!((wrong_owner_diagnostics.native_owned_queries, wrong_owner_diagnostics.native_owned_fallback), (0, 1));
    assert!(wrong_owner_diagnostics.query_root_count.is_some());
    // A once-owned leaf can be moved below another actual publication later.
    // At this position it would hit as the parent without the live ancestry guard.
    let before_reparent = provider_calls.get();
    scene.attach(parent_leaf, foreign);
    let reparented = query(&scene);
    assert_eq!(reparented, old_query(&scene));
    assert_eq!(reparented.nearest, None);
    assert_eq!(provider_calls.get(), before_reparent + 1, "unknown current ownership must invoke the original root-boundary fallback");
    let reparented_diagnostics = native.envelope_diagnostics();
    assert_eq!((reparented_diagnostics.native_owned_queries, reparented_diagnostics.native_owned_fallback), (0, 1));
    assert!(reparented_diagnostics.query_root_count.is_some());
    scene.attach(parent_leaf, factory_parent);
    assert_eq!(query(&scene).nearest, None);
    let before_real_hit = provider_calls.get();
    // The native borrowed list stores identities, never a frozen world pose.
    scene.set_node_local_affine_override(parent, Some(Affine3A::from_translation(Vec3::Z * 6.)));
    let hit = query(&scene);
    assert_eq!(hit, old_query(&scene));
    assert_eq!(hit.nearest.unwrap().key, PickKey::Object(1));
    assert!((hit.nearest.unwrap().distance - 6.).abs() < 1e-5);
    assert_eq!(provider_calls.get(), before_real_hit + 1, "one actual lazy occlusion trace consumes the provider once");
    let static_roots = Arc::new([foreign].into_iter().collect());
    let indexed = || {
        Some(IndexedStaticPicks {
            roots: Arc::clone(&static_roots),
            visible: vec![PublishedStaticModel { root: foreign, model: &published }],
        })
    };
    let indexed_hit = native.pick_targets_with_native(
        &scene, ray, &world, [candidate()], |_| None,
        NativePickSources {
            parts: &parts, published: &statics, indexed_published: Some(&indexed),
            published_parts: None, rooms: &rooms,
        },
    );
    assert_eq!(indexed_hit, hit);
    assert_eq!(provider_calls.get(), before_real_hit + 1, "the indexed hover retains the same hit without enumerating the full world");
    scene.mesh_mut(parent_leaf).unwrap().visible = false;
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest, None);
    assert_eq!(provider_calls.get(), before_real_hit + 1, "a newly hidden exact leaf cannot reuse the previous winner");
    scene.mesh_mut(parent_leaf).unwrap().visible = true;
    scene.node_mut(parent).unwrap().visible = false;
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest, None);
    scene.node_mut(parent).unwrap().visible = true;
    scene.remove_node(parent);
    assert!(scene.node(parent).is_none() && scene.node(foreign).is_none());
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest, None, "stale owner handles cannot hit after actual unload");
}

#[test]
fn registering_an_existing_ancestor_revokes_the_verified_actor_parts() {
    let assets = AssetServer::new();
    let decoded = model(Vec3::X, false);
    let published = menilla_assets::publish_decoded_model(&assets, &decoded, None).unwrap();
    let mut scene = Scene::new();
    let (root, mapping) = published.instantiate_with_parts(&mut scene, &assets).unwrap();
    let mut rooms = crate::interior::WorldRooms::default();
    rooms.bind_model_with_parts(&mut scene, &assets, root, &published, None, None, mapping).unwrap();
    rooms.publish_pick_source(root, &published, &decoded).unwrap();
    let leaf = rooms.pick_parts(root, &published).unwrap().batches().next().unwrap().1;
    let middle = scene.add_node(Node::new());
    scene.attach(middle, root);
    scene.attach(leaf, middle);
    let mut proof = ownership::VerifiedOwners::default();
    let check = |proof: &mut ownership::VerifiedOwners, scene: &Scene, rooms: &crate::interior::WorldRooms| {
        let parts = rooms.pick_parts_for_decoded(root, &published, &decoded).unwrap();
        proof.validate(scene, rooms, &[root].into_iter().collect(),
            &[source(root, &decoded, 1, PickKind::Unit { alive: true }, true)],
            &[(parts, parts.identity().unwrap())])
    };
    assert!(check(&mut proof, &scene, &rooms));
    let topology = scene.render_mutations().topology_epoch;
    rooms.bind_model(&mut scene, &assets, middle, &published, None, None).unwrap();
    assert_eq!(scene.render_mutations().topology_epoch, topology);
    assert!(!check(&mut proof, &scene, &rooms));
}

#[test]
fn native_missing_parts_keeps_legacy_current_pose_visibility_and_unload() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let body_model = model(Vec3::ZERO, false);
    let worn_model = model(Vec3::ZERO, false);
    let (body, _) = add(&mut scene, &assets, Vec3::Z * 6.);
    let (worn, worn_bone) = add(&mut scene, &assets, Vec3::Z * 2.);
    scene.attach(worn, body);
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let ray = PickRay { origin: Vec3::ZERO, direction: Vec3::Z };
    let candidates = || [
        source(body, &body_model, 1, PickKind::Unit { alive: true }, true),
        source(worn, &worn_model, 2, PickKind::Unit { alive: true }, true),
    ];
    let missing = |_: &Candidate<'_>| None;
    let statics = || Vec::<PublishedStaticModel<'_>>::new();
    let rooms = crate::interior::WorldRooms::default();
    let native = PickState::default();
    let legacy = PickState::default();
    let query = |scene: &Scene| native.pick_targets_with_native(
        scene, ray, &world, candidates(), |_| None,
        NativePickSources { parts: &missing, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms },
    );
    let old_query = |scene: &Scene| legacy.pick_targets_with_prepared(
        scene, ray, &world, candidates(), [], [], |_| None,
    );
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest.unwrap().key, PickKey::Unit(2));
    scene.set_node_local_affine_override(worn_bone, Some(Affine3A::from_translation(Vec3::new(8., 0., 2.))));
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest.unwrap().key, PickKey::Unit(1));
    scene.node_mut(worn).unwrap().visible = false;
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest.unwrap().key, PickKey::Unit(1));
    scene.remove_node(body);
    assert_eq!(query(&scene), old_query(&scene));
    assert_eq!(query(&scene).nearest, None);
}

#[test]
fn native_same_source_handoff_refreshes_the_actual_material_reader() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let assets = AssetServer::new();
    let decoded = Arc::new(DecodedModel::static_mesh(
        "native-reader-freshness",
        vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
        vec![[0., 0., 1.]; 3], vec![[0., 0.]; 3], vec![0, 1, 2], vec![255; 4], [1, 1],
    ).unwrap());
    let published = menilla_assets::publish_decoded_model(&assets, &decoded, None).unwrap();
    let mut scene = Scene::new();
    let (root, mapping) = published.instantiate_with_parts(&mut scene, &assets).unwrap();
    scene.edit_node(root).set_position(0., 0., 6.);
    let mut rooms = crate::interior::WorldRooms::default();
    rooms.bind_model_with_parts(&mut scene, &assets, root, &published, None, None, mapping).unwrap();
    let old_calls = Arc::new(AtomicUsize::new(0));
    let old_counter = old_calls.clone();
    crate::runtime::pose::install_material_reader(&mut scene, root, Arc::new(move || {
        old_counter.fetch_add(1, Ordering::Relaxed);
        Some((0, 0.))
    })).unwrap();
    rooms.publish_pick_source(root, &published, &decoded).unwrap();
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let ray = PickRay { origin: Vec3::ZERO, direction: Vec3::Z };
    let picker = PickState::default();
    let candidate = || source(root, &decoded, 1, PickKind::Object { interactive: true }, true);
    let first = {
        let parts = |candidate: &Candidate<'_>| rooms.pick_parts_for_decoded(candidate.root, &published, candidate.model);
        let statics = || Vec::<PublishedStaticModel<'_>>::new();
        picker.pick_targets_with_native(&scene, ray, &world, [candidate()], |_| None,
            NativePickSources { parts: &parts, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms })
    };
    assert_eq!(first.nearest.unwrap().key, PickKey::Object(1));
    let old_after_first = old_calls.load(Ordering::Relaxed);
    assert!(old_after_first > 0, "the unmounted admission must actually sample the installed reader");
    scene.remove_behavior(&format!("source-pose-material-reader-{root:?}"));
    let new_calls = Arc::new(AtomicUsize::new(0));
    let new_counter = new_calls.clone();
    crate::runtime::pose::install_material_reader(&mut scene, root, Arc::new(move || {
        new_counter.fetch_add(1, Ordering::Relaxed);
        Some((0, 0.))
    })).unwrap();
    // Same raw and same PublishedModel, but a new actual source handoff.
    rooms.publish_pick_source(root, &published, &decoded).unwrap();
    let second = {
        let parts = |candidate: &Candidate<'_>| rooms.pick_parts_for_decoded(candidate.root, &published, candidate.model);
        let statics = || Vec::<PublishedStaticModel<'_>>::new();
        picker.pick_targets_with_native(&scene, ray, &world, [candidate()], |_| None,
            NativePickSources { parts: &parts, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms })
    };
    assert_eq!(second, first);
    assert!(new_calls.load(Ordering::Relaxed) > 0, "the replaced actual reader must be sampled");
    assert_eq!(old_calls.load(Ordering::Relaxed), old_after_first, "the previous reader must not survive an unchanged-source handoff");
}

#[test]
fn native_edited_prefab_keeps_runtime_creation_and_legacy_picking() {
    let assets = AssetServer::new();
    let decoded = Arc::new(DecodedModel::static_mesh(
        "native-edited-prefab", vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
        vec![[0., 0., 1.]; 3], vec![[0., 0.]; 3], vec![0, 1, 2], vec![255; 4], [1, 1],
    ).unwrap());
    let published = menilla_assets::publish_decoded_model(&assets, &decoded, None).unwrap();
    let mut changed = assets.prefabs.get(published.handle).unwrap().as_ref().as_ref().clone();
    changed.nodes[0].name = Some("edited-root".into());
    assets.prefabs.update(published.handle, Arc::new(changed)).unwrap();
    let mut scene = Scene::new();
    assert!(published.instantiate_with_parts(&mut scene, &assets).is_err(), "strict provenance must reject the replacement Arc");
    let (root, parts) = published.instantiate_for_runtime(&mut scene, &assets).unwrap();
    assert!(parts.is_none(), "an edited valid prefab must render without claiming original-source proof");
    assert!(scene.node(root).is_some());
    scene.edit_node(root).set_position(0., 0., 6.);
    let mut rooms = crate::interior::WorldRooms::default();
    rooms.bind_model(&mut scene, &assets, root, &published, None, None).unwrap();
    assert!(rooms.pick_parts(root, &published).is_none());
    assert!(rooms.pick_parts_for_decoded(root, &published, &decoded).is_none());
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let ray = PickRay { origin: Vec3::ZERO, direction: Vec3::Z };
    let parts = |candidate: &Candidate<'_>| rooms.pick_parts_for_decoded(candidate.root, &published, candidate.model);
    let provider_calls = Cell::new(0usize);
    let statics = || { provider_calls.set(provider_calls.get() + 1); Vec::<PublishedStaticModel<'_>>::new() };
    let candidate = || source(root, &decoded, 1, PickKind::Object { interactive: true }, true);
    let picker = PickState::default();
    let native = picker.pick_targets_with_native(&scene, ray, &world, [candidate()], |_| None,
        NativePickSources { parts: &parts, published: &statics, indexed_published: None, published_parts:None, rooms: &rooms });
    let legacy = PickState::default().pick_targets_with_prepared(&scene, ray, &world, [candidate()], [], [], |_| None);
    assert_eq!(native, legacy);
    assert_eq!(native.nearest.unwrap().key, PickKey::Object(1));
    assert_eq!(provider_calls.get(), 1);
    let diagnostics = picker.envelope_diagnostics();
    assert_eq!((diagnostics.native_owned_queries, diagnostics.native_owned_fallback), (0, 1));
    assert!(diagnostics.query_root_count.is_some());
}
