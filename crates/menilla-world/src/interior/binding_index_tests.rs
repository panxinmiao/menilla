//! Real Scene root lifecycle against the source-ordered publication bindings.
use super::*;

#[test]
fn root_registration_redress_compaction_and_generation_reuse_keep_distinct_room_state() {
    let assets = AssetServer::new();
    let decoded = menilla_assets::DecodedModel::static_mesh(
        "binding-index-triangle",
        vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        vec![[0., 0., 1.]; 3],
        vec![[0., 0.], [1., 0.], [0., 1.]],
        vec![0, 1, 2],
        vec![255; 4],
        [1, 1],
    )
    .unwrap();
    let model =
        menilla_assets::publish_decoded_appearance(&assets, "binding-index-triangle", &decoded)
            .unwrap();
    let prefab = assets.prefabs.get(model.handle).unwrap();
    let mut scene = Scene::new();
    let roots = [
        scene.instantiate(prefab.as_ref()),
        scene.instantiate(prefab.as_ref()),
        scene.instantiate(prefab.as_ref()),
    ];
    let mut rooms = WorldRooms::default();
    for root in roots {
        assert_eq!(
            rooms
                .bind_model(&mut scene, &assets, root, &model, None, None)
                .unwrap(),
            1
        );
    }
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        roots
    );
    // The second registration enriches this actual existing root, without
    // reordering either the source model Vec or its gate/clock owner.
    assert_eq!(
        rooms
            .bind_model(
                &mut scene,
                &assets,
                roots[1],
                &model,
                Some(PlacementId(7)),
                Some(&[2, 5])
            )
            .unwrap(),
        0
    );
    let admission = InstanceAdmission::default();
    admission.set_pose_admitted(false);
    rooms.set_material_admission(roots[1], admission);
    rooms.set_entity(roots[1]);
    rooms.set_actor_body_visual(roots[1], Some(0.4), Some([1, 2, 3]));
    rooms
        .redress_model(&mut scene, &assets, roots[1], &model)
        .unwrap();
    let middle = rooms.binding(roots[1]).unwrap();
    assert_eq!(middle.placement, Some(PlacementId(7)));
    assert_eq!(middle.groups.as_deref(), Some([2, 5].as_slice()));
    assert_eq!(
        (middle.entity, middle.body_alpha, middle.body_tint),
        (true, Some(0.4), Some([1, 2, 3]))
    );
    assert!(
        !rooms
            .actor_pose_admission(roots[1])
            .unwrap()
            .pose_admitted()
    );
    assert!(!rooms.binding(roots[2]).unwrap().entity);
    // Removing an earlier root compacts the Vec. Subsequent targeted writes
    // must still reach the middle/tail rather than their former numeric slot.
    scene.remove_node(roots[0]);
    retain_bindings(&mut rooms.bindings, &mut rooms.binding_indices, &scene);
    rooms.set_actor_body_visual(roots[2], Some(0.7), None);
    rooms.bind_doodad(roots[2], PlacementId(9), 4);
    assert_eq!(rooms.binding(roots[1]).unwrap().body_alpha, Some(0.4));
    assert_eq!(rooms.binding(roots[2]).unwrap().body_alpha, Some(0.7));
    assert_eq!(
        rooms.binding(roots[2]).unwrap().prop,
        Some((PlacementId(9), 4))
    );
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        [roots[1], roots[2]]
    );
    // Reuse the actual removed node slot with a fresh generation, then put
    // real published geometry below it. Stale handles cannot target its state.
    let old_slot = roots[0].to_bits() & u64::from(u32::MAX);
    let replacement = (0..8)
        .map(|_| scene.create_node())
        .find(|node| node.to_bits() & u64::from(u32::MAX) == old_slot)
        .expect("the small removed prefab releases its root slot");
    assert_ne!(replacement.to_bits(), roots[0].to_bits());
    let body = scene.instantiate(prefab.as_ref());
    scene.attach(body, replacement);
    assert_eq!(
        rooms
            .bind_model(&mut scene, &assets, replacement, &model, None, None)
            .unwrap(),
        1
    );
    rooms.set_entity(roots[0]);
    rooms.set_actor_body_visual(roots[0], Some(0.2), Some([9; 3]));
    assert!(rooms.binding(roots[0]).is_none());
    assert!(!rooms.binding(replacement).unwrap().entity);
    assert_eq!(rooms.binding(replacement).unwrap().body_alpha, None);
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        [roots[1], roots[2], replacement]
    );
    assert_eq!(rooms.binding_indices.len(), rooms.bindings.len());
    for (index, binding) in rooms.bindings.iter().enumerate() {
        assert_eq!(rooms.binding_indices.get(&binding.root), Some(&index));
    }
}
