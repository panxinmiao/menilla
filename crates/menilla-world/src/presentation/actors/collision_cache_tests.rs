use super::*;
use crate::presentation::actors::{ActorChange, ActorInput, ClientPickFacts, ClientPicking};
use crate::runtime::{
    camera::CameraCollision,
    source_picking::{PickKind, PickRay},
};
use benilla_protocol::{EntityKind, ObjectFields};
use menilla_movement::{BodyWorld, Capsule, Vec3 as BodyVec3};
use std::time::Instant;

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual geometry, no socket/account"]
fn installed_resident_collision_bvhs_survive_real_go_create_move_and_remove() {
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut chain).unwrap();
    let mut candidates = catalog
        .iter()
        .filter(|(_, path)| path.to_ascii_lowercase().contains("barrel"))
        .map(|(id, path)| (id, path.to_owned()))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(id, _)| *id);
    let (display, path, hull) = candidates
        .into_iter()
        .find_map(|(id, path)| {
            let hull = benilla_formats::load_m2_collision_hull(&mut chain, &path).ok()?;
            (!hull.is_empty()).then_some((id, path, hull))
        })
        .expect("installed barrel with an actual physical M2 hull");
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let cold_walking = view.client_collision_stats().static_body_prepare;
    let geometry = view.client_collision_geometry(&engine).unwrap();
    let base = view.client_prepared_body_world().unwrap();
    let t = Instant::now();
    let camera = view.client_camera_collision(&engine).unwrap();
    let cold_camera = t.elapsed();
    let static_camera = view.client_static_camera_collision(&engine).unwrap();
    let static_epoch = view.client_static_collision_revision();
    let fields = ObjectFields::from_pairs(&[(2, 0x21), (4, 1f32.to_bits()), (8, display), (14, 1)]);
    let mut at = view.options.anchor_wow;
    at[2] += 200.; // isolate this real hull from resident roofs/terrain, without changing geometry
    let local = menilla_assets::wow_to_myth(at) - view.origin;
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for p in &hull.positions {
        let p = menilla_assets::wow_to_myth(*p) + local;
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let center = (lo + hi) * 0.5;
    let from = center + Vec3::Z * ((hi.z - lo.z) + 4.);
    let movement = Vec3::NEG_Z * ((hi.z - lo.z) * 2. + 8.);
    assert!(base
        .cast_mover(
            &Capsule::player(),
            BodyVec3::from_array(from.to_array()),
            BodyVec3::from_array(movement.to_array()),
            0.01
        )
        .is_none());
    let old_camera = camera.cast_camera(from, movement, false);
    let mut picking = ClientPicking::default();
    let ray = PickRay {
        origin: from,
        direction: Vec3::NEG_Z,
    };
    let t = Instant::now();
    let old_pick = view
        .client_pick_ray(&engine, &mut picking, ray, [], |_| None)
        .unwrap();
    let cold_pick = t.elapsed();
    let mut samples = Vec::new();
    let probe_reach = (hi - lo).length() * 4. + 10.;
    let probes = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ];
    let signatures = |world: &BodyWorld| {
        probes.map(|axis| {
            world
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array((center + axis * probe_reach).to_array()),
                    BodyVec3::from_array((-axis * probe_reach * 2.).to_array()),
                    0.01,
                )
                .map(|hit| hit.distance.to_bits())
        })
    };
    let mut unscaled = None;
    for (phase, shift) in [
        ("create", 0.),
        ("scale", 0.),
        ("move", 30.),
        ("remove", 30.),
    ] {
        if phase == "create" {
            view.observe_client_actor(
                &mut engine,
                ActorInput {
                    guid: 0xf110_0000_0000_0042,
                    kind: EntityKind::GameObject,
                    fields: &fields,
                    position_wow: at,
                    orientation: 0.,
                },
                ActorChange::Create,
            )
            .unwrap();
        } else if phase == "scale" {
            let scaled =
                ObjectFields::from_pairs(&[(2, 0x21), (4, 2f32.to_bits()), (8, display), (14, 1)]);
            view.observe_client_actor(
                &mut engine,
                ActorInput {
                    guid: 0xf110_0000_0000_0042,
                    kind: EntityKind::GameObject,
                    fields: &scaled,
                    position_wow: at,
                    orientation: 0.,
                },
                ActorChange::Field {
                    index: 4,
                    old: 1f32.to_bits(),
                    new: 2f32.to_bits(),
                },
            )
            .unwrap();
            view.tick_client_scales(&mut engine, 1.);
        } else if phase == "move" {
            let mut moved = at;
            moved[1] -= shift;
            view.update_client_pose(&mut engine, 0xf110_0000_0000_0042, moved, 0.)
                .unwrap();
        } else {
            assert!(view.remove_client_actor(&mut engine, 0xf110_0000_0000_0042));
        }
        engine.update(0.);
        let t = Instant::now();
        let now_geometry = view.client_collision_geometry(&engine).unwrap();
        let now = view.client_prepared_body_world().unwrap();
        let walking = t.elapsed();
        let t = Instant::now();
        let now_camera = view.client_camera_collision(&engine).unwrap();
        let camera_time = t.elapsed();
        let t = Instant::now();
        let pick = view
            .client_pick_ray(&engine, &mut picking, ray, [], |_| None)
            .unwrap();
        let pick_time = t.elapsed();
        assert_eq!(view.client_static_collision_revision(), static_epoch);
        assert!(Arc::ptr_eq(
            &static_camera,
            &view.client_static_camera_collision(&engine).unwrap()
        ));
        assert_eq!(
            pick.world_distance, old_pick.world_distance,
            "GO hull is not mouse-world occlusion"
        );
        let full = BodyWorld::new(&now_geometry).unwrap();
        assert_eq!(now.fingerprint(), full.fingerprint());
        let all_hulls = {
            let cache = view.client_collision_parts.borrow();
            let mut hulls = cache.body.as_ref().unwrap().ground.clone();
            hulls.extend_from_slice(&cache.dynamic.ground);
            hulls
        };
        let full_ground =
            SourceGroundQuery::with_body_hulls(Arc::new(view.rooms.source().clone()), &all_hulls);
        let ground = view.client_ground_query().unwrap();
        for point in [center + Vec3::Y * 10., Vec3::new(0., 10., 0.)] {
            let absolute = point + view.origin;
            for length in [1., 20., 300.] {
                assert_eq!(
                    ground.cast_hit(absolute, length),
                    full_ground.cast_hit(absolute, length),
                    "actual cached ground must keep full source height and normal"
                );
            }
            assert_eq!(
                ground.entity_outdoors(absolute),
                full_ground.entity_outdoors(absolute)
            );
        }
        for (origin, step) in [
            (from, movement),
            (Vec3::new(0., 10., 0.), Vec3::NEG_Y * 20.),
        ] {
            let a = now
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(origin.to_array()),
                    BodyVec3::from_array(step.to_array()),
                    0.01,
                )
                .map(|h| (h.entity, h.distance.to_bits()));
            let b = full
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(origin.to_array()),
                    BodyVec3::from_array(step.to_array()),
                    0.01,
                )
                .map(|h| (h.entity, h.distance.to_bits()));
            assert_eq!(
                a, b,
                "same actual geometry must return the same authoritative hit"
            );
        }
        if phase == "create" {
            assert!(
                now.cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(from.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01
                )
                .is_some(),
                "actual GO adds a physical blocker"
            );
            assert!(
                now_camera.cast_camera(from, movement, false).is_some(),
                "actual GO blocks the camera"
            );
            let target = view
                .client_pick_ray(&engine, &mut picking, ray, [0xf110_0000_0000_0042], |_| {
                    Some(ClientPickFacts {
                        kind: PickKind::Object { interactive: true },
                        admitted: true,
                        selectable: true,
                        mounted: false,
                    })
                })
                .unwrap();
            assert!(
                target.object.is_some(),
                "GO target remains a separate real posed-model candidate"
            );
            unscaled = Some(signatures(&now));
        } else if phase == "scale" {
            assert_ne!(
                Some(signatures(&now)),
                unscaled,
                "actual GO scale easing must change the queried hull, not only an epoch counter"
            );
        } else {
            assert!(
                now.cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(from.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01
                )
                .is_none(),
                "moved/removed GO leaves no stale hull"
            );
            assert_eq!(now_camera.cast_camera(from, movement, false), old_camera);
        }
        samples.push(
            serde_json::json!({"phase":phase,"walking_ms":walking.as_secs_f64()*1000.,
            "camera_ms":camera_time.as_secs_f64()*1000.,"pick_ms":pick_time.as_secs_f64()*1000.,
            "geometry_clone_ms":view.client_collision_stats().geometry_clone.as_secs_f64()*1000.,
            "prepared_overlay_ms":view.client_collision_stats().prepared_overlay.as_secs_f64()*1000.,
            "ground_publication_ms":view.client_collision_stats().ground_publication.as_secs_f64()*1000.,
            "prepared_static_meshes_reused":now.preparation_stats().reused_shapes}),
        );
    }
    let stats = view.client_collision_stats();
    assert_eq!(stats.static_body_builds, 1);
    assert_eq!(stats.static_camera_builds, 1);
    assert_eq!(
        view.client_prepared_body_world().unwrap().fingerprint(),
        base.fingerprint()
    );
    assert_eq!(
        view.client_collision_geometry(&engine).unwrap().meshes,
        geometry.meshes
    );
    eprintln!(
        "[collision-cache-actual] {}",
        serde_json::json!({"model":path,"display":display,
        "cold_walking_prepare_ms":cold_walking.as_secs_f64()*1000.,"cold_camera_ms":cold_camera.as_secs_f64()*1000.,
        "cold_pick_ms":cold_pick.as_secs_f64()*1000.,"samples":samples,"static_body_builds":stats.static_body_builds,
        "static_camera_builds":stats.static_camera_builds,"changes":view.client_collision_changes()})
    );
}
