//! The first static pack inside Gnomeregan's back-door route.
use super::*;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};

struct Spawn {
    spawn: u32,
    entry: u32,
    display: u32,
    position: [f32; 3],
}

impl Spawn {
    fn guid(&self) -> u64 {
        0xf130_0000_0000_0000 | (u64::from(self.entry) << 24) | u64::from(self.spawn)
    }

    fn create(&self) -> SessionEvent {
        let guid = self.guid();
        SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: Some(self.display),
            position: self.position,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, guid as u32),
                (1, (guid >> 32) as u32),
                (2, 0x9),
                (3, self.entry),
                (4, 1f32.to_bits()),
                (22, 600),
                (28, 600),
                (34, 30),
                (131, self.display),
                (132, self.display),
            ])
            .into_created(ObjectType::Unit),
        }
    }
}

// Deployment's read-only mangos.sql, map 90, nearest Pack at the trigger-523
// dungeon ingress. The two Machinesmith rows use the two allowed variants.
const PACK: [Spawn; 4] = [
    Spawn {
        spawn: 30309,
        entry: 6226,
        display: 6890,
        position: [-758.346, 52.8884, -256.668],
    },
    Spawn {
        spawn: 30206,
        entry: 6233,
        display: 6978,
        position: [-766.442, 53.0244, -256.694],
    },
    Spawn {
        spawn: 30303,
        entry: 6224,
        display: 6936,
        position: [-760.483, 56.4322, -257.402],
    },
    Spawn {
        spawn: 33432,
        entry: 6224,
        display: 6937,
        position: [-764.095, 56.176, -257.347],
    },
];

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_gnomeregan_back_door_pack_draws_real_models() {
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "Gnomeregan back-door ingress",
    });
    for spawn in &PACK {
        harness.events.send(spawn.create()).unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "back-door pack",
        |client| {
            let world = client.world.as_ref().unwrap();
            PACK.iter()
                .all(|spawn| world.client_actor_root(spawn.guid()).is_some())
        },
    );

    let world = client.world.as_mut().unwrap();
    assert_eq!(world.client_map_id(), 90);
    for spawn in &PACK {
        let root = world.client_actor_root(spawn.guid()).unwrap();
        let position = spawn.position;
        // Inspect from within the room near the spawn. A side of an actor
        // can face a wall, so let the normal room gates admit the view.
        let mut drawn_leaves = Vec::new();
        let mut mesh_count = 0;
        for [x, y] in [[3., -2.5], [0., -3.], [0., 3.], [-3., 0.], [3., 0.]] {
            let eye = [position[0] + x, position[1] + y, position[2] + 1.8];
            let target = [position[0], position[1], position[2] + 1.0];
            let forward = (menilla_assets::wow_to_myth(target) - menilla_assets::wow_to_myth(eye))
                .normalize();
            let right = forward.cross(Vec3::Y).normalize();
            let up = right.cross(forward);
            let rotation = Quat::from_mat3(&Mat3::from_cols(right, up, -forward));
            world.set_client_camera(&mut engine, eye, rotation).unwrap();
            world
                .update_at(&mut engine, 0., elapsed.as_secs_f64())
                .unwrap();
            // Instance behaviors consume the newly published room gates
            // during Engine::update, even at a frozen animation clock.
            engine.update(0.);
            let scene = engine.scene_manager.active_scene().unwrap();
            let mut pending = vec![root];
            mesh_count = 0;
            while let Some(handle) = pending.pop() {
                let node = scene.node(handle).unwrap();
                pending.extend_from_slice(node.children());
                if let Some(mesh) = scene.mesh(handle) {
                    mesh_count += 1;
                    if node.visible && mesh.visible {
                        drawn_leaves.push(handle);
                    }
                }
            }
            if !drawn_leaves.is_empty() {
                break;
            }
        }
        assert!(
            !drawn_leaves.is_empty(),
            "entry {} display {} has {mesh_count} attached meshes but none admitted at {:?}: {}",
            spawn.entry,
            spawn.display,
            world.camera_wow(),
            world.audit(&engine)["camera_room"]
        );
        let mut draw = |visible: Option<bool>| {
            if let Some(visible) = visible {
                let scene = engine.scene_manager.active_scene_mut().unwrap();
                for &leaf in &drawn_leaves {
                    scene.edit_node(leaf).set_visible(visible);
                }
            }
            world.compose(&mut engine).unwrap().0.render();
            engine.renderer.readback_pixels().unwrap()
        };
        let visible = draw(None);
        let hidden = draw(Some(false));
        let shown_again = draw(Some(true));
        // Count only pixels reproduced by the same visible body both before
        // and after the negative control. Ignore single channel dither.
        let changed = visible
            .chunks_exact(4)
            .zip(hidden.chunks_exact(4))
            .zip(shown_again.chunks_exact(4))
            .filter(|((before, without), after)| {
                (0..3).all(|channel| before[channel].abs_diff(after[channel]) <= 2)
                    && (0..3).any(|channel| before[channel].abs_diff(without[channel]) > 8)
            })
            .count();
        assert!(
            changed > 0,
            "entry {} display {} drew no pixels",
            spawn.entry,
            spawn.display
        );
        eprintln!(
            "GNOMEREGAN_BACK_DOOR_PACK spawn={} entry={} display={} body_pixels={changed}",
            spawn.spawn, spawn.entry, spawn.display
        );
    }
}
