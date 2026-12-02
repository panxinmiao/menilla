use super::*;

#[test]
#[ignore = "requires the installed Deadmines and Westfall with a headless GPU; MemoryNet"]
fn installed_deadmines_back_exit_draws_the_mine_across_camera_orbits() {
    // Map 36 AreaTrigger.dbc 121 and the VMaNGOS Back Exit destination.
    let (mut client, mut engine, mut elapsed, wire, mut create) = transfer_fixture(Destination {
        map: 36,
        position: [-110.76, -1009.19, 34.8044],
        orientation: 1.5708,
        label: "Deadmines rear portal",
    });
    equip_before_worldport(&mut client, &mut engine, &mut elapsed, &wire, &mut create);
    worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &wire,
        &create,
        Destination {
            map: 0,
            position: [-11339.9, 1572.45, 94.3916],
            orientation: 1.5708,
            label: "deadmines-back-exit",
        },
    );
    let world = client.world.as_ref().unwrap();
    let source = world.environment_source();
    let rear_exit = source
        .wmo_placements
        .iter()
        .find(|place| {
            source.wmo_models[place.model as usize]
                .source_path
                .ends_with("az_deadmines_c.wmo")
        })
        .expect("installed rear exit WMO");
    let center = Vec3::from_array(rear_exit.transform.translation)
        - menilla_assets::wow_to_myth(world.origin_wow());
    let scene = engine.scene_manager.active_scene().unwrap();
    let mut matching_roots = scene.root_nodes().iter().copied().filter(|&node| {
        scene
            .node(node)
            .is_some_and(|n| n.transform.position.distance(center) < 0.01)
    });
    let exit = matching_roots.next().expect("rendered rear exit placement");
    assert!(matching_roots.next().is_none());
    let mut missing = vec![];
    for yaw in (0..360).step_by(15) {
        client
            .camera
            .rig_mut()
            .set_orbit_degrees(yaw as f32, 19.938745, 15.);
        step(&mut client, &mut engine, &mut elapsed);
        let world = client.world.as_mut().unwrap();
        let (w, h) = engine.size();
        let changed = super::deadmines_door::mesh_pixel_mask(world, &mut engine, exit)
            .into_iter()
            .filter(|&pixel| pixel)
            .count();
        eprintln!(
            "EXIT yaw {yaw} eye {:?} WMO pixels {changed} / {}",
            world.camera_wow(),
            w * h
        );
        client.render(&mut engine).unwrap();
        if [0, 90, 300].contains(&yaw) {
            capture(&client, &mut engine, &format!("back-exit-{yaw:03}"));
        }
        if changed < (w * h / 100) as usize {
            missing.push(yaw);
        }
    }
    assert!(
        missing.is_empty(),
        "rear exit geometry missing at camera yaw {missing:?}"
    );
}
